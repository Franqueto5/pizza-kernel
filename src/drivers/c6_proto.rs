/// Codec Protobuf minimalista `#![no_std]` para `rpc_v2.proto` de `esp-hosted-mcu` (v2.x).
/// Sin dependencias externas, sin `unsafe` y sin asignaciones en heap.

pub const RPC_TYPE_REQ: u32 = 1;
pub const RPC_TYPE_RESP: u32 = 2;
pub const RPC_TYPE_EVENT: u32 = 3;
pub const RPC_REQ_WIFI_SET_PS: u32 = 270;
pub const RPC_RESP_WIFI_SET_PS: u32 = 526;
pub const WIFI_PS_NONE: u32 = 0;

// IDs exactos de `enum RpcId` en `rpc_v2.proto` (idénticos al número de campo en `oneof payload`)
pub const RPC_REQ_GET_MAC: u32 = 257;
pub const RPC_REQ_SET_WIFI_MODE: u32 = 260;
pub const RPC_REQ_WIFI_INIT: u32 = 278;
pub const RPC_REQ_WIFI_START: u32 = 280;
pub const RPC_REQ_WIFI_CONNECT: u32 = 282;
pub const RPC_REQ_WIFI_DISCONNECT: u32 = 283;
pub const RPC_REQ_WIFI_SET_CONFIG: u32 = 284;
pub const RPC_REQ_WIFI_SCAN_START: u32 = 286;
pub const RPC_REQ_WIFI_SCAN_GET_AP_NUM: u32 = 288;
pub const RPC_REQ_WIFI_SCAN_GET_AP_RECORDS: u32 = 289;
pub const RPC_REQ_WIFI_STA_GET_AP_INFO: u32 = 294;
pub const RPC_REQ_WIFI_GET_COUNTRY: u32 = 304;
pub const RPC_RESP_WIFI_GET_COUNTRY: u32 = 560;
pub const RPC_EVENT_WIFI_NO_ARGS: u32 = 773;

pub const RPC_RESP_GET_MAC: u32 = 513;
pub const RPC_RESP_SET_WIFI_MODE: u32 = 516;
pub const RPC_RESP_WIFI_INIT: u32 = 534;
pub const RPC_RESP_WIFI_START: u32 = 536;
pub const RPC_RESP_WIFI_CONNECT: u32 = 538;
pub const RPC_RESP_WIFI_DISCONNECT: u32 = 539;
pub const RPC_RESP_WIFI_SET_CONFIG: u32 = 540;
pub const RPC_RESP_WIFI_SCAN_START: u32 = 542;
pub const RPC_RESP_WIFI_SCAN_GET_AP_NUM: u32 = 544;
pub const RPC_RESP_WIFI_SCAN_GET_AP_RECORDS: u32 = 545;
pub const RPC_RESP_WIFI_STA_GET_AP_INFO: u32 = 550;

pub const RPC_EVENT_STA_SCAN_DONE: u32 = 774;
pub const RPC_EVENT_STA_CONNECTED: u32 = 775;
pub const RPC_EVENT_STA_DISCONNECTED: u32 = 776;

pub const WIFI_MODE_STA: u32 = 1;
pub const WIFI_IF_STA: u32 = 0;

// --- Escritor Protobuf sobre slice fijo ---

pub struct PbWriter<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> PbWriter<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub fn len(&self) -> usize {
        self.pos
    }

    fn write_varint(&mut self, mut val: u64) {
        loop {
            if self.pos >= self.buf.len() {
                return;
            }
            let mut b = (val & 0x7F) as u8;
            val >>= 7;
            if val != 0 {
                b |= 0x80;
            }
            self.buf[self.pos] = b;
            self.pos += 1;
            if val == 0 {
                break;
            }
        }
    }

    pub fn write_tag(&mut self, field: u32, wire_type: u32) {
        self.write_varint(((field as u64) << 3) | (wire_type as u64));
    }

    pub fn write_u32(&mut self, field: u32, val: u32) {
        self.write_tag(field, 0);
        self.write_varint(val as u64);
    }

    pub fn write_bytes(&mut self, field: u32, data: &[u8]) {
        self.write_tag(field, 2);
        self.write_varint(data.len() as u64);
        let take = data.len().min(self.buf.len().saturating_sub(self.pos));
        self.buf[self.pos..self.pos + take].copy_from_slice(&data[..take]);
        self.pos += take;
    }
}

// --- Lector Protobuf zero-copy ---

pub struct PbReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> PbReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn read_varint(&mut self) -> Option<u64> {
        let mut out = 0u64;
        let mut shift = 0u32;
        while self.pos < self.data.len() && shift < 64 {
            let b = self.data[self.pos];
            self.pos += 1;
            out |= u64::from(b & 0x7F) << shift;
            if (b & 0x80) == 0 {
                return Some(out);
            }
            shift += 7;
        }
        None
    }

    pub fn next_tag(&mut self) -> Option<(u32, u32)> {
        if self.pos >= self.data.len() {
            return None;
        }
        let tag = self.read_varint()?;
        Some(((tag >> 3) as u32, (tag & 0x07) as u32))
    }

    pub fn read_bytes(&mut self) -> Option<&'a [u8]> {
        let len = self.read_varint()? as usize;
        if self.pos + len > self.data.len() {
            self.pos = self.data.len();
            return None;
        }
        let s = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Some(s)
    }

    pub fn skip(&mut self, wire_type: u32) -> bool {
        match wire_type {
            0 => self.read_varint().is_some(),
            1 => {
                if self.pos + 8 <= self.data.len() {
                    self.pos += 8;
                    true
                } else {
                    false
                }
            }
            2 => self.read_bytes().is_some(),
            5 => {
                if self.pos + 4 <= self.data.len() {
                    self.pos += 4;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }
}

// --- Estructuras decodificadas ---

pub struct RpcEnvelope<'a> {
    pub msg_type: u32,
    pub msg_id: u32,
    pub uid: u32,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy)]
pub struct ApRecord {
    pub ssid: [u8; 32],
    pub ssid_len: u8,
    pub bssid: [u8; 6],
    pub channel: u8,
    pub rssi: i8,
    pub authmode: u8,
}

impl ApRecord {
    pub const fn empty() -> Self {
        Self {
            ssid: [0; 32],
            ssid_len: 0,
            bssid: [0; 6],
            channel: 0,
            rssi: -127,
            authmode: 0,
        }
    }

    pub fn ssid_str(&self) -> &str {
        let n = (self.ssid_len as usize).min(self.ssid.len());
        core::str::from_utf8(&self.ssid[..n]).unwrap_or("<bin>")
    }
}

pub fn authmode_name(mode: u8) -> &'static str {
    match mode {
        0 => "OPEN",
        1 => "WEP",
        2 => "WPA",
        3 => "WPA2",
        4 => "WPA/2",
        5 => "ENT",
        6 => "WPA3",
        7 => "WPA2/3",
        _ => "OTHER",
    }
}

// --- Encoders de requests RPC ---

pub fn encode_rpc_req(out: &mut [u8], msg_id: u32, uid: u32, body: &[u8]) -> usize {
    let mut w = PbWriter::new(out);
    w.write_u32(1, RPC_TYPE_REQ);
    w.write_u32(2, msg_id);
    w.write_u32(3, uid);
    w.write_bytes(msg_id, body);
    w.len()
}

pub fn encode_get_mac(out: &mut [u8], uid: u32, mode: u32) -> usize {
    let mut sub = [0u8; 8];
    let mut sw = PbWriter::new(&mut sub);
    sw.write_u32(1, mode);
    let slen = sw.len();
    encode_rpc_req(out, RPC_REQ_GET_MAC, uid, &sub[..slen])
}

pub fn encode_wifi_init(out: &mut [u8], uid: u32) -> usize {
    // Valores estándar de WIFI_INIT_CONFIG_DEFAULT() en ESP-IDF (incluye magic=0x1F2F3F4F)
    let mut cfg = [0u8; 96];
    let mut cw = PbWriter::new(&mut cfg);
    cw.write_u32(1, 10);  // static_rx_buf_num
    cw.write_u32(2, 32);  // dynamic_rx_buf_num
    cw.write_u32(3, 1);   // tx_buf_type (dynamic)
    cw.write_u32(5, 32);  // dynamic_tx_buf_num
    cw.write_u32(8, 1);   // ampdu_rx_enable
    cw.write_u32(9, 1);   // ampdu_tx_enable
    cw.write_u32(11, 1);  // nvs_enable
    cw.write_u32(13, 6);  // rx_ba_win
    cw.write_u32(15, 752); // beacon_max_len
    cw.write_u32(16, 32); // mgmt_sbuf_num
    cw.write_u32(20, 0x1F2F_3F4F); // WIFI_INIT_CONFIG_MAGIC
    cw.write_u32(21, 1);  // rx_mgmt_buf_type
    cw.write_u32(22, 5);  // rx_mgmt_buf_num
    cw.write_u32(19, 7);  // espnow_max_encrypt_num
    cw.write_u32(23, 3);  // tx_hetb_queue_num (Wi-Fi 6 / ESP32-C6)
    let clen = cw.len();

    let mut req = [0u8; 104];
    let mut rw = PbWriter::new(&mut req);
    rw.write_bytes(1, &cfg[..clen]);
    let rlen = rw.len();
    encode_rpc_req(out, RPC_REQ_WIFI_INIT, uid, &req[..rlen])
}

pub fn encode_set_wifi_mode(out: &mut [u8], uid: u32, mode: u32) -> usize {
    let mut sub = [0u8; 8];
    let mut sw = PbWriter::new(&mut sub);
    sw.write_u32(1, mode);
    let slen = sw.len();
    encode_rpc_req(out, RPC_REQ_SET_WIFI_MODE, uid, &sub[..slen])
}

pub fn encode_set_ps(out: &mut [u8], uid: u32, ps_type: u32) -> usize {
    let mut sub = [0u8; 8];
    let mut sw = PbWriter::new(&mut sub);
    sw.write_u32(1, ps_type);
    let slen = sw.len();
    encode_rpc_req(out, RPC_REQ_WIFI_SET_PS, uid, &sub[..slen])
}

pub fn encode_scan_start(out: &mut [u8], uid: u32, block: bool) -> usize {
    let mut act = [0u8; 12];
    let mut aw = PbWriter::new(&mut act);
    aw.write_u32(1, 120); // active.min = 120 ms
    aw.write_u32(2, 300); // active.max = 300 ms
    let alen = aw.len();

    let mut st = [0u8; 24];
    let mut stw = PbWriter::new(&mut st);
    stw.write_bytes(1, &act[..alen]); // scan_time.active
    stw.write_u32(2, 360);            // scan_time.passive = 360 ms
    let stlen = stw.len();

    let mut cfg = [0u8; 40];
    let mut cw = PbWriter::new(&mut cfg);
    cw.write_u32(3, 0);               // channel = 0 (todos)
    cw.write_u32(4, 1);               // show_hidden = true
    cw.write_u32(5, 0);               // scan_type = ACTIVE
    cw.write_bytes(6, &st[..stlen]);  // scan_time
    cw.write_u32(7, 30);              // home_chan_dwell_time = 30 ms
    let clen = cw.len();

    let mut sub = [0u8; 56];
    let mut sw = PbWriter::new(&mut sub);
    sw.write_bytes(1, &cfg[..clen]);  // config
    if block {
        sw.write_u32(2, 1);           // block
    }
    sw.write_u32(3, 1);               // config_set = 1
    let slen = sw.len();
    encode_rpc_req(out, RPC_REQ_WIFI_SCAN_START, uid, &sub[..slen])
}

pub fn encode_scan_get_records(out: &mut [u8], uid: u32, number: u32) -> usize {
    let mut sub = [0u8; 8];
    let mut sw = PbWriter::new(&mut sub);
    sw.write_u32(1, number);
    let slen = sw.len();
    encode_rpc_req(out, RPC_REQ_WIFI_SCAN_GET_AP_RECORDS, uid, &sub[..slen])
}

pub fn encode_set_sta_config(out: &mut [u8], uid: u32, ssid: &str, pwd: &str) -> usize {
    let mut sta = [0u8; 112];
    let mut stw = PbWriter::new(&mut sta);
    stw.write_bytes(1, ssid.as_bytes());
    if !pwd.is_empty() {
        stw.write_bytes(2, pwd.as_bytes());
    }
    let stlen = stw.len();

    let mut wcfg = [0u8; 120];
    let mut wcw = PbWriter::new(&mut wcfg);
    wcw.write_bytes(2, &sta[..stlen]); // wifi_config.sta = 2
    let wclen = wcw.len();

    let mut req = [0u8; 132];
    let mut rw = PbWriter::new(&mut req);
    rw.write_u32(1, WIFI_IF_STA);
    rw.write_bytes(2, &wcfg[..wclen]);
    let rlen = rw.len();
    encode_rpc_req(out, RPC_REQ_WIFI_SET_CONFIG, uid, &req[..rlen])
}

// --- Decoders de respuestas y eventos RPC ---

pub fn decode_rpc_envelope(data: &[u8]) -> Option<RpcEnvelope<'_>> {
    let mut r = PbReader::new(data);
    let mut msg_type = 0u32;
    let mut msg_id = 0u32;
    let mut uid = 0u32;
    let mut payload: &[u8] = &[];

    while let Some((field, wt)) = r.next_tag() {
        match (field, wt) {
            (1, 0) => msg_type = r.read_varint()? as u32,
            (2, 0) => msg_id = r.read_varint()? as u32,
            (3, 0) => uid = r.read_varint()? as u32,
            (f, 2) if f >= 256 => payload = r.read_bytes()?,
            _ => {
                if !r.skip(wt) {
                    break;
                }
            }
        }
    }
    if msg_type == 0 || msg_id == 0 {
        return None;
    }
    Some(RpcEnvelope {
        msg_type,
        msg_id,
        uid,
        payload,
    })
}

/// Decodifica el campo `int32 resp = 1` común a casi todas las respuestas RPC.
pub fn decode_resp_field1(data: &[u8]) -> i32 {
    let mut r = PbReader::new(data);
    while let Some((field, wt)) = r.next_tag() {
        if field == 1 && wt == 0 {
            return r.read_varint().unwrap_or(0) as i32;
        }
        if !r.skip(wt) {
            break;
        }
    }
    0
}

/// Decodifica `Rpc_Resp_GetMacAddress` (field 1=mac bytes, field 2=resp).
pub fn decode_get_mac(data: &[u8]) -> (i32, [u8; 20], usize) {
    let mut r = PbReader::new(data);
    let mut resp = 0i32;
    let mut mac = [0u8; 20];
    let mut len = 0usize;
    while let Some((field, wt)) = r.next_tag() {
        match (field, wt) {
            (1, 2) => {
                if let Some(b) = r.read_bytes() {
                    let n = b.len().min(mac.len());
                    mac[..n].copy_from_slice(&b[..n]);
                    len = n;
                }
            }
            (2, 0) => resp = r.read_varint().unwrap_or(0) as i32,
            _ => {
                if !r.skip(wt) {
                    break;
                }
            }
        }
    }
    (resp, mac, len)
}

/// Decodifica `Rpc_Resp_WifiScanGetApNum` (field 1=resp, field 2=number).
pub fn decode_scan_ap_num(data: &[u8]) -> (i32, u32) {
    let mut r = PbReader::new(data);
    let mut resp = 0i32;
    let mut num = 0u32;
    while let Some((field, wt)) = r.next_tag() {
        match (field, wt) {
            (1, 0) => resp = r.read_varint().unwrap_or(0) as i32,
            (2, 0) => num = r.read_varint().unwrap_or(0) as u32,
            _ => {
                if !r.skip(wt) {
                    break;
                }
            }
        }
    }
    (resp, num)
}

pub fn decode_ap_record(data: &[u8]) -> ApRecord {
    let mut rec = ApRecord::empty();
    let mut r = PbReader::new(data);
    while let Some((field, wt)) = r.next_tag() {
        match (field, wt) {
            (1, 2) => {
                if let Some(b) = r.read_bytes() {
                    let n = b.len().min(6);
                    rec.bssid[..n].copy_from_slice(&b[..n]);
                }
            }
            (2, 2) => {
                if let Some(b) = r.read_bytes() {
                    let real_len = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                    let n = real_len.min(rec.ssid.len());
                    rec.ssid[..n].copy_from_slice(&b[..n]);
                    rec.ssid_len = n as u8;
                }
            }
            (3, 0) => rec.channel = r.read_varint().unwrap_or(0) as u8,
            (5, 0) => rec.rssi = (r.read_varint().unwrap_or(0) as i32).clamp(-127, 0) as i8,
            (6, 0) => rec.authmode = r.read_varint().unwrap_or(0) as u8,
            _ => {
                if !r.skip(wt) {
                    break;
                }
            }
        }
    }
    rec
}

/// Decodifica `Rpc_Resp_WifiScanGetApRecords` (1=resp, 3=repeated wifi_ap_record).
pub fn decode_scan_records(data: &[u8], out: &mut [ApRecord]) -> (i32, usize) {
    let mut r = PbReader::new(data);
    let mut resp = 0i32;
    let mut count = 0usize;
    while let Some((field, wt)) = r.next_tag() {
        match (field, wt) {
            (1, 0) => resp = r.read_varint().unwrap_or(0) as i32,
            (3, 2) => {
                if let Some(sub) = r.read_bytes() {
                    if count < out.len() {
                        out[count] = decode_ap_record(sub);
                        count += 1;
                    }
                }
            }
            _ => {
                if !r.skip(wt) {
                    break;
                }
            }
        }
    }
    (resp, count)
}

/// Decodifica `Rpc_Resp_WifiStaGetApInfo` (1=resp, 2=wifi_ap_record).
pub fn decode_sta_ap_info(data: &[u8]) -> (i32, ApRecord) {
    let mut r = PbReader::new(data);
    let mut resp = 0i32;
    let mut rec = ApRecord::empty();
    while let Some((field, wt)) = r.next_tag() {
        match (field, wt) {
            (1, 0) => resp = r.read_varint().unwrap_or(0) as i32,
            (2, 2) => {
                if let Some(sub) = r.read_bytes() {
                    rec = decode_ap_record(sub);
                }
            }
            _ => {
                if !r.skip(wt) {
                    break;
                }
            }
        }
    }
    (resp, rec)
}

/// Decodifica `Rpc_Event_StaConnected` (field 2 = wifi_event_sta_connected).
pub fn decode_event_connected(data: &[u8]) -> (ApRecord, u32) {
    let mut rec = ApRecord::empty();
    let mut aid = 0u32;
    let mut outer = PbReader::new(data);
    while let Some((f, wt)) = outer.next_tag() {
        if f == 2 && wt == 2 {
            if let Some(sub) = outer.read_bytes() {
                let mut r = PbReader::new(sub);
                while let Some((sf, swt)) = r.next_tag() {
                    match (sf, swt) {
                        (1, 2) => {
                            if let Some(b) = r.read_bytes() {
                                let real_len = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                                let n = real_len.min(rec.ssid.len());
                                rec.ssid[..n].copy_from_slice(&b[..n]);
                                rec.ssid_len = n as u8;
                            }
                        }
                        (3, 2) => {
                            if let Some(b) = r.read_bytes() {
                                let n = b.len().min(6);
                                rec.bssid[..n].copy_from_slice(&b[..n]);
                            }
                        }
                        (4, 0) => rec.channel = r.read_varint().unwrap_or(0) as u8,
                        (5, 0) => rec.authmode = r.read_varint().unwrap_or(0) as u8,
                        (6, 0) => aid = r.read_varint().unwrap_or(0) as u32,
                        _ => {
                            if !r.skip(swt) {
                                break;
                            }
                        }
                    }
                }
            }
        } else if !outer.skip(wt) {
            break;
        }
    }
    (rec, aid)
}

/// Decodifica `Rpc_Event_StaDisconnected` (field 2 = wifi_event_sta_disconnected -> 4=reason, 5=rssi).
pub fn decode_event_disconnected(data: &[u8]) -> (u32, i8) {
    let mut reason = 0u32;
    let mut rssi = 0i8;
    let mut outer = PbReader::new(data);
    while let Some((f, wt)) = outer.next_tag() {
        if f == 2 && wt == 2 {
            if let Some(sub) = outer.read_bytes() {
                let mut r = PbReader::new(sub);
                while let Some((sf, swt)) = r.next_tag() {
                    match (sf, swt) {
                        (4, 0) => reason = r.read_varint().unwrap_or(0) as u32,
                        (5, 0) => rssi = (r.read_varint().unwrap_or(0) as i32).clamp(-127, 0) as i8,
                        _ => {
                            if !r.skip(swt) {
                                break;
                            }
                        }
                    }
                }
            }
        } else if !outer.skip(wt) {
            break;
        }
    }
    (reason, rssi)
}

/// Decodifica `Rpc_Resp_WifiGetCountry` -> `(resp, cc, schan, nchan, max_tx_power)`.
pub fn decode_country(data: &[u8]) -> (i32, [u8; 3], u8, u8, i8) {
    let mut resp = 0i32;
    let mut cc = [0u8; 3];
    let mut schan = 0u8;
    let mut nchan = 0u8;
    let mut tx_pwr = 0i8;
    let mut outer = PbReader::new(data);
    while let Some((f, wt)) = outer.next_tag() {
        match (f, wt) {
            (1, 0) => resp = outer.read_varint().unwrap_or(0) as i32,
            (2, 2) => {
                if let Some(sub) = outer.read_bytes() {
                    let mut r = PbReader::new(sub);
                    while let Some((sf, swt)) = r.next_tag() {
                        match (sf, swt) {
                            (1, 2) => {
                                if let Some(b) = r.read_bytes() {
                                    let n = b.len().min(3);
                                    cc[..n].copy_from_slice(&b[..n]);
                                }
                            }
                            (2, 0) => schan = r.read_varint().unwrap_or(0) as u8,
                            (3, 0) => nchan = r.read_varint().unwrap_or(0) as u8,
                            (4, 0) => tx_pwr = r.read_varint().unwrap_or(0) as i8,
                            _ => {
                                if !r.skip(swt) {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            _ => {
                if !outer.skip(wt) {
                    break;
                }
            }
        }
    }
    (resp, cc, schan, nchan, tx_pwr)
}

/// Decodifica `Rpc_Event_StaScanDone` -> `(status, number, scan_id)`.
pub fn decode_event_scan_done(data: &[u8]) -> (u32, u32, u32) {
    let mut status = 0u32;
    let mut number = 0u32;
    let mut scan_id = 0u32;
    let mut outer = PbReader::new(data);
    while let Some((f, wt)) = outer.next_tag() {
        if f == 2 && wt == 2 {
            if let Some(sub) = outer.read_bytes() {
                let mut r = PbReader::new(sub);
                while let Some((sf, swt)) = r.next_tag() {
                    match (sf, swt) {
                        (1, 0) => status = r.read_varint().unwrap_or(0) as u32,
                        (2, 0) => number = r.read_varint().unwrap_or(0) as u32,
                        (3, 0) => scan_id = r.read_varint().unwrap_or(0) as u32,
                        _ => {
                            if !r.skip(swt) {
                                break;
                            }
                        }
                    }
                }
            }
        } else if !outer.skip(wt) {
            break;
        }
    }
    (status, number, scan_id)
}

/// Decodifica `Rpc_Event_WifiEventNoArgs` -> `event_id` (2=STA_START, 3=STA_STOP).
pub fn decode_event_no_args(data: &[u8]) -> i32 {
    let mut r = PbReader::new(data);
    while let Some((f, wt)) = r.next_tag() {
        if f == 2 && wt == 0 {
            return r.read_varint().unwrap_or(0) as i32;
        }
        if !r.skip(wt) {
            break;
        }
    }
    -1
}