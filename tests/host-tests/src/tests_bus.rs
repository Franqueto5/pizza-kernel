//! Tests de host para `EventBus` real (`src/kernel/bus.rs`) y SNTPv4 (`src/net/sntp.rs`).

use crate::kernel::bus::dropped_events;
use crate::kernel::{DateTime, Event, new_bus, pop_bus};
use crate::net::sntp;

#[test]
fn event_bus_fifo_capacity_and_drop_counter() {
    let mut bus = new_bus();
    assert_eq!(dropped_events(), 0);

    // Llenar exactamente los 64 slots + 5 extras que deben descartarse y contarse
    for i in 0..69u32 {
        bus.emit(Event::Ping(i));
    }
    assert_eq!(dropped_events(), 5);

    // Verificar orden FIFO estricto de los primeros 64 eventos
    for expected in 0..64u32 {
        assert_eq!(pop_bus(&mut bus), Some(Event::Ping(expected)));
    }
    assert_eq!(pop_bus(&mut bus), None);
}

#[test]
fn sntp_encode_decode_timezone_and_leap_year_calendar() {
    let mut req = [0u8; sntp::SNTP_PACKET_LEN];
    let tok = sntp::encode_request(12_345, 7, &mut req);
    assert_eq!(req[0], 0x23);

    // Respuesta válida del servidor (2026-12-29 18:17:46 UTC -> unix 1_798_568_266)
    let unix_ts: u64 = 1_798_568_266;
    let ntp_sec = (unix_ts + 2_208_988_800) as u32;
    let mut resp = [0u8; sntp::SNTP_PACKET_LEN];
    resp[0] = 0x24; // LI=0, VN=4, Mode=4 Server
    resp[1] = 2;    // stratum 2
    resp[24..32].copy_from_slice(&tok);
    resp[40..44].copy_from_slice(&ntp_sec.to_be_bytes());
    let (decoded_unix, stratum) = sntp::decode_response(&resp, tok).expect("SNTP OK");
    assert_eq!(decoded_unix, unix_ts as i64);
    assert_eq!(stratum, 2);

    // Originate Timestamp alterado -> rechazado (Err 3)
    let mut bad_tok = resp;
    bad_tok[24] ^= 0xFF;
    assert_eq!(sntp::decode_response(&bad_tok, tok), Err(3));

    // Kiss-o'-Death (LI=3 / stratum=0) -> rechazado (Err 2)
    let mut kod = resp;
    kod[0] = 0xE4;
    assert_eq!(sntp::decode_response(&kod, tok), Err(2));

    // Calendario UTC y UTC-3 + año bisiesto 2024-02-29
    let dt_utc = sntp::unix_to_datetime(unix_ts as i64, 0).unwrap();
    assert_eq!(dt_utc, DateTime { year: 2026, month: 12, day: 29, hour: 18, min: 17, sec: 46 });
    let dt_ar = sntp::unix_to_datetime(unix_ts as i64, -180).unwrap();
    assert_eq!(dt_ar, DateTime { year: 2026, month: 12, day: 29, hour: 15, min: 17, sec: 46 });
    let leap = sntp::unix_to_datetime(1_709_164_800, 0).unwrap(); // 2024-02-29 00:00:00 UTC
    assert_eq!(leap, DateTime { year: 2024, month: 2, day: 29, hour: 0, min: 0, sec: 0 });

    // Parser de husos horarios
    assert_eq!(sntp::parse_tz_offset_min("-3"), Some(-180));
    assert_eq!(sntp::parse_tz_offset_min("UTC+5:30"), Some(330));
    assert_eq!(sntp::parse_tz_offset_min("UTC"), Some(0));
    assert_eq!(sntp::parse_tz_offset_min("+15"), None);
}
