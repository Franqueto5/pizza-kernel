use esp_hal::{
    clock::ll::{MipiDsiPhyPllRefclkConfig, MipiDsiPhyPllRefclkSclk},
    mipi_dsi::{
        Config as DsiConfig, DataLanes, MipiDsi,
        dpi::{ColorFormat, DpiClockSource, DpiConfig, DsiDpi, FrameTiming},
    },
    peripherals::{HP_SYS_CLKRST, MIPI_DSI, MIPI_DSI_BRIDGE, MIPI_DSI_HOST, VDMA, VDMA_CH0},
};
use crate::kernel::{
    CommandLine, Core1Job, DashboardData, DisplayCommand, DisplayEvent, Event, EventBus, EventMask,
    ExpanderCommand, ExpanderEvent, KbdState, Slice,
};
use crate::drivers::hw_ppa;
use crate::platform::{boot, cache, console, psram, smp, system};
use crate::gfx::{self, Canvas, Color, Orientation, Rect, draw_card};
use core::fmt::Write;

pub const WIDTH: usize = gfx::PANEL_W;
pub const HEIGHT: usize = gfx::PANEL_H;
const FB_BYTES: usize = psram::map::FB_BYTES; // Framebuffer en PSRAM: RGB565 = 2_048_000 B
const FB0_OFFSET: usize = psram::map::FB0_OFFSET;
const FB1_OFFSET: usize = psram::map::FB1_OFFSET;

// Relación entre byte clock y DPI clock para RGB565 (16 bpp en entrada -> 24 bpp en enlace DSI):
// - 1200 Mbps / 8 = 150 MHz byte clock (2 lanes = 2400 Mbps totales)
// - DPI = 40 MHz (240 / 6 exacto) -> ratio = 150 / 40 = 3.75 exacto (~35 Hz estables sin underrun)
const DSI_LANE_BITRATE_MBPS: f32 = 1200.0;
const DPI_CLOCK_MHZ: f32 = 40.0;
const DSI_CMD_TIMEOUT_MS: u64 = 50;

/// Secuencia oficial de inicialización del JD9365DA-H3 (2 lanes, enlace RGB888 con FB RGB565, Seeed D1001).
const JD9365_INIT_PRE_DISPON: &[(u8, u8, u32)] = &[
    // (cmd, param, delay_ms)
    (0xE0, 0x00, 0),   // User page 0
    (0x36, 0x00, 0),   // MADCTL: orden RGB
    (0x3A, 0x77, 0),   // COLMOD: RGB888 (coincide con 0x0C = 0x70 reportado por el panel)
    (0x80, 0x01, 0),   // DSI_INT0: 2 lanes
    (0x11, 0x00, 500), // SLPOUT (el BSP oficial de Seeed espera 500 ms)
    (0xE0, 0x00, 0),
    (0xE1, 0x93, 0),   // Clave vendor JD9365
    (0xE2, 0x65, 0),
    (0xE3, 0xF8, 0),
    (0x80, 0x01, 0),   // Confirmar 2 lanes con password desbloqueado
];

/// Patrón BIST interno del JD9365 (del driver `esp_lcd_jd9365_8.c` de Seeed).
const JD9365_BIST_CMDS: &[(u8, u8, u32)] = &[
    (0x3A, 0x55, 0),
    (0x83, 0x04, 0),
    (0xE0, 0x01, 0),
    (0x4A, 0x35, 0),
];

const fn rgb565_to_rgb888(c: u16) -> (u8, u8, u8) {
    let r5 = ((c >> 11) & 0x1F) as u8;
    let g6 = ((c >> 5) & 0x3F) as u8;
    let b5 = (c & 0x1F) as u8;
    ((r5 << 3) | (r5 >> 2), (g6 << 2) | (g6 >> 4), (b5 << 3) | (b5 >> 2))
}

fn fill_solid(fb: &mut [u8], (r, g, b): (u8, u8, u8)) {
    let px = (((r as u16) & 0xF8) << 8) | (((g as u16) & 0xFC) << 3) | ((b as u16) >> 3);
    let [lo, hi] = px.to_le_bytes();
    // 4 píxeles = 8 bytes (2_048_000 es múltiplo exacto de 8)
    let pat = [lo, hi, lo, hi, lo, hi, lo, hi];
    for chunk in fb.chunks_exact_mut(8) {
        chunk.copy_from_slice(&pat);
    }
}

fn draw_color_bars(fb: &mut [u8]) {
    const PALETTE: [(u8, u8, u8); 8] = [
        (255, 255, 255), // Blanco
        (255, 220, 0),   // Amarillo
        (0, 220, 220),   // Cian
        (0, 200, 60),    // Verde
        (220, 0, 220),   // Magenta
        (230, 30, 30),   // Rojo
        (20, 80, 240),   // Azul
        (244, 140, 6),   // Naranja pizza-kernel
    ];

    let band_h = HEIGHT / PALETTE.len();
    let row_bytes = WIDTH * 2;
    for (idx, &color) in PALETTE.iter().enumerate() {
        let start = idx * band_h * row_bytes;
        let end = start + band_h * row_bytes;
        fill_solid(&mut fb[start..end], color);
    }
}

/// Lee 1..=3 bytes de un registro DCS del JD9365 por BTA con timeout seguro.
fn wait_dsi_cmd_not_full() -> bool {
    let h = MIPI_DSI_HOST::regs();
    let t0 = system::uptime_ms();
    while h.cmd_pkt_status().read().gen_cmd_full().bit_is_set() {
        if system::uptime_ms().saturating_sub(t0) > DSI_CMD_TIMEOUT_MS {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

fn wait_dsi_cmd_empty() -> bool {
    let h = MIPI_DSI_HOST::regs();
    let t0 = system::uptime_ms();
    while !h.cmd_pkt_status().read().gen_cmd_empty().bit_is_set() {
        if system::uptime_ms().saturating_sub(t0) > DSI_CMD_TIMEOUT_MS {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

fn read_panel_reg(reg: u8, len: u8) -> Option<[u8; 3]> {
    let h = MIPI_DSI_HOST::regs();
    h.mode_cfg().modify(|_, w| w.cmd_video_mode().set_bit());
    h.pckhdl_cfg().modify(|_, w| w.bta_en().set_bit());
    h.gen_vcid().modify(|_, w| unsafe { w.rx().bits(0) });

    // SET_MAXIMUM_RETURN_PKT_SIZE = len (DT 0x37)
    if !wait_dsi_cmd_not_full() {
        return None;
    }
    h.gen_hdr().write(|w| unsafe {
        w.gen_vc().bits(0);
        w.gen_dt().bits(0x37);
        w.gen_wc_lsbyte().bits(len);
        w.gen_wc_msbyte().bits(0)
    });

    // DCS_READ_0 registro `reg` (DT 0x06)
    if !wait_dsi_cmd_not_full() {
        return None;
    }
    h.gen_hdr().write(|w| unsafe {
        w.gen_vc().bits(0);
        w.gen_dt().bits(0x06);
        w.gen_wc_lsbyte().bits(reg);
        w.gen_wc_msbyte().bits(0)
    });

    let t0 = system::uptime_ms();
    while h.cmd_pkt_status().read().gen_rd_cmd_busy().bit_is_set()
        || h.cmd_pkt_status().read().gen_pld_r_empty().bit_is_set()
    {
        if system::uptime_ms().wrapping_sub(t0) > 50 {
            h.pckhdl_cfg().modify(|_, w| w.bta_en().clear_bit());
            return None;
        }
    }

    let word = h.gen_pld_data().read().bits();
    h.pckhdl_cfg().modify(|_, w| w.bta_en().clear_bit());
    Some([
        (word & 0xFF) as u8,
        ((word >> 8) & 0xFF) as u8,
        ((word >> 16) & 0xFF) as u8,
    ])
}

/// Vuelca la configuración real de clocks, Host, Bridge y VDMA para diagnóstico.
fn dump_dsi_regs() {
    let clk = HP_SYS_CLKRST::regs();
    let h = MIPI_DSI_HOST::regs();
    let b = MIPI_DSI_BRIDGE::regs();
    let ch = VDMA::regs().ch(0);

    console::info!(
        "disp",
        "CLK ctrl02=0x{:08X} ctrl03=0x{:08X} ref0=0x{:08X} ref1=0x{:08X}",
        clk.peri_clk_ctrl02().read().bits(),
        clk.peri_clk_ctrl03().read().bits(),
        clk.ref_clk_ctrl0().read().bits(),
        clk.ref_clk_ctrl1().read().bits(),
    );
    console::info!(
        "disp",
        "HOST fmt=0x{:08X} mode=0x{:08X} pkt={} hline={} hsa={} hbp={}",
        h.dpi_color_coding().read().bits(),
        h.vid_mode_cfg().read().bits(),
        h.vid_pkt_size().read().bits(),
        h.vid_hline_time().read().bits(),
        h.vid_hsa_time().read().bits(),
        h.vid_hbp_time().read().bits(),
    );
    console::info!(
        "disp",
        "HOST v: vsa={} vbp={} vfp={} vact={} st=({:X},{:X})",
        h.vid_vsa_lines().read().bits(),
        h.vid_vbp_lines().read().bits(),
        h.vid_vfp_lines().read().bits(),
        h.vid_vactive_lines().read().bits(),
        h.int_st0().read().bits(),
        h.int_st1().read().bits(),
    );
    console::info!(
        "disp",
        "BRG px=0x{:08X} misc=0x{:08X} int=0x{:02X} fifo={}",
        b.pixel_type().read().bits(),
        b.dpi_misc_config().read().bits(),
        b.int_raw().read().bits(),
        b.fifo_flow_status().read().raw_buf_depth().bits(),
    );
    console::info!(
        "disp",
        "VDMA sar0=0x{:08X} llp0=0x{:08X} ctl0=0x{:08X} bts=0x{:08X}",
        ch.sar0().read().bits(),
        ch.llp0().read().bits(),
        ch.ctl0().read().bits(),
        ch.block_ts0().read().bits(),
    );
    console::info!(
        "disp",
        "PHY if=0x{:08X} clkmgr=0x{:08X} st=0x{:08X} mode=0x{:X} pwr=0x{:X}",
        h.phy_if_cfg().read().bits(),
        h.clkmgr_cfg().read().bits(),
        h.phy_status().read().bits(),
        h.mode_cfg().read().bits(),
        h.pwr_up().read().bits(),
    );
}

/// Commit seguro para ESP32-P4 v1.3:
/// 1) Completa el doble write-back del framebuffer (errata del silicio P4).
/// 2) Vacía `LLI_STORAGE` (2 descriptores de 64 B en SRAM interna) desde L1 DCache
///    para que el VDMA vea el cambio de buffer en el próximo frame inmediato.
fn commit_clean(dpi: &mut DsiDpi<'static>) {
    let fb = dpi.framebuffer_mut();
    let fb_addr = fb.as_ptr() as usize;
    let fb_len = fb.len();

    // 1ª pasada sobre el framebuffer (la 2ª la ejecuta dpi.commit() internamente)
    unsafe {
        cache::writeback_map(cache::CACHE_MAP_ALL_DATA, fb_addr, fb_len, false);
    }

    dpi.commit();

    // Write-back x2 de los descriptores LLI[0..2] en L2MEM usando el puntero real del VDMA
    let llp = VDMA::regs().ch(0).llp0().read().bits() & !0x3F;
    if (0x4FF0_0040..=0x4FFB_FF00).contains(&llp) {
        unsafe {
            cache::writeback_map(cache::CACHE_MAP_ALL_DATA, (llp - 0x40) as usize, 0xC0, true);
        }
    }
}

/// Commit con 1ª pasada de DCache acotada al rango físico de scanlines modificados (`C3-M10`).
fn commit_dirty(dpi: &mut DsiDpi<'static>, dirty_range: Option<(usize, usize)>) {
    let fb = dpi.framebuffer_mut();
    let fb_addr = fb.as_ptr() as usize;
    let fb_len = fb.len();
    let (off, len) = dirty_range.unwrap_or((0, fb_len));
    if len > 0 && off < fb_len {
        let wb_len = len.min(fb_len - off);
        unsafe {
            cache::writeback_map(cache::CACHE_MAP_ALL_DATA, fb_addr + off, wb_len, false);
        }
    }

    dpi.commit();

    let llp = VDMA::regs().ch(0).llp0().read().bits() & !0x3F;
    if (0x4FF0_0040..=0x4FFB_FF00).contains(&llp) {
        unsafe {
            cache::writeback_map(cache::CACHE_MAP_ALL_DATA, (llp - 0x40) as usize, 0xC0, true);
        }
    }
}

/// Commit para frames escritos directamente en PSRAM por DMA/PPA.
fn commit_dma(dpi: &mut DsiDpi<'static>) {
    dpi.commit();

    // Write-back x2 de los descriptores LLI[0..2] en L2MEM usando el puntero real del VDMA
    let llp = VDMA::regs().ch(0).llp0().read().bits() & !0x3F;
    if (0x4FF0_0040..=0x4FFB_FF00).contains(&llp) {
        unsafe {
            cache::writeback_map(cache::CACHE_MAP_ALL_DATA, (llp - 0x40) as usize, 0xC0, true);
        }
    }
}

enum DisplayState {
    Idle {
        dsi: MIPI_DSI<'static>,
        vdma: VDMA_CH0<'static>,
    },
    WaitingPower {
        dsi: MIPI_DSI<'static>,
        vdma: VDMA_CH0<'static>,
        bist_mode: bool,
    },
    WaitingReset {
        dsi_bus: MipiDsi<'static>,
        bist_mode: bool,
    },
    Active(DsiDpi<'static>),
    Failed,
}

const CACHE_TAG_NONE: u8 = 0;
const CACHE_TAG_DASHBOARD: u8 = 1;
const CACHE_TAG_TERMINAL: u8 = 2;

#[inline]
fn fb_slot(fb: &[u8]) -> (usize, u8) {
    if fb.as_ptr() as usize == psram::base() + FB0_OFFSET {
        (0, 1)
    } else {
        (1, 2)
    }
}

static PPA_CORE1_MS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

fn orient_to_u8(o: Orientation) -> u8 {
    match o {
        Orientation::Portrait0 => 0,
        Orientation::Landscape90 => 1,
        Orientation::Portrait180 => 2,
        Orientation::Landscape270 => 3,
    }
}

fn u8_to_orient(v: u8) -> Orientation {
    match v {
        1 => Orientation::Landscape90,
        2 => Orientation::Portrait180,
        3 => Orientation::Landscape270,
        _ => Orientation::Portrait0,
    }
}

fn ppa_core1_task(args: [usize; 4]) -> u32 {
    let src_ptr = args[0] as *const u8;
    let dst_ptr = args[1] as *mut u8;
    let src_w = args[2] & 0xFFFF;
    let src_h = (args[2] >> 16) & 0xFFFF;
    let orient = u8_to_orient((args[3] & 0xFF) as u8);
    let src_needs_wb = ((args[3] >> 8) & 1) != 0;
    let src_rgb565 = ((args[3] >> 9) & 1) != 0;

    let bpp = if src_rgb565 { 2usize } else { 3usize };
    let src_bytes = src_w.saturating_mul(src_h).saturating_mul(bpp);
    let src = unsafe { core::slice::from_raw_parts(src_ptr, src_bytes) };
    let dst = unsafe { core::slice::from_raw_parts_mut(dst_ptr, FB_BYTES) };

    let t0 = system::uptime_ms();
    let res = hw_ppa::srm_blit_fit_ex(
        src,
        src_w,
        src_h,
        dst,
        WIDTH,
        HEIGHT,
        orient,
        src_needs_wb,
        src_rgb565,
    );
    let dt = system::uptime_ms().saturating_sub(t0) as u32;
    PPA_CORE1_MS.store(dt, core::sync::atomic::Ordering::Relaxed);
    if res.is_ok() { 0 } else { 1 }
}

pub struct Display {
    state: DisplayState,
    orientation: Orientation,
    ppa_warned: bool,
    video_bg_clean: u8,
    video_last_geom: (u16, u16, Orientation),
    video_frames: u32,
    ppa_inflight: Option<u32>,
    fb_cache_tag: u8,
    fb_cache_mask: u8,
    term_last_kbd: [Option<KbdState>; 2],
    app_fb_synced: u8,
    app_prev_rect: Option<(u16, u16, u16, u16)>,
}

impl Display {
    pub fn new(dsi: MIPI_DSI<'static>, vdma: VDMA_CH0<'static>) -> Self {
        crate::kernel::runtime::display::register_ppa_ops(
            hw_ppa::try_fill_rect_rgb565,
            hw_ppa::try_blit_rect_rgb565,
            hw_ppa::try_blit_scaled_rgb565,
        );
        Self {
            state: DisplayState::Idle { dsi, vdma },
            orientation: Orientation::Portrait0,
            ppa_warned: false,
            video_bg_clean: 0,
            video_last_geom: (0, 0, Orientation::Portrait0),
            video_frames: 0,
            ppa_inflight: None,
            fb_cache_tag: CACHE_TAG_NONE,
            fb_cache_mask: 0,
            term_last_kbd: [None, None],
            app_fb_synced: 0,
            app_prev_rect: None,
        }
    }

    #[inline]
    fn invalidate_fb_cache(&mut self) {
        self.fb_cache_tag = CACHE_TAG_NONE;
        self.fb_cache_mask = 0;
        self.term_last_kbd = [None, None];
    }

    fn start_init(&mut self, bist_mode: bool, bus: &mut EventBus) {
        let prev = core::mem::replace(&mut self.state, DisplayState::Failed);
        let DisplayState::Idle { dsi, vdma } = prev else {
            self.state = prev;
            console::warn!("disp", "Pantalla ya inicializada (o en proceso/error)");
            return;
        };

        console::info!(
            "disp",
            "Iniciando secuencia LCD ({}) vía EventBus...",
            if bist_mode { "BIST" } else { "DPI RGB565" }
        );
        self.state = DisplayState::WaitingPower {
            dsi,
            vdma,
            bist_mode,
        };
        bus.emit(Event::Expander(ExpanderCommand::Backlight(false)));
        bus.emit(Event::Expander(ExpanderCommand::LcdPower(true)));
    }

    fn on_power_ready(&mut self, ok: bool, bus: &mut EventBus) {
        let prev = core::mem::replace(&mut self.state, DisplayState::Failed);
        let DisplayState::WaitingPower {
            dsi,
            vdma,
            bist_mode,
        } = prev
        else {
            self.state = prev;
            return;
        };

        if !ok {
            console::warn!("disp", "Abortando init: Expander reportó fallo en LCD_3V3");
            self.state = DisplayState::Idle { dsi, vdma };
            return;
        }

        console::info!(
            "disp",
            "Inicializando MIPI-DSI PHY ({} Mbps, 2 lanes)...",
            DSI_LANE_BITRATE_MBPS as u32
        );
        // Workaround ESP32-P4 v1.3: el D-PHY PLL usa PLL_F20M (20 MHz) fijo e ignora
        // PERI_CLK_CTRL03[26:16]. Pasar Xtal / 2 (= 20 MHz) hace que esp-hal calcule
        // M=60, N=1 para lograr 1200 Mbps reales en vez de 600 Mbps.
        let dsi_cfg = DsiConfig::default()
            .with_num_data_lanes(DataLanes::_2)
            .with_lane_bit_rate_mbps(DSI_LANE_BITRATE_MBPS)
            .with_phy_pll_refclk(MipiDsiPhyPllRefclkConfig::new(
                MipiDsiPhyPllRefclkSclk::Xtal,
                1, // div = 2 -> esp-hal ve 40 / 2 = 20 MHz
            ))
            .with_force_clock_lane_hs(false);

        let dsi_bus = match MipiDsi::new(dsi, vdma, dsi_cfg) {
            Ok(b) => b,
            Err(e) => {
                console::warn!("disp", "Fallo MipiDsi::new: {:?}", e);
                return;
            }
        };

        self.state = DisplayState::WaitingReset { dsi_bus, bist_mode };
        bus.emit(Event::Expander(ExpanderCommand::LcdReset));
    }

    fn on_reset_done(&mut self, ok: bool, bus: &mut EventBus) {
        let prev = core::mem::replace(&mut self.state, DisplayState::Failed);
        let DisplayState::WaitingReset {
            mut dsi_bus,
            bist_mode,
        } = prev
        else {
            self.state = prev;
            return;
        };

        if !ok {
            console::warn!("disp", "Abortando init: Expander reportó fallo en LCD_RST");
            return;
        }

        // 1) Secuencia DBI al controlador JD9365DA-H3
        {
            let mut dbi = dsi_bus.dbi(0);
            MIPI_DSI_HOST::regs()
                .cmd_mode_cfg()
                .modify(|_, w| w.ack_rqst_en().clear_bit());

            match read_panel_reg(0x04, 3) {
                Some(id) => console::info!(
                    "disp",
                    "JD9365 ID = {:02X} {:02X} {:02X}",
                    id[0],
                    id[1],
                    id[2]
                ),
                None => console::warn!("disp", "Sin respuesta del JD9365 al leer ID 0x04"),
            }

            for &(cmd, param, delay_ms) in JD9365_INIT_PRE_DISPON {
                if let Err(e) = dbi.write_cmd(cmd, &[param]) {
                    console::warn!("disp", "Fallo DBI cmd 0x{:02X}: {:?}", cmd, e);
                    return;
                }
                if !wait_dsi_cmd_empty() {
                    console::warn!("disp", "Timeout FIFO DBI tras cmd 0x{:02X}", cmd);
                    return;
                }
                if delay_ms > 0 {
                    system::delay_ms(delay_ms);
                }
            }

            if bist_mode {
                console::info!("disp", "Activando patrón BIST interno del JD9365...");
                for &(cmd, param, delay_ms) in JD9365_BIST_CMDS {
                    if let Err(e) = dbi.write_cmd(cmd, &[param]) {
                        console::warn!("disp", "Fallo BIST cmd 0x{:02X}: {:?}", cmd, e);
                        return;
                    }
                    if !wait_dsi_cmd_empty() {
                        console::warn!("disp", "Timeout FIFO BIST tras cmd 0x{:02X}", cmd);
                        return;
                    }
                    if delay_ms > 0 {
                        system::delay_ms(delay_ms);
                    }
                }
            }

            let _ = dbi.write_cmd(0xE0, &[0x00]);
            let _ = wait_dsi_cmd_empty();
            let _ = dbi.write_cmd(0x29, &[]);
            let _ = wait_dsi_cmd_empty();
            system::delay_ms(50);

            let pwr = read_panel_reg(0x0A, 1).map(|b| b[0]);
            let fmt = read_panel_reg(0x0C, 1).map(|b| b[0]);
            console::info!(
                "disp",
                "JD9365 estado -> PWR(0x0A)={:02X?} FMT(0x0C)={:02X?}",
                pwr,
                fmt
            );
        }

        // 2) Reservar doble framebuffer en PSRAM (64-byte aligned)
        let (Some(fb0), Some(fb1)) = (unsafe {
            (
                psram::slice_at(FB0_OFFSET, FB_BYTES),
                psram::slice_at(FB1_OFFSET, FB_BYTES),
            )
        }) else {
            console::warn!("disp", "PSRAM no disponible para framebuffers");
            return;
        };

        draw_color_bars(fb0);
        draw_color_bars(fb1);

        // 3) Workarounds de clocks para ESP32-P4 silicio v1.3
        boot::ensure_hp_plls_on();
        HP_SYS_CLKRST::regs()
            .ref_clk_ctrl1()
            .modify(|_, w| w.ref_240m_clk_en().set_bit());
        HP_SYS_CLKRST::regs()
            .soc_clk_ctrl0()
            .modify(|_, w| w.gdma_cpu_clk_en().set_bit());

        // 4) Configurar modo video DPI:
        //    - in_color_format: Rgb565 (2 MB en PSRAM), out_color_format: Rgb888 (panel FMT=0x70)
        //    - 1200 Mbps / 40 MHz -> ratio 3.75 exacto (~35 Hz sin underrun)
        //    - Sin modificar `vid_mode_cfg` después de `dsi_bus.dpi()`
        let dpi_cfg = DpiConfig {
            virtual_channel: 0,
            pixel_clock_mhz: DPI_CLOCK_MHZ,
            dpi_clk_src: DpiClockSource::PllF240m,
            in_color_format: ColorFormat::Rgb565,
            out_color_format: ColorFormat::Rgb565,
            timing: FrameTiming {
                h_active: WIDTH as u32,
                hsw: 20,
                hbp: 20,
                hfp: 40,
                v_active: HEIGHT as u32,
                vsw: 4,
                vbp: 30,
                vfp: 30,
            },
        };

        match dsi_bus.dpi(dpi_cfg, &[fb0, fb1]) {
            Ok(mut dpi) => {
                let host = MIPI_DSI_HOST::regs();

                // Mantener clock lane en HS continuo (estable para JD9365)
                host.lpclk_ctrl().modify(|_, w| {
                    w.auto_clklane_ctrl().clear_bit();
                    w.phy_txrequestclkhs().set_bit()
                });

                // Vaciar la caché L2 hacia PSRAM física y conmutar el framebuffer inicial
                draw_color_bars(dpi.framebuffer_mut());
                commit_clean(&mut dpi);

                // Limpiar flags iniciales y verificar estado real tras 200 ms
                let _ = host.int_st0().read().bits();
                let _ = host.int_st1().read().bits();
                system::delay_ms(200);
                let st0 = host.int_st0().read().bits();
                let st1 = host.int_st1().read().bits();
                let bridge = MIPI_DSI_BRIDGE::regs();
                console::info!(
                    "disp",
                    "DPI activo ({}Mbps / {}MHz RGB565) -> hline={} st=({:X},{:X}) brg_int=0x{:02X} fifo={}",
                    DSI_LANE_BITRATE_MBPS as u32,
                    DPI_CLOCK_MHZ as u32,
                    host.vid_hline_time().read().bits(),
                    st0,
                    st1,
                    bridge.int_raw().read().bits(),
                    bridge.fifo_flow_status().read().raw_buf_depth().bits(),
                );

                self.state = DisplayState::Active(dpi);
                self.publish_surface();
                bus.emit(Event::Expander(ExpanderCommand::Backlight(true)));
                bus.emit(Event::DisplayEvent(DisplayEvent::Ready));
            }
            Err(e) => {
                console::warn!("disp", "Fallo DsiDpi::new: {:?}", e);
            }
        }
    }

    fn redraw_bars(&mut self) {
        self.video_bg_clean = 0;
        self.invalidate_fb_cache();
        let DisplayState::Active(dpi) = &mut self.state else {
            console::warn!("disp", "Pantalla no iniciada (usa 'disp init')");
            return;
        };
        let t0 = system::uptime_ms();
        draw_color_bars(dpi.framebuffer_mut());
        commit_clean(dpi);
        console::info!(
            "disp",
            "Barras de color dibujadas + commit en {} ms",
            system::uptime_ms().saturating_sub(t0)
        );
    }

    fn redraw_fill(&mut self, color: u16) {
        self.video_bg_clean = 0;
        self.invalidate_fb_cache();
        let DisplayState::Active(dpi) = &mut self.state else {
            console::warn!("disp", "Pantalla no iniciada (usa 'disp init')");
            return;
        };
        let t0 = system::uptime_ms();
        fill_solid(dpi.framebuffer_mut(), rgb565_to_rgb888(color));
        commit_clean(dpi);
        console::info!(
            "disp",
            "Relleno 0x{:04X} + commit en {} ms",
            color,
            system::uptime_ms().saturating_sub(t0)
        );
    }

    #[inline]
    fn fb_slot_bit(fb_ptr: usize) -> u8 {
        let base = psram::base();
        if base != 0 && fb_ptr >= base + psram::map::FB1_OFFSET {
            0b10
        } else {
            0b01
        }
    }

    fn publish_surface(&mut self) {
        if let DisplayState::Active(dpi) = &mut self.state {
            let ptr = if crate::kernel::runtime::display::is_app_active() {
                if let Some(shadow) =
                    unsafe { psram::slice_at(psram::map::APP_SHADOW_FB_OFFSET, FB_BYTES) }
                {
                    shadow.as_mut_ptr() as *mut u16
                } else {
                    dpi.framebuffer_mut().as_mut_ptr() as *mut u16
                }
            } else {
                dpi.framebuffer_mut().as_mut_ptr() as *mut u16
            };
            crate::kernel::runtime::display::publish(
                ptr,
                gfx::PANEL_W as u16,
                gfx::PANEL_H as u16,
                self.orientation,
                true,
            );
        }
    }

    fn app_present(&mut self, dirty_offset: u32, dirty_len: u32) {
        let has_shadow =
            unsafe { psram::slice_at(psram::map::APP_SHADOW_FB_OFFSET, FB_BYTES) }.is_some();
        if !has_shadow {
            if let DisplayState::Active(dpi) = &mut self.state {
                let range = if dirty_len == 0 {
                    None
                } else {
                    Some((dirty_offset as usize, dirty_len as usize))
                };
                commit_dirty(dpi, range);
            }
            self.publish_surface();
            return;
        }

        let row_bytes = WIDTH * 2;
        let (y0, y1) = if dirty_len == 0 || (dirty_offset as usize) >= FB_BYTES {
            (0u16, HEIGHT as u16)
        } else {
            let off = dirty_offset as usize;
            let end = off.saturating_add(dirty_len as usize).min(FB_BYTES);
            let ry0 = (off / row_bytes).min(HEIGHT) as u16;
            let ry1 = ((end + row_bytes - 1) / row_bytes).min(HEIGHT) as u16;
            (ry0, ry1)
        };
        self.app_present_phys_rect(0, y0, WIDTH as u16, y1.saturating_sub(y0));
    }

    /// Sincroniza un rectángulo físico `(x, y, w, h)` desde `APP_SHADOW_FB` al backbuffer
    /// hardware activo (`FB0`/`FB1`), manteniendo la unión 2D con el rectángulo del frame previo.
    fn app_present_phys_rect(&mut self, x: u16, y: u16, w: u16, h: u16) {
        let DisplayState::Active(dpi) = &mut self.state else {
            return;
        };
        let Some(shadow) = (unsafe { psram::slice_at(psram::map::APP_SHADOW_FB_OFFSET, FB_BYTES) })
        else {
            commit_dirty(dpi, None);
            self.publish_surface();
            return;
        };

        let fb = dpi.framebuffer_mut();
        let fb_len = fb.len().min(FB_BYTES);
        let fb_bit = Self::fb_slot_bit(fb.as_ptr() as usize);

        let cur = if w == 0 || h == 0 {
            (0u16, 0u16, WIDTH as u16, HEIGHT as u16)
        } else {
            let x0 = x.min(WIDTH as u16);
            let y0 = y.min(HEIGHT as u16);
            let x1 = x.saturating_add(w).min(WIDTH as u16);
            let y1 = y.saturating_add(h).min(HEIGHT as u16);
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            (x0, y0, x1, y1)
        };

        let (ux0, uy0, ux1, uy1) = if (self.app_fb_synced & fb_bit) == 0 {
            self.app_fb_synced |= fb_bit;
            (0u16, 0u16, WIDTH as u16, HEIGHT as u16)
        } else if let Some((px0, py0, px1, py1)) = self.app_prev_rect {
            (
                px0.min(cur.0),
                py0.min(cur.1),
                px1.max(cur.2).min(WIDTH as u16),
                py1.max(cur.3).min(HEIGHT as u16),
            )
        } else {
            (0u16, 0u16, WIDTH as u16, HEIGHT as u16)
        };

        // Ruta rápida por hardware PPA / 2D-DMA para bloques >= 4 KiB (cero copia CPU en PSRAM)
        if ux1 > ux0 && uy1 > uy0 {
            let uw = (ux1 - ux0) as usize;
            let uh = (uy1 - uy0) as usize;
            if uw.saturating_mul(uh).saturating_mul(2) >= hw_ppa::PPA_MIN_BYTES
                && hw_ppa::srm_copy_rect_rgb565(
                    shadow,
                    WIDTH,
                    HEIGHT,
                    ux0 as usize,
                    uy0 as usize,
                    uw,
                    uh,
                    fb,
                    WIDTH,
                    HEIGHT,
                    ux0 as usize,
                    uy0 as usize,
                    Orientation::Portrait0,
                    true,
                    false,
                    true,
                )
                .is_ok()
            {
                self.app_prev_rect = Some(cur);
                commit_dma(dpi);
                return;
            }
        }

        let row_bytes = WIDTH * 2;
        if ux0 == 0 && ux1 as usize == WIDTH {
            let copy_off = (uy0 as usize) * row_bytes;
            let copy_end = ((uy1 as usize) * row_bytes).min(fb_len);
            if copy_end > copy_off {
                fb[copy_off..copy_end].copy_from_slice(&shadow[copy_off..copy_end]);
                self.app_prev_rect = Some(cur);
                commit_dirty(dpi, Some((copy_off, copy_end - copy_off)));
                return;
            }
        } else if ux1 > ux0 && uy1 > uy0 {
            let col_off = (ux0 as usize) * 2;
            let col_bytes = ((ux1 - ux0) as usize) * 2;
            for py in (uy0 as usize)..(uy1 as usize) {
                let off = py * row_bytes + col_off;
                let end = off + col_bytes;
                if end <= fb_len {
                    fb[off..end].copy_from_slice(&shadow[off..end]);
                }
            }
            let dirty_off = (uy0 as usize) * row_bytes;
            let dirty_end = ((uy1 as usize) * row_bytes).min(fb_len);
            self.app_prev_rect = Some(cur);
            commit_dirty(dpi, Some((dirty_off, dirty_end.saturating_sub(dirty_off))));
            return;
        }

        self.app_prev_rect = Some(cur);
        commit_dirty(dpi, Some((0, 0)));
    }

    /// Escala por hardware PPA SRM un buffer RGB565 empaquetado previamente copiado a
    /// `APP_DMA_BOUNCE_OFFSET` directo al backbuffer hardware (`FB0`/`FB1`) con 1 sola pasada DMA.
    /// `flags` bit 0 = `1` -> stretch full-screen; `0` -> aspect-ratio fit centrado con bandas negras.
    fn app_present_scaled(&mut self, src_w: u16, src_h: u16, flags: u32) {
        let DisplayState::Active(dpi) = &mut self.state else {
            return;
        };
        let sw = src_w as usize;
        let sh = src_h as usize;
        let src_bytes = sw.saturating_mul(sh).saturating_mul(2);
        if sw == 0 || sh == 0 || src_bytes > psram::map::APP_DMA_BOUNCE_MAX {
            return;
        }
        let Some(bounce) = (unsafe { psram::slice_at(psram::map::APP_DMA_BOUNCE_OFFSET, src_bytes) })
        else {
            return;
        };

        let stretch = (flags & 1) != 0;
        let geom_key = (
            src_w,
            if stretch { src_h | 0x8000 } else { src_h & 0x7FFF },
            self.orientation,
        );
        if self.video_last_geom != geom_key {
            self.video_bg_clean = 0;
            self.video_last_geom = geom_key;
        }
        self.app_fb_synced = 0;
        self.app_prev_rect = None;

        let fb = dpi.framebuffer_mut();
        let fb_bit = Self::fb_slot_bit(fb.as_ptr() as usize);
        if (self.video_bg_clean & fb_bit) == 0 {
            fb.fill(0);
            unsafe {
                cache::writeback(fb.as_ptr() as usize, fb.len());
            }
            self.video_bg_clean |= fb_bit;
        }

        if hw_ppa::srm_blit_scaled_rect_rgb565(
            bounce,
            sw,
            sh,
            fb,
            WIDTH,
            HEIGHT,
            0,
            0,
            WIDTH,
            HEIGHT,
            self.orientation,
            !stretch,
            false,
            true,
            false,
            false,
        )
        .is_ok()
        {
            commit_dma(dpi);
            return;
        }

        // Fallback CPU nearest-neighbor directo a `fb` cuando PPA no soporta la geometría
        let src_u16 = unsafe { core::slice::from_raw_parts(bounce.as_ptr() as *const u16, sw * sh) };
        let (lw, lh) = self.orientation.logical_size(WIDTH as i32, HEIGHT as i32);
        let (dw, dh) = if stretch {
            (lw as usize, lh as usize)
        } else {
            let by_w = ((lw as usize) * sh) / sw;
            if by_w <= lh as usize {
                (lw as usize, by_w.max(1))
            } else {
                ((((lh as usize) * sw) / sh).max(1), lh as usize)
            }
        };
        let ox = ((lw as usize).saturating_sub(dw)) / 2;
        let oy = ((lh as usize).saturating_sub(dh)) / 2;
        let mut canvas = Canvas::new(fb, WIDTH, HEIGHT, self.orientation);
        for dy in 0..dh {
            let sy = (dy * sh) / dh;
            let row = &src_u16[sy * sw..(sy + 1) * sw];
            for dx in 0..dw {
                let sx = (dx * sw) / dw;
                canvas.put_pixel((ox + dx) as i32, (oy + dy) as i32, Color::from_rgb565(row[sx]));
            }
        }
        commit_clean(dpi);
    }

    fn set_orientation(&mut self, orientation: Orientation) {
        self.video_bg_clean = 0;
        self.invalidate_fb_cache();
        self.app_fb_synced = 0;
        self.app_prev_rect = None;
        self.orientation = orientation;
        self.publish_surface();
    }

    fn redraw_dashboard(&mut self, data: DashboardData) {
        self.video_bg_clean = 0;
        if self.fb_cache_tag != CACHE_TAG_DASHBOARD {
            self.fb_cache_tag = CACHE_TAG_DASHBOARD;
            self.fb_cache_mask = 0;
        }
        let DisplayState::Active(dpi) = &mut self.state else {
            return;
        };
        let dirty = {
            let fb = dpi.framebuffer_mut();
            let (_, fb_bit) = fb_slot(fb);
            let mut c = Canvas::new(fb, WIDTH, HEIGHT, self.orientation);
            if (self.fb_cache_mask & fb_bit) == 0 {
                gfx::dashboard::render(&mut c, &data);
                self.fb_cache_mask |= fb_bit;
            } else {
                gfx::dashboard::render_dynamic(&mut c, &data);
            }
            c.dirty_byte_range()
        };
        commit_dirty(dpi, dirty);
    }

    fn redraw_terminal(&mut self, input: CommandLine, kbd: KbdState) {
        self.video_bg_clean = 0;
        if self.fb_cache_tag != CACHE_TAG_TERMINAL {
            self.fb_cache_tag = CACHE_TAG_TERMINAL;
            self.fb_cache_mask = 0;
            self.term_last_kbd = [None, None];
        }
        let DisplayState::Active(dpi) = &mut self.state else {
            return;
        };
        let snap = console::snapshot();
        let mut line_refs = [""; console::LOG_CAPACITY];
        for i in 0..snap.len() {
            line_refs[i] = snap.line(i);
        }
        let dirty = {
            let fb = dpi.framebuffer_mut();
            let (fb_idx, fb_bit) = fb_slot(fb);
            let mut c = Canvas::new(fb, WIDTH, HEIGHT, self.orientation);
            if (self.fb_cache_mask & fb_bit) == 0 {
                gfx::terminal::render(&mut c, input.as_str(), &line_refs[..snap.len()], kbd);
                self.fb_cache_mask |= fb_bit;
                self.term_last_kbd[fb_idx] = Some(kbd);
            } else {
                gfx::terminal::render_log_panel_only(&mut c, input.as_str(), &line_refs[..snap.len()]);
                if self.term_last_kbd[fb_idx] != Some(kbd) {
                    gfx::terminal::render_keyboard_only(&mut c, kbd);
                    self.term_last_kbd[fb_idx] = Some(kbd);
                }
            }
            c.dirty_byte_range()
        };
        commit_dirty(dpi, dirty);
    }

    fn blit_image(
        &mut self,
        width: u16,
        height: u16,
        rgb_offset: usize,
        used_hw: bool,
        is_rgb565: bool,
    ) {
        self.video_bg_clean = 0;
        self.invalidate_fb_cache();
        let DisplayState::Active(dpi) = &mut self.state else {
            return;
        };
        let bpp = if is_rgb565 { 2usize } else { 3usize };
        let px_bytes = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(bpp);
        let Some(src_bgr) = (unsafe { psram::slice_at(rgb_offset, px_bytes) }) else {
            console::warn!("disp", "PSRAM no disponible para superficie de imagen");
            return;
        };

        let t0 = system::uptime_ms();
        let fb = dpi.framebuffer_mut();
        fill_solid(fb, (0, 0, 0));
        unsafe {
            cache::writeback_map(cache::CACHE_MAP_ALL_DATA, fb.as_ptr() as usize, fb.len(), true);
        }

        let res = hw_ppa::srm_blit_fit_ex(
            src_bgr,
            width as usize,
            height as usize,
            fb,
            WIDTH,
            HEIGHT,
            self.orientation,
            !used_hw,
            is_rgb565,
        );
        let t1 = system::uptime_ms();

        match res {
            Ok(()) => {
                commit_dma(dpi);
                let t2 = system::uptime_ms();
                console::info!(
                    "disp",
                    "Imagen {}x{} ({}) PPA={}ms commit={}ms",
                    width,
                    height,
                    self.orientation.as_str(),
                    t1.saturating_sub(t0),
                    t2.saturating_sub(t1),
                );
            }
            Err(e) => {
                if !self.ppa_warned {
                    self.ppa_warned = true;
                    console::warn!("disp", "PPA fallo ({:?}), usando CPU fallback", e);
                }
                if !is_rgb565 {
                    if used_hw {
                        unsafe {
                            cache::invalidate_map(
                                cache::CACHE_MAP_ALL_DATA,
                                src_bgr.as_ptr() as usize,
                                px_bytes,
                                true,
                            );
                        }
                    }
                    {
                        let mut c = Canvas::new(dpi.framebuffer_mut(), WIDTH, HEIGHT, self.orientation);
                        c.blit_bgr_fit(src_bgr, width as usize, height as usize);
                    }
                    commit_clean(dpi);
                    console::info!(
                        "disp",
                        "Imagen {}x{} ({}) CPU+commit={}ms",
                        width,
                        height,
                        self.orientation.as_str(),
                        system::uptime_ms().saturating_sub(t0),
                    );
                }
            }
        }
    }

    /// Si Core 1 ya terminó el PPA en curso, hace `commit_dma` sin bloquear.
    fn poll_ppa_inflight(&mut self) {
        let Some(seq) = self.ppa_inflight else {
            return;
        };
        if smp::is_done(seq) {
            self.finish_ppa_inflight();
        }
    }

    /// Espera al PPA en curso en Core 1 (si hay uno) y commitea el framebuffer listo.
    fn finish_ppa_inflight(&mut self) {
        let Some(seq) = self.ppa_inflight.take() else {
            return;
        };
        let status = smp::wait_seq(seq, 200);
        let DisplayState::Active(dpi) = &mut self.state else {
            return;
        };
        if status == Some(0) {
            let t0 = system::uptime_ms();
            commit_dma(dpi);
            let commit_ms = system::uptime_ms().saturating_sub(t0);
            self.video_frames = self.video_frames.wrapping_add(1);
            if self.video_frames % 30 == 1 {
                console::info!(
                    "disp",
                    "vid-hw[C1]: ppa={}ms commit={}ms",
                    PPA_CORE1_MS.load(core::sync::atomic::Ordering::Relaxed),
                    commit_ms,
                );
            }
        } else if !self.ppa_warned {
            self.ppa_warned = true;
            console::warn!("disp", "PPA en Core 1 fallo o timeout (status={:?})", status);
        }
    }

    fn show_video_frame(
        &mut self,
        width: u16,
        height: u16,
        rgb_offset: usize,
        used_hw: bool,
        is_rgb565: bool,
    ) {
        self.finish_ppa_inflight();
        self.invalidate_fb_cache();

        let DisplayState::Active(dpi) = &mut self.state else {
            return;
        };

        let src_rgb565 = is_rgb565;
        let bpp = if src_rgb565 { 2usize } else { 3usize };
        let px_bytes = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(bpp);
        let Some(src_bgr) = (unsafe { psram::slice_at(rgb_offset, px_bytes) }) else {
            return;
        };

        let geom = (width, height, self.orientation);
        if self.video_last_geom != geom {
            self.video_last_geom = geom;
            self.video_bg_clean = 0;
        }

        let fb = dpi.framebuffer_mut();
        let (_, fb_bit) = fb_slot(fb);

        // Limpiar barras negras 1 sola vez por framebuffer y flushear DCache
        if (self.video_bg_clean & fb_bit) == 0 {
            fill_solid(fb, (0, 0, 0));
            unsafe {
                cache::writeback_map(cache::CACHE_MAP_ALL_DATA, fb.as_ptr() as usize, fb.len(), true);
            }
            self.video_bg_clean |= fb_bit;
        }

        let src_needs_wb = !used_hw;
        let args = [
            src_bgr.as_ptr() as usize,
            fb.as_mut_ptr() as usize,
            (width as usize) | ((height as usize) << 16),
            (orient_to_u8(self.orientation) as usize)
                | ((src_needs_wb as usize) << 8)
                | ((src_rgb565 as usize) << 9),
        ];

        // Despachar PPA SRM a Core 1 y devolver el control a Core 0 de inmediato
        if let Some(seq) = smp::submit_fn(Core1Job::Custom, ppa_core1_task, args, true) {
            self.ppa_inflight = Some(seq);
            return;
        }

        // Fallback síncrono en Core 0 si Core 1 estuviera offline o con la cola llena
        let res = hw_ppa::srm_blit_fit_ex(
            src_bgr,
            width as usize,
            height as usize,
            fb,
            WIDTH,
            HEIGHT,
            self.orientation,
            src_needs_wb,
            src_rgb565,
        );
        match res {
            Ok(()) => commit_dma(dpi),
            Err(e) => {
                if !self.ppa_warned {
                    self.ppa_warned = true;
                    console::warn!("disp", "PPA fallo ({:?}), usando CPU fallback", e);
                }
                if !src_rgb565 {
                    if used_hw {
                        unsafe {
                            cache::invalidate_map(
                                cache::CACHE_MAP_ALL_DATA,
                                src_bgr.as_ptr() as usize,
                                px_bytes,
                                true,
                            );
                        }
                    }
                    {
                        let mut c =
                            Canvas::new(dpi.framebuffer_mut(), WIDTH, HEIGHT, self.orientation);
                        c.blit_bgr_fit(src_bgr, width as usize, height as usize);
                    }
                    commit_clean(dpi);
                }
            }
        }
    }

    fn redraw_demo(&mut self) {
        self.video_bg_clean = 0;
        self.invalidate_fb_cache();
        let DisplayState::Active(dpi) = &mut self.state else {
            console::warn!("disp", "Pantalla no iniciada (usa 'disp init')");
            return;
        };
        let t0 = system::uptime_ms();
        {
            let mut c = Canvas::new(dpi.framebuffer_mut(), WIDTH, HEIGHT, self.orientation);
            let root = c.bounds();
            c.clear(Color::BG_DARK);
            c.draw_rect(0, 0, root.w, root.h, 4, Color::ORANGE);

            let inner = root.inset(24);
            let header_h = if root.is_landscape() { 84 } else { 104 };
            let (header, main) = inner.split_top(header_h, 20);

            // Cabecera responsive (título + subtítulo dentro del container `header` con margen 16)
            c.fill_rect(header.x, header.y, header.w, header.h, Color::PANEL);
            c.draw_rect(header.x, header.y, header.w, header.h, 2, Color::ORANGE);
            let title_scale = if root.is_landscape() { 3 } else { 4 };
            let (h_title, h_sub) = header.inset(14).split_top(title_scale * 8 + 4, 4);
            c.draw_text_in(h_title, "PIZZA-KERNEL", title_scale, Color::ORANGE, None);
            let mut sub = c.text_in(h_sub, 2, Color::WHITE, None);
            let _ = write!(sub, "{}x{} | {}", root.w, root.h, self.orientation.as_str());

            // Breakpoint responsive: 3 columnas en Landscape vs 2 arriba + 1 abajo en Portrait
            let (card_lines, card_circles, card_info): (Rect, Rect, Rect) = if root.is_landscape() {
                let [a, b, d] = main.split_h::<3>(20);
                (a, b, d)
            } else {
                let (top_row, bot) = main.split_top(380, 20);
                let [a, b] = top_row.split_h::<2>(20);
                (a, b, bot)
            };

            // Tarjeta 1: Líneas relativas al body
            let b1 = draw_card(&mut c, card_lines, 16, "BRESENHAM", Color::CYAN);
            c.draw_line(b1.x, b1.y, b1.x + b1.w - 1, b1.y + b1.h - 1, Color::CYAN);
            c.draw_line(b1.x + b1.w - 1, b1.y, b1.x, b1.y + b1.h - 1, Color::YELLOW);

            // Tarjeta 2: 4 círculos centrados en su grilla 2x2 interna
            let b2 = draw_card(&mut c, card_circles, 16, "PRIMITIVAS", Color::GREEN);
            let [r0, r1] = b2.split_v::<2>(12);
            let [c00, c01] = r0.split_h::<2>(12);
            let [c10, c11] = r1.split_h::<2>(12);
            let rad = (c00.w.min(c00.h) / 2 - 8).max(8);
            c.fill_circle(c00.x + c00.w / 2, c00.y + c00.h / 2, rad, Color::RED);
            c.fill_circle(c01.x + c01.w / 2, c01.y + c01.h / 2, rad, Color::GREEN);
            c.fill_circle(c10.x + c10.w / 2, c10.y + c10.h / 2, rad, Color::BLUE);
            c.fill_circle(c11.x + c11.w / 2, c11.y + c11.h / 2, rad, Color::ORANGE);

            // Tarjeta 3: Info del sistema
            let b3 = draw_card(&mut c, card_info, 16, "SISTEMA", Color::ORANGE);
            let mut tw = c.text_in(b3, 2, Color::WHITE, None);
            let _ = writeln!(tw, "Modo: {}", if root.is_landscape() { "LANDSCAPE" } else { "PORTRAIT" });
            let _ = writeln!(tw, "Area: {}x{}", b3.w, b3.h);
            let _ = writeln!(tw, "Uptime: {} ms", system::uptime_ms());
            let _ = writeln!(tw, "Heap: 0 B alloc GFX");
            let _ = writeln!(tw, "Usa: disp rot 0|90|180|270");
        }
        commit_clean(dpi);
        console::info!(
            "disp",
            "Demo responsive ({}) + commit en {} ms",
            self.orientation.as_str(),
            system::uptime_ms().saturating_sub(t0)
        );
    }

    /// Alterna el generador interno de barras del DSI Host (VID_MODE_CFG bit 16: `vpg_en`).
    fn toggle_vpg(&self) {
        if !matches!(self.state, DisplayState::Active(_)) {
            console::warn!("disp", "Pantalla no iniciada (usa 'disp init')");
            return;
        }
        let host = MIPI_DSI_HOST::regs();
        let mut enabled = false;
        host.vid_mode_cfg().modify(|r, w| unsafe {
            let next = r.bits() ^ (1 << 16);
            enabled = (next & (1 << 16)) != 0;
            w.bits(next)
        });
        console::info!(
            "disp",
            "DSI Host VPG (color bars por hardware) -> {}",
            if enabled { "ON" } else { "OFF" }
        );
    }
}

impl Slice for Display {
    fn name(&self) -> &'static str {
        "display"
    }

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE
            .union(EventMask::CORE1_DONE)
            .union(EventMask::DISPLAY)
            .union(EventMask::EXPANDER_EVENT)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                console::info!(
                    "disp",
                    "Driver JD9365 MIPI-DSI registrado (usa 'disp init' o 'disp bist')"
                );
            }
            &Event::Core1Done(res) if matches!(res.job, Core1Job::Custom) => {
                self.poll_ppa_inflight();
            }
            &Event::Display(cmd) => {
                if !matches!(cmd, DisplayCommand::ShowVideoFrame { .. }) {
                    self.finish_ppa_inflight();
                }
                match cmd {
                    DisplayCommand::Init => self.start_init(false, bus),
                    DisplayCommand::InitBist => self.start_init(true, bus),
                    DisplayCommand::Bars => self.redraw_bars(),
                    DisplayCommand::Fill(color) => self.redraw_fill(color),
                    DisplayCommand::ToggleVpg => self.toggle_vpg(),
                    DisplayCommand::DumpRegs => dump_dsi_regs(),
                    DisplayCommand::Demo => self.redraw_demo(),
                    DisplayCommand::SetOrientation(orient) => self.set_orientation(orient),
                    DisplayCommand::Dashboard(data) => self.redraw_dashboard(data),
                    DisplayCommand::Terminal(input, kbd) => self.redraw_terminal(input, kbd),
                    DisplayCommand::BlitImage {
                        width,
                        height,
                        rgb_offset,
                        used_hw,
                        is_rgb565,
                    } => {
                        self.blit_image(width, height, rgb_offset as usize, used_hw, is_rgb565);
                    }
                    DisplayCommand::ShowVideoFrame {
                        width,
                        height,
                        rgb_offset,
                        used_hw,
                        is_rgb565,
                    } => {
                        self.show_video_frame(
                            width,
                            height,
                            rgb_offset as usize,
                            used_hw,
                            is_rgb565,
                        );
                    }
                    DisplayCommand::AppSyncSurface => {
                        self.invalidate_fb_cache();
                        self.app_fb_synced = 0;
                        self.app_prev_rect = None;
                        if let Some(shadow) =
                            unsafe { psram::slice_at(psram::map::APP_SHADOW_FB_OFFSET, FB_BYTES) }
                        {
                            shadow.fill(0);
                        }
                        if let DisplayState::Active(dpi) = &mut self.state {
                            let fb = dpi.framebuffer_mut();
                            let fb_bit = Self::fb_slot_bit(fb.as_ptr() as usize);
                            fb.fill(0);
                            self.app_fb_synced = fb_bit;
                            commit_clean(dpi);
                        }
                        self.publish_surface();
                    }
                    DisplayCommand::AppPresent {
                        dirty_offset,
                        dirty_len,
                    } => self.app_present(dirty_offset, dirty_len),
                    DisplayCommand::AppPresentRect { x, y, w, h } => {
                        self.app_present_phys_rect(x, y, w, h)
                    }
                    DisplayCommand::AppPresentScaled { src_w, src_h, flags } => {
                        self.app_present_scaled(src_w, src_h, flags)
                    }
                }
            }
            &Event::ExpanderEvent(ev) => match ev {
                ExpanderEvent::LcdPowerReady(ok) => self.on_power_ready(ok, bus),
                ExpanderEvent::LcdResetDone(ok) => self.on_reset_done(ok, bus),
            },
            _ => {}
        }
    }
}