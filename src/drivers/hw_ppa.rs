//! Driver bare-metal del motor PPA SRM (Scale-Rotate-Mirror) del ESP32-P4 (silicio v1.3)
//! acoplado a 2D-DMA canal 1 (TX CH1 / RX CH1) para no interferir con `hw_jpeg` (CH0).

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use esp_hal::{
    handler,
    interrupt,
    peripherals::{HP_SYS_CLKRST, Interrupt},
};

use crate::gfx::Orientation;
use crate::platform::{boot, cache, mmio, smp, system};
const DMA2D_MAX_14BIT: usize = 0x3FFF;
const PPA_TIMEOUT_MS: u64 = 100;

// Direcciones base verificadas para ESP32-P4 v1.3
const PPA_BASE: usize = 0x5008_7000;
const DMA2D_BASE: usize = 0x5008_8000;

// Registros PPA SRM (`ppa_reg.h`)
const PPA_INT_RAW: usize = PPA_BASE + 0x10;
const PPA_INT_ENA: usize = PPA_BASE + 0x18;
const PPA_INT_CLR: usize = PPA_BASE + 0x1C;
const PPA_SR_COLOR_MODE: usize = PPA_BASE + 0x20;
const PPA_SR_BYTE_ORDER: usize = PPA_BASE + 0x28;
const PPA_SR_FIX_ALPHA: usize = PPA_BASE + 0x38;
const PPA_SR_SCAL_ROTATE: usize = PPA_BASE + 0x64;
const PPA_SR_MEM_PD: usize = PPA_BASE + 0x68;
const PPA_REG_CONF: usize = PPA_BASE + 0x6C;
const PPA_SR_PARAM_ERR_ST: usize = PPA_BASE + 0x78;
const PPA_SR_STATUS: usize = PPA_BASE + 0x7C;
const PPA_DATE: usize = PPA_BASE + 0x100;

// Registros 2D-DMA Canal 1 TX/RX (`dma2d_reg.h` v1)
const DMA2D_OUT_CONF0_CH1: usize = DMA2D_BASE + 0x100;
const DMA2D_OUT_INT_RAW_CH1: usize = DMA2D_BASE + 0x104;
const DMA2D_OUT_INT_CLR_CH1: usize = DMA2D_BASE + 0x110;
const DMA2D_OUT_LINK_CONF_CH1: usize = DMA2D_BASE + 0x11C;
const DMA2D_OUT_LINK_ADDR_CH1: usize = DMA2D_BASE + 0x120;
const DMA2D_OUT_STATE_CH1: usize = DMA2D_BASE + 0x124;
const DMA2D_OUT_PERI_SEL_CH1: usize = DMA2D_BASE + 0x138;
const DMA2D_OUT_DSCR_PORT_BLK_CH1: usize = DMA2D_BASE + 0x16C;

const DMA2D_IN_CONF0_CH1: usize = DMA2D_BASE + 0x600;
const DMA2D_IN_INT_RAW_CH1: usize = DMA2D_BASE + 0x604;
const DMA2D_IN_INT_CLR_CH1: usize = DMA2D_BASE + 0x610;

const PPA_IRQ_MASK: u32 = (1 << 0) | (1 << 2); // SR_EOF | SR_PARAM_CFG_ERR

static PPA_IRQ_HART: AtomicU8 = AtomicU8::new(0xFF);
static PPA_IRQ_FIRED: AtomicBool = AtomicBool::new(false);

#[handler]
fn on_ppa_irq() {
    unsafe { mmio::write(PPA_INT_ENA, 0) };
    PPA_IRQ_FIRED.store(true, Ordering::Release);
}

fn ensure_ppa_irq_on_core1() -> bool {
    let hart = smp::hart_id() as u8;
    if hart != 1 {
        return false;
    }
    if PPA_IRQ_HART.load(Ordering::Acquire) == 1 {
        return true;
    }
    unsafe { mmio::write(PPA_INT_ENA, 0) };
    interrupt::bind_handler(Interrupt::PPA, on_ppa_irq);
    PPA_IRQ_HART.store(1, Ordering::Release);
    true
}
const DMA2D_IN_LINK_CONF_CH1: usize = DMA2D_BASE + 0x61C;
const DMA2D_IN_LINK_ADDR_CH1: usize = DMA2D_BASE + 0x620;
const DMA2D_IN_STATE_CH1: usize = DMA2D_BASE + 0x624;
const DMA2D_IN_PERI_SEL_CH1: usize = DMA2D_BASE + 0x63C;

const PERI_PPA_SRM: u32 = 1; // SOC_DMA2D_TRIG_PERIPH_PPA_SRM_TX/RX
const PBYTE_RGB888: u32 = 4; // DMA2D_DESCRIPTOR_PBYTE_3B0_PER_PIXEL
const PBYTE_RGB565: u32 = 3; // DMA2D_DESCRIPTOR_PBYTE_2B0_PER_PIXEL

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub enum HwPpaError {
    UnsupportedGeometry,
    Timeout {
        in_raw: u32,
        out_raw: u32,
        in_st: u32,
        out_st: u32,
        ppa_raw: u32,
        ppa_err: u32,
        ppa_st: u32,
        ppa_date: u32,
    },
    DmaError(u32),
    ParamError(u32),
}

#[repr(C, align(64))]
struct Dma2dDesc {
    w0: u32,
    w1: u32,
    w2: u32,
    buf: u32,
    next: u32,
    _pad: [u32; 11],
}

impl Dma2dDesc {
    const fn zeroed() -> Self {
        Self {
            w0: 0,
            w1: 0,
            w2: 0,
            buf: 0,
            next: 0,
            _pad: [0; 11],
        }
    }
}

static mut TX_DESC: Dma2dDesc = Dma2dDesc::zeroed();
static mut RX_DESC: Dma2dDesc = Dma2dDesc::zeroed();
static INITIALIZED: AtomicBool = AtomicBool::new(false);

#[inline(always)]
unsafe fn rd(addr: usize) -> u32 {
    unsafe { mmio::read(addr) }
}

#[inline(always)]
unsafe fn wr(addr: usize, val: u32) {
    unsafe { mmio::write(addr, val) }
}

fn ensure_init() {
    if INITIALIZED.load(Ordering::Acquire) {
        return;
    }
    boot::ensure_dma2d_init();

    let clk = HP_SYS_CLKRST::regs();
    clk.soc_clk_ctrl1()
        .modify(|_, w| w.ppa_sys_clk_en().set_bit());
    clk.hp_rst_en1().modify(|_, w| w.rst_en_ppa().set_bit());
    clk.hp_rst_en1().modify(|_, w| w.rst_en_ppa().clear_bit());

    unsafe {
        wr(PPA_REG_CONF, 1);      // PPA_CLK_EN
        wr(PPA_SR_MEM_PD, 1 | (1 << 2)); // PPA_SR_MEM_CLK_ENA | PPA_SR_MEM_FORCE_PU
        wr(PPA_INT_CLR, 0x7);
        wr(DMA2D_OUT_PERI_SEL_CH1, PERI_PPA_SRM);
        wr(DMA2D_IN_PERI_SEL_CH1, PERI_PPA_SRM);
    }
    INITIALIZED.store(true, Ordering::Release);
}

unsafe fn reset_dma2d_ch1() {
    unsafe {
        // Errata P4: seleccionar periférico antes de consultar RESET_AVAIL
        wr(DMA2D_OUT_PERI_SEL_CH1, PERI_PPA_SRM);
        wr(DMA2D_IN_PERI_SEL_CH1, PERI_PPA_SRM);

        wr(DMA2D_OUT_CONF0_CH1, 1 << 25); // OUT_CMD_DISABLE
        wr(DMA2D_IN_CONF0_CH1, 1 << 25);  // IN_CMD_DISABLE

        for _ in 0..10_000 {
            if (rd(DMA2D_OUT_STATE_CH1) & (1 << 24)) != 0
                && (rd(DMA2D_IN_STATE_CH1) & (1 << 23)) != 0
            {
                break;
            }
        }

        wr(DMA2D_OUT_CONF0_CH1, (1 << 25) | (1 << 24)); // OUT_RST
        wr(DMA2D_IN_CONF0_CH1, (1 << 25) | (1 << 24));  // IN_RST
        wr(DMA2D_OUT_CONF0_CH1, 0);
        wr(DMA2D_IN_CONF0_CH1, 0);

        wr(DMA2D_OUT_INT_CLR_CH1, 0x1FFF);
        wr(DMA2D_IN_INT_CLR_CH1, 0x3FFF);
    }
}

/// Escala con aspect-ratio fit, rota según `orientation` y centra un buffer `BGR888`
/// (`src_rgb565 = false`, 3 B/px) o `RGB565` (`src_rgb565 = true`, 2 B/px) directamente
/// en el framebuffer `RGB565` destino (`dst_fb` en PSRAM) usando PPA SRM + 2D-DMA CH1.
///
/// Si `src_needs_wb` es `false` (ej. recién decodificado por `JPEG-HW` en PSRAM),
/// evita el write-back de caché sobre el buffer origen (zero-copy real).
pub fn srm_blit_fit_ex(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_fb: &mut [u8],
    dst_w: usize,
    dst_h: usize,
    orientation: Orientation,
    src_needs_wb: bool,
    src_rgb565: bool,
) -> Result<(), HwPpaError> {
    if src_w == 0
        || src_h == 0
        || src_w > DMA2D_MAX_14BIT
        || src_h > DMA2D_MAX_14BIT
        || dst_w == 0
        || dst_h == 0
        || dst_w > DMA2D_MAX_14BIT
        || dst_h > DMA2D_MAX_14BIT
    {
        return Err(HwPpaError::UnsupportedGeometry);
    }

    let src_bpp = if src_rgb565 { 2usize } else { 3usize };
    let src_bytes = src_w.saturating_mul(src_h).saturating_mul(src_bpp);
    let dst_bytes = dst_w.saturating_mul(dst_h).saturating_mul(2);
    if src.len() < src_bytes || dst_fb.len() < dst_bytes {
        return Err(HwPpaError::UnsupportedGeometry);
    }
    if (dst_fb.as_ptr() as usize & 3) != 0 {
        return Err(HwPpaError::UnsupportedGeometry);
    }

    // Mapeo de orientación lógica -> ángulo CCW del PPA (0=0°, 1=90° CCW, 2=180°, 3=270° CCW)
    let (rot_bits, swap_wh): (u32, bool) = match orientation {
        Orientation::Portrait0 => (0, false),
        Orientation::Landscape90 => (3, true),
        Orientation::Portrait180 => (2, false),
        Orientation::Landscape270 => (1, true),
    };

    // Factor de escala uniforme en punto fijo 8.4 (unidades de 1/16)
    let scale16 = if swap_wh {
        ((dst_w * 16) / src_h).min((dst_h * 16) / src_w)
    } else {
        ((dst_w * 16) / src_w).min((dst_h * 16) / src_h)
    };
    if scale16 == 0 || (scale16 >> 4) > 255 {
        return Err(HwPpaError::UnsupportedGeometry);
    }

    let scale_int = (scale16 >> 4) as u32;
    let scale_frag = (scale16 & 0xF) as u32;

    let (out_phys_w, out_phys_h) = if swap_wh {
        (
            (src_h * scale_int as usize) + (src_h * scale_frag as usize) / 16,
            (src_w * scale_int as usize) + (src_w * scale_frag as usize) / 16,
        )
    } else {
        (
            (src_w * scale_int as usize) + (src_w * scale_frag as usize) / 16,
            (src_h * scale_int as usize) + (src_h * scale_frag as usize) / 16,
        )
    };

    if out_phys_w == 0 || out_phys_h == 0 || out_phys_w > dst_w || out_phys_h > dst_h {
        return Err(HwPpaError::UnsupportedGeometry);
    }

    let out_x = (dst_w - out_phys_w) / 2;
    let out_y = (dst_h - out_phys_h) / 2;

    ensure_init();

    unsafe {
        if src_needs_wb {
            cache::writeback(src.as_ptr() as usize, src_bytes);
        }

        // 1) Reset del motor SRM y de 2D-DMA CH1
        wr(PPA_SR_SCAL_ROTATE, 1 << 26); // SCAL_ROTATE_RST = 1
        wr(PPA_SR_SCAL_ROTATE, 0);
        wr(PPA_INT_CLR, 0x7);

        reset_dma2d_ch1();

        // 2) Descriptores 2D-DMA (TX = imagen fuente, RX = ventana centrada en framebuffer)
        let tx = &raw mut TX_DESC;
        (*tx).w0 = ((src_h as u32) & 0x3FFF)
            | (((src_w as u32) & 0x3FFF) << 14)
            | (1 << 29) // dma2d_en
            | (1 << 30) // suc_eof
            | (1 << 31); // owner = DMA
        let src_pbyte = if src_rgb565 { PBYTE_RGB565 } else { PBYTE_RGB888 };
        (*tx).w1 = ((src_h as u32) & 0x3FFF)
            | (((src_w as u32) & 0x3FFF) << 14)
            | (src_pbyte << 28);
        (*tx).w2 = 0; // x=0, y=0, mode=SINGLE
        (*tx).buf = src.as_ptr() as u32;
        (*tx).next = 0;

        let rx = &raw mut RX_DESC;
        (*rx).w0 = 2 // vb_size=2 (placeholder no-cero, auto-writeback)
            | (2 << 14) // hb_length=2
            | (1 << 29) // dma2d_en
            | (1 << 30) // suc_eof
            | (1 << 31); // owner = DMA
        (*rx).w1 = ((dst_h as u32) & 0x3FFF)
            | (((dst_w as u32) & 0x3FFF) << 14)
            | (PBYTE_RGB565 << 28);
        (*rx).w2 = ((out_y as u32) & 0x3FFF) | (((out_x as u32) & 0x3FFF) << 14);
        (*rx).buf = dst_fb.as_mut_ptr() as u32;
        (*rx).next = 0;
        

        cache::writeback(tx as usize, 64);
        cache::writeback(rx as usize, 64);

        // 3) Configurar 2D-DMA CH1 (TX en modo dscr-port 18x18 para RGB888 + MB 16x16 en P4 v1.3)
        wr(DMA2D_OUT_PERI_SEL_CH1, PERI_PPA_SRM);
        wr(DMA2D_IN_PERI_SEL_CH1, PERI_PPA_SRM);

        // TX: EOF_MODE=1 | OUTDSCR_BURST=1 | BURST=128B (4<<6) | MB=NONE (3<<9) | DSCR_PORT_EN=1 (1<<11)
        wr(
            DMA2D_OUT_CONF0_CH1,
            (1 << 1) | (1 << 2) | (4 << 6) | (3 << 9) | (1 << 11),
        );
        wr(DMA2D_OUT_DSCR_PORT_BLK_CH1, 18 | (18 << 14));

        // RX: INDSCR_BURST=1 | BURST=128B (4<<6) | MB=NONE (3<<9) | IN_DSCR_PORT_EN=1 (1<<11)
        wr(
            DMA2D_IN_CONF0_CH1,
            (1 << 2) | (4 << 6) | (3 << 9) | (1 << 11),
        );

        wr(DMA2D_OUT_LINK_ADDR_CH1, tx as u32);
        wr(DMA2D_IN_LINK_ADDR_CH1, rx as u32);
        wr(DMA2D_OUT_LINK_CONF_CH1, 1 << 21); // OUTLINK_START
        wr(DMA2D_IN_LINK_CONF_CH1, (1 << 20) | (1 << 22)); // INLINK_AUTO_RET | INLINK_START

        // 4) Configurar motor PPA SRM (RGB888/RGB565 -> RGB565)
        // RX: 2=RGB565 o 1=RGB888 | TX: 2=RGB565
        let rx_cm: u32 = if src_rgb565 { 2 } else { 1 };
        wr(PPA_SR_COLOR_MODE, rx_cm | (2 << 4));
        wr(PPA_SR_FIX_ALPHA, 0);

        // Workaround hardware DIG-734 (ESP32-P4 v1.3, MB 16x16, RGB888 = 24 bpp)
        let in_bh = if swap_wh { src_w } else { src_h };
        let w_left = match out_phys_w % 32 {
            0 => 32,
            rem => rem,
        };
        let h_in_left = match in_bh % 16 {
            0 => 16,
            rem => rem,
        };
        let h_left = h_in_left * scale_int as usize + (h_in_left * scale_frag as usize) / 16;
        let bypass_mb_order =
            ((out_phys_w > 32) || (in_bh > 16)) && (w_left * h_left * 16 < 12 * 128);
        wr(PPA_SR_BYTE_ORDER, if bypass_mb_order { 1 << 2 } else { 0 });

        let sr_cfg = scale_int
            | (scale_frag << 8)
            | (scale_int << 12)
            | (scale_frag << 20)
            | (rot_bits << 24);
        let use_irq = ensure_ppa_irq_on_core1();
        if use_irq {
            PPA_IRQ_FIRED.store(false, Ordering::Release);
            wr(PPA_INT_CLR, 0x7);
            wr(PPA_INT_ENA, PPA_IRQ_MASK);
        }

        wr(PPA_SR_SCAL_ROTATE, sr_cfg);
        wr(PPA_SR_SCAL_ROTATE, sr_cfg | (1 << 27)); // SCAL_ROTATE_START

        // 5) Esperar fin de transferencia en PPA + 2D-DMA RX CH1 (IRQ + wfi() en Core 1)
        let t0 = system::uptime_ms();
        loop {
            let dma_raw = rd(DMA2D_IN_INT_RAW_CH1);
            if (dma_raw & ((1 << 2) | (1 << 3))) != 0 {
                if use_irq {
                    wr(PPA_INT_ENA, 0);
                }
                wr(DMA2D_IN_INT_CLR_CH1, 0x3FFF);
                wr(DMA2D_OUT_INT_CLR_CH1, 0x1FFF);
                wr(PPA_INT_CLR, 0x7);
                return Err(HwPpaError::DmaError(dma_raw));
            }
            if (dma_raw & (1 << 1)) != 0 {
                if use_irq {
                    wr(PPA_INT_ENA, 0);
                }
                break; // IN_SUC_EOF
            }
            let ppa_raw = rd(PPA_INT_RAW);
            if (ppa_raw & (1 << 2)) != 0 {
                let err_st = rd(PPA_SR_PARAM_ERR_ST);
                if use_irq {
                    wr(PPA_INT_ENA, 0);
                }
                wr(DMA2D_IN_INT_CLR_CH1, 0x3FFF);
                wr(DMA2D_OUT_INT_CLR_CH1, 0x1FFF);
                wr(PPA_INT_CLR, 0x7);
                return Err(HwPpaError::ParamError(err_st));
            }
            if system::uptime_ms().wrapping_sub(t0) > PPA_TIMEOUT_MS {
                if use_irq {
                    wr(PPA_INT_ENA, 0);
                }
                let err = HwPpaError::Timeout {
                    in_raw: rd(DMA2D_IN_INT_RAW_CH1),
                    out_raw: rd(DMA2D_OUT_INT_RAW_CH1),
                    in_st: rd(DMA2D_IN_STATE_CH1),
                    out_st: rd(DMA2D_OUT_STATE_CH1),
                    ppa_raw: rd(PPA_INT_RAW),
                    ppa_err: rd(PPA_SR_PARAM_ERR_ST),
                    ppa_st: rd(PPA_SR_STATUS),
                    ppa_date: rd(PPA_DATE),
                };
                reset_dma2d_ch1();
                wr(PPA_INT_CLR, 0x7);
                return Err(err);
            }
            if use_irq {
                let saved = system::local_irq_disable();
                if !PPA_IRQ_FIRED.load(Ordering::Acquire) {
                    system::wait_for_interrupt();
                }
                system::local_irq_restore(saved);
            } else {
                core::hint::spin_loop();
            }
        }

        wr(DMA2D_IN_INT_CLR_CH1, 0x3FFF);
        wr(DMA2D_OUT_INT_CLR_CH1, 0x1FFF);
        wr(PPA_INT_CLR, 0x7);
    }

    Ok(())
}