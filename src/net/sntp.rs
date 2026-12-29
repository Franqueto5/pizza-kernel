/// Cliente SNTPv4 minimalista `#![no_std]` (RFC 4330, UDP puerto 123, 0 crates externos).

use crate::kernel::DateTime;

pub const SNTP_PORT: u16 = 123;
pub const SNTP_PACKET_LEN: usize = 48;
pub const DEFAULT_NTP_HOST: &str = "pool.ntp.org";

/// Servidores IPv4 públicos de respaldo si DNS falla o está ocupado:
/// 0: time.cloudflare.com (162.159.200.1)
/// 1: time.google.com     (216.239.35.0)
pub const FALLBACK_IPS: [[u8; 4]; 2] = [[162, 159, 200, 1], [216, 239, 35, 0]];

/// Segundos entre época NTP (1900-01-01) y época Unix (1970-01-01).
const NTP_UNIX_EPOCH_DELTA: u64 = 2_208_988_800;

#[derive(Clone, Copy)]
pub struct SntpSession {
    pub target_ip: Option<[u8; 4]>,
    pub src_port: u16,
    pub tx_ts: [u8; 8],
    pub retries: u8,
    pub last_tx_ms: u64,
    pub start_ms: u64,
    pub sent: bool,
    pub arp_sent: bool,
    pub fallback_idx: u8,
}

/// Construye una solicitud SNTPv4 modo cliente (`LI=0, VN=4, Mode=3` -> `0x23`) en `out`.
/// Devuelve el token `Transmit Timestamp` (8 B) escrito en `out[40..48]` para validar `Originate Timestamp`.
pub fn encode_request(now_ms: u64, seq: u16, out: &mut [u8; SNTP_PACKET_LEN]) -> [u8; 8] {
    out.fill(0);
    out[0] = 0x23; // LI=0 (00), VN=4 (100), Mode=3 Client (011)

    // Nonce determinista basado en uptime + secuencia (el servidor lo refleja en bytes 24..32)
    let sec_tok = (now_ms / 1000) as u32 ^ 0x505A_0000u32 ^ u32::from(seq);
    let frac_tok = ((now_ms % 1000) as u32).wrapping_mul(4_294_967) ^ (u32::from(seq) << 16);
    let mut tx_ts = [0u8; 8];
    tx_ts[0..4].copy_from_slice(&sec_tok.to_be_bytes());
    tx_ts[4..8].copy_from_slice(&frac_tok.to_be_bytes());
    out[40..48].copy_from_slice(&tx_ts);
    tx_ts
}

/// Decodifica una respuesta SNTPv4 y devuelve `Ok((unix_sec, stratum))`.
pub fn decode_response(pkt: &[u8], expected_tx_ts: [u8; 8]) -> Result<(i64, u8), u8> {
    if pkt.len() < SNTP_PACKET_LEN {
        return Err(1);
    }
    let li = pkt[0] >> 6;
    let mode = pkt[0] & 0x07;
    let stratum = pkt[1];

    // LI=3 (unsync / KoD), mode distinto de Server(4)/Broadcast(5), o stratum inválido
    if li == 3 || (mode != 4 && mode != 5) || stratum == 0 || stratum > 15 {
        return Err(2);
    }
    // RFC 4330: Originate Timestamp (bytes 24..32) debe coincidir con nuestro Transmit Timestamp
    if pkt[24..32] != expected_tx_ts {
        return Err(3);
    }

    let tx_sec = u32::from_be_bytes([pkt[40], pkt[41], pkt[42], pkt[43]]);
    let tx_frac = u32::from_be_bytes([pkt[44], pkt[45], pkt[46], pkt[47]]);
    if tx_sec == 0 || u64::from(tx_sec) < NTP_UNIX_EPOCH_DELTA {
        return Err(4);
    }

    let mut unix_sec = (u64::from(tx_sec) - NTP_UNIX_EPOCH_DELTA) as i64;
    if tx_frac >= 0x8000_0000 {
        unix_sec += 1;
    }
    Ok((unix_sec, stratum))
}

/// Convierte un timestamp Unix UTC + desplazamiento horario en minutos a `DateTime` (rango PCF8563: 2000..=2099).
/// Usa el algoritmo entero exacto `civil_from_days` de Howard Hinnant (sin tablas ni punto flotante).
pub fn unix_to_datetime(unix_sec: i64, tz_offset_min: i16) -> Option<DateTime> {
    let local_sec = unix_sec.checked_add(i64::from(tz_offset_min) * 60)?;
    let days = local_sec.div_euclid(86_400);
    let rem = local_sec.rem_euclid(86_400) as u32;

    let hour = (rem / 3600) as u8;
    let min = ((rem % 3600) / 60) as u8;
    let sec = (rem % 60) as u8;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097); // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8; // [1, 12]
    let year = y + if month <= 2 { 1 } else { 0 };

    if !(2000..=2099).contains(&year) {
        return None;
    }

    Some(DateTime {
        year: year as u16,
        month,
        day,
        hour,
        min,
        sec,
    })
}

/// Parsea un huso horario en horas o `H:MM` (ej. `-3`, `+2`, `0`, `UTC`, `UTC-3`, `UTC+5:30`, `-3:30`).
/// Devuelve el desplazamiento en minutos en el rango `[-720, +840]` (`UTC-12` a `UTC+14`).
pub fn parse_tz_offset_min(raw: &str) -> Option<i16> {
    let mut s = raw.trim();
    if s.eq_ignore_ascii_case("utc") || s.eq_ignore_ascii_case("gmt") {
        return Some(0);
    }
    if s.len() >= 3
        && (s[..3].eq_ignore_ascii_case("utc") || s[..3].eq_ignore_ascii_case("gmt"))
    {
        s = &s[3..];
    }
    if s.is_empty() {
        return None;
    }
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };

    let (hours, mins) = if let Some((h_str, m_str)) = rest.split_once(':') {
        let h: i16 = h_str.parse().ok()?;
        let m: i16 = m_str.parse().ok()?;
        if !(0..60).contains(&m) {
            return None;
        }
        (h, m)
    } else {
        let h: i16 = rest.parse().ok()?;
        (h, 0)
    };

    if !(0..=14).contains(&hours) {
        return None;
    }
    let total = hours.checked_mul(60)?.checked_add(mins)?;
    let signed = if neg { -total } else { total };
    if (-720..=840).contains(&signed) {
        Some(signed)
    } else {
        None
    }
}

/// Formatea un desplazamiento en minutos en un buffer corto (`"UTC+0"`, `"UTC-3"`, `"UTC+5:30"`).
pub fn format_tz(tz_min: i16, buf: &mut [u8; 12]) -> &str {
    buf[0..3].copy_from_slice(b"UTC");
    let mut pos = 3usize;
    let abs = if tz_min < 0 {
        buf[pos] = b'-';
        pos += 1;
        (-i32::from(tz_min)) as u16
    } else {
        buf[pos] = b'+';
        pos += 1;
        tz_min as u16
    };
    let h = abs / 60;
    let m = abs % 60;
    if h >= 10 {
        buf[pos] = b'0' + (h / 10) as u8;
        pos += 1;
    }
    buf[pos] = b'0' + (h % 10) as u8;
    pos += 1;
    if m > 0 {
        buf[pos] = b':';
        buf[pos + 1] = b'0' + (m / 10) as u8;
        buf[pos + 2] = b'0' + (m % 10) as u8;
        pos += 3;
    }
    core::str::from_utf8(&buf[..pos]).unwrap_or("UTC+0")
}
