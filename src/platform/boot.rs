use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use esp_hal::peripherals::{HP_SYS_CLKRST, PMU};

use crate::platform::{mmio, system};

// Registros para silenciar I2S0 + AHB-GDMA CH0 en caso de pánico sin acoplar `platform` a `drivers`.
const HP_CLKRST_SOC_CLK_CTRL1: usize = 0x500E_6018; // bit 3  = ahb_pdma_sys_clk_en
const HP_CLKRST_SOC_CLK_CTRL2: usize = 0x500E_601C; // bit 14 = i2s0_apb_clk_en
const I2S0_TX_CONF: usize = 0x500C_6024;            // bit 2  = TX_START
const AHB_DMA_OUT_LINK_CH0: usize = 0x5008_50E0;    // bit 0  = OUTLINK_STOP

// Registros PMU para LDO interno VO4 (ext_ldo[4], VDD_IO_5 / VDD_SDIO GPIO39..48).
const PMU_EXT_LDO4_CFG0: usize = 0x5011_51D8;
const PMU_EXT_LDO4_CFG1: usize = 0x5011_51DC;

// Registros globales de 2D-DMA compartidos entre `hw_jpeg` (CH0) y `hw_ppa` (CH1).
const DMA2D_BASE: usize = 0x5008_8000;
const DMA2D_RST_CONF: usize = DMA2D_BASE + 0xA04;
const DMA2D_OUT_ARB_CONFIG: usize = DMA2D_BASE + 0xA18;
const DMA2D_IN_ARB_CONFIG: usize = DMA2D_BASE + 0xA1C;

static DMA2D_INITIALIZED: AtomicBool = AtomicBool::new(false);

#[repr(C)]
#[allow(dead_code)]
pub struct EspAppDesc {
    magic_word: u32,
    secure_version: u32,
    reserv1: [u32; 2],
    version: [u8; 32],
    project_name: [u8; 32],
    time: [u8; 16],
    date: [u8; 16],
    idf_ver: [u8; 32],
    app_elf_sha256: [u8; 32],
    reserv2: [u32; 20],
}

const fn to_fixed_cstr<const N: usize>(s: &str) -> [u8; N] {
    let bytes = s.as_bytes();
    let mut out = [0u8; N];
    let mut i = 0;

    while i < bytes.len() && i < N - 1 {
        out[i] = bytes[i];
        i += 1;
    }

    out
}

#[used]
#[unsafe(link_section = ".rodata_desc")]
#[unsafe(export_name = "esp_app_desc")]
pub static ESP_APP_DESC: EspAppDesc = EspAppDesc {
    magic_word: 0xABCD_5432,
    secure_version: 0,
    reserv1: [0; 2],
    version: to_fixed_cstr(env!("CARGO_PKG_VERSION")),
    project_name: to_fixed_cstr(env!("CARGO_PKG_NAME")),
    time: [0; 16],
    date: [0; 16],
    idf_ver: to_fixed_cstr("rust-no-std"),
    app_elf_sha256: [0; 32],
    reserv2: [0; 20],
};

fn cstr_bytes_to_str(bytes: &'static [u8]) -> &'static str {
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..len]).unwrap_or("invalid-utf8")
}

pub fn project_name() -> &'static str {
    cstr_bytes_to_str(&ESP_APP_DESC.project_name)
}

pub fn version() -> &'static str {
    cstr_bytes_to_str(&ESP_APP_DESC.version)
}

/// Workaround centralizado para ESP32-P4 v1.3: fuerza PLLs e ICG globales activos
/// (evita duplicarlo en `display.rs` y `sdhost.rs`).
#[allow(dead_code)]
pub fn ensure_hp_plls_on() {
    PMU::regs().imm_hp_ck_power().write(|w| unsafe {
        w.tie_high_xpd_pll().bits(0xF);
        w.tie_high_xpd_pll_i2c().bits(0xF);
        w.tie_high_global_pll_icg().bits(0xF)
    });
}

/// Enciende el LDO interno VO4 (`ext_ldo[4]`) a 3.3 V para alimentar `VDD_IO_5` / `VDD_SDIO`
/// (GPIO39..48, compartido por microSD y C6), que `Psram::new()` deja apagado.
#[allow(dead_code)]
pub fn enable_ldo_vo4_3v3() {
    unsafe {
        mmio::write(PMU_EXT_LDO4_CFG1, 0x5700_0000);
        mmio::write(PMU_EXT_LDO4_CFG0, 0x4020_0180);
    }
    system::delay_ms(15);
}

/// Inicializa el bloque global 2D-DMA una sola vez (reloj + reset único + árbitros).
/// Compartido entre `hw_jpeg` (CH0) y `hw_ppa` (CH1) para evitar que uno resetee al otro.
pub fn ensure_dma2d_init() {
    if DMA2D_INITIALIZED.load(Ordering::Acquire) {
        return;
    }

    let clkrst = HP_SYS_CLKRST::regs();
    clkrst
        .soc_clk_ctrl1()
        .modify(|_, w| w.dma2d_sys_clk_en().set_bit());
    clkrst
        .hp_rst_en0()
        .modify(|_, w| w.rst_en_dma2d().set_bit());
    clkrst
        .hp_rst_en0()
        .modify(|_, w| w.rst_en_dma2d().clear_bit());

    unsafe {
        mmio::rmw(DMA2D_RST_CONF, 1 << 2, 1 << 2); // CLK_EN
        mmio::rmw(DMA2D_RST_CONF, 1 << 0, 1 << 0); // AXIM_RD_RST = 1
        mmio::rmw(DMA2D_RST_CONF, 1 << 0, 0);      // AXIM_RD_RST = 0
        mmio::rmw(DMA2D_RST_CONF, 1 << 1, 1 << 1); // AXIM_WR_RST = 1
        mmio::rmw(DMA2D_RST_CONF, 1 << 1, 0);      // AXIM_WR_RST = 0
        mmio::write(DMA2D_OUT_ARB_CONFIG, 0);
        mmio::write(DMA2D_IN_ARB_CONFIG, 0);
    }

    DMA2D_INITIALIZED.store(true, Ordering::Release);
}

/// Detiene I2S0 TX y AHB-GDMA CH0 si sus relojes están activos, evitando audio en bucle tras un panic.
fn silence_audio_dma() {
    unsafe {
        if (mmio::read(HP_CLKRST_SOC_CLK_CTRL2) & (1 << 14)) != 0 {
            let conf = mmio::read(I2S0_TX_CONF);
            mmio::write(I2S0_TX_CONF, conf & !(1 << 2));
        }
        if (mmio::read(HP_CLKRST_SOC_CLK_CTRL1) & (1 << 3)) != 0 {
            mmio::write(AHB_DMA_OUT_LINK_CH0, 1 << 0);
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    silence_audio_dma();
    esp_println::println!("\n[PANIC] {}", info);
    esp_println::println!("[PANIC] Reiniciando automaticamente en 1.5 s...");
    let t0 = system::uptime_ms();
    while system::uptime_ms().wrapping_sub(t0) < 1500 {
        core::hint::spin_loop();
    }
    system::reboot();
}
