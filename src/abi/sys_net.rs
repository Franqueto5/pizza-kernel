//! Syscalls ABI de red (IFACE_NET v3: DNS, ICMP ping, HTTP wget, TCP cliente/servidor y UDP).

use alloc::boxed::Box;

use crate::kernel::{
    Event, FsStr, NetCommand, WgetRequest,
    runtime::{self, NetInfo, SockOp},
};
use crate::platform::system;

use super::guard::*;
use super::types::*;
// --- Net (IFACE_NET) ---

fn poll_until<T>(timeout_ms: u32, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let start = system::uptime_ms();
    let limit = u64::from(timeout_ms.max(10));
    loop {
        app_checkpoint();
        if let Some(v) = check() {
            return Some(v);
        }
        if system::uptime_ms().saturating_sub(start) >= limit {
            return None;
        }
        let processed = with_kernel(|k| k.poll_once()).unwrap_or(false);
        if !processed {
            core::hint::spin_loop();
        }
    }
}

pub(crate) extern "C" fn abi_net_status(out_info: *mut NetInfo) -> i32 {
    abi_i32(|| {
        let Some(dst) = (unsafe { typed_mut_from_c(out_info) }) else {
            return PIZZA_ERR_INVALID;
        };
        *dst = runtime::net::info();
        PIZZA_OK
    })
}

pub(crate) extern "C" fn abi_net_dns_resolve(
    host_ptr: *const u8,
    host_len: usize,
    timeout_ms: u32,
    out_ip: *mut u8,
) -> i32 {
    abi_i32(|| {
        let Some(out_ip_slice) = (unsafe { slice_mut_from_c(out_ip, 4) }) else {
            return PIZZA_ERR_INVALID;
        };
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        let Some(host) =
            unsafe { slice_from_c(host_ptr, host_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        if host.is_empty() || host.len() > 48 {
            return PIZZA_ERR_INVALID;
        }
        runtime::net::begin_dns();
        let rc = emit_and_dispatch(Event::Net(NetCommand::Dns(FsStr::from_str(host))));
        if rc != PIZZA_OK {
            return rc;
        }
        match poll_until(timeout_ms, runtime::net::take_dns) {
            Some(Some(ip)) => {
                out_ip_slice.copy_from_slice(&ip);
                PIZZA_OK
            }
            Some(None) => PIZZA_ERR_NOT_FOUND,
            None => PIZZA_ERR_NOT_READY,
        }
    })
}

pub(crate) extern "C" fn abi_net_ping(ip_ptr: *const u8, timeout_ms: u32) -> i32 {
    abi_i32(|| {
        let Some(ip_slice) = (unsafe { slice_from_c(ip_ptr, 4) }) else {
            return PIZZA_ERR_INVALID;
        };
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        let ip = [ip_slice[0], ip_slice[1], ip_slice[2], ip_slice[3]];
        runtime::net::begin_ping();
        let rc = emit_and_dispatch(Event::Net(NetCommand::Ping(ip)));
        if rc != PIZZA_OK {
            return rc;
        }
        match poll_until(timeout_ms, runtime::net::take_ping) {
            Some(rtt) => rtt as i32,
            None => PIZZA_ERR_NOT_READY,
        }
    })
}

pub(crate) extern "C" fn abi_net_http_get_to_file(
    url_ptr: *const u8,
    url_len: usize,
    dst_ptr: *const u8,
    dst_len: usize,
    timeout_ms: u32,
) -> i32 {
    abi_i32(|| {
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        let Some(url) =
            unsafe { slice_from_c(url_ptr, url_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        let Some(dst) =
            unsafe { slice_from_c(dst_ptr, dst_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        let Ok((host, port, url_path, dst_path)) = crate::net::parse_wget_args(url, dst) else {
            return PIZZA_ERR_INVALID;
        };
        if is_protected_app_fs_write_path(dst_path.as_str()) {
            return PIZZA_ERR_NO_PERM;
        }
        runtime::net::begin_http();
        let rc = emit_and_dispatch(Event::Net(NetCommand::Wget(Box::new(WgetRequest {
            host,
            port,
            url_path,
            dst_path,
        }))));
        if rc != PIZZA_OK {
            return rc;
        }
        match poll_until(timeout_ms, runtime::net::take_http) {
            Some((true, bytes)) => bytes as i32,
            Some((false, _)) => PIZZA_ERR_IO,
            None => {
                let _ = emit_and_dispatch(Event::Net(NetCommand::AbortWget));
                let _ = emit_and_dispatch(Event::FsStreamAbort);
                PIZZA_ERR_NOT_READY
            }
        }
    })
}

pub(super) fn dispatch_sock_op(op: SockOp) -> i32 {
    runtime::net_sock::set_req(op);
    let rc = emit_and_dispatch(Event::Net(NetCommand::SocketSync));
    if rc != PIZZA_OK {
        let _ = runtime::net_sock::take_req();
        return rc;
    }
    runtime::net_sock::take_result()
}

pub(crate) extern "C" fn abi_net_tcp_connect(ip_ptr: *const u8, port: u16, timeout_ms: u32) -> i32 {
    abi_i32(|| {
        if port == 0 {
            return PIZZA_ERR_INVALID;
        }
        let Some(ip_slice) = (unsafe { slice_from_c(ip_ptr, 4) }) else {
            return PIZZA_ERR_INVALID;
        };
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        let ip = [ip_slice[0], ip_slice[1], ip_slice[2], ip_slice[3]];
        let sock = dispatch_sock_op(SockOp::TcpConnect { ip, port });
        if sock < 0 || timeout_ms == 0 {
            return sock;
        }
        match poll_until(timeout_ms, || {
            match dispatch_sock_op(SockOp::TcpState { sock }) {
                PIZZA_TCP_ESTABLISHED => Some(Ok(sock)),
                PIZZA_TCP_CLOSED | PIZZA_TCP_CLOSE_WAIT | PIZZA_TCP_CLOSING => {
                    Some(Err(PIZZA_ERR_IO))
                }
                _ => None,
            }
        }) {
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                let _ = dispatch_sock_op(SockOp::TcpClose { sock });
                e
            }
            None => {
                let _ = dispatch_sock_op(SockOp::TcpClose { sock });
                PIZZA_ERR_NOT_READY
            }
        }
    })
}

pub(crate) extern "C" fn abi_net_tcp_send(sock: i32, data_ptr: *const u8, data_len: usize) -> i32 {
    abi_i32(|| {
        if data_len > 0 && !validate_app_range(data_ptr as usize, data_len, 1, false) {
            return PIZZA_ERR_INVALID;
        }
        let _ = with_kernel(|k| k.poll_once());
        dispatch_sock_op(SockOp::TcpSend {
            sock,
            data_ptr: data_ptr as usize,
            data_len,
        })
    })
}

pub(crate) extern "C" fn abi_net_tcp_recv(sock: i32, out_ptr: *mut u8, out_len: usize) -> i32 {
    abi_i32(|| {
        if out_len > 0 && !validate_app_range(out_ptr as usize, out_len, 1, true) {
            return PIZZA_ERR_INVALID;
        }
        let _ = with_kernel(|k| k.poll_once());
        dispatch_sock_op(SockOp::TcpRecv {
            sock,
            out_ptr: out_ptr as usize,
            out_len,
        })
    })
}

pub(crate) extern "C" fn abi_net_tcp_close(sock: i32) -> i32 {
    abi_i32(|| {
        let drain_start = system::uptime_ms();
        while crate::net::tcp_tx_pending(sock) > 0
            && system::uptime_ms().saturating_sub(drain_start) < 150
        {
            app_checkpoint();
            let _ = with_kernel(|k| k.poll_once());
            system::delay_ms(2);
        }
        dispatch_sock_op(SockOp::TcpClose { sock })
    })
}

pub(crate) extern "C" fn abi_net_tcp_state(sock: i32) -> i32 {
    abi_i32(|| {
        let _ = with_kernel(|k| k.poll_once());
        dispatch_sock_op(SockOp::TcpState { sock })
    })
}

pub(crate) extern "C" fn abi_net_udp_open(local_port: u16) -> i32 {
    abi_i32(|| {
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        dispatch_sock_op(SockOp::UdpOpen { local_port })
    })
}

pub(crate) extern "C" fn abi_net_udp_send_to(
    sock: i32,
    ip_ptr: *const u8,
    port: u16,
    data_ptr: *const u8,
    data_len: usize,
) -> i32 {
    abi_i32(|| {
        if port == 0 {
            return PIZZA_ERR_INVALID;
        }
        let Some(ip_slice) = (unsafe { slice_from_c(ip_ptr, 4) }) else {
            return PIZZA_ERR_INVALID;
        };
        if data_len > 0 && !validate_app_range(data_ptr as usize, data_len, 1, false) {
            return PIZZA_ERR_INVALID;
        }
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        let ip = [ip_slice[0], ip_slice[1], ip_slice[2], ip_slice[3]];
        let op = SockOp::UdpSendTo {
            sock,
            ip,
            port,
            data_ptr: data_ptr as usize,
            data_len,
        };
        let rc = dispatch_sock_op(op);
        if rc != PIZZA_ERR_NOT_READY {
            return rc;
        }
        // Si falló solo por caché ARP fría, esperar brevemente a que resuelva ARP y reintentar
        match poll_until(500, || {
            let r = dispatch_sock_op(op);
            if r == PIZZA_ERR_NOT_READY { None } else { Some(r) }
        }) {
            Some(r) => r,
            None => PIZZA_ERR_NOT_READY,
        }
    })
}

pub(crate) extern "C" fn abi_net_udp_recv_from(
    sock: i32,
    out_ptr: *mut u8,
    out_len: usize,
    out_ip: *mut u8,
    out_port: *mut u16,
) -> i32 {
    abi_i32(|| {
        if out_len > 0 && !validate_app_range(out_ptr as usize, out_len, 1, true) {
            return PIZZA_ERR_INVALID;
        }
        if !out_ip.is_null() && !validate_app_range(out_ip as usize, 4, 1, true) {
            return PIZZA_ERR_INVALID;
        }
        if !out_port.is_null() && !validate_app_range(out_port as usize, 2, 2, true) {
            return PIZZA_ERR_INVALID;
        }
        let _ = with_kernel(|k| k.poll_once());
        dispatch_sock_op(SockOp::UdpRecvFrom {
            sock,
            out_ptr: out_ptr as usize,
            out_len,
            out_ip_ptr: out_ip as usize,
            out_port_ptr: out_port as usize,
        })
    })
}

pub(crate) extern "C" fn abi_net_udp_close(sock: i32) -> i32 {
    abi_i32(|| dispatch_sock_op(SockOp::UdpClose { sock }))
}

pub(crate) extern "C" fn abi_net_tcp_listen(local_port: u16) -> i32 {
    abi_i32(|| {
        if local_port == 0 {
            return PIZZA_ERR_INVALID;
        }
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        dispatch_sock_op(SockOp::TcpListen { local_port })
    })
}

pub(crate) extern "C" fn abi_net_tcp_accept(listener: i32, out_ip: *mut u8, out_port: *mut u16) -> i32 {
    abi_i32(|| {
        if !out_ip.is_null() && !validate_app_range(out_ip as usize, 4, 1, true) {
            return PIZZA_ERR_INVALID;
        }
        if !out_port.is_null() && !validate_app_range(out_port as usize, 2, 2, true) {
            return PIZZA_ERR_INVALID;
        }
        let _ = with_kernel(|k| k.poll_once());
        dispatch_sock_op(SockOp::TcpAccept {
            listener,
            out_ip_ptr: out_ip as usize,
            out_port_ptr: out_port as usize,
        })
    })
}
