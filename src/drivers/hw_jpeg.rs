//! Driver bare-metal del decodificador JPEG por hardware + 2D-DMA (ESP32-P4 v1.3 / eco2).
//!
//! - MMIO directo con direcciones y offsets oficiales de silicio v1 (`reg_base.h`, `jpeg_reg.h`, `dma2d_reg.h`).
//! - 2D-DMA TX CH0: 1D lineal desde el marcador `0xFF 0xDA` (SOS) del bitstream en PSRAM.
//! - 2D-DMA RX CH0: 2D multi-bloque con reorder + CSC YUV→RGB888 BT.601 y `post_scramble = 0`
//!   (orden `[B, G, R]` nativo de nuestro `Display`).
//! - Soporta Baseline DCT (SOF0) 3 componentes YUV420 / YUV422 / YUV444. En casos fuera de rango
//!   devuelve `HwJpegError::Unsupported` para fallback transparente al decoder SW.

use core::sync::atomic::{AtomicBool, Ordering, compiler_fence};
use esp_hal::peripherals::HP_SYS_CLKRST;

use crate::platform::system;

const CACHE_MAP_DATA: u32 = (1 << 4) | (1 << 5); // L1 DCache + L2 Cache (sin tocar ICache)
const DMA2D_MAX_14BIT: u32 = 0x3FFF;
const DECODE_TIMEOUT_MS: u64 = 150;

// Direcciones base ESP32-P4 (soc/reg_base.h)
const JPEG_BASE: usize = 0x5008_6000;
const DMA2D_BASE: usize = 0x5008_8000;

// Offsets JPEG (soc/jpeg_reg.h v1)
const JPEG_CONFIG: usize = JPEG_BASE + 0x00;
const JPEG_DQT_INFO: usize = JPEG_BASE + 0x04;
const JPEG_PIC_SIZE: usize = JPEG_BASE + 0x08;
const JPEG_T0QNR: usize = JPEG_BASE + 0x10;
const JPEG_T1QNR: usize = JPEG_BASE + 0x14;
const JPEG_T2QNR: usize = JPEG_BASE + 0x18;
const JPEG_T3QNR: usize = JPEG_BASE + 0x1C;
const JPEG_DECODE_CONF: usize = JPEG_BASE + 0x20;
const JPEG_C0: usize = JPEG_BASE + 0x24;
const JPEG_C1: usize = JPEG_BASE + 0x28;
const JPEG_C2: usize = JPEG_BASE + 0x2C;
const JPEG_INT_RAW: usize = JPEG_BASE + 0x38;
const JPEG_INT_CLR: usize = JPEG_BASE + 0x44;
const JPEG_DHT_TOTLEN_DC0: usize = JPEG_BASE + 0x58;
const JPEG_DHT_VAL_DC0: usize = JPEG_BASE + 0x5C;
const JPEG_DHT_TOTLEN_AC0: usize = JPEG_BASE + 0x60;
const JPEG_DHT_VAL_AC0: usize = JPEG_BASE + 0x64;
const JPEG_DHT_TOTLEN_DC1: usize = JPEG_BASE + 0x68;
const JPEG_DHT_VAL_DC1: usize = JPEG_BASE + 0x6C;
const JPEG_DHT_TOTLEN_AC1: usize = JPEG_BASE + 0x70;
const JPEG_DHT_VAL_AC1: usize = JPEG_BASE + 0x74;
const JPEG_DHT_CODEMIN_DC0: usize = JPEG_BASE + 0x78;
const JPEG_DHT_CODEMIN_AC0: usize = JPEG_BASE + 0x7C;
const JPEG_DHT_CODEMIN_DC1: usize = JPEG_BASE + 0x80;
const JPEG_DHT_CODEMIN_AC1: usize = JPEG_BASE + 0x84;

const JPEG_CFG_START: u32 = 1 << 1;
const JPEG_CFG_QNR_FIFO_SEL: u32 = 1 << 8;
const JPEG_CFG_DHT_FIFO_EN: u32 = 1 << 15;
const JPEG_CFG_SOFT_RST: u32 = 1 << 24;
const JPEG_CFG_MODE_DEC: u32 = 1 << 31;

// Offsets DMA2D TX CH0 / RX CH0 / Globales (soc/dma2d_reg.h v1)
const DMA2D_OUT_CONF0_CH0: usize = DMA2D_BASE + 0x000;
const DMA2D_OUT_INT_CLR_CH0: usize = DMA2D_BASE + 0x010;
const DMA2D_OUT_LINK_CONF_CH0: usize = DMA2D_BASE + 0x01C;
const DMA2D_OUT_LINK_ADDR_CH0: usize = DMA2D_BASE + 0x020;
const DMA2D_OUT_STATE_CH0: usize = DMA2D_BASE + 0x024;
const DMA2D_OUT_PERI_SEL_CH0: usize = DMA2D_BASE + 0x038;

const DMA2D_IN_CONF0_CH0: usize = DMA2D_BASE + 0x500;
const DMA2D_IN_INT_RAW_CH0: usize = DMA2D_BASE + 0x504;
const DMA2D_IN_INT_CLR_CH0: usize = DMA2D_BASE + 0x510;
const DMA2D_IN_LINK_CONF_CH0: usize = DMA2D_BASE + 0x51C;
const DMA2D_IN_LINK_ADDR_CH0: usize = DMA2D_BASE + 0x520;
const DMA2D_IN_STATE_CH0: usize = DMA2D_BASE + 0x524;
const DMA2D_IN_PERI_SEL_CH0: usize = DMA2D_BASE + 0x53C;
const DMA2D_IN_COLOR_CONVERT_CH0: usize = DMA2D_BASE + 0x54C;
const DMA2D_IN_SCRAMBLE_CH0: usize = DMA2D_BASE + 0x550;
const DMA2D_IN_COLOR_PARAM0_CH0: usize = DMA2D_BASE + 0x554;
const DMA2D_IN_COLOR_PARAM1_CH0: usize = DMA2D_BASE + 0x558;
const DMA2D_IN_COLOR_PARAM2_CH0: usize = DMA2D_BASE + 0x55C;
const DMA2D_IN_COLOR_PARAM3_CH0: usize = DMA2D_BASE + 0x560;
const DMA2D_IN_COLOR_PARAM4_CH0: usize = DMA2D_BASE + 0x564;
const DMA2D_IN_COLOR_PARAM5_CH0: usize = DMA2D_BASE + 0x568;

const DMA2D_RST_CONF: usize = DMA2D_BASE + 0xA04;
const DMA2D_OUT_ARB_CONFIG: usize = DMA2D_BASE + 0xA18;
const DMA2D_IN_ARB_CONFIG: usize = DMA2D_BASE + 0xA1C;

// IDs de periférico 2D-DMA (soc/dma2d_channel.h)
const PERI_JPEG_TX: u32 = 0;
const PERI_JPEG_RX: u32 = 0;

// Máscaras de interrupción 2D-DMA RX
const DMA2D_RX_SUC_EOF: u32 = 1 << 1;
const DMA2D_RX_ERR_EOF: u32 = 1 << 2;
const DMA2D_RX_DESC_ERR: u32 = 1 << 3;

// Errores del decodificador JPEG (JPEG_LL_DECODER_EVENT_INTR sin OUT_EOF bit 9)
const JPEG_DEC_ERR_MASK: u32 = (1 << 2)
    | (1 << 3)
    | (1 << 4)
    | (1 << 5)
    | (1 << 6)
    | (1 << 7)
    | (1 << 8)
    | (1 << 13)
    | (1 << 14)
    | (1 << 15)
    | (1 << 18)
    | (1 << 19)
    | (1 << 20)
    | (1 << 21)
    | (1 << 22)
    | (1 << 23)
    | (1 << 24);

// Matriz YUV→RGB BT.601 (dma2d_types.h)
const CSC_BT601: [(i32, i32, i32, i32); 3] = [
    (298, 0, 409, -56906),
    (298, -100, -208, 34707),
    (298, 516, 0, -70836),
];

const ZIGZAG_ORDER: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5,
    12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

unsafe extern "C" {
    fn Cache_WriteBack_Addr(map: u32, addr: u32, size: u32) -> i32;
    fn Cache_Invalidate_Addr(map: u32, addr: u32, size: u32) -> i32;
}

#[inline(always)]
fn reg_read(addr: usize) -> u32 {
    unsafe { (addr as *const u32).read_volatile() }
}

#[inline(always)]
fn reg_write(addr: usize, val: u32) {
    unsafe { (addr as *mut u32).write_volatile(val) }
}

#[inline(always)]
fn reg_modify(addr: usize, clear: u32, set: u32) {
    let v = (reg_read(addr) & !clear) | set;
    reg_write(addr, v);
}

#[inline(always)]
const fn pack_csc_pair0(a: i32, b: i32) -> u32 {
    ((a as u32) & 0x3FF) | (((b as u32) & 0x7FF) << 10)
}

#[inline(always)]
const fn pack_csc_pair1(c: i32, d: i32) -> u32 {
    ((c as u32) & 0x3FF) | (((d as u32) & 0x3FFFF) << 10)
}

/// Descriptor 2D-DMA (`dma2d_descriptor_align8_t` de 24 B + padding a 64 B = 1 línea caché propia).
#[repr(C, align(64))]
struct Dma2dDesc {
    w0: u32, // [13:0] vb | [27:14] hb | [28] err_eof | [29] dma2d_en | [30] suc_eof | [31] owner
    w1: u32, // [13:0] va | [27:14] ha | [31:28] pbyte
    w2: u32, // [13:0] y  | [27:14] x  | [28] mode    | [31:29] reserved
    buffer: u32,
    next: u32,
    _pad: [u32; 11],
}

impl Dma2dDesc {
    const fn zeroed() -> Self {
        Self {
            w0: 0,
            w1: 0,
            w2: 0,
            buffer: 0,
            next: 0,
            _pad: [0; 11],
        }
    }
}

static mut TX_DESC: Dma2dDesc = Dma2dDesc::zeroed();
static mut RX_DESC: Dma2dDesc = Dma2dDesc::zeroed();
static HW_INITIALIZED: AtomicBool = AtomicBool::new(false);

#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub enum HwJpegError {
    Unsupported,
    InvalidHeader,
    BufferTooSmall,
    DmaError(u32),
    CodecError(u32),
    Timeout,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SampleMode {
    Yuv444,
    Yuv422,
    Yuv420,
}

struct ParsedHeader {
    origin_w: u16,
    origin_h: u16,
    process_w: u16,
    process_h: u16,
    mcux: u16,
    mcuy: u16,
    sample: SampleMode,
    ci: [u8; 3],
    hi: [u8; 3],
    vi: [u8; 3],
    qtid: [u8; 3],
    qt_tbl: [[u32; 64]; 4],
    qt_seen_mask: u8,
    huffbits: [[[u8; 16]; 2]; 2],  // [tc: 0=DC, 1=AC][th: 0..2][len 0..16]
    huffcode: [[[u8; 162]; 2]; 2], // [tc][th][symbol]
    dht_present: bool,
    ri: u16,
    sos_offset: usize,
}

impl ParsedHeader {
    fn new() -> Self {
        Self {
            origin_w: 0,
            origin_h: 0,
            process_w: 0,
            process_h: 0,
            mcux: 0,
            mcuy: 0,
            sample: SampleMode::Yuv420,
            ci: [0; 3],
            hi: [0; 3],
            vi: [0; 3],
            qtid: [0; 3],
            qt_tbl: [[0; 64]; 4],
            qt_seen_mask: 0,
            huffbits: [[[0; 16]; 2]; 2],
            huffcode: [[[0; 162]; 2]; 2],
            dht_present: false,
            ri: 0,
            sos_offset: 0,
        }
    }
}

/// Habilita clocks y resetea JPEG + 2D-DMA una sola vez.
pub fn ensure_init() {
    if HW_INITIALIZED.load(Ordering::Acquire) {
        return;
    }

    let clkrst = HP_SYS_CLKRST::regs();
    clkrst.soc_clk_ctrl1().modify(|_, w| {
        w.dma2d_sys_clk_en().set_bit();
        w.jpeg_sys_clk_en().set_bit()
    });
    clkrst.hp_rst_en0().modify(|_, w| {
        w.rst_en_dma2d().set_bit();
        w.rst_en_jpeg().set_bit()
    });
    clkrst.hp_rst_en0().modify(|_, w| {
        w.rst_en_dma2d().clear_bit();
        w.rst_en_jpeg().clear_bit()
    });

    // dma2d_ll_hw_enable()
    reg_modify(DMA2D_RST_CONF, 0, 1 << 2); // CLK_EN
    reg_modify(DMA2D_RST_CONF, 0, 1 << 0); // AXIM_RD_RST = 1
    reg_modify(DMA2D_RST_CONF, 1 << 0, 0); // AXIM_RD_RST = 0
    reg_modify(DMA2D_RST_CONF, 0, 1 << 1); // AXIM_WR_RST = 1
    reg_modify(DMA2D_RST_CONF, 1 << 1, 0); // AXIM_WR_RST = 0
    reg_write(DMA2D_OUT_ARB_CONFIG, 0);
    reg_write(DMA2D_IN_ARB_CONFIG, 0);

    HW_INITIALIZED.store(true, Ordering::Release);
}

#[inline]
fn cache_wb_aligned(addr: usize, len: usize) {
    if len == 0 {
        return;
    }
    let start = addr & !63;
    let end = (addr + len + 63) & !63;
    let size = (end - start) as u32;
    unsafe {
        Cache_WriteBack_Addr(CACHE_MAP_DATA, start as u32, size);
        Cache_WriteBack_Addr(CACHE_MAP_DATA, start as u32, size);
    }
}

#[inline]
fn cache_inv_aligned(addr: usize, len: usize) {
    if len == 0 {
        return;
    }
    let start = addr & !63;
    let end = (addr + len + 63) & !63;
    let size = (end - start) as u32;
    unsafe {
        Cache_Invalidate_Addr(CACHE_MAP_DATA, start as u32, size);
        Cache_Invalidate_Addr(CACHE_MAP_DATA, start as u32, size);
    }
}

fn read_u16_be(data: &[u8], pos: &mut usize) -> Result<u16, HwJpegError> {
    if *pos + 2 > data.len() {
        return Err(HwJpegError::InvalidHeader);
    }
    let v = u16::from_be_bytes([data[*pos], data[*pos + 1]]);
    *pos += 2;
    Ok(v)
}

fn parse_headers(raw: &[u8]) -> Result<ParsedHeader, HwJpegError> {
    if raw.len() < 4 || raw[0] != 0xFF || raw[1] != 0xD8 {
        return Err(HwJpegError::InvalidHeader);
    }

    let mut hdr = ParsedHeader::new();
    let mut pos = 2usize;
    let mut sof_found = false;
    let mut sos_found = false;

    while pos + 2 <= raw.len() {
        let b0 = raw[pos];
        let b1 = raw[pos + 1];
        pos += 2;
        let marker = ((b0 as u16) << 8) | (b1 as u16);

        match marker {
            0xFFD8 => {}
            0xFFFF => {
                // Byte de relleno 0xFF: retroceder 1 byte
                pos -= 1;
            }
            0xFFE0..=0xFFEF | 0xFFFE => {
                let len = read_u16_be(raw, &mut pos)? as usize;
                if len < 2 || pos + (len - 2) > raw.len() {
                    return Err(HwJpegError::InvalidHeader);
                }
                pos += len - 2;
            }
            0xFFDB => {
                // DQT
                let len = read_u16_be(raw, &mut pos)? as usize;
                if len < 2 || pos + (len - 2) > raw.len() {
                    return Err(HwJpegError::InvalidHeader);
                }
                let end = pos + (len - 2);
                while pos < end {
                    let info = raw[pos];
                    pos += 1;
                    let prec = (info >> 4) as usize;
                    let id = (info & 0x0F) as usize;
                    if prec > 1 || id >= 4 {
                        return Err(HwJpegError::InvalidHeader);
                    }
                    let entry_bytes = 64 * (prec + 1);
                    if pos + entry_bytes > end {
                        return Err(HwJpegError::InvalidHeader);
                    }
                    for i in 0..64 {
                        let val = if prec == 0 {
                            let v = raw[pos] as u32;
                            pos += 1;
                            v
                        } else {
                            let v = u16::from_be_bytes([raw[pos], raw[pos + 1]]) as u32;
                            pos += 2;
                            v
                        };
                        hdr.qt_tbl[id][ZIGZAG_ORDER[i] as usize] = val;
                    }
                    hdr.qt_seen_mask |= 1u8 << id;
                }
            }
            0xFFC0 => {
                // SOF0 (Baseline DCT)
                let len = read_u16_be(raw, &mut pos)? as usize;
                if len < 8 || pos + (len - 2) > raw.len() {
                    return Err(HwJpegError::InvalidHeader);
                }
                let precision = raw[pos];
                pos += 1;
                if precision != 8 {
                    return Err(HwJpegError::Unsupported);
                }
                let height = read_u16_be(raw, &mut pos)?;
                let width = read_u16_be(raw, &mut pos)?;
                let nf = raw[pos];
                pos += 1;

                if width == 0 || height == 0 || ((width as u32 * height as u32) % 8) != 0 {
                    return Err(HwJpegError::Unsupported);
                }
                if nf != 3 || len < 8 + 3 * (nf as usize) {
                    return Err(HwJpegError::Unsupported);
                }
                for i in 0..3 {
                    hdr.ci[i] = raw[pos];
                    let hv = raw[pos + 1];
                    hdr.hi[i] = (hv >> 4) & 0x0F;
                    hdr.vi[i] = hv & 0x0F;
                    hdr.qtid[i] = raw[pos + 2];
                    pos += 3;
                    if hdr.qtid[i] >= 4 {
                        return Err(HwJpegError::InvalidHeader);
                    }
                }
                if hdr.hi[1] != 1 || hdr.vi[1] != 1 || hdr.hi[2] != 1 || hdr.vi[2] != 1 {
                    return Err(HwJpegError::Unsupported);
                }
                hdr.sample = match (hdr.hi[0], hdr.vi[0]) {
                    (1, 1) => SampleMode::Yuv444,
                    (2, 1) => SampleMode::Yuv422,
                    (2, 2) => SampleMode::Yuv420,
                    _ => return Err(HwJpegError::Unsupported),
                };
                hdr.origin_w = width;
                hdr.origin_h = height;
                hdr.mcux = (hdr.hi[0] as u16) * 8;
                hdr.mcuy = (hdr.vi[0] as u16) * 8;
                let pw = ((width as u32 + hdr.mcux as u32 - 1) / hdr.mcux as u32) * hdr.mcux as u32;
                let ph = ((height as u32 + hdr.mcuy as u32 - 1) / hdr.mcuy as u32) * hdr.mcuy as u32;
                if pw > DMA2D_MAX_14BIT || ph > DMA2D_MAX_14BIT {
                    return Err(HwJpegError::Unsupported);
                }
                hdr.process_w = pw as u16;
                hdr.process_h = ph as u16;
                sof_found = true;
            }
            0xFFC1..=0xFFC3 | 0xFFC5..=0xFFC7 | 0xFFC9..=0xFFCB | 0xFFCD..=0xFFCF => {
                return Err(HwJpegError::Unsupported);
            }
            0xFFDD => {
                // DRI
                let len = read_u16_be(raw, &mut pos)? as usize;
                if len != 4 || pos + 2 > raw.len() {
                    return Err(HwJpegError::InvalidHeader);
                }
                hdr.ri = read_u16_be(raw, &mut pos)?;
            }
            0xFFC4 => {
                // DHT
                let len = read_u16_be(raw, &mut pos)? as usize;
                if len < 2 || pos + (len - 2) > raw.len() {
                    return Err(HwJpegError::InvalidHeader);
                }
                let end = pos + (len - 2);
                while pos < end {
                    if pos + 17 > end {
                        return Err(HwJpegError::InvalidHeader);
                    }
                    let info = raw[pos];
                    pos += 1;
                    let tc = ((info >> 4) & 0x0F) as usize;
                    let th = (info & 0x0F) as usize;
                    if tc >= 2 || th >= 2 {
                        return Err(HwJpegError::InvalidHeader);
                    }
                    let mut np = 0usize;
                    for i in 0..16 {
                        let cnt = raw[pos + i];
                        hdr.huffbits[tc][th][i] = cnt;
                        np += cnt as usize;
                    }
                    pos += 16;
                    if np > 162 || pos + np > end {
                        return Err(HwJpegError::InvalidHeader);
                    }
                    hdr.huffcode[tc][th][..np].copy_from_slice(&raw[pos..pos + np]);
                    pos += np;
                }
                hdr.dht_present = true;
            }
            0xFFDA => {
                // SOS: retroceder 2 bytes porque el HW espera recibir desde 0xFF 0xDA inclusive
                hdr.sos_offset = pos - 2;
                sos_found = true;
                break;
            }
            _ => return Err(HwJpegError::Unsupported),
        }
    }

    if !sof_found || !sos_found {
        return Err(HwJpegError::InvalidHeader);
    }
    if !hdr.dht_present {
        return Err(HwJpegError::Unsupported);
    }
    Ok(hdr)
}

/// Cálculo exacto de `huffmin[16]` según `jpeg_hal_create_minicode_tbl` (jpeg_hal.c).
fn build_huff_min_table(bits: &[u8; 16]) -> [u32; 16] {
    let mut huffmin = [0xFFFFu32; 16];
    let mut code = 0u32;
    for i in 0..16 {
        let count = bits[i] as u32;
        if count != 0 {
            huffmin[i] = code << (15 - i);
            code += count;
        }
        code <<= 1;
    }
    huffmin
}

fn configure_jpeg_hw(hdr: &ParsedHeader) {
    // Soft reset + modo decoder + FIFO mode para DQT/DHT
    reg_modify(JPEG_CONFIG, 0, JPEG_CFG_SOFT_RST);
    reg_modify(JPEG_CONFIG, JPEG_CFG_SOFT_RST, 0);
    reg_modify(
        JPEG_CONFIG,
        0,
        JPEG_CFG_MODE_DEC | JPEG_CFG_QNR_FIFO_SEL | JPEG_CFG_DHT_FIFO_EN,
    );

    // Workaround silicio: pic_size = 0 antes de cada imagen
    reg_write(JPEG_PIC_SIZE, 0);
    reg_write(JPEG_INT_CLR, 0xFFFF_FFFF);

    // Tablas DQT (FIFO mode, IDs 0..3)
    reg_write(JPEG_DQT_INFO, 0x0302_0100);
    let qnr_regs = [JPEG_T0QNR, JPEG_T1QNR, JPEG_T2QNR, JPEG_T3QNR];
    for (id, &qreg) in qnr_regs.iter().enumerate() {
        if (hdr.qt_seen_mask & (1 << id)) != 0 {
            for &q in &hdr.qt_tbl[id] {
                reg_write(qreg, q);
            }
        }
    }

    // Dimensiones MCU-alineadas: VA=[15:0], HA=[31:16]
    reg_write(
        JPEG_PIC_SIZE,
        (hdr.process_h as u32) | ((hdr.process_w as u32) << 16),
    );

    // DECODE_CONF: preservar bits altos [31:24] (SOS/RST check + DEZIGZAG_READY_CTL)
    reg_modify(
        JPEG_DECODE_CONF,
        0x00FF_FFFF,
        (hdr.ri as u32) | (3u32 << 16),
    );

    // Componentes C0, C1, C2: DQT_SEL[7:0] | Y_FACTOR[11:8] | X_FACTOR[15:12] | ID[23:16]
    let c_regs = [JPEG_C0, JPEG_C1, JPEG_C2];
    for i in 0..3 {
        let val = (hdr.qtid[i] as u32)
            | ((hdr.vi[i] as u32) << 8)
            | ((hdr.hi[i] as u32) << 12)
            | ((hdr.ci[i] as u32) << 16);
        reg_write(c_regs[i], val);
    }

    // Tablas DHT: DC0, DC1, AC0, AC1
    let dht_slots: [(usize, usize, usize, usize, usize, usize); 4] = [
        (0, 0, JPEG_DHT_TOTLEN_DC0, JPEG_DHT_CODEMIN_DC0, JPEG_DHT_VAL_DC0, 12),
        (0, 1, JPEG_DHT_TOTLEN_DC1, JPEG_DHT_CODEMIN_DC1, JPEG_DHT_VAL_DC1, 12),
        (1, 0, JPEG_DHT_TOTLEN_AC0, JPEG_DHT_CODEMIN_AC0, JPEG_DHT_VAL_AC0, 162),
        (1, 1, JPEG_DHT_TOTLEN_AC1, JPEG_DHT_CODEMIN_AC1, JPEG_DHT_VAL_AC1, 162),
    ];

    for (tc, th, totlen_reg, codemin_reg, val_reg, val_len) in dht_slots {
        let min_tbl = build_huff_min_table(&hdr.huffbits[tc][th]);
        let mut sum = 0u32;
        for i in 0..16 {
            sum += hdr.huffbits[tc][th][i] as u32;
            reg_write(totlen_reg, sum);
            reg_write(codemin_reg, min_tbl[i]);
        }
        for i in 0..val_len {
            reg_write(val_reg, hdr.huffcode[tc][th][i] as u32);
        }
    }
}

fn reset_dma2d_ch0() {
    // Conectar a JPEG antes de resetear para evitar cuelgue en `reset_avail` (errata P4)
    reg_write(DMA2D_OUT_PERI_SEL_CH0, PERI_JPEG_TX);
    reg_write(DMA2D_IN_PERI_SEL_CH0, PERI_JPEG_RX);

    reg_modify(DMA2D_OUT_LINK_CONF_CH0, 0, 1 << 20); // OUTLINK_STOP
    reg_modify(DMA2D_IN_LINK_CONF_CH0, 0, 1 << 21);  // INLINK_STOP

    for _ in 0..10_000 {
        if (reg_read(DMA2D_OUT_STATE_CH0) & (1 << 24)) != 0 {
            break;
        }
    }
    reg_modify(DMA2D_OUT_CONF0_CH0, 0, 1 << 24);
    reg_modify(DMA2D_OUT_CONF0_CH0, 1 << 24, 0);

    for _ in 0..10_000 {
        if (reg_read(DMA2D_IN_STATE_CH0) & (1 << 23)) != 0 {
            break;
        }
    }
    reg_modify(DMA2D_IN_CONF0_CH0, 0, 1 << 24);
    reg_modify(DMA2D_IN_CONF0_CH0, 1 << 24, 0);
}

fn configure_dma2d_ch0(hdr: &ParsedHeader, tx_desc_addr: u32, rx_desc_addr: u32) {
    reset_dma2d_ch0();

    // TX CH0: burst 128 B (4 << 6), dscr_burst_en (1 << 2), macro_block NONE (3 << 9), reorder=0
    reg_write(DMA2D_OUT_PERI_SEL_CH0, PERI_JPEG_TX);
    let out_clear = (0x7 << 6) | (0x3 << 9) | (1 << 16);
    let out_set = (1 << 2) | (4 << 6) | (3 << 9);
    reg_modify(DMA2D_OUT_CONF0_CH0, out_clear, out_set);

    // RX CH0: mem_trans_en=0, burst 128 B (4 << 6), dscr_burst_en (1 << 2), reorder=1 (1 << 16)
    let mb_sel: u32 = match hdr.sample {
        SampleMode::Yuv444 => 0, // 8x8
        SampleMode::Yuv422 => 1, // 8x16
        SampleMode::Yuv420 => 2, // 16x16
    };
    reg_write(DMA2D_IN_PERI_SEL_CH0, PERI_JPEG_RX);
    let in_clear = (1 << 0) | (0x7 << 6) | (0x3 << 9);
    let in_set = (1 << 2) | (4 << 6) | (mb_sel << 9) | (1 << 16);
    reg_modify(DMA2D_IN_CONF0_CH0, in_clear, in_set);

    // CSC RX CH0: YUV → RGB888 BT.601, post_scramble = 0 (BGR888 [B, G, R])
    let input_sel: u32 = match hdr.sample {
        SampleMode::Yuv444 => 2,
        SampleMode::Yuv422 | SampleMode::Yuv420 => 0,
    };
    // OUTPUT_SEL[1:0] = 1 (RGB888) | 3B_PROC_EN[2] = 1 | INPUT_SEL[5:3]
    reg_write(DMA2D_IN_COLOR_CONVERT_CH0, 1 | (1 << 2) | (input_sel << 3));
    reg_write(DMA2D_IN_SCRAMBLE_CH0, 0);

    // Matriz BT.601 (PARAM0..5)
    let (ha, hb, hc, hd) = CSC_BT601[0];
    let (ma, mb, mc, md) = CSC_BT601[1];
    let (la, lb, lc, ld) = CSC_BT601[2];
    reg_write(DMA2D_IN_COLOR_PARAM0_CH0, pack_csc_pair0(ha, hb));
    reg_write(DMA2D_IN_COLOR_PARAM1_CH0, pack_csc_pair1(hc, hd));
    reg_write(DMA2D_IN_COLOR_PARAM2_CH0, pack_csc_pair0(ma, mb));
    reg_write(DMA2D_IN_COLOR_PARAM3_CH0, pack_csc_pair1(mc, md));
    reg_write(DMA2D_IN_COLOR_PARAM4_CH0, pack_csc_pair0(la, lb));
    reg_write(DMA2D_IN_COLOR_PARAM5_CH0, pack_csc_pair1(lc, ld));

    // Limpiar interrupciones y cargar direcciones de descriptores
    reg_write(DMA2D_OUT_INT_CLR_CH0, 0x1FFF);
    reg_write(DMA2D_IN_INT_CLR_CH0, 0x3FFF);
    reg_write(DMA2D_OUT_LINK_ADDR_CH0, tx_desc_addr);
    reg_write(DMA2D_IN_LINK_ADDR_CH0, rx_desc_addr);
}

/// Decodifica un JPEG Baseline en `raw` hacia `out_bgr` (BGR888 empaquetado `origin_w x origin_h`).
/// `out_bgr` debe estar alineado a 64 B (ej. `MEDIA_RGB` en PSRAM).
/// Devuelve `(width, height)` en píxeles.
pub fn decode_bgr888(raw: &[u8], out_bgr: &mut [u8]) -> Result<(u16, u16), HwJpegError> {
    decode_bgr888_ex(raw, out_bgr, true, true)
}

/// Variante para pipeline HW-a-HW (ej. `JPEG-HW -> PPA`):
/// - `out_dirty`: `true` si la CPU pudo haber escrito en `out_bgr` antes (invalida líneas sucias pre-DMA).
/// - `cpu_will_read`: `true` si la CPU leerá `out_bgr` después del decode (invalida caché post-DMA).
pub fn decode_bgr888_ex(
    raw: &[u8],
    out_bgr: &mut [u8],
    out_dirty: bool,
    cpu_will_read: bool,
) -> Result<(u16, u16), HwJpegError> {
    let out_addr = out_bgr.as_mut_ptr() as usize;
    if (out_addr & 63) != 0 {
        return Err(HwJpegError::Unsupported);
    }

    ensure_init();
    let hdr = parse_headers(raw)?;

    let out_bytes = (hdr.process_w as usize) * (hdr.process_h as usize) * 3;
    let out_aligned = (out_bytes + 63) & !63;
    if out_bgr.len() < out_aligned {
        return Err(HwJpegError::BufferTooSmall);
    }

    let scan_slice = &raw[hdr.sos_offset..];
    let scan_len = scan_slice.len() as u32;
    if scan_len == 0 || scan_len >= (1 << 28) {
        return Err(HwJpegError::InvalidHeader);
    }

    // 1) Preparar descriptores TX (1D) y RX (2D multi-bloque BGR888)
    let lo14 = scan_len & 0x3FFF;
    let hi14 = (scan_len >> 14) & 0x3FFF;
    let tx_ptr = &raw mut TX_DESC;
    let rx_ptr = &raw mut RX_DESC;

    unsafe {
        (*tx_ptr).w0 = lo14 | (lo14 << 14) | (1 << 31); // en_2d=0, suc_eof=0, owner=DMA
        (*tx_ptr).w1 = hi14 | (hi14 << 14) | (1 << 28); // pbyte=1
        (*tx_ptr).w2 = 0;                               // mode=SINGLE
        (*tx_ptr).buffer = scan_slice.as_ptr() as u32;
        (*tx_ptr).next = 0;

        let dma_vb = hdr.mcuy as u32;
        let dma_hb = hdr.mcux as u32;
        (*rx_ptr).w0 = dma_vb | (dma_hb << 14) | (1 << 29) | (1 << 31); // en_2d=1, owner=DMA
        (*rx_ptr).w1 = (hdr.process_h as u32) | ((hdr.process_w as u32) << 14) | (4 << 28); // pbyte=4 (3 B/px)
        (*rx_ptr).w2 = 1 << 28;                                                             // mode=MULTIPLE
        (*rx_ptr).buffer = out_addr as u32;
        (*rx_ptr).next = 0;
    }

    // 2) Sincronizar cachés antes del DMA
    compiler_fence(Ordering::SeqCst);
    cache_wb_aligned(scan_slice.as_ptr() as usize, scan_slice.len());
    if out_dirty {
        cache_inv_aligned(out_addr, out_aligned);
    }
    cache_wb_aligned(tx_ptr as usize, 64);
    cache_wb_aligned(rx_ptr as usize, 64);

    // 3) Configurar JPEG + 2D-DMA y disparar en orden: TX -> RX -> JPEG start
    configure_jpeg_hw(&hdr);
    configure_dma2d_ch0(&hdr, tx_ptr as u32, rx_ptr as u32);

    reg_modify(DMA2D_OUT_LINK_CONF_CH0, 0, 1 << 21); // OUTLINK_START
    reg_modify(DMA2D_IN_LINK_CONF_CH0, 0, 1 << 22);  // INLINK_START
    reg_modify(JPEG_CONFIG, 0, JPEG_CFG_START);

    // 4) Esperar fin de RX o error con timeout
    let t0 = system::uptime_ms();
    loop {
        let rx_raw = reg_read(DMA2D_IN_INT_RAW_CH0);
        if (rx_raw & DMA2D_RX_SUC_EOF) != 0 {
            break;
        }
        if (rx_raw & (DMA2D_RX_ERR_EOF | DMA2D_RX_DESC_ERR)) != 0 {
            reset_dma2d_ch0();
            return Err(HwJpegError::DmaError(rx_raw));
        }

        let j_raw = reg_read(JPEG_INT_RAW);
        if (j_raw & JPEG_DEC_ERR_MASK) != 0 {
            reset_dma2d_ch0();
            return Err(HwJpegError::CodecError(j_raw));
        }

        if system::uptime_ms().wrapping_sub(t0) > DECODE_TIMEOUT_MS {
            reset_dma2d_ch0();
            return Err(HwJpegError::Timeout);
        }
        core::hint::spin_loop();
    }

    // 5) Invalidar caché de salida solo si la CPU la va a leer o si hay que compactar padding
    compiler_fence(Ordering::SeqCst);
    let needs_compact = hdr.process_w > hdr.origin_w;
    if cpu_will_read || needs_compact {
        cache_inv_aligned(out_addr, out_aligned);
    }

    // 6) Si hubo padding horizontal por redondeo de MCU, compactar filas in-place
    if needs_compact {
        let src_stride = (hdr.process_w as usize) * 3;
        let dst_stride = (hdr.origin_w as usize) * 3;
        for y in 1..(hdr.origin_h as usize) {
            let src = y * src_stride;
            let dst = y * dst_stride;
            out_bgr.copy_within(src..src + dst_stride, dst);
        }
        if !cpu_will_read {
            let packed_bytes = (hdr.origin_w as usize) * (hdr.origin_h as usize) * 3;
            cache_wb_aligned(out_addr, packed_bytes);
        }
    }

    Ok((hdr.origin_w, hdr.origin_h))
}