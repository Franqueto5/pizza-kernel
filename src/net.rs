#[path = "net/dns.rs"]
mod dns;
#[path = "net/sntp.rs"]
pub(crate) mod sntp;
#[path = "net/sockets.rs"]
pub(crate) mod sockets;
#[path = "net/tcp_http.rs"]
mod tcp_http;

pub use sockets::{
    TCP_STATE_CLOSED, TCP_STATE_CLOSE_WAIT, TCP_STATE_CLOSING, TCP_STATE_CONNECTING,
    TCP_STATE_ESTABLISHED, TCP_STATE_LISTEN, tcp_tx_pending,
};
pub use sntp::parse_tz_offset_min;
pub use tcp_http::{WgetFsAction, parse_wget_args};

use crate::kernel::{DateTime, FsStr};
use crate::platform::console;

use dns::{DNS_PORT, DnsPendingWget, DnsSession};
use sntp::{DEFAULT_NTP_HOST, FALLBACK_IPS, SNTP_PACKET_LEN, SNTP_PORT, SntpSession};
use tcp_http::{
    NET_DL_OFFSET, TCP_ACK, TCP_FIN, TCP_PSH, TCP_RST, TCP_SYN, TCP_WINDOW, TcpState, WgetSession,
};

pub const MAX_TX_FRAME: usize = 500;
const MAX_TX_SLOTS: usize = 4;

const ETH_HDR_LEN: usize = 14;
const ETH_TYPE_IPV4: u16 = 0x0800;
const ETH_TYPE_ARP: u16 = 0x0806;
const MAC_BROADCAST: [u8; 6] = [0xFF; 6];

const IP_PROTO_ICMP: u8 = 1;
const IP_PROTO_TCP: u8 = 6;
const IP_PROTO_UDP: u8 = 17;

const DHCP_CLIENT_PORT: u16 = 68;
const DHCP_SERVER_PORT: u16 = 67;
const DHCP_MAGIC: [u8; 4] = [99, 130, 83, 99];
const DHCP_MIN_PAYLOAD: usize = 300;

const PING_ID: u16 = 0x505A; // "PZ" (pizza-kernel)
const PING_COUNT: u8 = 4;

/// Cola fija sin heap para tramas Ethernet que `NetStack` necesita transmitir.
pub struct TxQueue {
    frames: [[u8; MAX_TX_FRAME]; MAX_TX_SLOTS],
    lens: [usize; MAX_TX_SLOTS],
    count: usize,
}

impl TxQueue {
    pub fn new() -> Self {
        Self {
            frames: [[0; MAX_TX_FRAME]; MAX_TX_SLOTS],
            lens: [0; MAX_TX_SLOTS],
            count: 0,
        }
    }

    fn alloc_slot(&mut self, len: usize) -> Option<&mut [u8]> {
        if self.count >= MAX_TX_SLOTS || len > MAX_TX_FRAME {
            return None;
        }
        let idx = self.count;
        self.lens[idx] = len;
        self.count += 1;
        let slot = &mut self.frames[idx][..len];
        slot.fill(0);
        Some(slot)
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn frame(&self, idx: usize) -> &[u8] {
        &self.frames[idx][..self.lens[idx]]
    }
}

#[derive(Clone, Copy)]
struct ArpEntry {
    ip: [u8; 4],
    mac: [u8; 6],
    ts_ms: u64,
    valid: bool,
}

impl ArpEntry {
    const fn empty() -> Self {
        Self {
            ip: [0; 4],
            mac: [0; 6],
            ts_ms: 0,
            valid: false,
        }
    }
}

#[derive(Clone, Copy)]
pub struct NetConfig {
    pub ip: [u8; 4],
    pub mask: [u8; 4],
    pub gw: [u8; 4],
    pub dns: [u8; 4],
    pub server_ip: [u8; 4],
    pub lease_sec: u32,
}

impl NetConfig {
    const fn empty() -> Self {
        Self {
            ip: [0; 4],
            mask: [0; 4],
            gw: [0; 4],
            dns: [0; 4],
            server_ip: [0; 4],
            lease_sec: 0,
        }
    }
}

#[derive(Clone, Copy)]
enum DhcpState {
    Down,
    Discovering {
        xid: u32,
        retries: u8,
        last_tx_ms: u64,
    },
    Requesting {
        xid: u32,
        offered_ip: [u8; 4],
        server_ip: [u8; 4],
        retries: u8,
        last_tx_ms: u64,
    },
    Bound {
        lease_start_ms: u64,
    },
}

#[derive(Clone, Copy)]
struct PingSession {
    target: [u8; 4],
    seq: u8,
    sent: u8,
    recv: u8,
    last_tx_ms: u64,
    waiting_reply: bool,
    arp_sent: bool,
}

pub struct NetStack {
    mac: [u8; 6],
    has_mac: bool,
    link_up: bool,
    dhcp: DhcpState,
    cfg: NetConfig,
    arp: [ArpEntry; 8],
    ping: Option<PingSession>,
    ip_id: u16,
    rx_frames: u32,
    tx_frames: u32,
    dns: Option<DnsSession>,
    wget: Option<WgetSession>,
    fs_action: Option<WgetFsAction>,
    ephemeral_seq: u16,
    sntp: Option<SntpSession>,
    ntp_server: FsStr<48>,
    ntp_tz_min: i16,
    ntp_auto: bool,
    ntp_synced: bool,
    ntp_last_unix: i64,
    ntp_last_sync_ms: u64,
    ntp_stratum: u8,
    pending_rtc_set: Option<DateTime>,
}

impl NetStack {
    pub const fn new() -> Self {
        Self {
            mac: [0; 6],
            has_mac: false,
            link_up: false,
            dhcp: DhcpState::Down,
            cfg: NetConfig::empty(),
            arp: [ArpEntry::empty(); 8],
            ping: None,
            ip_id: 1,
            rx_frames: 0,
            tx_frames: 0,
            dns: None,
            wget: None,
            fs_action: None,
            ephemeral_seq: 1,
            sntp: None,
            ntp_server: FsStr { buf: [0; 48], len: 0 },
            ntp_tz_min: 0,
            ntp_auto: true,
            ntp_synced: false,
            ntp_last_unix: 0,
            ntp_last_sync_ms: 0,
            ntp_stratum: 0,
            pending_rtc_set: None,
        }
    }

    pub fn set_mac(&mut self, mac: [u8; 6]) {
        self.mac = mac;
        self.has_mac = true;
    }

    pub fn has_mac(&self) -> bool {
        self.has_mac
    }

    pub fn is_bound(&self) -> bool {
        matches!(self.dhcp, DhcpState::Bound { .. })
    }

    pub fn has_active_transfer(&self) -> bool {
        self.wget.is_some() || self.dns.is_some() || self.sntp.is_some() || sockets::has_active()
    }

    pub fn take_wget_fs_action(&mut self) -> Option<WgetFsAction> {
        self.fs_action.take()
    }

    pub fn take_pending_rtc_set(&mut self) -> Option<DateTime> {
        self.pending_rtc_set.take()
    }

    pub fn on_link_up(&mut self, now_ms: u64, tx: &mut TxQueue) {
        self.link_up = true;
        if self.has_mac && matches!(self.dhcp, DhcpState::Down) {
            self.start_dhcp(now_ms, tx);
        }
    }

    pub fn on_link_down(&mut self) {
        self.link_up = false;
        self.dhcp = DhcpState::Down;
        self.cfg = NetConfig::empty();
        self.ping = None;
        self.dns = None;
        self.wget = None;
        self.fs_action = None;
        self.sntp = None;
        self.pending_rtc_set = None;
        sockets::abort_all();
    }

    pub fn start_dhcp(&mut self, now_ms: u64, tx: &mut TxQueue) {
        if !self.has_mac {
            console::warn!("net", "Sin MAC asignada para iniciar DHCP");
            return;
        }
        let xid = ((now_ms as u32) ^ u32::from_be_bytes([self.mac[2], self.mac[3], self.mac[4], self.mac[5]])) | 1;
        self.cfg = NetConfig::empty();
        self.dhcp = DhcpState::Discovering {
            xid,
            retries: 1,
            last_tx_ms: now_ms,
        };
        console::info!("net", "DHCP Discover (xid=0x{:08X})...", xid);
        self.send_dhcp_packet(tx, xid, 1, None, None);
    }

    pub fn start_ping(&mut self, target: [u8; 4], now_ms: u64, tx: &mut TxQueue) {
        if !self.is_bound() {
            console::warn!("net", "Sin IP asignada (espera DHCP o ejecuta 'net dhcp')");
            return;
        }
        console::info!(
            "net",
            "PING {}.{}.{}.{} con 32 bytes de datos:",
            target[0], target[1], target[2], target[3],
        );
        self.ping = Some(PingSession {
            target,
            seq: 0,
            sent: 0,
            recv: 0,
            last_tx_ms: now_ms,
            waiting_reply: false,
            arp_sent: false,
        });
        self.step_ping(now_ms, tx);
    }

    pub fn poll(&mut self, now_ms: u64, tx: &mut TxQueue) {
        if !self.link_up || !self.has_mac {
            return;
        }

        match self.dhcp {
            DhcpState::Down => {}
            DhcpState::Discovering { xid, retries, last_tx_ms } => {
                if now_ms.saturating_sub(last_tx_ms) >= 2000 {
                    if retries >= 6 {
                        console::warn!("net", "DHCP timeout sin oferta (usa 'net dhcp' para reintentar)");
                        self.dhcp = DhcpState::Down;
                    } else {
                        self.dhcp = DhcpState::Discovering {
                            xid,
                            retries: retries + 1,
                            last_tx_ms: now_ms,
                        };
                        console::info!("net", "DHCP Discover reintento #{}/6...", retries + 1);
                        self.send_dhcp_packet(tx, xid, 1, None, None);
                    }
                }
            }
            DhcpState::Requesting {
                xid,
                offered_ip,
                server_ip,
                retries,
                last_tx_ms,
            } => {
                if now_ms.saturating_sub(last_tx_ms) >= 2000 {
                    if retries >= 5 {
                        console::warn!("net", "DHCP Request sin ACK, reiniciando Discover...");
                        self.start_dhcp(now_ms, tx);
                    } else {
                        self.dhcp = DhcpState::Requesting {
                            xid,
                            offered_ip,
                            server_ip,
                            retries: retries + 1,
                            last_tx_ms: now_ms,
                        };
                        self.send_dhcp_packet(tx, xid, 3, Some(offered_ip), Some(server_ip));
                    }
                }
            }
            DhcpState::Bound { lease_start_ms } => {
                let half_ms = u64::from(self.cfg.lease_sec.max(60) / 2) * 1000;
                if now_ms.saturating_sub(lease_start_ms) >= half_ms {
                    console::info!("net", "Renovando lease DHCP...");
                    self.start_dhcp(now_ms, tx);
                    return;
                }
                if self.ping.is_some() {
                    self.step_ping(now_ms, tx);
                }
                if self.dns.is_some() {
                    self.step_dns(now_ms, tx);
                }
                if self.wget.is_some() {
                    self.step_wget(now_ms, tx);
                }
                if self.sntp.is_some() {
                    self.step_sntp(now_ms, tx);
                }
                if sockets::has_active() {
                    self.poll_sockets(now_ms, tx);
                }
            }
        }
    }

    pub fn on_rx_eth(&mut self, frame: &[u8], now_ms: u64, tx: &mut TxQueue) {
        if frame.len() < ETH_HDR_LEN {
            return;
        }
        self.rx_frames = self.rx_frames.wrapping_add(1);

        let dst = &frame[0..6];
        if dst != self.mac && dst != MAC_BROADCAST {
            return;
        }
        let eth_type = u16::from_be_bytes([frame[12], frame[13]]);
        match eth_type {
            ETH_TYPE_ARP => self.handle_arp(frame, now_ms, tx),
            ETH_TYPE_IPV4 => self.handle_ipv4(frame, now_ms, tx),
            _ => {}
        }
    }

    pub fn log_status(&self) {
        let state = match self.dhcp {
            DhcpState::Down => "DOWN",
            DhcpState::Discovering { .. } => "DISCOVERING",
            DhcpState::Requesting { .. } => "REQUESTING",
            DhcpState::Bound { .. } => "BOUND",
        };
        let arp_cnt = self.arp.iter().filter(|e| e.valid).count();
        let (tcp_cnt, udp_cnt) = sockets::active_counts();
        console::info!(
            "net",
            "MAC={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} | link={} | DHCP={} | RX={} TX={} ARP={} SOCK={}/{}",
            self.mac[0], self.mac[1], self.mac[2], self.mac[3], self.mac[4], self.mac[5],
            if self.link_up { "UP" } else { "DOWN" },
            state,
            self.rx_frames,
            self.tx_frames,
            arp_cnt,
            tcp_cnt,
            udp_cnt,
        );
        if self.is_bound() {
            let c = self.cfg;
            console::info!(
                "net",
                "IP={}.{}.{}.{} | MASK={}.{}.{}.{} | GW={}.{}.{}.{} | DNS={}.{}.{}.{} | SRV={}.{}.{}.{} | lease={} s",
                c.ip[0], c.ip[1], c.ip[2], c.ip[3],
                c.mask[0], c.mask[1], c.mask[2], c.mask[3],
                c.gw[0], c.gw[1], c.gw[2], c.gw[3],
                c.dns[0], c.dns[1], c.dns[2], c.dns[3],
                c.server_ip[0], c.server_ip[1], c.server_ip[2], c.server_ip[3],
                c.lease_sec,
            );
        }
    }

    // --- ARP ---

    fn arp_lookup(&self, ip: [u8; 4]) -> Option<[u8; 6]> {
        self.arp
            .iter()
            .find(|e| e.valid && e.ip == ip)
            .map(|e| e.mac)
    }

    fn arp_insert(&mut self, ip: [u8; 4], mac: [u8; 6], now_ms: u64) {
        if ip == [0; 4] || mac == [0; 6] {
            return;
        }
        for e in &mut self.arp {
            if e.valid && e.ip == ip {
                e.mac = mac;
                e.ts_ms = now_ms;
                return;
            }
        }
        let slot = self
            .arp
            .iter()
            .position(|e| !e.valid)
            .unwrap_or_else(|| {
                self.arp
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, e)| e.ts_ms)
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
        self.arp[slot] = ArpEntry {
            ip,
            mac,
            ts_ms: now_ms,
            valid: true,
        };
    }

    fn next_hop(&self, target: [u8; 4]) -> [u8; 4] {
        let same_subnet = (0..4).all(|i| (target[i] & self.cfg.mask[i]) == (self.cfg.ip[i] & self.cfg.mask[i]));
        if same_subnet || self.cfg.gw == [0; 4] {
            target
        } else {
            self.cfg.gw
        }
    }

    fn handle_arp(&mut self, frame: &[u8], now_ms: u64, tx: &mut TxQueue) {
        if frame.len() < 42 {
            return;
        }
        let htype = u16::from_be_bytes([frame[14], frame[15]]);
        let ptype = u16::from_be_bytes([frame[16], frame[17]]);
        if htype != 1 || ptype != ETH_TYPE_IPV4 || frame[18] != 6 || frame[19] != 4 {
            return;
        }
        let oper = u16::from_be_bytes([frame[20], frame[21]]);
        let mut sha = [0u8; 6];
        let mut spa = [0u8; 4];
        let mut tpa = [0u8; 4];
        sha.copy_from_slice(&frame[22..28]);
        spa.copy_from_slice(&frame[28..32]);
        tpa.copy_from_slice(&frame[38..42]);

        self.arp_insert(spa, sha, now_ms);

        // Responder ARP Request dirigido a nuestra IP
        if oper == 1 && self.is_bound() && tpa == self.cfg.ip {
            self.send_arp(tx, 2, sha, sha, spa);
        }

        // Si había un ping esperando resolución ARP, dispararlo ya mismo
        if self.ping.is_some() {
            self.step_ping(now_ms, tx);
        }
        if self.dns.is_some() {
            self.step_dns(now_ms, tx);
        }
        if self.wget.is_some() {
            self.step_wget(now_ms, tx);
        }
    }

    fn send_arp(
        &mut self,
        tx: &mut TxQueue,
        oper: u16,
        dst_eth: [u8; 6],
        tha: [u8; 6],
        tpa: [u8; 4],
    ) {
        let Some(buf) = tx.alloc_slot(42) else {
            return;
        };
        buf[0..6].copy_from_slice(&dst_eth);
        buf[6..12].copy_from_slice(&self.mac);
        buf[12..14].copy_from_slice(&ETH_TYPE_ARP.to_be_bytes());
        buf[14..16].copy_from_slice(&1u16.to_be_bytes());
        buf[16..18].copy_from_slice(&ETH_TYPE_IPV4.to_be_bytes());
        buf[18] = 6;
        buf[19] = 4;
        buf[20..22].copy_from_slice(&oper.to_be_bytes());
        buf[22..28].copy_from_slice(&self.mac);
        buf[28..32].copy_from_slice(&self.cfg.ip);
        buf[32..38].copy_from_slice(&tha);
        buf[38..42].copy_from_slice(&tpa);
        self.tx_frames = self.tx_frames.wrapping_add(1);
    }

    // --- IPv4 ---

    fn handle_ipv4(&mut self, frame: &[u8], now_ms: u64, tx: &mut TxQueue) {
        if frame.len() < ETH_HDR_LEN + 20 {
            return;
        }
        let ver_ihl = frame[14];
        if (ver_ihl >> 4) != 4 {
            return;
        }
        let ihl = usize::from(ver_ihl & 0x0F) * 4;
        let total_len = usize::from(u16::from_be_bytes([frame[16], frame[17]]));
        if ihl < 20 || total_len < ihl || ETH_HDR_LEN + total_len > frame.len() {
            return;
        }

        let ttl = frame[22];
        let proto = frame[23];
        let mut src_mac = [0u8; 6];
        let mut src_ip = [0u8; 4];
        let mut dst_ip = [0u8; 4];
        src_mac.copy_from_slice(&frame[6..12]);
        src_ip.copy_from_slice(&frame[26..30]);
        dst_ip.copy_from_slice(&frame[30..34]);

        let payload = &frame[ETH_HDR_LEN + ihl..ETH_HDR_LEN + total_len];
        match proto {
            IP_PROTO_UDP => self.handle_udp(src_ip, payload, now_ms, tx),
            IP_PROTO_TCP => {
                if self.is_bound() && dst_ip == self.cfg.ip {
                    self.handle_tcp(src_mac, src_ip, payload, now_ms, tx);
                }
            }
            IP_PROTO_ICMP => {
                if self.is_bound() && dst_ip == self.cfg.ip {
                    if self.next_hop(src_ip) == src_ip {
                        self.arp_insert(src_ip, src_mac, now_ms);
                    }
                    self.handle_icmp(src_mac, src_ip, ttl, payload, now_ms, tx);
                }
            }
            _ => {}
        }
    }

    fn write_ipv4_hdr(
        &mut self,
        buf: &mut [u8],
        dst_mac: [u8; 6],
        src_ip: [u8; 4],
        dst_ip: [u8; 4],
        proto: u8,
        payload_len: usize,
    ) {
        buf[0..6].copy_from_slice(&dst_mac);
        buf[6..12].copy_from_slice(&self.mac);
        buf[12..14].copy_from_slice(&ETH_TYPE_IPV4.to_be_bytes());

        let total_len = (20 + payload_len) as u16;
        let id = self.ip_id;
        self.ip_id = self.ip_id.wrapping_add(1);

        buf[14] = 0x45;
        buf[15] = 0;
        buf[16..18].copy_from_slice(&total_len.to_be_bytes());
        buf[18..20].copy_from_slice(&id.to_be_bytes());
        buf[20..22].copy_from_slice(&0u16.to_be_bytes());
        buf[22] = 64;
        buf[23] = proto;
        buf[24..26].copy_from_slice(&0u16.to_be_bytes());
        buf[26..30].copy_from_slice(&src_ip);
        buf[30..34].copy_from_slice(&dst_ip);

        let csum = internet_checksum(&buf[14..34]);
        buf[24..26].copy_from_slice(&csum.to_be_bytes());
    }

    // --- UDP & DHCPv4 ---

    fn handle_udp(&mut self, src_ip: [u8; 4], udp: &[u8], now_ms: u64, tx: &mut TxQueue) {
        if udp.len() < 8 {
            return;
        }
        let src_port = u16::from_be_bytes([udp[0], udp[1]]);
        let dst_port = u16::from_be_bytes([udp[2], udp[3]]);
        let udp_len = usize::from(u16::from_be_bytes([udp[4], udp[5]]));
        if udp_len < 8 || udp_len > udp.len() {
            return;
        }
        if src_port == DHCP_SERVER_PORT && dst_port == DHCP_CLIENT_PORT {
            self.handle_dhcp(src_ip, &udp[8..udp_len], now_ms, tx);
        } else if src_port == DNS_PORT && self.dns.map(|d| d.src_port == dst_port).unwrap_or(false) {
            self.handle_dns(dst_port, &udp[8..udp_len], now_ms, tx);
        } else if src_port == SNTP_PORT && self.sntp.map(|s| s.src_port == dst_port).unwrap_or(false) {
            self.handle_sntp(src_ip, dst_port, &udp[8..udp_len], now_ms);
        } else {
            sockets::on_udp_rx(src_ip, src_port, dst_port, &udp[8..udp_len]);
        }
    }

    fn send_dhcp_packet(
        &mut self,
        tx: &mut TxQueue,
        xid: u32,
        msg_type: u8,
        req_ip: Option<[u8; 4]>,
        server_ip: Option<[u8; 4]>,
    ) {
        let udp_len = 8 + DHCP_MIN_PAYLOAD;
        let total = ETH_HDR_LEN + 20 + udp_len;
        let Some(buf) = tx.alloc_slot(total) else {
            return;
        };

        let src_ip = [0u8; 4];
        let dst_ip = [255u8; 4];
        self.write_ipv4_hdr(buf, MAC_BROADCAST, src_ip, dst_ip, IP_PROTO_UDP, udp_len);

        // Cabecera UDP
        buf[34..36].copy_from_slice(&DHCP_CLIENT_PORT.to_be_bytes());
        buf[36..38].copy_from_slice(&DHCP_SERVER_PORT.to_be_bytes());
        buf[38..40].copy_from_slice(&(udp_len as u16).to_be_bytes());

        // BOOTP + DHCP
        let d = &mut buf[42..42 + DHCP_MIN_PAYLOAD];
        d[0] = 1; // BOOTREQUEST
        d[1] = 1; // Ethernet
        d[2] = 6; // MAC len
        d[4..8].copy_from_slice(&xid.to_be_bytes());
        d[10..12].copy_from_slice(&0x8000u16.to_be_bytes()); // BROADCAST flag
        d[28..34].copy_from_slice(&self.mac);
        d[236..240].copy_from_slice(&DHCP_MAGIC);

        let mut o = 240usize;
        // Opt 53: DHCP Message Type (1=DISCOVER, 3=REQUEST)
        d[o] = 53;
        d[o + 1] = 1;
        d[o + 2] = msg_type;
        o += 3;

        // Opt 61: Client Identifier (0x01 + MAC)
        d[o] = 61;
        d[o + 1] = 7;
        d[o + 2] = 1;
        d[o + 3..o + 9].copy_from_slice(&self.mac);
        o += 9;

        if let Some(ip) = req_ip {
            // Opt 50: Requested IP Address
            d[o] = 50;
            d[o + 1] = 4;
            d[o + 2..o + 6].copy_from_slice(&ip);
            o += 6;
        }
        if let Some(srv) = server_ip {
            // Opt 54: Server Identifier
            d[o] = 54;
            d[o + 1] = 4;
            d[o + 2..o + 6].copy_from_slice(&srv);
            o += 6;
        }

        // Opt 12: Hostname ("pizza-kernel")
        let host = b"pizza-kernel";
        d[o] = 12;
        d[o + 1] = host.len() as u8;
        d[o + 2..o + 2 + host.len()].copy_from_slice(host);
        o += 2 + host.len();

        // Opt 55: Parameter Request List (Subnet, Router, DNS, Lease Time)
        d[o] = 55;
        d[o + 1] = 4;
        d[o + 2] = 1;
        d[o + 3] = 3;
        d[o + 4] = 6;
        d[o + 5] = 51;
        o += 6;

        // Opt 255: End
        d[o] = 255;

        let ucsum = udp_checksum(src_ip, dst_ip, &buf[34..34 + udp_len]);
        buf[40..42].copy_from_slice(&ucsum.to_be_bytes());
        self.tx_frames = self.tx_frames.wrapping_add(1);
    }

    fn handle_dhcp(&mut self, src_ip: [u8; 4], d: &[u8], now_ms: u64, tx: &mut TxQueue) {
        if d.len() < 244 || d[0] != 2 || d[236..240] != DHCP_MAGIC {
            return;
        }
        if d[28..34] != self.mac {
            return;
        }
        let xid = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
        let mut yiaddr = [0u8; 4];
        yiaddr.copy_from_slice(&d[16..20]);

        let mut msg_type = 0u8;
        let mut mask = [255, 255, 255, 0];
        let mut gw = [0u8; 4];
        let mut dns = [0u8; 4];
        let mut srv_ip = src_ip;
        let mut lease_sec = 3600u32;

        let mut pos = 240usize;
        while pos < d.len() {
            let opt = d[pos];
            pos += 1;
            if opt == 0 {
                continue;
            }
            if opt == 255 {
                break;
            }
            if pos >= d.len() {
                break;
            }
            let len = usize::from(d[pos]);
            pos += 1;
            if pos + len > d.len() {
                break;
            }
            let val = &d[pos..pos + len];
            pos += len;

            match opt {
                53 if len >= 1 => msg_type = val[0],
                1 if len >= 4 => mask.copy_from_slice(&val[..4]),
                3 if len >= 4 => gw.copy_from_slice(&val[..4]),
                6 if len >= 4 => dns.copy_from_slice(&val[..4]),
                51 if len >= 4 => lease_sec = u32::from_be_bytes([val[0], val[1], val[2], val[3]]),
                54 if len >= 4 => srv_ip.copy_from_slice(&val[..4]),
                _ => {}
            }
        }

        match self.dhcp {
            DhcpState::Discovering { xid: cur_xid, .. } if xid == cur_xid && msg_type == 2 => {
                console::info!(
                    "net",
                    "DHCP Offer: {}.{}.{}.{} (srv {}.{}.{}.{}) -> enviando Request...",
                    yiaddr[0], yiaddr[1], yiaddr[2], yiaddr[3],
                    srv_ip[0], srv_ip[1], srv_ip[2], srv_ip[3],
                );
                self.dhcp = DhcpState::Requesting {
                    xid,
                    offered_ip: yiaddr,
                    server_ip: srv_ip,
                    retries: 1,
                    last_tx_ms: now_ms,
                };
                self.send_dhcp_packet(tx, xid, 3, Some(yiaddr), Some(srv_ip));
            }
            DhcpState::Requesting { xid: cur_xid, .. } if xid == cur_xid && msg_type == 5 => {
                self.cfg = NetConfig {
                    ip: yiaddr,
                    mask,
                    gw,
                    dns,
                    server_ip: srv_ip,
                    lease_sec,
                };
                self.dhcp = DhcpState::Bound {
                    lease_start_ms: now_ms,
                };
                crate::kernel::runtime::net::publish_info(true, yiaddr, mask, gw, dns);
                console::info!(
                    "net",
                    "DHCP ACK! IP={}.{}.{}.{} | GW={}.{}.{}.{} | DNS={}.{}.{}.{} | lease={} s",
                    yiaddr[0], yiaddr[1], yiaddr[2], yiaddr[3],
                    gw[0], gw[1], gw[2], gw[3],
                    dns[0], dns[1], dns[2], dns[3],
                    lease_sec,
                );
                // Gratuitous ARP para anunciarnos al router/hotspot + ARP al gateway
                self.send_arp(tx, 1, MAC_BROADCAST, [0; 6], yiaddr);
                if gw != [0; 4] {
                    self.send_arp(tx, 1, MAC_BROADCAST, [0; 6], gw);
                }
                if self.ntp_auto && !self.ntp_synced {
                    self.start_sntp(None, true, now_ms, tx);
                }
            }
            DhcpState::Requesting { xid: cur_xid, .. } if xid == cur_xid && msg_type == 6 => {
                console::warn!("net", "DHCP NAK recibido, reiniciando Discover...");
                self.start_dhcp(now_ms, tx);
            }
            _ => {}
        }
    }

    // --- ICMPv4 (Ping bidireccional) ---

    fn handle_icmp(
        &mut self,
        src_mac: [u8; 6],
        src_ip: [u8; 4],
        ttl: u8,
        icmp: &[u8],
        now_ms: u64,
        tx: &mut TxQueue,
    ) {
        if icmp.len() < 8 {
            return;
        }
        let icmp_type = icmp[0];
        let icmp_code = icmp[1];

        // 1) Echo Request entrante -> responder Echo Reply automáticamente!
        if icmp_type == 8 && icmp_code == 0 {
            let max_icmp = MAX_TX_FRAME - ETH_HDR_LEN - 20;
            let len = icmp.len().min(max_icmp);
            let total = ETH_HDR_LEN + 20 + len;
            let Some(buf) = tx.alloc_slot(total) else {
                return;
            };
            self.write_ipv4_hdr(buf, src_mac, self.cfg.ip, src_ip, IP_PROTO_ICMP, len);
            let out = &mut buf[34..34 + len];
            out.copy_from_slice(&icmp[..len]);
            out[0] = 0; // Echo Reply
            out[2] = 0;
            out[3] = 0;
            let csum = internet_checksum(out);
            out[2..4].copy_from_slice(&csum.to_be_bytes());
            self.tx_frames = self.tx_frames.wrapping_add(1);
            return;
        }

        // 2) Echo Reply para nuestra sesión `ping`
        if icmp_type == 0 && icmp_code == 0 {
            let id = u16::from_be_bytes([icmp[4], icmp[5]]);
            let seq = u16::from_be_bytes([icmp[6], icmp[7]]);
            if let Some(mut p) = self.ping {
                if id == PING_ID && src_ip == p.target && seq == u16::from(p.seq) && p.waiting_reply {
                    let rtt = now_ms.saturating_sub(p.last_tx_ms);
                    p.recv += 1;
                    p.waiting_reply = false;
                    crate::kernel::runtime::net::finish_ping(rtt as u32);
                    console::info!(
                        "net",
                        "  Reply de {}.{}.{}.{}: bytes={} seq={} ttl={} time={} ms",
                        src_ip[0], src_ip[1], src_ip[2], src_ip[3],
                        icmp.len().saturating_sub(8),
                        seq,
                        ttl,
                        rtt,
                    );
                    if p.sent >= PING_COUNT {
                        console::info!(
                            "net",
                            "Ping terminado: {} enviados, {} recibidos",
                            p.sent, p.recv,
                        );
                        self.ping = None;
                    } else {
                        self.ping = Some(p);
                    }
                }
            }
        }
    }

    fn step_ping(&mut self, now_ms: u64, tx: &mut TxQueue) {
        let Some(mut p) = self.ping else {
            return;
        };

        if p.waiting_reply {
            if now_ms.saturating_sub(p.last_tx_ms) < 2500 {
                return;
            }
            console::warn!("net", "  Timeout seq={}", p.seq);
            p.waiting_reply = false;
            if p.sent >= PING_COUNT {
                console::info!("net", "Ping terminado: {} enviados, {} recibidos", p.sent, p.recv);
                self.ping = None;
                return;
            }
            self.ping = Some(p);
            return;
        }

        // Espaciar ~1 s entre pings (el #1 sale inmediato apenas haya MAC)
        if p.sent > 0 && now_ms.saturating_sub(p.last_tx_ms) < 1000 {
            return;
        }

        let hop = self.next_hop(p.target);
        let Some(dst_mac) = self.arp_lookup(hop) else {
            if !p.arp_sent || now_ms.saturating_sub(p.last_tx_ms) >= 1000 {
                if p.arp_sent && p.sent == 0 && now_ms.saturating_sub(p.last_tx_ms) >= 3000 {
                    console::warn!(
                        "net",
                        "Sin respuesta ARP de {}.{}.{}.{}",
                        hop[0], hop[1], hop[2], hop[3],
                    );
                    self.ping = None;
                    return;
                }
                self.send_arp(tx, 1, MAC_BROADCAST, [0; 6], hop);
                p.arp_sent = true;
                p.last_tx_ms = now_ms;
                self.ping = Some(p);
            }
            return;
        };

        p.seq += 1;
        p.sent += 1;
        p.waiting_reply = true;
        p.last_tx_ms = now_ms;
        self.ping = Some(p);
        self.send_icmp_echo(tx, dst_mac, p.target, p.seq);
    }

    fn send_icmp_echo(&mut self, tx: &mut TxQueue, dst_mac: [u8; 6], dst_ip: [u8; 4], seq: u8) {
        let data = b"pizza-kernel-esp32p4-icmp-ping!!"; // 32 bytes
        let icmp_len = 8 + data.len();
        let total = ETH_HDR_LEN + 20 + icmp_len;
        let Some(buf) = tx.alloc_slot(total) else {
            return;
        };
        self.write_ipv4_hdr(buf, dst_mac, self.cfg.ip, dst_ip, IP_PROTO_ICMP, icmp_len);

        let out = &mut buf[34..34 + icmp_len];
        out[0] = 8; // Echo Request
        out[1] = 0;
        out[4..6].copy_from_slice(&PING_ID.to_be_bytes());
        out[6..8].copy_from_slice(&u16::from(seq).to_be_bytes());
        out[8..].copy_from_slice(data);
        let csum = internet_checksum(out);
        out[2..4].copy_from_slice(&csum.to_be_bytes());
        self.tx_frames = self.tx_frames.wrapping_add(1);
    }

        // --- DNS (UDP 53) ---

    fn dns_server_ip(&self) -> [u8; 4] {
        if self.cfg.dns != [0; 4] {
            self.cfg.dns
        } else {
            [8, 8, 8, 8]
        }
    }

    pub fn start_dns(&mut self, host: FsStr<48>, now_ms: u64, tx: &mut TxQueue) {
        if !self.is_bound() {
            console::warn!("net", "Sin IP asignada (espera DHCP o ejecuta 'net dhcp')");
            return;
        }
        if let Some(ip) = parse_ipv4(host.as_str()) {
            crate::kernel::runtime::net::finish_dns(Some(ip));
            console::info!(
                "net",
                "DNS '{}' -> {}.{}.{}.{} (IP literal)",
                host.as_str(), ip[0], ip[1], ip[2], ip[3],
            );
            return;
        }
        self.start_dns_internal(host, None, false, now_ms, tx);
    }

    fn start_dns_internal(
        &mut self,
        host: FsStr<48>,
        then_wget: Option<DnsPendingWget>,
        then_sntp: bool,
        now_ms: u64,
        tx: &mut TxQueue,
    ) {
        self.ephemeral_seq = self.ephemeral_seq.wrapping_add(1).max(1);
        let id = ((now_ms as u16) ^ self.ephemeral_seq.wrapping_mul(31)) | 1;
        let src_port = 53000 + (self.ephemeral_seq & 0x0FFF);
        self.dns = Some(DnsSession {
            host,
            id,
            src_port,
            retries: 0,
            last_tx_ms: now_ms,
            start_ms: now_ms,
            sent: false,
            arp_sent: false,
            then_wget,
            then_sntp,
        });
        self.step_dns(now_ms, tx);
    }

    fn step_dns(&mut self, now_ms: u64, tx: &mut TxQueue) {
        let Some(mut d) = self.dns.take() else {
            return;
        };
        let dns_ip = self.dns_server_ip();
        let hop = self.next_hop(dns_ip);

        let Some(dst_mac) = self.arp_lookup(hop) else {
            if !d.arp_sent || now_ms.saturating_sub(d.last_tx_ms) >= 1000 {
                if d.arp_sent && now_ms.saturating_sub(d.start_ms) >= 3000 {
                    console::warn!("net", "DNS: sin respuesta ARP del gateway");
                    crate::kernel::runtime::net::finish_dns(None);
                    if d.then_sntp {
                        self.fallback_sntp_after_dns(now_ms, tx);
                    }
                    return;
                }
                self.send_arp(tx, 1, MAC_BROADCAST, [0; 6], hop);
                d.arp_sent = true;
                d.last_tx_ms = now_ms;
            }
            self.dns = Some(d);
            return;
        };

        if !d.sent || now_ms.saturating_sub(d.last_tx_ms) >= 1500 {
            if d.retries >= 4 {
                console::warn!("net", "DNS timeout resolviendo '{}'", d.host.as_str());
                crate::kernel::runtime::net::finish_dns(None);
                if d.then_sntp {
                    self.fallback_sntp_after_dns(now_ms, tx);
                }
                return;
            }
            let mut qbuf = [0u8; 128];
            let Some(qlen) = dns::encode_query(d.host.as_str(), d.id, &mut qbuf) else {
                console::warn!("net", "DNS: nombre de host invalido '{}'", d.host.as_str());
                crate::kernel::runtime::net::finish_dns(None);
                return;
            };
            self.send_udp_packet(tx, dst_mac, dns_ip, d.src_port, DNS_PORT, &qbuf[..qlen]);
            d.sent = true;
            d.retries += 1;
            d.last_tx_ms = now_ms;
        }
        self.dns = Some(d);
    }

    fn send_udp_packet(
        &mut self,
        tx: &mut TxQueue,
        dst_mac: [u8; 6],
        dst_ip: [u8; 4],
        src_port: u16,
        dst_port: u16,
        payload: &[u8],
    ) {
        let udp_len = 8 + payload.len();
        let total = ETH_HDR_LEN + 20 + udp_len;
        let Some(buf) = tx.alloc_slot(total) else {
            return;
        };
        let src_ip = self.cfg.ip;
        self.write_ipv4_hdr(buf, dst_mac, src_ip, dst_ip, IP_PROTO_UDP, udp_len);
        buf[34..36].copy_from_slice(&src_port.to_be_bytes());
        buf[36..38].copy_from_slice(&dst_port.to_be_bytes());
        buf[38..40].copy_from_slice(&(udp_len as u16).to_be_bytes());
        buf[42..42 + payload.len()].copy_from_slice(payload);
        let csum = udp_checksum(src_ip, dst_ip, &buf[34..34 + udp_len]);
        buf[40..42].copy_from_slice(&csum.to_be_bytes());
        self.tx_frames = self.tx_frames.wrapping_add(1);
    }

    fn handle_dns(&mut self, dst_port: u16, pkt: &[u8], now_ms: u64, tx: &mut TxQueue) {
        let Some(d) = self.dns else {
            return;
        };
        if dst_port != d.src_port {
            return;
        }
        match dns::decode_response(pkt, d.id) {
            Ok((ip, ttl)) => {
                self.dns = None;
                crate::kernel::runtime::net::finish_dns(Some(ip));
                let dt = now_ms.saturating_sub(d.start_ms);
                console::info!(
                    "net",
                    "DNS '{}' -> {}.{}.{}.{} (ttl={} s, {} ms)",
                    d.host.as_str(), ip[0], ip[1], ip[2], ip[3], ttl, dt,
                );
                if let Some(pw) = d.then_wget {
                    self.begin_wget_tcp(d.host, pw.port, pw.url_path, pw.dst_path, ip, now_ms, tx);
                }
                if d.then_sntp {
                    self.begin_sntp_udp(ip, now_ms, tx);
                }
            }
            Err(0xFF) => {} // Ignorar paquete ajeno/malformado
            Err(rcode) => {
                self.dns = None;
                crate::kernel::runtime::net::finish_dns(None);
                console::warn!("net", "DNS fallo para '{}' (rcode={})", d.host.as_str(), rcode);
                if d.then_sntp {
                    self.fallback_sntp_after_dns(now_ms, tx);
                }
            }
        }
    }

    // --- SNTPv4 (RFC 4330, UDP:123 -> RTC PCF8563, Fase 31) ---

    fn configured_ntp_host(&self) -> FsStr<48> {
        if self.ntp_server.is_empty() {
            FsStr::from_str(DEFAULT_NTP_HOST)
        } else {
            self.ntp_server
        }
    }

    pub fn set_ntp_tz(&mut self, tz_min: i16, now_ms: u64) {
        self.ntp_tz_min = tz_min;
        let mut tz_buf = [0u8; 12];
        let tz_str = sntp::format_tz(self.ntp_tz_min, &mut tz_buf);
        console::info!("ntp", "Zona horaria configurada: {}", tz_str);
        if self.ntp_synced {
            let elapsed_sec = (now_ms.saturating_sub(self.ntp_last_sync_ms) / 1000) as i64;
            if let Some(dt) = sntp::unix_to_datetime(self.ntp_last_unix + elapsed_sec, self.ntp_tz_min) {
                self.pending_rtc_set = Some(dt);
            }
        }
    }

    pub fn set_ntp_server(&mut self, host: FsStr<48>) {
        self.ntp_server = host;
        console::info!("ntp", "Servidor NTP configurado: {}", self.configured_ntp_host().as_str());
    }

    pub fn set_ntp_auto(&mut self, enabled: bool) {
        self.ntp_auto = enabled;
        console::info!(
            "ntp",
            "Sincronizacion automatica al conectar Wi-Fi: {}",
            if enabled { "ON" } else { "OFF" }
        );
    }

    pub fn log_ntp_status(&self) {
        let host = self.configured_ntp_host();
        let mut tz_buf = [0u8; 12];
        let tz_str = sntp::format_tz(self.ntp_tz_min, &mut tz_buf);
        let state = if self.sntp.is_some() {
            "SINCRONIZANDO"
        } else if self.ntp_synced {
            "OK"
        } else {
            "PENDIENTE"
        };
        console::info!(
            "ntp",
            "Estado={} | server={} | tz={} | auto={} | stratum={}",
            state,
            host.as_str(),
            tz_str,
            if self.ntp_auto { "ON" } else { "OFF" },
            self.ntp_stratum,
        );
    }

    pub fn start_sntp(
        &mut self,
        host_override: Option<FsStr<48>>,
        auto: bool,
        now_ms: u64,
        tx: &mut TxQueue,
    ) {
        if !self.is_bound() {
            if !auto {
                console::warn!("ntp", "Sin IP asignada (espera DHCP o ejecuta 'net dhcp')");
            }
            return;
        }
        let host = match host_override {
            Some(h) if !h.is_empty() => h,
            _ => self.configured_ntp_host(),
        };
        self.ephemeral_seq = self.ephemeral_seq.wrapping_add(1).max(1);
        let src_port = 54000 + (self.ephemeral_seq & 0x0FFF);

        if let Some(ip) = parse_ipv4(host.as_str()) {
            self.sntp = Some(SntpSession {
                target_ip: Some(ip),
                src_port,
                tx_ts: [0; 8],
                retries: 0,
                last_tx_ms: now_ms,
                start_ms: now_ms,
                sent: false,
                arp_sent: false,
                fallback_idx: 0,
            });
            console::info!(
                "ntp",
                "Sincronizando hora con {}.{}.{}.{}:123...",
                ip[0], ip[1], ip[2], ip[3]
            );
            self.step_sntp(now_ms, tx);
        } else if self.dns.is_none() {
            self.sntp = Some(SntpSession {
                target_ip: None,
                src_port,
                tx_ts: [0; 8],
                retries: 0,
                last_tx_ms: now_ms,
                start_ms: now_ms,
                sent: false,
                arp_sent: false,
                fallback_idx: 0,
            });
            console::info!("ntp", "Resolviendo '{}' para SNTP...", host.as_str());
            self.start_dns_internal(host, None, true, now_ms, tx);
        } else {
            // DNS ocupado: usar servidor de respaldo directo
            let ip = FALLBACK_IPS[0];
            self.sntp = Some(SntpSession {
                target_ip: Some(ip),
                src_port,
                tx_ts: [0; 8],
                retries: 0,
                last_tx_ms: now_ms,
                start_ms: now_ms,
                sent: false,
                arp_sent: false,
                fallback_idx: 1,
            });
            self.step_sntp(now_ms, tx);
        }
    }

    fn begin_sntp_udp(&mut self, ip: [u8; 4], now_ms: u64, tx: &mut TxQueue) {
        if let Some(mut s) = self.sntp.take() {
            s.target_ip = Some(ip);
            s.retries = 0;
            s.sent = false;
            s.arp_sent = false;
            s.last_tx_ms = now_ms;
            s.start_ms = now_ms;
            self.sntp = Some(s);
            self.step_sntp(now_ms, tx);
        }
    }

    fn fallback_sntp_after_dns(&mut self, now_ms: u64, tx: &mut TxQueue) {
        if let Some(mut s) = self.sntp.take() {
            let ip = FALLBACK_IPS[0];
            s.target_ip = Some(ip);
            s.fallback_idx = 1;
            s.retries = 0;
            s.sent = false;
            s.arp_sent = false;
            s.last_tx_ms = now_ms;
            s.start_ms = now_ms;
            console::info!(
                "ntp",
                "DNS no disponible; probando NTP respaldo {}.{}.{}.{}...",
                ip[0], ip[1], ip[2], ip[3]
            );
            self.sntp = Some(s);
            self.step_sntp(now_ms, tx);
        }
    }

    fn step_sntp(&mut self, now_ms: u64, tx: &mut TxQueue) {
        let Some(mut s) = self.sntp.take() else {
            return;
        };
        let Some(dst_ip) = s.target_ip else {
            // Esperando resolución DNS
            if now_ms.saturating_sub(s.start_ms) >= 8000 {
                self.sntp = Some(s);
                self.fallback_sntp_after_dns(now_ms, tx);
            } else {
                self.sntp = Some(s);
            }
            return;
        };

        let hop = self.next_hop(dst_ip);
        let Some(dst_mac) = self.arp_lookup(hop) else {
            if !s.arp_sent || now_ms.saturating_sub(s.last_tx_ms) >= 1000 {
                if s.arp_sent && now_ms.saturating_sub(s.start_ms) >= 3500 {
                    console::warn!("ntp", "SNTP: sin respuesta ARP del gateway");
                    return;
                }
                self.send_arp(tx, 1, MAC_BROADCAST, [0; 6], hop);
                s.arp_sent = true;
                s.last_tx_ms = now_ms;
            }
            self.sntp = Some(s);
            return;
        };

        if !s.sent || now_ms.saturating_sub(s.last_tx_ms) >= 1500 {
            if s.retries >= 3 {
                let fb_idx = usize::from(s.fallback_idx);
                if fb_idx < FALLBACK_IPS.len() {
                    let next_ip = FALLBACK_IPS[fb_idx];
                    s.target_ip = Some(next_ip);
                    s.fallback_idx += 1;
                    s.retries = 0;
                    s.sent = false;
                    s.last_tx_ms = now_ms;
                    console::info!(
                        "ntp",
                        "Reintentando con servidor NTP respaldo {}.{}.{}.{}...",
                        next_ip[0], next_ip[1], next_ip[2], next_ip[3]
                    );
                    self.sntp = Some(s);
                    self.step_sntp(now_ms, tx);
                    return;
                }
                console::warn!("ntp", "SNTP timeout sin respuesta (usa 'ntp sync' para reintentar)");
                return;
            }

            let mut pkt = [0u8; SNTP_PACKET_LEN];
            self.ephemeral_seq = self.ephemeral_seq.wrapping_add(1).max(1);
            s.tx_ts = sntp::encode_request(now_ms, self.ephemeral_seq, &mut pkt);
            self.send_udp_packet(tx, dst_mac, dst_ip, s.src_port, SNTP_PORT, &pkt);
            s.sent = true;
            s.retries += 1;
            s.last_tx_ms = now_ms;
        }
        self.sntp = Some(s);
    }

    fn handle_sntp(&mut self, src_ip: [u8; 4], dst_port: u16, pkt: &[u8], now_ms: u64) {
        let Some(s) = self.sntp else {
            return;
        };
        if dst_port != s.src_port {
            return;
        }
        match sntp::decode_response(pkt, s.tx_ts) {
            Ok((unix_sec, stratum)) => {
                self.sntp = None;
                self.ntp_synced = true;
                self.ntp_last_unix = unix_sec;
                self.ntp_last_sync_ms = now_ms;
                self.ntp_stratum = stratum;
                if let Some(dt) = sntp::unix_to_datetime(unix_sec, self.ntp_tz_min) {
                    let mut tz_buf = [0u8; 12];
                    let tz_str = sntp::format_tz(self.ntp_tz_min, &mut tz_buf);
                    let rtt = now_ms.saturating_sub(s.last_tx_ms);
                    console::info!(
                        "ntp",
                        "SNTP OK ({}.{}.{}.{}, stratum={}, {} ms): {:04}-{:02}-{:02} {:02}:{:02}:{:02} {}",
                        src_ip[0], src_ip[1], src_ip[2], src_ip[3],
                        stratum, rtt,
                        dt.year, dt.month, dt.day, dt.hour, dt.min, dt.sec,
                        tz_str,
                    );
                    self.pending_rtc_set = Some(dt);
                } else {
                    console::warn!("ntp", "SNTP: fecha fuera de rango PCF8563 (2000..=2099)");
                }
            }
            Err(_) => {} // Ignorar paquete ajeno/malformado
        }
    }

    // --- TCPv4 + HTTP (`wget`) ---

    pub fn abort_wget(&mut self, tx: &mut TxQueue) {
        if let Some(d) = self.dns.as_mut() {
            if d.then_wget.take().is_some() {
                crate::kernel::runtime::net::finish_http(false, 0);
            }
        }
        if let Some(w) = self.wget.take() {
            let hop = self.next_hop(w.remote_ip);
            if let Some(dst_mac) = self.arp_lookup(hop) {
                self.send_tcp(
                    tx,
                    dst_mac,
                    w.remote_ip,
                    w.local_port,
                    w.port,
                    w.snd_nxt,
                    w.rcv_nxt,
                    TCP_RST | TCP_ACK,
                    0,
                    &[],
                );
            }
            crate::kernel::runtime::net::finish_http(false, 0);
        }
    }

    pub fn start_wget(
        &mut self,
        host: FsStr<48>,
        port: u16,
        url_path: FsStr<128>,
        dst_path: FsStr<96>,
        now_ms: u64,
        tx: &mut TxQueue,
    ) {
        if !self.is_bound() {
            console::warn!("http", "Sin IP asignada (espera DHCP o ejecuta 'net dhcp')");
            return;
        }
        if self.wget.is_some() {
            console::warn!("http", "Ya hay una descarga HTTP en curso");
            return;
        }
        if let Some(ip) = parse_ipv4(host.as_str()) {
            self.begin_wget_tcp(host, port, url_path, dst_path, ip, now_ms, tx);
        } else {
            console::info!("http", "Resolviendo DNS para '{}'...", host.as_str());
            self.start_dns_internal(
                host,
                Some(DnsPendingWget {
                    port,
                    url_path,
                    dst_path,
                }),
                false,
                now_ms,
                tx,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_wget_tcp(
        &mut self,
        host: FsStr<48>,
        port: u16,
        url_path: FsStr<128>,
        dst_path: FsStr<96>,
        remote_ip: [u8; 4],
        now_ms: u64,
        tx: &mut TxQueue,
    ) {
        self.ephemeral_seq = self.ephemeral_seq.wrapping_add(1).max(1);
        let local_port = 49152 + (self.ephemeral_seq & 0x3FFF);
        let isn = (now_ms as u32).wrapping_mul(2_654_435_761) ^ (u32::from(local_port) << 16);
        console::info!(
            "http",
            "Conectando a http://{}:{}{} ({}.{}.{}.{}) -> {}",
            host.as_str(),
            port,
            url_path.as_str(),
            remote_ip[0], remote_ip[1], remote_ip[2], remote_ip[3],
            dst_path.as_str(),
        );
        self.wget = Some(WgetSession::new(
            host,
            port,
            url_path,
            dst_path,
            remote_ip,
            local_port,
            isn,
            now_ms,
        ));
        self.step_wget(now_ms, tx);
    }

    #[allow(clippy::too_many_arguments)]
    fn send_tcp(
        &mut self,
        tx: &mut TxQueue,
        dst_mac: [u8; 6],
        dst_ip: [u8; 4],
        src_port: u16,
        dst_port: u16,
        seq: u32,
        ack: u32,
        flags: u8,
        window: u16,
        payload: &[u8],
    ) {
        let id = self.ip_id;
        self.ip_id = self.ip_id.wrapping_add(1);
        if tcp_http::write_tcp_segment(
            tx, self.mac, dst_mac, self.cfg.ip, dst_ip, id, src_port, dst_port, seq, ack, flags,
            window, payload,
        ) {
            self.tx_frames = self.tx_frames.wrapping_add(1);
        }
    }

    fn step_wget(&mut self, now_ms: u64, tx: &mut TxQueue) {
        let Some(mut w) = self.wget.take() else {
            return;
        };
        let hop = self.next_hop(w.remote_ip);

        match w.state {
            TcpState::WaitArp => {
                if let Some(dst_mac) = self.arp_lookup(hop) {
                    w.state = TcpState::SynSent;
                    w.retries = 1;
                    w.last_tx_ms = now_ms;
                    w.last_rx_ms = now_ms;
                    self.send_tcp(
                        tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_una, 0, TCP_SYN,
                        TCP_WINDOW, &[],
                    );
                    w.snd_nxt = w.snd_una.wrapping_add(1);
                } else if !w.arp_sent || now_ms.saturating_sub(w.last_tx_ms) >= 1000 {
                    if w.arp_sent && now_ms.saturating_sub(w.start_ms) >= 3000 {
                        console::warn!("http", "Sin respuesta ARP de {}.{}.{}.{}", hop[0], hop[1], hop[2], hop[3]);
                        self.fs_action = Some(WgetFsAction::Abort);
                        return;
                    }
                    self.send_arp(tx, 1, MAC_BROADCAST, [0; 6], hop);
                    w.arp_sent = true;
                    w.last_tx_ms = now_ms;
                }
            }
            TcpState::SynSent => {
                if now_ms.saturating_sub(w.last_tx_ms) >= 1500 {
                    if w.retries >= 4 {
                        console::warn!("http", "TCP SYN timeout (servidor inalcanzable o puerto cerrado)");
                        self.fs_action = Some(WgetFsAction::Abort);
                        return;
                    }
                    if let Some(dst_mac) = self.arp_lookup(hop) {
                        w.retries += 1;
                        w.last_tx_ms = now_ms;
                        self.send_tcp(
                            tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_una, 0, TCP_SYN,
                            TCP_WINDOW, &[],
                        );
                    }
                }
            }
            TcpState::HttpWait => {
                if w.snd_una != w.snd_nxt && now_ms.saturating_sub(w.last_tx_ms) >= 1500 {
                    if w.retries >= 3 {
                        console::warn!("http", "Timeout enviando peticion HTTP GET");
                        self.fs_action = Some(WgetFsAction::Abort);
                        return;
                    }
                    if let Some(dst_mac) = self.arp_lookup(hop) {
                        let mut req_buf = [0u8; 320];
                        let rlen = w.build_http_request(&mut req_buf);
                        w.retries += 1;
                        w.last_tx_ms = now_ms;
                        self.send_tcp(
                            tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_una, w.rcv_nxt,
                            TCP_PSH | TCP_ACK, TCP_WINDOW, &req_buf[..rlen],
                        );
                    }
                } else if now_ms.saturating_sub(w.last_rx_ms) >= 8000 {
                    console::warn!("http", "Timeout esperando respuesta HTTP");
                    self.fs_action = Some(WgetFsAction::Abort);
                    return;
                }
            }
            TcpState::Body => {
                if w.waiting_fs {
                    // Pausado esperando que la microSD termine el flush: no expirar timeout
                    w.last_rx_ms = now_ms;
                } else if now_ms.saturating_sub(w.last_rx_ms) >= 8000 {
                    if w.expected_len.is_none() && w.total_len > 0 {
                        console::info!(
                            "http",
                            "Fin por inactividad ({} B) -> cerrando archivo...",
                            w.total_len
                        );
                        w.waiting_fs = true;
                        w.waiting_final = true;
                        self.fs_action = Some(WgetFsAction::Chunk {
                            offset: NET_DL_OFFSET as u32,
                            len: w.buf_len as u32,
                            is_final: true,
                        });
                    } else {
                        console::warn!(
                            "http",
                            "Timeout recibiendo cuerpo HTTP ({} B recibidos)",
                            w.total_len
                        );
                        self.fs_action = Some(WgetFsAction::Abort);
                        return;
                    }
                }
            }
        }
        self.wget = Some(w);
    }

    fn handle_tcp(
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
        let Some(mut w) = self.wget.take() else {
            self.handle_tcp_socket(src_mac, src_ip, tcp, now_ms, tx);
            return;
        };

        let src_port = u16::from_be_bytes([tcp[0], tcp[1]]);
        let dst_port = u16::from_be_bytes([tcp[2], tcp[3]]);
        if src_ip != w.remote_ip || src_port != w.port || dst_port != w.local_port {
            self.wget = Some(w);
            self.handle_tcp_socket(src_mac, src_ip, tcp, now_ms, tx);
            return;
        }

        let seg_seq = u32::from_be_bytes([tcp[4], tcp[5], tcp[6], tcp[7]]);
        let seg_ack = u32::from_be_bytes([tcp[8], tcp[9], tcp[10], tcp[11]]);
        let data_off = usize::from(tcp[12] >> 4) * 4;
        let flags = tcp[13];
        if data_off < 20 || data_off > tcp.len() {
            self.wget = Some(w);
            return;
        }
        let payload = &tcp[data_off..];
        let hop = self.next_hop(src_ip);
        let dst_mac = self.arp_lookup(hop).unwrap_or(src_mac);

        if (flags & TCP_RST) != 0 {
            if w.state == TcpState::Body
                && w.expected_len.map(|e| w.total_len >= e).unwrap_or(false)
            {
                w.waiting_fs = true;
                w.waiting_final = true;
                self.fs_action = Some(WgetFsAction::Chunk {
                    offset: NET_DL_OFFSET as u32,
                    len: w.buf_len as u32,
                    is_final: true,
                });
                self.wget = Some(w);
            } else {
                console::warn!("http", "Conexion reiniciada por el servidor (TCP RST)");
                self.fs_action = Some(WgetFsAction::Abort);
            }
            return;
        }

        if w.state == TcpState::SynSent {
            if (flags & (TCP_SYN | TCP_ACK)) == (TCP_SYN | TCP_ACK) && seg_ack == w.snd_nxt {
                w.snd_una = seg_ack;
                w.rcv_nxt = seg_seq.wrapping_add(1);
                w.last_rx_ms = now_ms;
                w.last_tx_ms = now_ms;
                w.retries = 0;
                w.state = TcpState::HttpWait;

                let mut req_buf = [0u8; 320];
                let rlen = w.build_http_request(&mut req_buf);
                self.send_tcp(
                    tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_nxt, w.rcv_nxt,
                    TCP_PSH | TCP_ACK, TCP_WINDOW, &req_buf[..rlen],
                );
                w.snd_nxt = w.snd_nxt.wrapping_add(rlen as u32);
            }
            self.wget = Some(w);
            return;
        }

        w.last_rx_ms = now_ms;
        if (flags & TCP_ACK) != 0 {
            let in_flight = w.snd_nxt.wrapping_sub(w.snd_una);
            let acked = seg_ack.wrapping_sub(w.snd_una);
            if acked <= in_flight {
                w.snd_una = seg_ack;
            }
        }

        let mut finished = false;
        let mut need_ack = false;

        if !payload.is_empty() {
            if w.waiting_fs {
                // Staging PSRAM en curso hacia microSD: mantener Window=0 sin avanzar rcv_nxt
                self.send_tcp(
                    tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_nxt, w.rcv_nxt,
                    TCP_ACK, 0, &[],
                );
                self.wget = Some(w);
                return;
            }
            need_ack = true;
            let rel = seg_seq.wrapping_sub(w.rcv_nxt) as i32;
            let feed_res = if rel == 0 {
                w.rcv_nxt = w.rcv_nxt.wrapping_add(payload.len() as u32);
                w.feed_http(payload)
            } else if rel < 0 {
                let skip = (-rel) as usize;
                if skip < payload.len() {
                    let fresh = &payload[skip..];
                    w.rcv_nxt = w.rcv_nxt.wrapping_add(fresh.len() as u32);
                    w.feed_http(fresh)
                } else {
                    Ok(false) // Segmento duplicado: solo reenviar ACK
                }
            } else {
                Ok(false) // Fuera de orden: reenviar ACK de rcv_nxt
            };

            match feed_res {
                Ok(true) => finished = true,
                Ok(false) => {}
                Err(()) => {
                    self.send_tcp(
                        tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_nxt, w.rcv_nxt,
                        TCP_RST | TCP_ACK, 0, &[],
                    );
                    self.fs_action = Some(WgetFsAction::Abort);
                    return;
                }
            }
        }

        if (flags & TCP_FIN) != 0 && seg_seq.wrapping_add(payload.len() as u32) == w.rcv_nxt {
            w.rcv_nxt = w.rcv_nxt.wrapping_add(1);
            finished = true;
        }

        if finished {
            self.send_tcp(
                tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_nxt, w.rcv_nxt,
                TCP_FIN | TCP_ACK, 0, &[],
            );
            let dt = now_ms.saturating_sub(w.start_ms).max(1);
            let kbps = w.total_len / dt;
            console::info!(
                "http",
                "Descarga lista: {} B en {} ms (~{} KB/s) -> commit en {}",
                w.total_len, dt, kbps, w.dst_path.as_str(),
            );
            w.waiting_fs = true;
            w.waiting_final = true;
            self.fs_action = Some(WgetFsAction::Chunk {
                offset: NET_DL_OFFSET as u32,
                len: w.buf_len as u32,
                is_final: true,
            });
            self.wget = Some(w);
            return;
        }

        if w.needs_flush() {
            // Pausar al servidor con TCP Window = 0 mientras la microSD escribe el bloque
            w.waiting_fs = true;
            self.fs_action = Some(WgetFsAction::Chunk {
                offset: NET_DL_OFFSET as u32,
                len: w.buf_len as u32,
                is_final: false,
            });
            self.send_tcp(
                tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_nxt, w.rcv_nxt,
                TCP_ACK, 0, &[],
            );
            self.wget = Some(w);
            return;
        }

        if need_ack {
            let win = if w.waiting_fs { 0 } else { TCP_WINDOW };
            self.send_tcp(
                tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_nxt, w.rcv_nxt,
                TCP_ACK, win, &[],
            );
        }
        self.wget = Some(w);
    }

    /// Procesa la confirmación del VFS tras escribir un bloque en microSD.
    pub fn on_stream_ack(&mut self, ok: bool, now_ms: u64, tx: &mut TxQueue) {
        let Some(mut w) = self.wget.take() else {
            return;
        };
        let hop = self.next_hop(w.remote_ip);
        let dst_mac = self.arp_lookup(hop).unwrap_or(MAC_BROADCAST);

        if !ok {
            crate::kernel::runtime::net::finish_http(false, 0);
            // Falló Pre-flight 2 (magic bytes) o escritura SD: cortar TCP con RST
            if !w.waiting_final {
                self.send_tcp(
                    tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_nxt, w.rcv_nxt,
                    TCP_RST | TCP_ACK, 0, &[],
                );
            }
            return;
        }

        if w.waiting_final {
            crate::kernel::runtime::net::finish_http(true, w.total_len as u32);
            // Commit final completado: cerrar sesión wget
            return;
        }

        // Bloque intermedio guardado: vaciar staging y reabrir ventana TCP
        w.buf_len = 0;
        w.first_flushed = true;
        w.waiting_fs = false;
        w.last_rx_ms = now_ms;
        self.send_tcp(
            tx, dst_mac, w.remote_ip, w.local_port, w.port, w.snd_nxt, w.rcv_nxt,
            TCP_ACK, TCP_WINDOW, &[],
        );
        self.wget = Some(w);
    }
}

/// Parsea una dirección IPv4 `a.b.c.d` sin allocar.
pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut parts = s.split('.');
    let a: u8 = parts.next()?.parse().ok()?;
    let b: u8 = parts.next()?.parse().ok()?;
    let c: u8 = parts.next()?.parse().ok()?;
    let d: u8 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([a, b, c, d])
}

fn checksum_acc(mut sum: u32, data: &[u8]) -> u32 {
    let mut i = 0;
    while i + 1 < data.len() {
        sum += u32::from(u16::from_be_bytes([data[i], data[i + 1]]));
        i += 2;
    }
    if i < data.len() {
        sum += u32::from(data[i]) << 8;
    }
    sum
}

fn checksum_finish(mut sum: u32) -> u16 {
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn internet_checksum(data: &[u8]) -> u16 {
    checksum_finish(checksum_acc(0, data))
}

fn udp_checksum(src_ip: [u8; 4], dst_ip: [u8; 4], udp: &[u8]) -> u16 {
    let mut sum = 0u32;
    sum = checksum_acc(sum, &src_ip);
    sum = checksum_acc(sum, &dst_ip);
    sum += u32::from(IP_PROTO_UDP);
    sum += udp.len() as u32;
    sum = checksum_acc(sum, udp);
    let c = checksum_finish(sum);
    if c == 0 { 0xFFFF } else { c }
}