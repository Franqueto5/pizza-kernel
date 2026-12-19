/// Cliente TCPv4 + HTTP/1.0 `#![no_std]` con staging directo en PSRAM (8..16 MiB).
/// Usa MSS=1024 y Window=1024 (1 segmento en vuelo) para garantizar 0 fragmentación en SDIO.

use crate::kernel::FsStr;
use crate::platform::{console, psram};

use super::{ETH_HDR_LEN, IP_PROTO_TCP, TxQueue, checksum_acc, checksum_finish};

/// Región de staging en PSRAM (8 MiB, offset 8 MiB — los framebuffers del LCD usan 0..6 MiB).
pub const NET_DL_OFFSET: usize = 8 * 1024 * 1024;
pub const NET_DL_MAX: usize = 8 * 1024 * 1024;
/// Primer flush rápido (4 KiB = 8 sectores) para disparar Pre-flight 2 (magic bytes) al instante.
pub const FIRST_FLUSH_THRESHOLD: usize = 4 * 1024;
/// Flushes sucesivos en streaming (4 MiB = 128 clusters de 32 KiB).
pub const NET_DL_FLUSH_THRESHOLD: usize = 4 * 1024 * 1024;

pub const TCP_MSS: u16 = 1024;
pub const TCP_WINDOW: u16 = 1024;

pub const TCP_FIN: u8 = 0x01;
pub const TCP_SYN: u8 = 0x02;
pub const TCP_RST: u8 = 0x04;
pub const TCP_PSH: u8 = 0x08;
pub const TCP_ACK: u8 = 0x10;

#[derive(Clone, Copy)]
pub struct DownloadReady {
    pub path: FsStr<96>,
    pub offset: u32,
    pub len: u32,
}

#[derive(Clone, Copy)]
pub enum WgetFsAction {
    Chunk { offset: u32, len: u32, is_final: bool },
    Abort,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TcpState {
    WaitArp,
    SynSent,
    HttpWait,
    Body,
}

pub struct WgetSession {
    pub host: FsStr<48>,
    pub url_path: FsStr<128>,
    pub dst_path: FsStr<96>,
    pub port: u16,
    pub remote_ip: [u8; 4],
    pub local_port: u16,
    pub state: TcpState,
    pub snd_nxt: u32,
    pub snd_una: u32,
    pub rcv_nxt: u32,
    pub retries: u8,
    pub last_tx_ms: u64,
    pub last_rx_ms: u64,
    pub start_ms: u64,
    pub arp_sent: bool,
    hdr_buf: [u8; 1024],
    hdr_len: usize,
    pub expected_len: Option<u64>,
    pub buf_len: usize,
    pub total_len: u64,
    pub first_flushed: bool,
    pub waiting_fs: bool,
    pub waiting_final: bool,
    last_progress_kib: u64,
}

impl WgetSession {
    pub fn new(
        host: FsStr<48>,
        port: u16,
        url_path: FsStr<128>,
        dst_path: FsStr<96>,
        remote_ip: [u8; 4],
        local_port: u16,
        isn: u32,
        now_ms: u64,
    ) -> Self {
        Self {
            host,
            url_path,
            dst_path,
            port,
            remote_ip,
            local_port,
            state: TcpState::WaitArp,
            snd_nxt: isn,
            snd_una: isn,
            rcv_nxt: 0,
            retries: 0,
            last_tx_ms: now_ms,
            last_rx_ms: now_ms,
            start_ms: now_ms,
            arp_sent: false,
            hdr_buf: [0; 1024],
            hdr_len: 0,
            expected_len: None,
            buf_len: 0,
            total_len: 0,
            first_flushed: false,
            waiting_fs: false,
            waiting_final: false,
            last_progress_kib: 0,
        }
    }

    /// Construye la petición `GET <path> HTTP/1.0` en `out`.
    pub fn build_http_request(&self, out: &mut [u8]) -> usize {
        let mut pos = 0usize;
        let mut push = |s: &[u8]| {
            let take = s.len().min(out.len().saturating_sub(pos));
            out[pos..pos + take].copy_from_slice(&s[..take]);
            pos += take;
        };
        push(b"GET ");
        push(self.url_path.as_str().as_bytes());
        push(b" HTTP/1.0\r\nHost: ");
        push(self.host.as_str().as_bytes());
        push(b"\r\nUser-Agent: pizza-kernel\r\nConnection: close\r\n\r\n");
        pos
    }

    /// Procesa payload HTTP entrante. Devuelve `Ok(true)` si terminó la descarga, `Err(())` si abortó.
    pub fn feed_http(&mut self, data: &[u8]) -> Result<bool, ()> {
        if self.state == TcpState::HttpWait {
            let room = self.hdr_buf.len().saturating_sub(self.hdr_len);
            let take = data.len().min(room);
            self.hdr_buf[self.hdr_len..self.hdr_len + take].copy_from_slice(&data[..take]);
            self.hdr_len += take;

            if let Some(split) = find_hdr_end(&self.hdr_buf[..self.hdr_len]) {
                let hdr_bytes = &self.hdr_buf[..split];
                let (status, content_len) = parse_http_headers(hdr_bytes);
                if status != 200 {
                    console::warn!("http", "Servidor respondio HTTP {} (se requiere 200 OK)", status);
                    return Err(());
                }
                if let Some(cl) = content_len {
                    console::info!("http", "HTTP 200 OK ({} B) -> descargando en streaming...", cl);
                } else {
                    console::info!("http", "HTTP 200 OK (tamano desconocido) -> descargando en streaming...");
                }
                self.expected_len = content_len.map(u64::from);
                self.state = TcpState::Body;

                let mut tail = [0u8; 1024];
                let tail_in_hdr = self.hdr_len - split;
                tail[..tail_in_hdr].copy_from_slice(&self.hdr_buf[split..self.hdr_len]);
                if tail_in_hdr > 0 && !self.append_body(&tail[..tail_in_hdr]) {
                    return Err(());
                }
                if take < data.len() && !self.append_body(&data[take..]) {
                    return Err(());
                }
                if let Some(exp) = self.expected_len {
                    if self.total_len >= exp {
                        return Ok(true);
                    }
                }
            } else if self.hdr_len >= self.hdr_buf.len() {
                console::warn!("http", "Cabecera HTTP demasiado larga (>1 KiB)");
                return Err(());
            }
            return Ok(false);
        }

        if !self.append_body(data) {
            return Err(());
        }
        if let Some(exp) = self.expected_len {
            if self.total_len >= exp {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn append_body(&mut self, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let max_add = match self.expected_len {
            Some(exp) => exp.saturating_sub(self.total_len) as usize,
            None => data.len(),
        };
        let room = NET_DL_MAX.saturating_sub(self.buf_len);
        let take = data.len().min(max_add).min(room);
        if take > 0 {
            let Some(buf) = (unsafe { psram::slice_at(NET_DL_OFFSET, NET_DL_MAX) }) else {
                console::warn!("http", "PSRAM no disponible para staging");
                return false;
            };
            buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            self.total_len += take as u64;

            let kib = self.total_len / 1024;
            let step = if kib >= 1024 { 512 } else { 64 };
            if kib >= self.last_progress_kib + step {
                self.last_progress_kib = kib;
                if let Some(exp) = self.expected_len {
                    console::info!("http", "  progreso: {} KiB / {} KiB", kib, exp / 1024);
                } else {
                    console::info!("http", "  progreso: {} KiB...", kib);
                }
            }
        }
        true
    }

    /// Indica si el buffer PSRAM alcanzó el umbral de flush hacia microSD.
    pub fn needs_flush(&self) -> bool {
        if self.waiting_fs || self.state != TcpState::Body {
            return false;
        }
        let threshold = if self.first_flushed {
            NET_DL_FLUSH_THRESHOLD
        } else {
            FIRST_FLUSH_THRESHOLD
        };
        self.buf_len >= threshold
    }
}

/// Construye un segmento TCP dentro de `tx` (incluyendo Ethernet + IPv4 + checksum TCP).
#[allow(clippy::too_many_arguments)]
pub fn write_tcp_segment(
    tx: &mut TxQueue,
    src_mac: [u8; 6],
    dst_mac: [u8; 6],
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    ip_id: u16,
    src_port: u16,
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u16,
    payload: &[u8],
) -> bool {
    let with_mss = (flags & TCP_SYN) != 0;
    let tcp_hdr_len = if with_mss { 24 } else { 20 };
    let tcp_len = tcp_hdr_len + payload.len();
    let total = ETH_HDR_LEN + 20 + tcp_len;
    let Some(buf) = tx.alloc_slot(total) else {
        return false;
    };

    // Ethernet + IPv4
    buf[0..6].copy_from_slice(&dst_mac);
    buf[6..12].copy_from_slice(&src_mac);
    buf[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    let ip_total = (20 + tcp_len) as u16;
    buf[14] = 0x45;
    buf[16..18].copy_from_slice(&ip_total.to_be_bytes());
    buf[18..20].copy_from_slice(&ip_id.to_be_bytes());
    buf[22] = 64;
    buf[23] = IP_PROTO_TCP;
    buf[26..30].copy_from_slice(&src_ip);
    buf[30..34].copy_from_slice(&dst_ip);
    let ip_csum = super::internet_checksum(&buf[14..34]);
    buf[24..26].copy_from_slice(&ip_csum.to_be_bytes());

    // Cabecera TCP
    let t = &mut buf[34..34 + tcp_len];
    t[0..2].copy_from_slice(&src_port.to_be_bytes());
    t[2..4].copy_from_slice(&dst_port.to_be_bytes());
    t[4..8].copy_from_slice(&seq.to_be_bytes());
    t[8..12].copy_from_slice(&ack.to_be_bytes());
    t[12] = ((tcp_hdr_len / 4) as u8) << 4;
    t[13] = flags;
    t[14..16].copy_from_slice(&window.to_be_bytes());
    if with_mss {
        // Opción TCP MSS (kind=2, len=4, val=1024)
        t[20] = 2;
        t[21] = 4;
        t[22..24].copy_from_slice(&TCP_MSS.to_be_bytes());
    }
    if !payload.is_empty() {
        t[tcp_hdr_len..].copy_from_slice(payload);
    }

    let csum = tcp_checksum(src_ip, dst_ip, t);
    t[16..18].copy_from_slice(&csum.to_be_bytes());
    true
}

pub fn tcp_checksum(src_ip: [u8; 4], dst_ip: [u8; 4], tcp: &[u8]) -> u16 {
    let mut sum = 0u32;
    sum = checksum_acc(sum, &src_ip);
    sum = checksum_acc(sum, &dst_ip);
    sum += u32::from(IP_PROTO_TCP);
    sum += tcp.len() as u32;
    sum = checksum_acc(sum, tcp);
    checksum_finish(sum)
}

fn find_hdr_end(buf: &[u8]) -> Option<usize> {
    if buf.len() >= 4 {
        for i in 0..=buf.len() - 4 {
            if &buf[i..i + 4] == b"\r\n\r\n" {
                return Some(i + 4);
            }
        }
    }
    if buf.len() >= 2 {
        for i in 0..=buf.len() - 2 {
            if &buf[i..i + 2] == b"\n\n" {
                return Some(i + 2);
            }
        }
    }
    None
}

fn parse_http_headers(hdr: &[u8]) -> (u16, Option<u32>) {
    let text = core::str::from_utf8(hdr).unwrap_or("");
    let mut lines = text.split('\n');
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);

    let mut content_len = None;
    for line in lines {
        let line = line.trim_end_matches('\r');
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse::<u32>().ok();
            }
        }
    }
    (status, content_len)
}

/// Parsea `wget <url> <destino>` -> `(host, port, url_path, dst_path)`.
/// Si `<destino>` es solo la carpeta (ej: `/img`), autocompleta el nombre desde la URL.
pub fn parse_wget_args(
    url: &str,
    dst: &str,
) -> Result<(FsStr<48>, u16, FsStr<128>, FsStr<96>), &'static str> {
    if url.starts_with("https://") || url.starts_with("HTTPS://") {
        return Err("Solo HTTP plano por ahora (sin TLS/HTTPS). Usa http://... o 'python -m http.server 8000'");
    }
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("HTTP://"))
        .unwrap_or(url);

    let (authority, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().map_err(|_| "Puerto invalido en URL")?),
        None => (authority, 80u16),
    };
    if host.is_empty() || host.len() > 48 || path_part.len() > 128 {
        return Err("Host o ruta HTTP demasiado largos (max host 48, path 128)");
    }

    let dst_clean = dst.trim().trim_start_matches('/');
    let folder = dst_clean.split('/').next().unwrap_or("");
    if !matches!(folder, "bin" | "img" | "aud" | "vid" | "cfg" | "logs") {
        return Err("Carpeta destino invalida (usa /bin /img /aud /vid /cfg /logs)");
    }

    let final_dst = if !dst_clean.contains('/') {
        // Solo carpeta (ej: "/img"): tomar basename de la URL
        let base = path_part
            .split('?')
            .next()
            .unwrap_or("")
            .rsplit('/')
            .next()
            .unwrap_or("");
        if base.is_empty() {
            return Err("Indica nombre de archivo destino (ej: /cfg/index.html)");
        }
        if base.len() > 78 {
            return Err("Nombre de archivo > 78 chars (indica un nombre corto, ej: /img/foto.jpg)");
        }
        let mut buf = [0u8; 96];
        let needed = 1 + dst_clean.len() + 1 + base.len();
        if needed > buf.len() {
            return Err("Ruta destino demasiado larga (max 96 chars)");
        }
        let mut p = 0;
        buf[p] = b'/';
        p += 1;
        buf[p..p + dst_clean.len()].copy_from_slice(dst_clean.as_bytes());
        p += dst_clean.len();
        buf[p] = b'/';
        p += 1;
        buf[p..p + base.len()].copy_from_slice(base.as_bytes());
        p += base.len();
        FsStr { buf, len: p as u8 }
    } else {
        if dst.len() > 96 {
            return Err("Ruta destino demasiado larga (max 96 chars)");
        }
        FsStr::from_str(dst)
    };

    Ok((
        FsStr::from_str(host),
        port,
        FsStr::from_str(path_part),
        final_dst,
    ))
}