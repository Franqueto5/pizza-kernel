//! Tests de host para la máquina de estados TCP/UDP, backoff exponencial y SNTPv4 reales (`src/net/*`).

use std::sync::Mutex;

use crate::kernel::runtime::SockOp;
use crate::net::sockets::{
    self, TCP_STATE_CLOSE_WAIT, TCP_STATE_CONNECTING, TCP_STATE_ESTABLISHED, TCP_STATE_LISTEN,
    tcp_rto_ms,
};
use crate::net::{NetStack, TxQueue, parse_ipv4};

// Los tests de sockets comparten el POOL estático real; serializarlos evita carreras entre hilos de cargo test.
static SOCK_TEST_LOCK: Mutex<()> = Mutex::new(());

const LOCAL_MAC: [u8; 6] = [0xE8, 0xF6, 0x0A, 0xE0, 0x45, 0xD5];
const PEER_MAC: [u8; 6] = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
const LOCAL_IP: [u8; 4] = [192, 168, 1, 35];
const PEER_IP: [u8; 4] = [192, 168, 1, 200];
const GW_IP: [u8; 4] = [192, 168, 1, 1];

fn checksum_16(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += u32::from(u16::from_be_bytes([data[i], data[i + 1]]));
        i += 2;
    }
    if i < data.len() {
        sum += u32::from(data[i]) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn build_arp_reply(src_mac: [u8; 6], src_ip: [u8; 4], dst_mac: [u8; 6], dst_ip: [u8; 4]) -> Vec<u8> {
    let mut f = vec![0u8; 42];
    f[0..6].copy_from_slice(&dst_mac);
    f[6..12].copy_from_slice(&src_mac);
    f[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
    f[14..16].copy_from_slice(&1u16.to_be_bytes()); // Ethernet
    f[16..18].copy_from_slice(&0x0800u16.to_be_bytes()); // IPv4
    f[18] = 6;
    f[19] = 4;
    f[20..22].copy_from_slice(&2u16.to_be_bytes()); // Reply
    f[22..28].copy_from_slice(&src_mac);
    f[28..32].copy_from_slice(&src_ip);
    f[32..38].copy_from_slice(&dst_mac);
    f[38..42].copy_from_slice(&dst_ip);
    f
}

fn build_tcp_eth_frame(
    src_mac: [u8; 6],
    dst_mac: [u8; 6],
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u16,
    payload: &[u8],
) -> Vec<u8> {
    let ip_total = 20 + 20 + payload.len();
    let mut f = vec![0u8; 14 + ip_total];
    f[0..6].copy_from_slice(&dst_mac);
    f[6..12].copy_from_slice(&src_mac);
    f[12..14].copy_from_slice(&0x0800u16.to_be_bytes());

    // IPv4 header
    let ip = &mut f[14..34];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&(ip_total as u16).to_be_bytes());
    ip[8] = 64;
    ip[9] = 6; // TCP
    ip[12..16].copy_from_slice(&src_ip);
    ip[16..20].copy_from_slice(&dst_ip);
    let ip_csum = checksum_16(ip);
    ip[10..12].copy_from_slice(&ip_csum.to_be_bytes());

    // TCP header + payload
    let tcp_len = 20 + payload.len();
    let tcp = &mut f[34..34 + tcp_len];
    tcp[0..2].copy_from_slice(&src_port.to_be_bytes());
    tcp[2..4].copy_from_slice(&dst_port.to_be_bytes());
    tcp[4..8].copy_from_slice(&seq.to_be_bytes());
    tcp[8..12].copy_from_slice(&ack.to_be_bytes());
    tcp[12] = 0x50; // 20 bytes
    tcp[13] = flags;
    tcp[14..16].copy_from_slice(&window.to_be_bytes());
    tcp[20..].copy_from_slice(payload);

    let mut pseudo = Vec::with_capacity(12 + tcp_len);
    pseudo.extend_from_slice(&src_ip);
    pseudo.extend_from_slice(&dst_ip);
    pseudo.push(0);
    pseudo.push(6);
    pseudo.extend_from_slice(&(tcp_len as u16).to_be_bytes());
    pseudo.extend_from_slice(tcp);
    let tcp_csum = checksum_16(&pseudo);
    tcp[16..18].copy_from_slice(&tcp_csum.to_be_bytes());
    f
}

/// Configura un `NetStack` en estado `Bound` pasando por el intercambio DHCP real (Discover -> Offer -> Request -> ACK).
fn make_bound_stack() -> NetStack {
    let mut stack = NetStack::new();
    let mut tx = TxQueue::new();
    stack.set_ntp_auto(false);
    stack.set_mac(LOCAL_MAC);
    stack.on_link_up(100, &mut tx);
    assert_eq!(tx.len(), 1);
    let discover = tx.frame(0).to_vec();
    // Extraer XID DHCP (bytes 46..50 del frame Eth+IP+UDP+DHCP)
    let xid = &discover[46..50];

    let build_dhcp = |msg_type: u8| -> Vec<u8> {
        let mut dhcp = vec![0u8; 300];
        dhcp[0] = 2; // BOOTREPLY
        dhcp[1] = 1;
        dhcp[2] = 6;
        dhcp[4..8].copy_from_slice(xid);
        dhcp[16..20].copy_from_slice(&LOCAL_IP); // yiaddr
        dhcp[28..34].copy_from_slice(&LOCAL_MAC);
        dhcp[236..240].copy_from_slice(&[99, 130, 83, 99]); // magic cookie
        let opts: &[u8] = &[
            53, 1, msg_type,
            54, 4, 192, 168, 1, 1,
            1, 4, 255, 255, 255, 0,
            3, 4, 192, 168, 1, 1,
            6, 4, 192, 168, 1, 1,
            51, 4, 0, 1, 0x51, 0x80, // 86400s
            255,
        ];
        dhcp[240..240 + opts.len()].copy_from_slice(opts);

        let udp_len = (8 + dhcp.len()) as u16;
        let ip_len = 20 + udp_len as usize;
        let mut f = vec![0u8; 14 + ip_len];
        f[0..6].copy_from_slice(&LOCAL_MAC);
        f[6..12].copy_from_slice(&PEER_MAC);
        f[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        f[14] = 0x45;
        f[16..18].copy_from_slice(&(ip_len as u16).to_be_bytes());
        f[22] = 64;
        f[23] = 17; // UDP
        f[26..30].copy_from_slice(&GW_IP);
        f[30..34].copy_from_slice(&LOCAL_IP);
        let c = checksum_16(&f[14..34]);
        f[24..26].copy_from_slice(&c.to_be_bytes());
        f[34..36].copy_from_slice(&67u16.to_be_bytes());
        f[36..38].copy_from_slice(&68u16.to_be_bytes());
        f[38..40].copy_from_slice(&udp_len.to_be_bytes());
        f[42..42 + dhcp.len()].copy_from_slice(&dhcp);
        f
    };

    tx = TxQueue::new();
    let offer = build_dhcp(2); // DHCPOFFER
    stack.on_rx_eth(&offer, 150, &mut tx);
    assert_eq!(tx.len(), 1); // DHCPREQUEST emitido
    tx = TxQueue::new();

    let ack = build_dhcp(5); // DHCPACK
    stack.on_rx_eth(&ack, 200, &mut tx);
    assert!(stack.is_bound());
    tx = TxQueue::new();

    // Poblar caché ARP del peer
    let arp = build_arp_reply(PEER_MAC, PEER_IP, LOCAL_MAC, LOCAL_IP);
    stack.on_rx_eth(&arp, 210, &mut tx);
    stack
}

#[test]
fn tcp_rto_exponential_backoff_and_ipv4_parser() {
    assert_eq!(tcp_rto_ms(1000, 0), 1000);
    assert_eq!(tcp_rto_ms(1000, 1), 2000);
    assert_eq!(tcp_rto_ms(1000, 2), 4000);
    assert_eq!(tcp_rto_ms(1000, 3), 8000);
    assert_eq!(tcp_rto_ms(1000, 4), 8000); // tope 8 s
    assert_eq!(tcp_rto_ms(600, 0), 600);
    assert_eq!(tcp_rto_ms(600, 1), 1200);
    assert_eq!(tcp_rto_ms(600, 2), 2400);

    assert_eq!(parse_ipv4("192.168.1.35"), Some([192, 168, 1, 35]));
    assert_eq!(parse_ipv4("256.0.0.1"), None);
    assert_eq!(parse_ipv4("1.2.3"), None);
}

#[test]
fn tcp_active_client_handshake_backoff_retransmit_and_close() {
    let _g = SOCK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    sockets::abort_all();

    let mut stack = make_bound_stack();
    let mut tx = TxQueue::new();

    // 1) Abrir conexión TCP -> emite SYN inmediatamente (ARP ya en caché)
    let sock = stack.handle_sock_op(SockOp::TcpConnect { ip: PEER_IP, port: 8080 }, 1000, &mut tx);
    assert!(sock >= 0);
    assert_eq!(stack.handle_sock_op(SockOp::TcpState { sock }, 1000, &mut tx), TCP_STATE_CONNECTING);
    assert_eq!(tx.len(), 1);
    let syn = tx.frame(0).to_vec();
    let local_port = u16::from_be_bytes([syn[34], syn[35]]);
    let client_isn = u32::from_be_bytes([syn[38], syn[39], syn[40], syn[41]]);
    assert_eq!(syn[47], 0x02); // SYN

    // 2) Verificar backoff exponencial en retransmisión SYN (1000 ms -> 2000 ms)
    tx = TxQueue::new();
    stack.poll(1500, &mut tx);
    assert_eq!(tx.len(), 0); // aún no cumple 1000 ms
    stack.poll(2000, &mut tx);
    assert_eq!(tx.len(), 1); // reintento #1 a +1000 ms
    tx = TxQueue::new();
    stack.poll(3500, &mut tx);
    assert_eq!(tx.len(), 0); // ahora RTO = 2000 ms (no debe reenviar a +1500 ms!)
    stack.poll(4000, &mut tx);
    assert_eq!(tx.len(), 1); // reintento #2 a +2000 ms

    // 3) Inyectar SYN|ACK del peer -> transición a ESTABLISHED + emisión de ACK
    tx = TxQueue::new();
    let peer_isn = 0x1000_2000u32;
    let syn_ack = build_tcp_eth_frame(
        PEER_MAC, LOCAL_MAC, PEER_IP, LOCAL_IP,
        8080, local_port, peer_isn, client_isn.wrapping_add(1),
        0x12, 4096, &[],
    );
    stack.on_rx_eth(&syn_ack, 4050, &mut tx);
    assert_eq!(stack.handle_sock_op(SockOp::TcpState { sock }, 4050, &mut tx), TCP_STATE_ESTABLISHED);
    assert_eq!(tx.len(), 1); // ACK

    // 4) Enviar datos + verificar tx_pending + ACK libera buffer
    tx = TxQueue::new();
    let msg = b"HELLO_PIZZA";
    let sent = stack.handle_sock_op(
        SockOp::TcpSend { sock, data_ptr: msg.as_ptr() as usize, data_len: msg.len() },
        4100,
        &mut tx,
    );
    assert_eq!(sent as usize, msg.len());
    assert_eq!(sockets::tcp_tx_pending(sock), msg.len());
    assert_eq!(tx.len(), 1);

    let data_ack = build_tcp_eth_frame(
        PEER_MAC, LOCAL_MAC, PEER_IP, LOCAL_IP,
        8080, local_port, peer_isn.wrapping_add(1), client_isn.wrapping_add(1 + msg.len() as u32),
        0x10, 4096, &[],
    );
    tx = TxQueue::new();
    stack.on_rx_eth(&data_ack, 4120, &mut tx);
    assert_eq!(sockets::tcp_tx_pending(sock), 0);

    // 5) Recibir datos + FIN del peer -> leer exacto y pasar a CLOSE_WAIT
    let reply = b"PONG_200";
    let peer_data_fin = build_tcp_eth_frame(
        PEER_MAC, LOCAL_MAC, PEER_IP, LOCAL_IP,
        8080, local_port, peer_isn.wrapping_add(1), client_isn.wrapping_add(1 + msg.len() as u32),
        0x19, 4096, reply, // PSH | ACK | FIN
    );
    stack.on_rx_eth(&peer_data_fin, 4150, &mut tx);
    assert_eq!(stack.handle_sock_op(SockOp::TcpState { sock }, 4150, &mut tx), TCP_STATE_CLOSE_WAIT);

    let mut rx_out = [0u8; 32];
    let got = stack.handle_sock_op(
        SockOp::TcpRecv { sock, out_ptr: rx_out.as_mut_ptr() as usize, out_len: rx_out.len() },
        4160,
        &mut tx,
    );
    assert_eq!(got as usize, reply.len());
    assert_eq!(&rx_out[..reply.len()], reply);

    // 6) Cerrar socket -> libera el slot (TcpState devuelve ERR_INVALID = -1)
    let _ = stack.handle_sock_op(SockOp::TcpClose { sock }, 4200, &mut tx);
    assert_eq!(stack.handle_sock_op(SockOp::TcpState { sock }, 4200, &mut tx), -1);
    sockets::abort_all();
}

#[test]
fn udp_open_send_receive_and_close() {
    let _g = SOCK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    sockets::abort_all();

    let mut stack = make_bound_stack();
    let mut tx = TxQueue::new();

    let sock = stack.handle_sock_op(SockOp::UdpOpen { local_port: 5005 }, 600, &mut tx);
    assert!(sock >= 0);

    let payload = b"UDP_TELEM_42";
    let sent = stack.handle_sock_op(
        SockOp::UdpSendTo {
            sock,
            ip: PEER_IP,
            port: 9000,
            data_ptr: payload.as_ptr() as usize,
            data_len: payload.len(),
        },
        610,
        &mut tx,
    );
    assert_eq!(sent as usize, payload.len());
    assert_eq!(tx.len(), 1);

    // Inyectar datagrama entrante hacia el puerto 5005
    let incoming = b"ACK_UDP";
    sockets::on_udp_rx(PEER_IP, 9000, 5005, incoming);

    let mut rx_buf = [0u8; 32];
    let mut src_ip = [0u8; 4];
    let mut src_port = 0u16;
    let n = stack.handle_sock_op(
        SockOp::UdpRecvFrom {
            sock,
            out_ptr: rx_buf.as_mut_ptr() as usize,
            out_len: rx_buf.len(),
            out_ip_ptr: src_ip.as_mut_ptr() as usize,
            out_port_ptr: (&mut src_port as *mut u16) as usize,
        },
        620,
        &mut tx,
    );
    assert_eq!(n as usize, incoming.len());
    assert_eq!(&rx_buf[..incoming.len()], incoming);
    assert_eq!(src_ip, PEER_IP);
    assert_eq!(src_port, 9000);

    assert_eq!(stack.handle_sock_op(SockOp::UdpClose { sock }, 630, &mut tx), 0);
    sockets::abort_all();
}

#[test]
fn tcp_passive_server_listen_accept_and_echo() {
    let _g = SOCK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    sockets::abort_all();

    let mut stack = make_bound_stack();
    let mut tx = TxQueue::new();

    let srv = stack.handle_sock_op(SockOp::TcpListen { local_port: 80 }, 500, &mut tx);
    assert!(srv >= 0);
    assert_eq!(stack.handle_sock_op(SockOp::TcpState { sock: srv }, 500, &mut tx), TCP_STATE_LISTEN);

    // Cliente envía SYN -> servidor responde SYN|ACK
    let cli_isn = 0xAABB_CC00u32;
    let cli_syn = build_tcp_eth_frame(
        PEER_MAC, LOCAL_MAC, PEER_IP, LOCAL_IP,
        51234, 80, cli_isn, 0, 0x02, 4096, &[],
    );
    stack.on_rx_eth(&cli_syn, 510, &mut tx);
    assert_eq!(tx.len(), 1);
    let syn_ack = tx.frame(0).to_vec();
    assert_eq!(syn_ack[47], 0x12); // SYN | ACK
    let srv_isn = u32::from_be_bytes([syn_ack[38], syn_ack[39], syn_ack[40], syn_ack[41]]);
    tx = TxQueue::new();

    // Cliente completa 3-way handshake con ACK -> TcpAccept devuelve el socket cliente
    let cli_ack = build_tcp_eth_frame(
        PEER_MAC, LOCAL_MAC, PEER_IP, LOCAL_IP,
        51234, 80, cli_isn.wrapping_add(1), srv_isn.wrapping_add(1), 0x10, 4096, &[],
    );
    stack.on_rx_eth(&cli_ack, 520, &mut tx);

    let mut peer_ip = [0u8; 4];
    let mut peer_port = 0u16;
    let cli = stack.handle_sock_op(
        SockOp::TcpAccept {
            listener: srv,
            out_ip_ptr: peer_ip.as_mut_ptr() as usize,
            out_port_ptr: (&mut peer_port as *mut u16) as usize,
        },
        530,
        &mut tx,
    );
    assert!(cli >= 0 && cli != srv);
    assert_eq!(peer_ip, PEER_IP);
    assert_eq!(peer_port, 51234);
    assert_eq!(stack.handle_sock_op(SockOp::TcpState { sock: cli }, 530, &mut tx), TCP_STATE_ESTABLISHED);
    sockets::abort_all();
}
