/// Decoder JPEG Baseline DCT (ISO/IEC 10918-1, SOF0) `#![no_std]` sin heap ni `unsafe`.
/// Soporta escala de grises, 4:4:4, 4:2:2, 4:4:0, 4:2:0 e intervalos de reinicio (DRI/RSTm).
/// Salida directa en `[B, G, R]` para el framebuffer MIPI-DSI y futuro reproductor MJPEG.

use super::{ImageInfo, MediaError};

const ZIGZAG: [usize; 64] = [
     0,  1,  8, 16,  9,  2,  3, 10,
    17, 24, 32, 25, 18, 11,  4,  5,
    12, 19, 26, 33, 40, 48, 41, 34,
    27, 20, 13,  6,  7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36,
    29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46,
    53, 60, 61, 54, 47, 55, 62, 63,
];

pub fn matches(raw: &[u8]) -> bool {
    raw.len() >= 4 && raw[0] == 0xFF && raw[1] == 0xD8 && raw[2] == 0xFF
}

#[derive(Clone, Copy)]
struct HuffTable {
    fast: [u16; 256], // (symbol << 8) | bit_len para códigos <= 8 bits
    vals: [u8; 256],
    max_code: [i32; 17],
    val_offset: [i32; 17],
    valid: bool,
}

impl HuffTable {
    const fn empty() -> Self {
        Self {
            fast: [0; 256],
            vals: [0; 256],
            max_code: [-1; 17],
            val_offset: [0; 17],
            valid: false,
        }
    }

    fn build(&mut self, counts: &[u8; 16], symbols: &[u8]) {
        self.fast.fill(0);
        self.max_code.fill(-1);
        self.val_offset.fill(0);
        let total = symbols.len().min(256);
        self.vals[..total].copy_from_slice(&symbols[..total]);

        let mut code = 0i32;
        let mut idx = 0usize;
        for bits in 1..=16usize {
            let cnt = usize::from(counts[bits - 1]);
            if cnt > 0 {
                self.val_offset[bits] = (idx as i32) - code;
                for _ in 0..cnt {
                    if idx < total && bits <= 8 {
                        let shift = 8 - bits;
                        let start = (code as usize) << shift;
                        let end = start + (1usize << shift);
                        let entry = (u16::from(self.vals[idx]) << 8) | (bits as u16);
                        for slot in &mut self.fast[start..end.min(256)] {
                            *slot = entry;
                        }
                    }
                    code += 1;
                    idx += 1;
                }
                self.max_code[bits] = code - 1;
            }
            code <<= 1;
        }
        self.valid = true;
    }
}

#[derive(Clone, Copy)]
struct CompInfo {
    id: u8,
    h: u8,
    v: u8,
    tq: u8,
    td: u8,
    ta: u8,
    dc_pred: i32,
}

impl CompInfo {
    const fn empty() -> Self {
        Self {
            id: 0,
            h: 1,
            v: 1,
            tq: 0,
            td: 0,
            ta: 0,
            dc_pred: 0,
        }
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u32,
    cnt: u8,
    marker: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            pos,
            buf: 0,
            cnt: 0,
            marker: 0,
        }
    }

    #[inline]
    fn fill(&mut self) {
        while self.cnt <= 24 {
            let byte = if self.marker != 0 || self.pos >= self.data.len() {
                0u8
            } else {
                let b = self.data[self.pos];
                self.pos += 1;
                if b == 0xFF {
                    let mut next = 0xFFu8;
                    while self.pos < self.data.len() {
                        next = self.data[self.pos];
                        self.pos += 1;
                        if next != 0xFF {
                            break;
                        }
                    }
                    if next == 0x00 {
                        0xFF
                    } else {
                        self.marker = next;
                        0
                    }
                } else {
                    b
                }
            };
            self.buf |= u32::from(byte) << (24 - self.cnt);
            self.cnt += 8;
        }
    }

    #[inline]
    fn get_bits(&mut self, n: u8) -> u32 {
        if n == 0 {
            return 0;
        }
        self.fill();
        let val = self.buf >> (32 - n);
        self.buf <<= n;
        self.cnt = self.cnt.saturating_sub(n);
        val
    }

    #[inline]
    fn decode_huff(&mut self, tbl: &HuffTable) -> Option<u8> {
        self.fill();
        let top = (self.buf >> 24) as usize;
        let fast = tbl.fast[top];
        if fast != 0 {
            let len = (fast & 0xFF) as u8;
            self.buf <<= len;
            self.cnt = self.cnt.saturating_sub(len);
            return Some((fast >> 8) as u8);
        }
        for bits in 9..=16u8 {
            let code = (self.buf >> (32 - bits)) as i32;
            let max = tbl.max_code[bits as usize];
            if max >= 0 && code <= max {
                self.buf <<= bits;
                self.cnt = self.cnt.saturating_sub(bits);
                let idx = (code + tbl.val_offset[bits as usize]) as usize;
                return tbl.vals.get(idx).copied();
            }
        }
        None
    }

    fn consume_restart(&mut self) {
        self.buf = 0;
        self.cnt = 0;
        if self.marker != 0 {
            self.marker = 0;
            return;
        }
        while self.pos + 1 < self.data.len() {
            if self.data[self.pos] == 0xFF {
                let m = self.data[self.pos + 1];
                if (0xD0..=0xD7).contains(&m) {
                    self.pos += 2;
                    return;
                }
            }
            self.pos += 1;
        }
    }
}

#[inline]
fn extend(val: u32, nbits: u8) -> i32 {
    if nbits == 0 {
        return 0;
    }
    let v = val as i32;
    let thr = 1i32 << (nbits - 1);
    if v < thr {
        v - ((1i32 << nbits) - 1)
    } else {
        v
    }
}

fn decode_block(
    br: &mut BitReader<'_>,
    dc_tbl: &HuffTable,
    ac_tbl: &HuffTable,
    qt: &[i32; 64],
    dc_pred: &mut i32,
    out_px: &mut [u8; 64],
) -> Result<(), MediaError> {
    let mut coef = [0i32; 64];

    // 1) Coeficiente DC
    let s = br.decode_huff(dc_tbl).ok_or(MediaError::Corrupt("Huffman DC invalido"))?;
    let diff = if s > 0 {
        let bits = br.get_bits(s & 0x0F);
        extend(bits, s & 0x0F)
    } else {
        0
    };
    *dc_pred = dc_pred.wrapping_add(diff);
    coef[0] = (*dc_pred).wrapping_mul(qt[0]);

    // 2) Coeficientes AC en orden zigzag
    let mut k = 1usize;
    while k < 64 {
        let rs = br.decode_huff(ac_tbl).ok_or(MediaError::Corrupt("Huffman AC invalido"))?;
        if rs == 0 {
            break; // EOB
        }
        let run = usize::from(rs >> 4);
        let size = rs & 0x0F;
        if size == 0 {
            if run == 15 {
                k += 16; // ZRL (16 ceros seguidos)
                continue;
            }
            break;
        }
        k += run;
        if k >= 64 {
            break;
        }
        let val = extend(br.get_bits(size), size);
        coef[ZIGZAG[k]] = val.wrapping_mul(qt[k]);
        k += 1;
    }

    // 3) IDCT 8x8 en enteros (Loeffler/AAN punto fijo 12-bit)
    idct_8x8(&coef, out_px);
    Ok(())
}

fn idct_8x8(src: &[i32; 64], dst: &mut [u8; 64]) {
    let mut tmp = [0i32; 64];

    // Pasada 1: columnas
    for i in 0..8 {
        let s0 = src[i];
        let s1 = src[i + 8];
        let s2 = src[i + 16];
        let s3 = src[i + 24];
        let s4 = src[i + 32];
        let s5 = src[i + 40];
        let s6 = src[i + 48];
        let s7 = src[i + 56];

        if (s1 | s2 | s3 | s4 | s5 | s6 | s7) == 0 {
            let dc = s0 << 2;
            for r in 0..8 {
                tmp[i + r * 8] = dc;
            }
            continue;
        }

        let p1 = (s2 + s6).wrapping_mul(2217);
        let t2 = p1.wrapping_add(s6.wrapping_mul(-7568));
        let t3 = p1.wrapping_add(s2.wrapping_mul(3135));
        let t0 = (s0 + s4) << 12;
        let t1 = (s0 - s4) << 12;
        let x0 = t0.wrapping_add(t3).wrapping_add(512);
        let x3 = t0.wrapping_sub(t3).wrapping_add(512);
        let x1 = t1.wrapping_add(t2).wrapping_add(512);
        let x2 = t1.wrapping_sub(t2).wrapping_add(512);

        let mut o0 = s7;
        let mut o1 = s5;
        let mut o2 = s3;
        let mut o3 = s1;
        let p3 = o0 + o2;
        let p4 = o1 + o3;
        let p1 = o0 + o3;
        let p2 = o1 + o2;
        let p5 = (p3 + p4).wrapping_mul(4816);
        o0 = o0.wrapping_mul(1223);
        o1 = o1.wrapping_mul(8410);
        o2 = o2.wrapping_mul(12586);
        o3 = o3.wrapping_mul(6149);
        let p1 = p5.wrapping_add(p1.wrapping_mul(-3686));
        let p2 = p5.wrapping_add(p2.wrapping_mul(-10498));
        let p3 = p3.wrapping_mul(-8035);
        let p4 = p4.wrapping_mul(-1598);
        o3 = o3.wrapping_add(p1).wrapping_add(p4);
        o2 = o2.wrapping_add(p2).wrapping_add(p3);
        o1 = o1.wrapping_add(p2).wrapping_add(p4);
        o0 = o0.wrapping_add(p1).wrapping_add(p3);

        tmp[i] = x0.wrapping_add(o3) >> 10;
        tmp[i + 8] = x1.wrapping_add(o2) >> 10;
        tmp[i + 16] = x2.wrapping_add(o1) >> 10;
        tmp[i + 24] = x3.wrapping_add(o0) >> 10;
        tmp[i + 32] = x3.wrapping_sub(o0) >> 10;
        tmp[i + 40] = x2.wrapping_sub(o1) >> 10;
        tmp[i + 48] = x1.wrapping_sub(o2) >> 10;
        tmp[i + 56] = x0.wrapping_sub(o3) >> 10;
    }

    // Pasada 2: filas + desplazamiento +128 y saturación a [0..=255]
    for r in 0..8 {
        let off = r * 8;
        let s0 = tmp[off];
        let s1 = tmp[off + 1];
        let s2 = tmp[off + 2];
        let s3 = tmp[off + 3];
        let s4 = tmp[off + 4];
        let s5 = tmp[off + 5];
        let s6 = tmp[off + 6];
        let s7 = tmp[off + 7];

        if (s1 | s2 | s3 | s4 | s5 | s6 | s7) == 0 {
            let v = (((s0 + 16) >> 5) + 128).clamp(0, 255) as u8;
            dst[off..off + 8].fill(v);
            continue;
        }

        let p1 = (s2 + s6).wrapping_mul(2217);
        let t2 = p1.wrapping_add(s6.wrapping_mul(-7568));
        let t3 = p1.wrapping_add(s2.wrapping_mul(3135));
        let bias = 65536 + (128 << 17);
        let t0 = ((s0 + s4) << 12).wrapping_add(bias);
        let t1 = ((s0 - s4) << 12).wrapping_add(bias);
        let x0 = t0.wrapping_add(t3);
        let x3 = t0.wrapping_sub(t3);
        let x1 = t1.wrapping_add(t2);
        let x2 = t1.wrapping_sub(t2);

        let mut o0 = s7;
        let mut o1 = s5;
        let mut o2 = s3;
        let mut o3 = s1;
        let p3 = o0 + o2;
        let p4 = o1 + o3;
        let p1 = o0 + o3;
        let p2 = o1 + o2;
        let p5 = (p3 + p4).wrapping_mul(4816);
        o0 = o0.wrapping_mul(1223);
        o1 = o1.wrapping_mul(8410);
        o2 = o2.wrapping_mul(12586);
        o3 = o3.wrapping_mul(6149);
        let p1 = p5.wrapping_add(p1.wrapping_mul(-3686));
        let p2 = p5.wrapping_add(p2.wrapping_mul(-10498));
        let p3 = p3.wrapping_mul(-8035);
        let p4 = p4.wrapping_mul(-1598);
        o3 = o3.wrapping_add(p1).wrapping_add(p4);
        o2 = o2.wrapping_add(p2).wrapping_add(p3);
        o1 = o1.wrapping_add(p2).wrapping_add(p4);
        o0 = o0.wrapping_add(p1).wrapping_add(p3);

        dst[off] = (x0.wrapping_add(o3) >> 17).clamp(0, 255) as u8;
        dst[off + 1] = (x1.wrapping_add(o2) >> 17).clamp(0, 255) as u8;
        dst[off + 2] = (x2.wrapping_add(o1) >> 17).clamp(0, 255) as u8;
        dst[off + 3] = (x3.wrapping_add(o0) >> 17).clamp(0, 255) as u8;
        dst[off + 4] = (x3.wrapping_sub(o0) >> 17).clamp(0, 255) as u8;
        dst[off + 5] = (x2.wrapping_sub(o1) >> 17).clamp(0, 255) as u8;
        dst[off + 6] = (x1.wrapping_sub(o2) >> 17).clamp(0, 255) as u8;
        dst[off + 7] = (x0.wrapping_sub(o3) >> 17).clamp(0, 255) as u8;
    }
}

#[inline]
fn ycbcr_to_bgr(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let y = i32::from(y);
    let cb = i32::from(cb) - 128;
    let cr = i32::from(cr) - 128;
    let r = (y + ((91881 * cr + 32768) >> 16)).clamp(0, 255) as u8;
    let g = (y - ((22554 * cb + 46802 * cr - 32768) >> 16)).clamp(0, 255) as u8;
    let b = (y + ((116130 * cb + 32768) >> 16)).clamp(0, 255) as u8;
    [b, g, r]
}

pub fn decode(raw: &[u8], out_bgr: &mut [u8]) -> Result<ImageInfo, MediaError> {
    if !matches(raw) {
        return Err(MediaError::Corrupt("SOI JPEG ausente"));
    }

    let mut qtables = [[1i32; 64]; 4];
    let mut dc_tables = [HuffTable::empty(); 2];
    let mut ac_tables = [HuffTable::empty(); 2];
    let mut comps = [CompInfo::empty(); 3];
    let mut ncomp = 0usize;
    let mut width = 0usize;
    let mut height = 0usize;
    let mut restart_interval = 0usize;

    let mut pos = 2usize;
    let scan_start: usize;

    loop {
        while pos < raw.len() && raw[pos] != 0xFF {
            pos += 1;
        }
        while pos < raw.len() && raw[pos] == 0xFF {
            pos += 1;
        }
        if pos >= raw.len() {
            return Err(MediaError::Corrupt("EOF antes de SOS"));
        }
        let marker = raw[pos];
        pos += 1;

        match marker {
            0xD9 => return Err(MediaError::Corrupt("EOI sin imagen")),
            0xD8 | 0x01 | 0xD0..=0xD7 => continue,
            _ => {}
        }

        if pos + 2 > raw.len() {
            return Err(MediaError::Corrupt("longitud de marcador truncada"));
        }
        let seg_len = usize::from(u16::from_be_bytes([raw[pos], raw[pos + 1]]));
        if seg_len < 2 || pos + seg_len > raw.len() {
            return Err(MediaError::Corrupt("segmento JPEG truncado"));
        }
        let seg_start = pos + 2;
        let seg_end = pos + seg_len;
        pos = seg_end;

        match marker {
            0xDB => {
                // DQT (puede traer varias tablas seguidas)
                let mut p = seg_start;
                while p < seg_end {
                    let info = raw[p];
                    p += 1;
                    let prec = info >> 4;
                    let id = usize::from(info & 0x0F);
                    if id >= 4 {
                        return Err(MediaError::Corrupt("id DQT fuera de rango"));
                    }
                    if prec == 0 {
                        if p + 64 > seg_end {
                            return Err(MediaError::Corrupt("DQT 8-bit truncada"));
                        }
                        for i in 0..64 {
                            qtables[id][i] = i32::from(raw[p + i]);
                        }
                        p += 64;
                    } else if prec == 1 {
                        if p + 128 > seg_end {
                            return Err(MediaError::Corrupt("DQT 16-bit truncada"));
                        }
                        for i in 0..64 {
                            qtables[id][i] = i32::from(u16::from_be_bytes([raw[p + i * 2], raw[p + i * 2 + 1]]));
                        }
                        p += 128;
                    } else {
                        return Err(MediaError::Unsupported("precision DQT no soportada"));
                    }
                }
            }
            0xC4 => {
                // DHT (puede traer varias tablas seguidas)
                let mut p = seg_start;
                while p < seg_end {
                    if p + 17 > seg_end {
                        return Err(MediaError::Corrupt("DHT truncada"));
                    }
                    let info = raw[p];
                    let tc = info >> 4;
                    let th = usize::from(info & 0x0F);
                    let mut counts = [0u8; 16];
                    counts.copy_from_slice(&raw[p + 1..p + 17]);
                    p += 17;
                    let sum: usize = counts.iter().map(|&c| usize::from(c)).sum();
                    if p + sum > seg_end {
                        return Err(MediaError::Corrupt("simbolos DHT truncados"));
                    }
                    if th < 2 {
                        if tc == 0 {
                            dc_tables[th].build(&counts, &raw[p..p + sum]);
                        } else if tc == 1 {
                            ac_tables[th].build(&counts, &raw[p..p + sum]);
                        }
                    }
                    p += sum;
                }
            }
            0xDD => {
                if seg_end - seg_start >= 2 {
                    restart_interval = usize::from(u16::from_be_bytes([raw[seg_start], raw[seg_start + 1]]));
                }
            }
            0xC2 => {
                return Err(MediaError::Unsupported(
                    "JPEG progresivo (SOF2) aun no soportado (usa Baseline SOF0 o BMP)",
                ));
            }
            0xC0 => {
                // SOF0: Baseline DCT
                if seg_end - seg_start < 6 {
                    return Err(MediaError::Corrupt("SOF0 truncado"));
                }
                if raw[seg_start] != 8 {
                    return Err(MediaError::Unsupported("solo JPEG 8-bit por componente"));
                }
                height = usize::from(u16::from_be_bytes([raw[seg_start + 1], raw[seg_start + 2]]));
                width = usize::from(u16::from_be_bytes([raw[seg_start + 3], raw[seg_start + 4]]));
                ncomp = usize::from(raw[seg_start + 5]);
                if width == 0 || height == 0 || (ncomp != 1 && ncomp != 3) {
                    return Err(MediaError::Unsupported("solo JPEG gris (1) o YCbCr (3)"));
                }
                if seg_start + 6 + ncomp * 3 > seg_end {
                    return Err(MediaError::Corrupt("componentes SOF0 truncados"));
                }
                for i in 0..ncomp {
                    let base = seg_start + 6 + i * 3;
                    let hv = raw[base + 1];
                    let h = hv >> 4;
                    let v = hv & 0x0F;
                    if h == 0 || v == 0 || h > 2 || v > 2 {
                        return Err(MediaError::Unsupported("subsampling JPEG > 2x2 no soportado"));
                    }
                    let tq = raw[base + 2];
                    if tq >= 4 {
                        return Err(MediaError::Corrupt("tabla Q fuera de rango"));
                    }
                    comps[i] = CompInfo {
                        id: raw[base],
                        h,
                        v,
                        tq,
                        td: 0,
                        ta: 0,
                        dc_pred: 0,
                    };
                }
            }
            0xDA => {
                // SOS: Start of Scan
                if width == 0 || height == 0 || ncomp == 0 {
                    return Err(MediaError::Corrupt("SOS antes de SOF0"));
                }
                let ns = usize::from(raw[seg_start]);
                if ns != ncomp || seg_start + 1 + ns * 2 > seg_end {
                    return Err(MediaError::Unsupported("scan JPEG multi-pasada no soportado"));
                }
                for i in 0..ns {
                    let cs = raw[seg_start + 1 + i * 2];
                    let tdta = raw[seg_start + 2 + i * 2];
                    if let Some(c) = comps[..ncomp].iter_mut().find(|c| c.id == cs) {
                        c.td = (tdta >> 4) & 0x01;
                        c.ta = tdta & 0x01;
                    }
                }
                scan_start = pos;
                break;
            }
            _ => {}
        }
    }

    let total_bgr = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(3))
        .ok_or(MediaError::TooLarge)?;
    if total_bgr > out_bgr.len() {
        return Err(MediaError::TooLarge);
    }

    for c in &comps[..ncomp] {
        if !dc_tables[usize::from(c.td)].valid || !ac_tables[usize::from(c.ta)].valid {
            return Err(MediaError::Corrupt("tabla Huffman faltante"));
        }
    }

    let max_h = comps[..ncomp].iter().map(|c| usize::from(c.h)).max().unwrap_or(1);
    let max_v = comps[..ncomp].iter().map(|c| usize::from(c.v)).max().unwrap_or(1);
    let mcu_w = max_h * 8;
    let mcu_h = max_v * 8;
    let mcus_x = (width + mcu_w - 1) / mcu_w;
    let mcus_y = (height + mcu_h - 1) / mcu_h;

    let mut br = BitReader::new(raw, scan_start);
    let mut blocks = [[[0u8; 64]; 4]; 3]; // hasta 4 bloques (2x2) por componente
    let mut mcu_idx = 0usize;

    for my in 0..mcus_y {
        for mx in 0..mcus_x {
            if restart_interval > 0 && mcu_idx > 0 && (mcu_idx % restart_interval) == 0 {
                br.consume_restart();
                for c in &mut comps[..ncomp] {
                    c.dc_pred = 0;
                }
            }

            for ci in 0..ncomp {
                let c = &mut comps[ci];
                let count = usize::from(c.h) * usize::from(c.v);
                let dc_t = &dc_tables[usize::from(c.td)];
                let ac_t = &ac_tables[usize::from(c.ta)];
                let qt = &qtables[usize::from(c.tq)];
                for b in 0..count {
                    decode_block(&mut br, dc_t, ac_t, qt, &mut c.dc_pred, &mut blocks[ci][b])?;
                }
            }

            let base_x = mx * mcu_w;
            let base_y = my * mcu_h;
            let lim_x = mcu_w.min(width - base_x);
            let lim_y = mcu_h.min(height - base_y);

            for dy in 0..lim_y {
                let row_off = (base_y + dy) * width * 3 + base_x * 3;
                if ncomp == 1 {
                    let blk_row = (dy / 8) * usize::from(comps[0].h);
                    let py = dy & 7;
                    for dx in 0..lim_x {
                        let yv = blocks[0][blk_row + (dx / 8)][py * 8 + (dx & 7)];
                        let o = row_off + dx * 3;
                        out_bgr[o] = yv;
                        out_bgr[o + 1] = yv;
                        out_bgr[o + 2] = yv;
                    }
                } else {
                    let y_h = usize::from(comps[0].h);
                    let y_v = usize::from(comps[0].v);
                    let cb_h = usize::from(comps[1].h);
                    let cb_v = usize::from(comps[1].v);
                    let cr_h = usize::from(comps[2].h);
                    let cr_v = usize::from(comps[2].v);

                    let y_cy = (dy * y_v) / max_v;
                    let cb_cy = (dy * cb_v) / max_v;
                    let cr_cy = (dy * cr_v) / max_v;

                    let y_br = (y_cy / 8) * y_h;
                    let cb_br = (cb_cy / 8) * cb_h;
                    let cr_br = (cr_cy / 8) * cr_h;

                    let y_py = (y_cy & 7) * 8;
                    let cb_py = (cb_cy & 7) * 8;
                    let cr_py = (cr_cy & 7) * 8;

                    for dx in 0..lim_x {
                        let y_cx = (dx * y_h) / max_h;
                        let cb_cx = (dx * cb_h) / max_h;
                        let cr_cx = (dx * cr_h) / max_h;

                        let yv = blocks[0][y_br + (y_cx / 8)][y_py + (y_cx & 7)];
                        let cb = blocks[1][cb_br + (cb_cx / 8)][cb_py + (cb_cx & 7)];
                        let cr = blocks[2][cr_br + (cr_cx / 8)][cr_py + (cr_cx & 7)];

                        let bgr = ycbcr_to_bgr(yv, cb, cr);
                        let o = row_off + dx * 3;
                        out_bgr[o] = bgr[0];
                        out_bgr[o + 1] = bgr[1];
                        out_bgr[o + 2] = bgr[2];
                    }
                }
            }
            mcu_idx += 1;
        }
    }

    Ok(ImageInfo {
        width: width as u16,
        height: height as u16,
        format: "JPEG",
    })
}