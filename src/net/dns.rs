/// Cliente DNS minimalista `#![no_std]` (RFC 1035, consulta tipo A / IPv4 sobre UDP 53).

use crate::kernel::FsStr;

pub const DNS_PORT: u16 = 53;

#[derive(Clone, Copy)]
pub struct DnsPendingWget {
    pub port: u16,
    pub url_path: FsStr<128>,
    pub dst_path: FsStr<96>,
}

#[derive(Clone, Copy)]
pub struct DnsSession {
    pub host: FsStr<48>,
    pub id: u16,
    pub src_port: u16,
    pub retries: u8,
    pub last_tx_ms: u64,
    pub start_ms: u64,
    pub sent: bool,
    pub arp_sent: bool,
    pub then_wget: Option<DnsPendingWget>,
    pub then_sntp: bool,
}

/// Construye una consulta DNS estándar (A / IN, Recursion Desired) en `out`.
pub fn encode_query(host: &str, id: u16, out: &mut [u8]) -> Option<usize> {
    if host.is_empty() || out.len() < 18 {
        return None;
    }
    out[0..12].fill(0);
    out[0..2].copy_from_slice(&id.to_be_bytes());
    out[2..4].copy_from_slice(&0x0100u16.to_be_bytes()); // RD = 1
    out[4..6].copy_from_slice(&1u16.to_be_bytes());      // QDCOUNT = 1

    let mut pos = 12usize;
    for label in host.trim_end_matches('.').split('.') {
        let b = label.as_bytes();
        if b.is_empty() || b.len() > 63 || pos + 1 + b.len() + 5 > out.len() {
            return None;
        }
        out[pos] = b.len() as u8;
        pos += 1;
        out[pos..pos + b.len()].copy_from_slice(b);
        pos += b.len();
    }
    out[pos] = 0; // Fin de QNAME
    pos += 1;
    out[pos..pos + 2].copy_from_slice(&1u16.to_be_bytes()); // QTYPE = A (IPv4)
    out[pos + 2..pos + 4].copy_from_slice(&1u16.to_be_bytes()); // QCLASS = IN
    Some(pos + 4)
}

/// Decodifica una respuesta DNS y extrae el primer registro A (`Ok((ip, ttl))`) o `Err(rcode)`.
pub fn decode_response(pkt: &[u8], expected_id: u16) -> Result<([u8; 4], u32), u8> {
    if pkt.len() < 12 {
        return Err(0xFF);
    }
    let id = u16::from_be_bytes([pkt[0], pkt[1]]);
    let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
    if id != expected_id || (flags & 0x8000) == 0 {
        return Err(0xFF);
    }
    let rcode = (flags & 0x0F) as u8;
    if rcode != 0 {
        return Err(rcode);
    }

    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]);
    let ancount = u16::from_be_bytes([pkt[6], pkt[7]]);

    let mut pos = 12usize;
    for _ in 0..qdcount {
        pos = skip_name(pkt, pos).ok_or(0xFF)?;
        if pos + 4 > pkt.len() {
            return Err(0xFF);
        }
        pos += 4; // QTYPE + QCLASS
    }

    for _ in 0..ancount {
        pos = skip_name(pkt, pos).ok_or(0xFF)?;
        if pos + 10 > pkt.len() {
            return Err(0xFF);
        }
        let rtype = u16::from_be_bytes([pkt[pos], pkt[pos + 1]]);
        let rclass = u16::from_be_bytes([pkt[pos + 2], pkt[pos + 3]]);
        let ttl = u32::from_be_bytes([pkt[pos + 4], pkt[pos + 5], pkt[pos + 6], pkt[pos + 7]]);
        let rdlen = usize::from(u16::from_be_bytes([pkt[pos + 8], pkt[pos + 9]]));
        pos += 10;
        if pos + rdlen > pkt.len() {
            return Err(0xFF);
        }
        if rtype == 1 && rclass == 1 && rdlen == 4 {
            let mut ip = [0u8; 4];
            ip.copy_from_slice(&pkt[pos..pos + 4]);
            return Ok((ip, ttl));
        }
        pos += rdlen;
    }

    Err(0xFE) // Sin registros A en la respuesta
}

fn skip_name(pkt: &[u8], mut pos: usize) -> Option<usize> {
    for _ in 0..64 {
        if pos >= pkt.len() {
            return None;
        }
        let len = pkt[pos];
        if len == 0 {
            return Some(pos + 1);
        }
        if (len & 0xC0) == 0xC0 {
            return if pos + 2 <= pkt.len() { Some(pos + 2) } else { None };
        }
        pos += 1 + usize::from(len);
    }
    None
}