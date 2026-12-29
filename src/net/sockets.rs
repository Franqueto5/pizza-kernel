//! Pool estático de sockets TCP y UDP no bloqueantes para binarios `/bin` (`IFACE_NET` v2).
//!
//! Todos los buffers RX/TX viven en `.bss` (L2MEM, ~21 KiB) sin consumir el heap de 64 KiB.
//! Cero crates externos: reutiliza `send_tcp`, `send_udp_packet`, `arp_lookup` y `send_arp`
//! de `NetStack`.

use core::cell::RefCell;

use critical_section::Mutex;

use crate::kernel::runtime::SockOp;

use super::{
    MAC_BROADCAST, NetStack, TxQueue,
    tcp_http::{TCP_ACK, TCP_FIN, TCP_PSH, TCP_RST, TCP_SYN},
};

pub const MAX_TCP_SOCKETS: usize = 4;
pub const MAX_UDP_SOCKETS: usize = 4;

pub const TCP_RX_CAP: usize = 2048;
pub const TCP_TX_CAP: usize = 4096;
/// Payload máximo por segmento TCP saliente (`14 Eth + 20 IP + 20 TCP + 440 = 494 <= 500 B`).
pub const TCP_TX_MSS: usize = 440;
/// Payload máximo por datagrama UDP saliente (`14 Eth + 20 IP + 8 UDP + 458 = 500 B`).
pub const UDP_MAX_PAYLOAD: usize = 458;

const UDP_RX_QUEUE: usize = 4;
const UDP_RX_DGRAM_MAX: usize = 512;

/// Backoff exponencial acotado para retransmisiones TCP/ARP (`base_ms * 2^retries`, tope 8 s).
pub const fn tcp_rto_ms(base_ms: u64, retries: u8) -> u64 {
    let shift = if retries > 4 { 4 } else { retries };
    let rto = base_ms.saturating_mul(1u64 << shift);
    if rto > 8000 { 8000 } else { rto }
}

/// Estados públicos de socket TCP (alineados con `sdk/pizza_api.h` y `src/abi.rs`).
pub const TCP_STATE_CLOSED: i32 = 0;
pub const TCP_STATE_CONNECTING: i32 = 1;
pub const TCP_STATE_ESTABLISHED: i32 = 2;
pub const TCP_STATE_CLOSE_WAIT: i32 = 3;
pub const TCP_STATE_CLOSING: i32 = 4;
pub const TCP_STATE_LISTEN: i32 = 5;

/// Bytes todavía pendientes de ACK en el buffer TX de un socket TCP (Fase 29: drain limpio en `tcp_close`).
pub fn tcp_tx_pending(sock: i32) -> usize {
    if sock < 0 || (sock as usize) >= MAX_TCP_SOCKETS {
        return 0;
    }
    critical_section::with(|cs| {
        let p = POOL.borrow_ref(cs);
        let s = &p.tcp[sock as usize];
        if !s.in_use {
            return 0;
        }
        if matches!(s.state, TcpSockState::Established | TcpSockState::CloseWait) {
            s.tx_len
        } else {
            0
        }
    })
}

// Códigos de error ABI locales (sin importar `abi` para mantener el DAG acíclico)
const ERR_OK: i32 = 0;
const ERR_INVALID: i32 = -1;
const ERR_BUSY: i32 = -4;
const ERR_IO: i32 = -6;
const ERR_NOT_READY: i32 = -7;
const ERR_TOO_MANY: i32 = -9;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TcpSockState {
    Closed,
    Listen,
    SynReceived,
    ArpWait,
    SynSent,
    Established,
    CloseWait,
    Aborted,
}

#[derive(Clone, Copy)]
struct TcpSocket {
    in_use: bool,
    accepted: bool,
    listener_idx: u8,
    state: TcpSockState,
    remote_ip: [u8; 4],
    remote_port: u16,
    local_port: u16,
    snd_una: u32,
    snd_nxt: u32,
    rcv_nxt: u32,
    last_tx_ms: u64,
    retries: u8,
    rx_buf: [u8; TCP_RX_CAP],
    rx_head: usize,
    rx_len: usize,
    tx_buf: [u8; TCP_TX_CAP],
    tx_len: usize,
    tx_in_flight: usize,
}

impl TcpSocket {
    const fn empty() -> Self {
        Self {
            in_use: false,
            accepted: true,
            listener_idx: 0xFF,
            state: TcpSockState::Closed,
            remote_ip: [0; 4],
            remote_port: 0,
            local_port: 0,
            snd_una: 0,
            snd_nxt: 0,
            rcv_nxt: 0,
            last_tx_ms: 0,
            retries: 0,
            rx_buf: [0; TCP_RX_CAP],
            rx_head: 0,
            rx_len: 0,
            tx_buf: [0; TCP_TX_CAP],
            tx_len: 0,
            tx_in_flight: 0,
        }
    }

    fn reset(&mut self) {
        self.in_use = false;
        self.accepted = true;
        self.listener_idx = 0xFF;
        self.state = TcpSockState::Closed;
        self.remote_ip = [0; 4];
        self.remote_port = 0;
        self.local_port = 0;
        self.snd_una = 0;
        self.snd_nxt = 0;
        self.rcv_nxt = 0;
        self.last_tx_ms = 0;
        self.retries = 0;
        self.rx_head = 0;
        self.rx_len = 0;
        self.tx_len = 0;
        self.tx_in_flight = 0;
    }

    fn rx_free(&self) -> usize {
        TCP_RX_CAP.saturating_sub(self.rx_len)
    }

    fn rx_push(&mut self, data: &[u8]) -> usize {
        let free = self.rx_free();
        let n = data.len().min(free);
        if n == 0 {
            return 0;
        }
        let tail = (self.rx_head + self.rx_len) % TCP_RX_CAP;
        let first = n.min(TCP_RX_CAP - tail);
        self.rx_buf[tail..tail + first].copy_from_slice(&data[..first]);
        if n > first {
            self.rx_buf[..n - first].copy_from_slice(&data[first..n]);
        }
        self.rx_len += n;
        n
    }

    fn rx_pop(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.rx_len);
        if n == 0 {
            return 0;
        }
        let first = n.min(TCP_RX_CAP - self.rx_head);
        out[..first].copy_from_slice(&self.rx_buf[self.rx_head..self.rx_head + first]);
        if n > first {
            out[first..n].copy_from_slice(&self.rx_buf[..n - first]);
        }
        self.rx_head = (self.rx_head + n) % TCP_RX_CAP;
        self.rx_len -= n;
        n
    }

    fn public_state(&self) -> i32 {
        match self.state {
            TcpSockState::Closed | TcpSockState::Aborted => TCP_STATE_CLOSED,
            TcpSockState::Listen => TCP_STATE_LISTEN,
            TcpSockState::ArpWait | TcpSockState::SynSent | TcpSockState::SynReceived => {
                TCP_STATE_CONNECTING
            }
            TcpSockState::Established => TCP_STATE_ESTABLISHED,
            TcpSockState::CloseWait => TCP_STATE_CLOSE_WAIT,
        }
    }
}

#[derive(Clone, Copy)]
struct UdpDgram {
    src_ip: [u8; 4],
    src_port: u16,
    len: u16,
    data: [u8; UDP_RX_DGRAM_MAX],
}

impl UdpDgram {
    const fn empty() -> Self {
        Self {
            src_ip: [0; 4],
            src_port: 0,
            len: 0,
            data: [0; UDP_RX_DGRAM_MAX],
        }
    }
}

#[derive(Clone, Copy)]
struct UdpSocket {
    in_use: bool,
    local_port: u16,
    rx_queue: [UdpDgram; UDP_RX_QUEUE],
    rx_head: usize,
    rx_len: usize,
}

impl UdpSocket {
    const fn empty() -> Self {
        Self {
            in_use: false,
            local_port: 0,
            rx_queue: [UdpDgram::empty(); UDP_RX_QUEUE],
            rx_head: 0,
            rx_len: 0,
        }
    }

    fn reset(&mut self) {
        self.in_use = false;
        self.local_port = 0;
        self.rx_head = 0;
        self.rx_len = 0;
    }

    fn push_dgram(&mut self, src_ip: [u8; 4], src_port: u16, payload: &[u8]) {
        if self.rx_len >= UDP_RX_QUEUE {
            // Descartar el más viejo para mantener tráfico fresco
            self.rx_head = (self.rx_head + 1) % UDP_RX_QUEUE;
            self.rx_len -= 1;
        }
        let slot = (self.rx_head + self.rx_len) % UDP_RX_QUEUE;
        let n = payload.len().min(UDP_RX_DGRAM_MAX);
        let d = &mut self.rx_queue[slot];
        d.src_ip = src_ip;
        d.src_port = src_port;
        d.len = n as u16;
        d.data[..n].copy_from_slice(&payload[..n]);
        self.rx_len += 1;
    }

    fn pop_dgram(&mut self, out: &mut [u8]) -> Option<(usize, [u8; 4], u16)> {
        if self.rx_len == 0 {
            return None;
        }
        let d = &self.rx_queue[self.rx_head];
        let src_ip = d.src_ip;
        let src_port = d.src_port;
        let n = usize::from(d.len).min(out.len());
        out[..n].copy_from_slice(&d.data[..n]);
        self.rx_head = (self.rx_head + 1) % UDP_RX_QUEUE;
        self.rx_len -= 1;
        Some((n, src_ip, src_port))
    }
}

struct SocketPool {
    tcp: [TcpSocket; MAX_TCP_SOCKETS],
    udp: [UdpSocket; MAX_UDP_SOCKETS],
}

impl SocketPool {
    const fn new() -> Self {
        Self {
            tcp: [TcpSocket::empty(); MAX_TCP_SOCKETS],
            udp: [UdpSocket::empty(); MAX_UDP_SOCKETS],
        }
    }

    fn port_in_use(&self, port: u16) -> bool {
        self.tcp.iter().any(|s| s.in_use && s.local_port == port)
            || self.udp.iter().any(|s| s.in_use && s.local_port == port)
    }
}

static POOL: Mutex<RefCell<SocketPool>> = Mutex::new(RefCell::new(SocketPool::new()));

pub fn has_active() -> bool {
    critical_section::with(|cs| {
        let p = POOL.borrow_ref(cs);
        p.tcp.iter().any(|s| s.in_use) || p.udp.iter().any(|s| s.in_use)
    })
}

pub fn active_counts() -> (usize, usize) {
    critical_section::with(|cs| {
        let p = POOL.borrow_ref(cs);
        let t = p.tcp.iter().filter(|s| s.in_use).count();
        let u = p.udp.iter().filter(|s| s.in_use).count();
        (t, u)
    })
}

pub fn abort_all() {
    critical_section::with(|cs| {
        let mut p = POOL.borrow_ref_mut(cs);
        for s in &mut p.tcp {
            if s.in_use {
                s.state = TcpSockState::Aborted;
                s.tx_len = 0;
                s.tx_in_flight = 0;
            }
        }
        for s in &mut p.udp {
            s.reset();
        }
    });
}

pub fn on_udp_rx(src_ip: [u8; 4], src_port: u16, dst_port: u16, payload: &[u8]) {
    critical_section::with(|cs| {
        let mut p = POOL.borrow_ref_mut(cs);
        for s in &mut p.udp {
            if s.in_use && s.local_port == dst_port {
                s.push_dgram(src_ip, src_port, payload);
                return;
            }
        }
    });
}

/// Paquete TCP listo para transmitir fuera del `critical_section` del pool.
struct PendingTcpTx {
    dst_ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u16,
    payload: [u8; TCP_TX_MSS],
    payload_len: usize,
}

impl PendingTcpTx {
    fn new(
        dst_ip: [u8; 4],
        src_port: u16,
        dst_port: u16,
        seq: u32,
        ack: u32,
        flags: u8,
        window: u16,
        data: &[u8],
    ) -> Self {
        let mut payload = [0u8; TCP_TX_MSS];
        let payload_len = data.len().min(TCP_TX_MSS);
        payload[..payload_len].copy_from_slice(&data[..payload_len]);
        Self {
            dst_ip,
            src_port,
            dst_port,
            seq,
            ack,
            flags,
            window,
            payload,
            payload_len,
        }
    }
}

impl NetStack {
    fn alloc_socket_port(&mut self, now_ms: u64) -> u16 {
        for _ in 0..32 {
            self.ephemeral_seq = self.ephemeral_seq.wrapping_add(1);
            let candidate =
                49152 + ((self.ephemeral_seq.wrapping_add(now_ms as u16)) % 16384);
            let used = critical_section::with(|cs| POOL.borrow_ref(cs).port_in_use(candidate));
            if !used {
                return candidate;
            }
        }
        49152 + (self.ephemeral_seq % 16384)
    }

    fn emit_pending_tcp(&mut self, tx: &mut TxQueue, pkt: &PendingTcpTx, fallback_mac: Option<[u8; 6]>) {
        let hop = self.next_hop(pkt.dst_ip);
        let Some(dst_mac) = self.arp_lookup(hop).or(fallback_mac) else {
            return;
        };
        self.send_tcp(
            tx,
            dst_mac,
            pkt.dst_ip,
            pkt.src_port,
            pkt.dst_port,
            pkt.seq,
            pkt.ack,
            pkt.flags,
            pkt.window,
            &pkt.payload[..pkt.payload_len],
        );
    }

    /// Ejecuta una operación síncrona de socket proveniente de `abi` vía `NetCommand::SocketSync`.
    pub fn handle_sock_op(&mut self, op: SockOp, now_ms: u64, tx: &mut TxQueue) -> i32 {
        match op {
            SockOp::TcpConnect { ip, port } => self.sock_tcp_connect(ip, port, now_ms, tx),
            SockOp::TcpSend {
                sock,
                data_ptr,
                data_len,
            } => {
                if data_len == 0 {
                    return 0;
                }
                if data_ptr == 0 {
                    return ERR_INVALID;
                }
                let data = unsafe { core::slice::from_raw_parts(data_ptr as *const u8, data_len) };
                self.sock_tcp_send(sock, data, now_ms, tx)
            }
            SockOp::TcpRecv {
                sock,
                out_ptr,
                out_len,
            } => {
                if out_len == 0 {
                    return 0;
                }
                if out_ptr == 0 {
                    return ERR_INVALID;
                }
                let out = unsafe { core::slice::from_raw_parts_mut(out_ptr as *mut u8, out_len) };
                self.sock_tcp_recv(sock, out, tx)
            }
            SockOp::TcpClose { sock } => self.sock_tcp_close(sock, tx),
            SockOp::TcpState { sock } => self.sock_tcp_state(sock),
            SockOp::UdpOpen { local_port } => self.sock_udp_open(local_port, now_ms),
            SockOp::UdpSendTo {
                sock,
                ip,
                port,
                data_ptr,
                data_len,
            } => {
                if data_len > 0 && data_ptr == 0 {
                    return ERR_INVALID;
                }
                let data = if data_len == 0 {
                    &[]
                } else {
                    unsafe { core::slice::from_raw_parts(data_ptr as *const u8, data_len) }
                };
                self.sock_udp_send_to(sock, ip, port, data, tx)
            }
            SockOp::UdpRecvFrom {
                sock,
                out_ptr,
                out_len,
                out_ip_ptr,
                out_port_ptr,
            } => {
                if out_len > 0 && out_ptr == 0 {
                    return ERR_INVALID;
                }
                let out = if out_len == 0 {
                    &mut []
                } else {
                    unsafe { core::slice::from_raw_parts_mut(out_ptr as *mut u8, out_len) }
                };
                self.sock_udp_recv_from(sock, out, out_ip_ptr as *mut u8, out_port_ptr as *mut u16)
            }
            SockOp::UdpClose { sock } => self.sock_udp_close(sock),
            SockOp::TcpListen { local_port } => self.sock_tcp_listen(local_port),
            SockOp::TcpAccept {
                listener,
                out_ip_ptr,
                out_port_ptr,
            } => self.sock_tcp_accept(listener, out_ip_ptr as *mut u8, out_port_ptr as *mut u16),
            SockOp::CloseAll => {
                self.sock_close_all(tx);
                ERR_OK
            }
        }
    }

    fn sock_tcp_connect(&mut self, ip: [u8; 4], port: u16, now_ms: u64, tx: &mut TxQueue) -> i32 {
        if !self.is_bound() {
            return ERR_NOT_READY;
        }
        if port == 0 || ip == [0; 4] {
            return ERR_INVALID;
        }
        let local_port = self.alloc_socket_port(now_ms);
        let hop = self.next_hop(ip);
        let has_mac = self.arp_lookup(hop).is_some();
        let isn = ((now_ms as u32).wrapping_mul(2654435761)) ^ (u32::from(local_port) << 16) | 1;

        let mut syn_pkt: Option<PendingTcpTx> = None;
        let rc = critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            let Some((idx, slot)) = p.tcp.iter_mut().enumerate().find(|(_, s)| !s.in_use) else {
                return ERR_TOO_MANY;
            };
            slot.reset();
            slot.in_use = true;
            slot.remote_ip = ip;
            slot.remote_port = port;
            slot.local_port = local_port;
            slot.snd_una = isn;
            slot.snd_nxt = if has_mac { isn.wrapping_add(1) } else { isn };
            slot.last_tx_ms = now_ms;
            slot.state = if has_mac {
                syn_pkt = Some(PendingTcpTx::new(
                    ip,
                    local_port,
                    port,
                    isn,
                    0,
                    TCP_SYN,
                    TCP_RX_CAP as u16,
                    &[],
                ));
                TcpSockState::SynSent
            } else {
                TcpSockState::ArpWait
            };
            idx as i32
        });

        if rc >= 0 {
            if let Some(pkt) = syn_pkt {
                self.emit_pending_tcp(tx, &pkt, None);
            } else {
                self.send_arp(tx, 1, MAC_BROADCAST, [0; 6], hop);
            }
        }
        rc
    }

    fn sock_tcp_send(&mut self, sock: i32, data: &[u8], now_ms: u64, tx: &mut TxQueue) -> i32 {
        if sock < 0 || (sock as usize) >= MAX_TCP_SOCKETS {
            return ERR_INVALID;
        }
        let idx = sock as usize;
        let mut send_pkt: Option<PendingTcpTx> = None;
        let rc = critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            let s = &mut p.tcp[idx];
            if !s.in_use {
                return ERR_INVALID;
            }
            match s.state {
                TcpSockState::Established => {}
                TcpSockState::Listen => return ERR_INVALID,
                TcpSockState::ArpWait | TcpSockState::SynSent | TcpSockState::SynReceived => {
                    return ERR_NOT_READY;
                }
                TcpSockState::Aborted => return ERR_IO,
                TcpSockState::CloseWait | TcpSockState::Closed => {
                    return ERR_NOT_READY;
                }
            }
            let free = TCP_TX_CAP.saturating_sub(s.tx_len);
            let n = data.len().min(free);
            if n > 0 {
                s.tx_buf[s.tx_len..s.tx_len + n].copy_from_slice(&data[..n]);
                s.tx_len += n;
            }
            if s.tx_in_flight == 0 && s.tx_len > 0 {
                let chunk = s.tx_len.min(TCP_TX_MSS);
                send_pkt = Some(PendingTcpTx::new(
                    s.remote_ip,
                    s.local_port,
                    s.remote_port,
                    s.snd_una,
                    s.rcv_nxt,
                    TCP_PSH | TCP_ACK,
                    s.rx_free() as u16,
                    &s.tx_buf[..chunk],
                ));
                s.tx_in_flight = chunk;
                s.snd_nxt = s.snd_una.wrapping_add(chunk as u32);
                s.last_tx_ms = now_ms;
                s.retries = 0;
            }
            n as i32
        });

        if let Some(pkt) = send_pkt {
            self.emit_pending_tcp(tx, &pkt, None);
        }
        rc
    }

    fn sock_tcp_recv(&mut self, sock: i32, out: &mut [u8], tx: &mut TxQueue) -> i32 {
        if sock < 0 || (sock as usize) >= MAX_TCP_SOCKETS {
            return ERR_INVALID;
        }
        let idx = sock as usize;
        let mut win_ack: Option<PendingTcpTx> = None;
        let rc = critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            let s = &mut p.tcp[idx];
            if !s.in_use {
                return ERR_INVALID;
            }
            let was_full = s.rx_free() == 0;
            if s.rx_len > 0 {
                let n = s.rx_pop(out);
                if was_full && s.rx_free() > 0 && s.state == TcpSockState::Established {
                    win_ack = Some(PendingTcpTx::new(
                        s.remote_ip,
                        s.local_port,
                        s.remote_port,
                        s.snd_nxt,
                        s.rcv_nxt,
                        TCP_ACK,
                        s.rx_free() as u16,
                        &[],
                    ));
                }
                return n as i32;
            }
            match s.state {
                TcpSockState::Listen => ERR_INVALID,
                TcpSockState::Established
                | TcpSockState::ArpWait
                | TcpSockState::SynSent
                | TcpSockState::SynReceived => 0,
                TcpSockState::CloseWait | TcpSockState::Closed => ERR_NOT_READY,
                TcpSockState::Aborted => ERR_IO,
            }
        });

        if let Some(pkt) = win_ack {
            self.emit_pending_tcp(tx, &pkt, None);
        }
        rc
    }

    fn sock_tcp_close(&mut self, sock: i32, tx: &mut TxQueue) -> i32 {
        if sock < 0 || (sock as usize) >= MAX_TCP_SOCKETS {
            return ERR_INVALID;
        }
        let idx = sock as usize;
        let mut fin_pkt: Option<PendingTcpTx> = None;
        let rc = critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            let s = &mut p.tcp[idx];
            if !s.in_use {
                return ERR_INVALID;
            }
            let was_listener = s.state == TcpSockState::Listen;
            if matches!(s.state, TcpSockState::Established | TcpSockState::CloseWait) {
                fin_pkt = Some(PendingTcpTx::new(
                    s.remote_ip,
                    s.local_port,
                    s.remote_port,
                    s.snd_nxt,
                    s.rcv_nxt,
                    TCP_FIN | TCP_ACK,
                    0,
                    &[],
                ));
            }
            s.reset();
            if was_listener {
                for child in &mut p.tcp {
                    if child.in_use && !child.accepted && child.listener_idx == idx as u8 {
                        child.reset();
                    }
                }
            }
            ERR_OK
        });

        if let Some(pkt) = fin_pkt {
            self.emit_pending_tcp(tx, &pkt, None);
        }
        rc
    }

    fn sock_tcp_state(&self, sock: i32) -> i32 {
        if sock < 0 || (sock as usize) >= MAX_TCP_SOCKETS {
            return ERR_INVALID;
        }
        critical_section::with(|cs| {
            let p = POOL.borrow_ref(cs);
            let s = &p.tcp[sock as usize];
            if !s.in_use {
                ERR_INVALID
            } else {
                s.public_state()
            }
        })
    }

    fn sock_tcp_listen(&self, local_port: u16) -> i32 {
        if !self.is_bound() {
            return ERR_NOT_READY;
        }
        if local_port == 0 {
            return ERR_INVALID;
        }
        critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            if p.port_in_use(local_port) {
                return ERR_BUSY;
            }
            let Some((idx, slot)) = p.tcp.iter_mut().enumerate().find(|(_, s)| !s.in_use) else {
                return ERR_TOO_MANY;
            };
            slot.reset();
            slot.in_use = true;
            slot.accepted = true;
            slot.listener_idx = 0xFF;
            slot.local_port = local_port;
            slot.state = TcpSockState::Listen;
            idx as i32
        })
    }

    fn sock_tcp_accept(&self, listener: i32, out_ip: *mut u8, out_port: *mut u16) -> i32 {
        if listener < 0 || (listener as usize) >= MAX_TCP_SOCKETS {
            return ERR_INVALID;
        }
        let l_idx = listener as usize;
        let found = critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            if !p.tcp[l_idx].in_use || p.tcp[l_idx].state != TcpSockState::Listen {
                return Err(ERR_INVALID);
            }
            for (idx, s) in p.tcp.iter_mut().enumerate() {
                if s.in_use
                    && !s.accepted
                    && s.listener_idx == l_idx as u8
                    && matches!(s.state, TcpSockState::Established | TcpSockState::CloseWait)
                {
                    s.accepted = true;
                    return Ok(Some((idx as i32, s.remote_ip, s.remote_port)));
                }
            }
            Ok(None)
        });
        match found {
            Err(e) => e,
            Ok(None) => ERR_NOT_READY,
            Ok(Some((sock, rip, rport))) => {
                if !out_ip.is_null() {
                    unsafe { core::ptr::copy_nonoverlapping(rip.as_ptr(), out_ip, 4) };
                }
                if !out_port.is_null() {
                    unsafe { *out_port = rport };
                }
                sock
            }
        }
    }

    fn sock_udp_open(&mut self, local_port: u16, now_ms: u64) -> i32 {
        if !self.is_bound() {
            return ERR_NOT_READY;
        }
        let port = if local_port == 0 {
            self.alloc_socket_port(now_ms)
        } else {
            local_port
        };
        critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            if local_port != 0 && p.port_in_use(port) {
                return ERR_BUSY;
            }
            let Some((idx, slot)) = p.udp.iter_mut().enumerate().find(|(_, s)| !s.in_use) else {
                return ERR_TOO_MANY;
            };
            slot.reset();
            slot.in_use = true;
            slot.local_port = port;
            idx as i32
        })
    }

    fn sock_udp_send_to(
        &mut self,
        sock: i32,
        ip: [u8; 4],
        port: u16,
        data: &[u8],
        tx: &mut TxQueue,
    ) -> i32 {
        if !self.is_bound() {
            return ERR_NOT_READY;
        }
        if sock < 0 || (sock as usize) >= MAX_UDP_SOCKETS || port == 0 || ip == [0; 4] {
            return ERR_INVALID;
        }
        if data.len() > UDP_MAX_PAYLOAD {
            return ERR_INVALID;
        }
        let local_port = critical_section::with(|cs| {
            let p = POOL.borrow_ref(cs);
            let s = &p.udp[sock as usize];
            if s.in_use { Some(s.local_port) } else { None }
        });
        let Some(src_port) = local_port else {
            return ERR_INVALID;
        };

        let dst_mac = if ip == [255, 255, 255, 255] {
            MAC_BROADCAST
        } else {
            let hop = self.next_hop(ip);
            match self.arp_lookup(hop) {
                Some(m) => m,
                None => {
                    self.send_arp(tx, 1, MAC_BROADCAST, [0; 6], hop);
                    return ERR_NOT_READY;
                }
            }
        };
        self.send_udp_packet(tx, dst_mac, ip, src_port, port, data);
        data.len() as i32
    }

    fn sock_udp_recv_from(
        &self,
        sock: i32,
        out: &mut [u8],
        out_ip: *mut u8,
        out_port: *mut u16,
    ) -> i32 {
        if sock < 0 || (sock as usize) >= MAX_UDP_SOCKETS {
            return ERR_INVALID;
        }
        let popped = critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            let s = &mut p.udp[sock as usize];
            if !s.in_use {
                return Err(ERR_INVALID);
            }
            Ok(s.pop_dgram(out))
        });
        match popped {
            Err(e) => e,
            Ok(None) => 0,
            Ok(Some((n, src_ip, src_port))) => {
                if !out_ip.is_null() {
                    unsafe { core::ptr::copy_nonoverlapping(src_ip.as_ptr(), out_ip, 4) };
                }
                if !out_port.is_null() {
                    unsafe { *out_port = src_port };
                }
                n as i32
            }
        }
    }

    fn sock_udp_close(&self, sock: i32) -> i32 {
        if sock < 0 || (sock as usize) >= MAX_UDP_SOCKETS {
            return ERR_INVALID;
        }
        critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            let s = &mut p.udp[sock as usize];
            if !s.in_use {
                return ERR_INVALID;
            }
            s.reset();
            ERR_OK
        })
    }

    fn sock_close_all(&mut self, tx: &mut TxQueue) {
        let mut fins: [Option<PendingTcpTx>; MAX_TCP_SOCKETS] = [None, None, None, None];
        critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            for (i, s) in p.tcp.iter_mut().enumerate() {
                if s.in_use {
                    if matches!(s.state, TcpSockState::Established | TcpSockState::CloseWait) {
                        fins[i] = Some(PendingTcpTx::new(
                            s.remote_ip,
                            s.local_port,
                            s.remote_port,
                            s.snd_nxt,
                            s.rcv_nxt,
                            TCP_FIN | TCP_ACK,
                            0,
                            &[],
                        ));
                    }
                    s.reset();
                }
            }
            for s in &mut p.udp {
                s.reset();
            }
        });
        for pkt in fins.into_iter().flatten() {
            self.emit_pending_tcp(tx, &pkt, None);
        }
    }

    /// Avanza timers y retransmisiones de todos los sockets TCP abiertos.
    pub(super) fn poll_sockets(&mut self, now_ms: u64, tx: &mut TxQueue) {
        for idx in 0..MAX_TCP_SOCKETS {
            let mut arp_ip: Option<[u8; 4]> = None;
            let mut tcp_pkt: Option<PendingTcpTx> = None;

            // Pre-chequear ARP fuera del critical_section si el socket está en ArpWait
            let wait_ip = critical_section::with(|cs| {
                let p = POOL.borrow_ref(cs);
                let s = &p.tcp[idx];
                if s.in_use && s.state == TcpSockState::ArpWait {
                    Some(s.remote_ip)
                } else {
                    None
                }
            });
            let resolved_mac = wait_ip.and_then(|ip| self.arp_lookup(self.next_hop(ip)));

            critical_section::with(|cs| {
                let mut p = POOL.borrow_ref_mut(cs);
                let s = &mut p.tcp[idx];
                if !s.in_use {
                    return;
                }
                match s.state {
                    TcpSockState::ArpWait => {
                        if resolved_mac.is_some() {
                            s.snd_nxt = s.snd_una.wrapping_add(1);
                            s.last_tx_ms = now_ms;
                            s.retries = 0;
                            s.state = TcpSockState::SynSent;
                            tcp_pkt = Some(PendingTcpTx::new(
                                s.remote_ip,
                                s.local_port,
                                s.remote_port,
                                s.snd_una,
                                0,
                                TCP_SYN,
                                TCP_RX_CAP as u16,
                                &[],
                            ));
                        } else if now_ms.saturating_sub(s.last_tx_ms) >= tcp_rto_ms(600, s.retries) {
                            if s.retries >= 4 {
                                s.state = TcpSockState::Aborted;
                            } else {
                                s.retries += 1;
                                s.last_tx_ms = now_ms;
                                arp_ip = Some(s.remote_ip);
                            }
                        }
                    }
                    TcpSockState::SynReceived => {
                        if now_ms.saturating_sub(s.last_tx_ms) >= tcp_rto_ms(1000, s.retries) {
                            if s.retries >= 4 {
                                s.reset();
                            } else {
                                s.retries += 1;
                                s.last_tx_ms = now_ms;
                                tcp_pkt = Some(PendingTcpTx::new(
                                    s.remote_ip,
                                    s.local_port,
                                    s.remote_port,
                                    s.snd_una,
                                    s.rcv_nxt,
                                    TCP_SYN | TCP_ACK,
                                    s.rx_free() as u16,
                                    &[],
                                ));
                            }
                        }
                    }
                    TcpSockState::SynSent => {
                        if now_ms.saturating_sub(s.last_tx_ms) >= tcp_rto_ms(1000, s.retries) {
                            if s.retries >= 4 {
                                s.state = TcpSockState::Aborted;
                            } else {
                                s.retries += 1;
                                s.last_tx_ms = now_ms;
                                tcp_pkt = Some(PendingTcpTx::new(
                                    s.remote_ip,
                                    s.local_port,
                                    s.remote_port,
                                    s.snd_una,
                                    0,
                                    TCP_SYN,
                                    TCP_RX_CAP as u16,
                                    &[],
                                ));
                            }
                        }
                    }
                    TcpSockState::Established => {
                        if s.tx_in_flight > 0
                            && now_ms.saturating_sub(s.last_tx_ms) >= tcp_rto_ms(1000, s.retries)
                        {
                            if s.retries >= 5 {
                                s.state = TcpSockState::Aborted;
                                s.tx_len = 0;
                                s.tx_in_flight = 0;
                                tcp_pkt = Some(PendingTcpTx::new(
                                    s.remote_ip,
                                    s.local_port,
                                    s.remote_port,
                                    s.snd_nxt,
                                    s.rcv_nxt,
                                    TCP_RST | TCP_ACK,
                                    0,
                                    &[],
                                ));
                            } else {
                                s.retries += 1;
                                s.last_tx_ms = now_ms;
                                let chunk = s.tx_in_flight.min(TCP_TX_MSS);
                                tcp_pkt = Some(PendingTcpTx::new(
                                    s.remote_ip,
                                    s.local_port,
                                    s.remote_port,
                                    s.snd_una,
                                    s.rcv_nxt,
                                    TCP_PSH | TCP_ACK,
                                    s.rx_free() as u16,
                                    &s.tx_buf[..chunk],
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            });

            if let Some(ip) = arp_ip {
                let hop = self.next_hop(ip);
                self.send_arp(tx, 1, MAC_BROADCAST, [0; 6], hop);
            }
            if let Some(pkt) = tcp_pkt {
                self.emit_pending_tcp(tx, &pkt, resolved_mac);
            }
        }
    }

    /// Despacha un segmento TCP entrante al socket `/bin` correspondiente.
    pub(super) fn handle_tcp_socket(
        &mut self,
        src_mac: [u8; 6],
        src_ip: [u8; 4],
        tcp: &[u8],
        now_ms: u64,
        tx: &mut TxQueue,
    ) {
        if tcp.len() < 20 {
            return;
        }
        let src_port = u16::from_be_bytes([tcp[0], tcp[1]]);
        let dst_port = u16::from_be_bytes([tcp[2], tcp[3]]);
        let seg_seq = u32::from_be_bytes([tcp[4], tcp[5], tcp[6], tcp[7]]);
        let seg_ack = u32::from_be_bytes([tcp[8], tcp[9], tcp[10], tcp[11]]);
        let data_off = usize::from(tcp[12] >> 4) * 4;
        let flags = tcp[13];
        if data_off < 20 || data_off > tcp.len() {
            return;
        }
        let payload = &tcp[data_off..];

        let mut reply_ack: Option<PendingTcpTx> = None;
        let mut next_data: Option<PendingTcpTx> = None;

        let mut learned_arp = false;

        critical_section::with(|cs| {
            let mut p = POOL.borrow_ref_mut(cs);
            let existing_idx = p.tcp.iter().position(|s| {
                s.in_use
                    && s.state != TcpSockState::Listen
                    && s.remote_ip == src_ip
                    && s.remote_port == src_port
                    && s.local_port == dst_port
            });

            // Nueva conexión entrante hacia un socket en estado Listen
            if existing_idx.is_none() {
                if (flags & (TCP_SYN | TCP_ACK)) == TCP_SYN {
                    let Some(l_idx) = p
                        .tcp
                        .iter()
                        .position(|s| s.in_use && s.state == TcpSockState::Listen && s.local_port == dst_port)
                    else {
                        return;
                    };
                    let Some(c_idx) = p.tcp.iter().position(|s| !s.in_use) else {
                        return;
                    };
                    let isn = ((now_ms as u32).wrapping_mul(2654435761))
                        ^ (u32::from(dst_port) << 16)
                        ^ u32::from(src_port)
                        | 1;
                    let c = &mut p.tcp[c_idx];
                    c.reset();
                    c.in_use = true;
                    c.accepted = false;
                    c.listener_idx = l_idx as u8;
                    c.state = TcpSockState::SynReceived;
                    c.remote_ip = src_ip;
                    c.remote_port = src_port;
                    c.local_port = dst_port;
                    c.snd_una = isn;
                    c.snd_nxt = isn.wrapping_add(1);
                    c.rcv_nxt = seg_seq.wrapping_add(1);
                    c.last_tx_ms = now_ms;
                    c.retries = 0;
                    learned_arp = true;
                    reply_ack = Some(PendingTcpTx::new(
                        src_ip,
                        dst_port,
                        src_port,
                        isn,
                        c.rcv_nxt,
                        TCP_SYN | TCP_ACK,
                        TCP_RX_CAP as u16,
                        &[],
                    ));
                }
                return;
            }

            let s = &mut p.tcp[existing_idx.unwrap()];

            if (flags & TCP_RST) != 0 {
                if !s.accepted {
                    s.reset();
                } else {
                    s.state = TcpSockState::Aborted;
                    s.tx_len = 0;
                    s.tx_in_flight = 0;
                }
                return;
            }

            if s.state == TcpSockState::SynReceived {
                if (flags & (TCP_SYN | TCP_ACK)) == TCP_SYN {
                    // Retransmisión de SYN del cliente: reenviar SYN|ACK
                    reply_ack = Some(PendingTcpTx::new(
                        s.remote_ip,
                        s.local_port,
                        s.remote_port,
                        s.snd_una,
                        s.rcv_nxt,
                        TCP_SYN | TCP_ACK,
                        s.rx_free() as u16,
                        &[],
                    ));
                    return;
                }
                if (flags & TCP_ACK) != 0 && seg_ack == s.snd_nxt {
                    s.snd_una = seg_ack;
                    s.retries = 0;
                    s.state = TcpSockState::Established;
                    // Si el ACK ya trae datos (ej. GET / HTTP/1.1), continuar abajo para procesarlos
                    if payload.is_empty() && (flags & TCP_FIN) == 0 {
                        return;
                    }
                } else {
                    return;
                }
            }

            if s.state == TcpSockState::SynSent {
                if (flags & (TCP_SYN | TCP_ACK)) == (TCP_SYN | TCP_ACK) && seg_ack == s.snd_nxt {
                    s.snd_una = seg_ack;
                    s.rcv_nxt = seg_seq.wrapping_add(1);
                    s.retries = 0;
                    s.state = TcpSockState::Established;
                    reply_ack = Some(PendingTcpTx::new(
                        s.remote_ip,
                        s.local_port,
                        s.remote_port,
                        s.snd_nxt,
                        s.rcv_nxt,
                        TCP_ACK,
                        s.rx_free() as u16,
                        &[],
                    ));
                }
                return;
            }

            if !matches!(s.state, TcpSockState::Established | TcpSockState::CloseWait) {
                return;
            }

            // 1) Procesar ACK sobre datos salientes en vuelo
            if (flags & TCP_ACK) != 0 && s.tx_in_flight > 0 {
                let acked = seg_ack.wrapping_sub(s.snd_una);
                if acked > 0 && acked <= s.tx_in_flight as u32 {
                    let a = acked as usize;
                    s.tx_buf.copy_within(a..s.tx_len, 0);
                    s.tx_len -= a;
                    s.tx_in_flight -= a;
                    s.snd_una = seg_ack;
                    s.retries = 0;
                    if s.tx_in_flight == 0 && s.tx_len > 0 && s.state == TcpSockState::Established {
                        let chunk = s.tx_len.min(TCP_TX_MSS);
                        next_data = Some(PendingTcpTx::new(
                            s.remote_ip,
                            s.local_port,
                            s.remote_port,
                            s.snd_una,
                            s.rcv_nxt,
                            TCP_PSH | TCP_ACK,
                            s.rx_free() as u16,
                            &s.tx_buf[..chunk],
                        ));
                        s.tx_in_flight = chunk;
                        s.snd_nxt = s.snd_una.wrapping_add(chunk as u32);
                        s.last_tx_ms = now_ms;
                    }
                }
            }

            // 2) Procesar datos entrantes
            let mut need_ack = false;
            if !payload.is_empty() {
                need_ack = true;
                let rel = seg_seq.wrapping_sub(s.rcv_nxt) as i32;
                if rel == 0 {
                    let pushed = s.rx_push(payload);
                    s.rcv_nxt = s.rcv_nxt.wrapping_add(pushed as u32);
                } else if rel < 0 {
                    let skip = (-rel) as usize;
                    if skip < payload.len() {
                        let fresh = &payload[skip..];
                        let pushed = s.rx_push(fresh);
                        s.rcv_nxt = s.rcv_nxt.wrapping_add(pushed as u32);
                    }
                }
            }

            // 3) Procesar FIN remoto en orden
            if (flags & TCP_FIN) != 0
                && seg_seq.wrapping_add(payload.len() as u32) == s.rcv_nxt
            {
                s.rcv_nxt = s.rcv_nxt.wrapping_add(1);
                need_ack = true;
                if s.state == TcpSockState::Established {
                    s.state = TcpSockState::CloseWait;
                }
            }

            if need_ack && next_data.is_none() {
                reply_ack = Some(PendingTcpTx::new(
                    s.remote_ip,
                    s.local_port,
                    s.remote_port,
                    s.snd_nxt,
                    s.rcv_nxt,
                    TCP_ACK,
                    s.rx_free() as u16,
                    &[],
                ));
            }
        });

        if learned_arp {
            let hop = self.next_hop(src_ip);
            self.arp_insert(hop, src_mac, now_ms);
        }
        if let Some(pkt) = reply_ack {
            self.emit_pending_tcp(tx, &pkt, Some(src_mac));
        }
        if let Some(pkt) = next_data {
            self.emit_pending_tcp(tx, &pkt, Some(src_mac));
        }
    }
}
