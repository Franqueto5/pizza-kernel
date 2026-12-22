use esp_hal::peripherals::{GPIO, HP_SYS_CLKRST, IO_MUX};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::kernel::arbiter::{self, Access, ArbiterError, Owner, ResourceId};
use crate::platform::{boot, cache, console, gpio_irq, mmio, system};

const SDHOST_BASE: usize = 0x5008_3000;
const LP_AON_CLKRST_SDMMC_RST: usize = 0x5011_104C; // bit 28 = rst_en_sdmmc

// Offsets Synopsys DesignWare MSHC (ESP32-P4 SDHOST)
const REG_CTRL: usize = SDHOST_BASE + 0x00;
const REG_CLKDIV: usize = SDHOST_BASE + 0x08;
const REG_CLKSRC: usize = SDHOST_BASE + 0x0C;
const REG_CLKENA: usize = SDHOST_BASE + 0x10;
const REG_TMOUT: usize = SDHOST_BASE + 0x14;
const REG_CTYPE: usize = SDHOST_BASE + 0x18;
const REG_BLKSIZ: usize = SDHOST_BASE + 0x1C;
const REG_BYTCNT: usize = SDHOST_BASE + 0x20;
const REG_INTMASK: usize = SDHOST_BASE + 0x24;
const REG_CMDARG: usize = SDHOST_BASE + 0x28;
const REG_CMD: usize = SDHOST_BASE + 0x2C;
const REG_RESP0: usize = SDHOST_BASE + 0x30;
const REG_RESP1: usize = SDHOST_BASE + 0x34;
const REG_RESP2: usize = SDHOST_BASE + 0x38;
const REG_RESP3: usize = SDHOST_BASE + 0x3C;
const REG_RINTSTS: usize = SDHOST_BASE + 0x44;
const REG_STATUS: usize = SDHOST_BASE + 0x48;
const REG_FIFOTH: usize = SDHOST_BASE + 0x4C;
const REG_VERID: usize = SDHOST_BASE + 0x6C;
const REG_HCON: usize = SDHOST_BASE + 0x70;
const REG_UHS: usize = SDHOST_BASE + 0x74;
const REG_RST_N: usize = SDHOST_BASE + 0x78;
const REG_CARDTHRCTL: usize = SDHOST_BASE + 0x100;
const REG_CLK_EDGE_SEL: usize = SDHOST_BASE + 0x800;
const REG_BMOD: usize = SDHOST_BASE + 0x80;
const REG_PLDMND: usize = SDHOST_BASE + 0x84;
const REG_DBADDR: usize = SDHOST_BASE + 0x88;
const REG_IDSTS: usize = SDHOST_BASE + 0x8C;
const REG_IDINTEN: usize = SDHOST_BASE + 0x90;

const CTRL_FIFO_RESET: u32 = 1 << 1;
const CTRL_DMA_RESET: u32 = 1 << 2;
const CTRL_DMA_ENABLE: u32 = 1 << 5;
const CTRL_USE_IDMAC: u32 = 1 << 25;

const BMOD_SWR: u32 = 1 << 0;
const BMOD_FB: u32 = 1 << 1;
const BMOD_DE: u32 = 1 << 7;


// Flags de REG_CMD
pub const CMD_RESP_EXPECT: u32 = 1 << 6;
pub const CMD_RESP_LONG: u32 = 1 << 7;
pub const CMD_CHECK_CRC: u32 = 1 << 8;
pub const CMD_DATA_EXPECTED: u32 = 1 << 9;
pub const CMD_WRITE: u32 = 1 << 10;
pub const CMD_WAIT_PRVDATA: u32 = 1 << 13;
pub const CMD_SEND_INIT: u32 = 1 << 15;
const CMD_UPDATE_CLK: u32 = 1 << 21;
const CMD_USE_HOLD_REG: u32 = 1 << 29;
const CMD_START: u32 = 1 << 31;
const CMD_SEND_AUTO_STOP: u32 = 1 << 12;

// Bits de REG_RINTSTS
const INT_RE: u32 = 1 << 1;
const INT_CMD_DONE: u32 = 1 << 2;
const INT_DTO: u32 = 1 << 3;
const INT_RCRC: u32 = 1 << 6;
const INT_DCRC: u32 = 1 << 7;
const INT_RTO: u32 = 1 << 8;
const INT_DRTO: u32 = 1 << 9;
const INT_HTO: u32 = 1 << 10;
const INT_FRUN: u32 = 1 << 11;
const INT_HLE: u32 = 1 << 12;
const INT_SBE: u32 = 1 << 13;
const INT_EBE: u32 = 1 << 15;
const INT_ACD: u32 = 1 << 14;

const CMD_ERR_MASK: u32 = INT_RE | INT_RCRC | INT_RTO | INT_HLE;
const DATA_ERR_MASK: u32 =
    INT_RE | INT_RCRC | INT_DCRC | INT_RTO | INT_DRTO | INT_HTO | INT_FRUN | INT_HLE | INT_SBE | INT_EBE;

/// Máximo de sectores por transferencia IDMAC encadenada (64 sectores = 32 KiB = 8 descriptores).
pub const MAX_DMA_SECTORS: usize = 64;
const DMA_DESC_COUNT: usize = 8;
const DMA_DESC_MAX_BYTES: usize = 4096;
const DMA_BUF_BYTES: usize = DMA_DESC_COUNT * DMA_DESC_MAX_BYTES; // 32 KiB

/// Descriptor IDMAC Synopsys DW-MSHC (16 B útiles + padding a 64 B = 1 línea de caché exclusiva).
#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct DmaDesc {
    des0: u32, // OWN(31) | CH(4) | FS(3) | LD(2) | DIC(1)
    des1: u32, // BS1 = bits [12:0] (bytes)
    des2: u32, // Puntero físico al buffer de datos
    des3: u32, // Puntero al siguiente descriptor (0 en LD)
    _pad: [u32; 12],
}

const EMPTY_DMA_DESC: DmaDesc = DmaDesc {
    des0: 0,
    des1: 0,
    des2: 0,
    des3: 0,
    _pad: [0; 12],
};

/// Buffer DMA estático en L2MEM alineado a 64 B (32 KiB = 64 sectores = 8 descriptores IDMAC).
#[repr(C, align(64))]
struct DmaBuf([u8; DMA_BUF_BYTES]);

static mut DMA_DESCS: [DmaDesc; DMA_DESC_COUNT] = [EMPTY_DMA_DESC; DMA_DESC_COUNT];
static mut DMA_BUF: DmaBuf = DmaBuf([0; DMA_BUF_BYTES]);
static IDMAC_DIRTY: AtomicBool = AtomicBool::new(true);

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub enum SdHostError {
    ResetTimeout,
    ClockUpdateTimeout(u32),
    BusyTimeout,
    CmdTimeout { cmd: u8, rint: u32, status: u32 },
    CmdError { cmd: u8, rint: u32 },
    DataTimeout { cmd: u8, rint: u32, status: u32 },
    DataError { cmd: u8, rint: u32 },
    DmaError { cmd: u8, idsts: u32, rint: u32 },
    BusBusy(ArbiterError),
    SdioRespErr(u8),
    InvalidLen,
}

struct BusGuard {
    _lease: arbiter::ResourceLease,
    slot1: bool,
}

impl Drop for BusGuard {
    fn drop(&mut self) {
        if self.slot1 {
            gpio_irq::resume_sdio_d1_irq();
        }
    }
}

fn acquire_bus(slot: u8) -> Result<BusGuard, SdHostError> {
    let (owner, access) = if slot == 0 {
        (Owner::Core0Sd, Access::BusSlot0)
    } else {
        (Owner::Core0C6, Access::BusSlot1)
    };
    let lease = arbiter::acquire_spin(ResourceId::SdHostBus, owner, access, 500)
        .map_err(SdHostError::BusBusy)?;
    let slot1 = slot == 1;
    if slot1 {
        gpio_irq::pause_sdio_d1_irq();
    }
    Ok(BusGuard { _lease: lease, slot1 })
}

static HOST_INITIALIZED: AtomicBool = AtomicBool::new(false);

use mmio::{delay_us, read as mmio_read, write as mmio_write};

/// Habilita la interrupción SDIO in-band de Slot 1 vía `GPIO8` (`DAT1`, nivel bajo).
pub fn enable_sdio_slot1_irq() {
    if HOST_INITIALIZED.load(Ordering::Acquire) {
        gpio_irq::enable_sdio_d1_irq();
    }
}

/// Deshabilita y limpia la interrupción SDIO de Slot 1 (ej. antes de resetear el C6).
pub fn disable_sdio_slot1_irq() {
    gpio_irq::disable_sdio_d1_irq();
}

/// Deja GPIO39..44 como entradas sin pull-up antes de cortar energía a la tarjeta
/// (evita back-powering por los diodos ESD mientras U11 está apagado).
pub fn park_slot0_pins() {
    let mask = (1u32 << (39 - 32))
        | (1u32 << (40 - 32))
        | (1u32 << (41 - 32))
        | (1u32 << (42 - 32))
        | (1u32 << (43 - 32))
        | (1u32 << (44 - 32));
    GPIO::regs().enable1_w1tc().write(|w| unsafe { w.bits(mask) });

    let iomux = IO_MUX::regs();
    for pin in 39..=44usize {
        iomux.gpio(pin).modify(|_, w| unsafe {
            w.mcu_sel().bits(1); // GPIO
            w.fun_ie().clear_bit();
            w.fun_wpu().clear_bit();
            w.fun_wpd().clear_bit();
            w.slp_sel().clear_bit();
            w.filter_en().clear_bit()
        });
    }
}

/// Conecta GPIO39..44 directamente a SDMMC Slot 0 (IO_MUX Función 0: SD1_*_PAD).
pub fn configure_slot0_pins() {
    let mask = (1u32 << (39 - 32))
        | (1u32 << (40 - 32))
        | (1u32 << (41 - 32))
        | (1u32 << (42 - 32))
        | (1u32 << (43 - 32))
        | (1u32 << (44 - 32));
    GPIO::regs().enable1_w1tc().write(|w| unsafe { w.bits(mask) });

    let iomux = IO_MUX::regs();
    for pin in 39..=44usize {
        let is_clk = pin == 43;
        iomux.gpio(pin).modify(|_, w| unsafe {
            w.mcu_sel().bits(0); // Función 0 = SD1_CDATA0..3 / SD1_CCLK / SD1_CCMD
            w.fun_ie().set_bit();
            if is_clk {
                w.fun_wpu().clear_bit();
            } else {
                w.fun_wpu().set_bit();
            }
            w.fun_wpd().clear_bit();
            w.fun_drv().bits(3); // ~40 mA drive strength
            w.slp_sel().clear_bit();
            w.filter_en().clear_bit()
        });
    }
}

const GPIO_MATRIX_CONST_LOW: u8 = 0x3E;
const GPIO_MATRIX_CONST_HIGH: u8 = 0x3F;
const SIG_SD2_CCLK_OUT: u16 = 0;
const SIG_SD2_CCMD: usize = 1;
const SIG_SD2_CDATA0: usize = 2;
const SIG_SD2_DETECT_N: usize = 127;
const SIG_SD2_INT_N: usize = 129;
const SIG_SD2_WRITE_PRT: usize = 131;

fn route_gpio_in(sig: usize, in_sel: u8) {
    // En el PAC de ESP32-P4, func_in_sel_cfg(0) corresponde a FUNC1_IN_SEL_CFG (0x15C).
    GPIO::regs().func_in_sel_cfg(sig - 1).write(|w| unsafe {
        w.in_sel().bits(in_sel);
        w.in_inv_sel().clear_bit();
        w.sel().set_bit()
    });
}

/// Desconecta temporalmente los pines de Slot 1 de la matriz (útil antes de resetear el C6).
pub fn park_slot1_pins(pins: [usize; 6]) {
    let gpio = GPIO::regs();
    let iomux = IO_MUX::regs();
    for pin in pins {
        if pin < 32 {
            gpio.enable_w1tc().write(|w| unsafe { w.bits(1u32 << pin) });
        } else {
            gpio.enable1_w1tc()
                .write(|w| unsafe { w.bits(1u32 << (pin - 32)) });
        }
        gpio.func_out_sel_cfg(pin).write(|w| unsafe {
            w.out_sel().bits(256);
            w.inv_sel().clear_bit();
            w.oen_sel().set_bit();
            w.oen_inv_sel().clear_bit()
        });
        iomux.gpio(pin).modify(|_, w| unsafe {
            w.mcu_sel().bits(1);
            w.fun_ie().clear_bit();
            w.fun_wpu().clear_bit();
            w.fun_wpd().clear_bit();
            w.slp_sel().clear_bit();
            w.filter_en().clear_bit()
        });
    }
}

/// Mapea [clk, cmd, d0, d1, d2, d3] a SDHOST Slot 1 vía HP GPIO Matrix.
pub fn configure_slot1_pins(
    clk: usize,
    cmd: usize,
    d0: usize,
    d1: usize,
    d2: usize,
    d3: usize,
) {
    let gpio = GPIO::regs();
    let iomux = IO_MUX::regs();

    for pin in [clk, cmd, d0, d1, d2, d3] {
        if pin < 32 {
            gpio.enable_w1tc().write(|w| unsafe { w.bits(1u32 << pin) });
        } else {
            gpio.enable1_w1tc()
                .write(|w| unsafe { w.bits(1u32 << (pin - 32)) });
        }
        let is_clk = pin == clk;
        iomux.gpio(pin).modify(|_, w| unsafe {
            w.mcu_sel().bits(1); // Función 1 = GPIO Matrix
            w.fun_ie().set_bit();
            if is_clk {
                w.fun_wpu().clear_bit();
            } else {
                w.fun_wpu().set_bit();
            }
            w.fun_wpd().clear_bit();
            w.fun_drv().bits(3);
            w.slp_sel().clear_bit();
            w.filter_en().clear_bit()
        });
    }

    let out_sigs: [(usize, u16); 6] = [
        (clk, SIG_SD2_CCLK_OUT),
        (cmd, SIG_SD2_CCMD as u16),
        (d0, SIG_SD2_CDATA0 as u16),
        (d1, (SIG_SD2_CDATA0 + 1) as u16),
        (d2, (SIG_SD2_CDATA0 + 2) as u16),
        (d3, (SIG_SD2_CDATA0 + 3) as u16),
    ];
    for (pin, sig) in out_sigs {
        gpio.func_out_sel_cfg(pin).write(|w| unsafe {
            w.out_sel().bits(sig);
            w.inv_sel().clear_bit();
            w.oen_sel().clear_bit(); // SDHOST controla OE dinámicamente
            w.oen_inv_sel().clear_bit()
        });
    }

    route_gpio_in(SIG_SD2_CCMD, cmd as u8);
    route_gpio_in(SIG_SD2_CDATA0, d0 as u8);
    route_gpio_in(SIG_SD2_CDATA0 + 1, d1 as u8);
    route_gpio_in(SIG_SD2_CDATA0 + 2, d2 as u8);
    route_gpio_in(SIG_SD2_CDATA0 + 3, d3 as u8);
    route_gpio_in(SIG_SD2_DETECT_N, GPIO_MATRIX_CONST_LOW);
    route_gpio_in(SIG_SD2_WRITE_PRT, GPIO_MATRIX_CONST_LOW);
    route_gpio_in(SIG_SD2_INT_N, GPIO_MATRIX_CONST_HIGH);
}

fn enable_clocks_and_reset() {
    // Asegurar PLLs e ICG globales activos (bug esp-hal v1.3, igual que display.rs)
    boot::ensure_hp_plls_on();

    let clkrst = HP_SYS_CLKRST::regs();

    // 1) Habilitar PLL_F160M + clock de bus APB/AHB del SDMMC
    clkrst.ref_clk_ctrl2().modify(|_, w| w.ref_160m_clk_en().set_bit());
    clkrst.soc_clk_ctrl1().modify(|_, w| w.sdmmc_sys_clk_en().set_bit());

    // 2) Configurar SDIO_LS_CLK: fuente PLL_F160M (0), modo LS (0), enable (1)
    clkrst.peri_clk_ctrl01().modify(|_, w| {
        w.sdio_hs_mode().clear_bit();
        w.sdio_ls_clk_src_sel().clear_bit();
        w.sdio_ls_clk_en().set_bit()
    });

    // 3) Divisor de fases en peri_clk_ctrl02: 160 MHz / 4 = 40 MHz (n=3, l=3, h=1)
    //    drv a 180° (2) y sam/slf a 0° (0) para margen amplio de setup/hold.
    clkrst.peri_clk_ctrl02().modify(|_, w| unsafe {
        w.sdio_ls_clk_div_num().bits(0);
        w.sdio_ls_clk_edge_l().bits(3);
        w.sdio_ls_clk_edge_h().bits(1);
        w.sdio_ls_clk_edge_n().bits(3);
        w.sdio_ls_slf_clk_edge_sel().bits(0);
        w.sdio_ls_drv_clk_edge_sel().bits(2);
        w.sdio_ls_sam_clk_edge_sel().bits(0);
        w.sdio_ls_slf_clk_en().set_bit();
        w.sdio_ls_drv_clk_en().set_bit();
        w.sdio_ls_sam_clk_en().set_bit();
        w.sdio_ls_clk_edge_cfg_update().set_bit()
    });
    delay_us(10);
    clkrst
        .peri_clk_ctrl02()
        .modify(|_, w| w.sdio_ls_clk_edge_cfg_update().clear_bit());

    // 4) Pulso de reset hardware del SDMMC (LP_AON_CLKRST +0x4C, bit 28)
    unsafe {
        let r = mmio_read(LP_AON_CLKRST_SDMMC_RST);
        mmio_write(LP_AON_CLKRST_SDMMC_RST, r | (1 << 28));
        delay_us(50);
        mmio_write(LP_AON_CLKRST_SDMMC_RST, r & !(1 << 28));
        delay_us(50);
    }
}

fn wait_ctrl_reset_clear(mask: u32) -> Result<(), SdHostError> {
    let t0 = system::uptime_ms();
    unsafe {
        while (mmio_read(REG_CTRL) & mask) != 0 {
            if system::uptime_ms().saturating_sub(t0) > 100 {
                return Err(SdHostError::ResetTimeout);
            }
            core::hint::spin_loop();
        }
    }
    Ok(())
}

fn update_clock(slot: u8) -> Result<(), SdHostError> {
    unsafe {
        mmio_write(REG_RINTSTS, 0xFFFF_FFFF);
        mmio_write(REG_CMDARG, 0);
        let cmd = CMD_START
            | CMD_UPDATE_CLK
            | CMD_WAIT_PRVDATA
            | (u32::from(slot & 0x1F) << 16);
        mmio_write(REG_CMD, cmd);

        let t0 = system::uptime_ms();
        while (mmio_read(REG_CMD) & CMD_START) != 0 {
            let rint = mmio_read(REG_RINTSTS);
            if (rint & INT_HLE) != 0 {
                mmio_write(REG_RINTSTS, INT_HLE);
                mmio_write(REG_CMD, cmd);
            }
            if system::uptime_ms().saturating_sub(t0) > 100 {
                return Err(SdHostError::ClockUpdateTimeout(rint));
            }
            core::hint::spin_loop();
        }
    }
    Ok(())
}

/// Cambia el divisor de reloj del slot (div=0 -> cclk_in, div>=1 -> cclk_in / (2*div)).
fn set_card_clock_div_unlocked(slot: u8, div: u8) -> Result<(), SdHostError> {
    let slot_bit = 1u32 << slot;
    unsafe {
        let cur = mmio_read(REG_CLKENA);
        mmio_write(REG_CLKENA, cur & !slot_bit);
        update_clock(slot)?;

        let shift = u32::from(slot) * 8;
        let clkdiv = (mmio_read(REG_CLKDIV) & !(0xFF << shift)) | (u32::from(div) << shift);
        mmio_write(REG_CLKDIV, clkdiv);
        let clksrc = (mmio_read(REG_CLKSRC) & !(0x3 << (u32::from(slot) * 2)))
            | (u32::from(slot) << (u32::from(slot) * 2));
        mmio_write(REG_CLKSRC, clksrc);
        update_clock(slot)?;

        let cur = mmio_read(REG_CLKENA);
        mmio_write(REG_CLKENA, (cur | slot_bit) & !(slot_bit << 16));
        update_clock(slot)?;
    }
    Ok(())
}

/// Cambia el divisor de reloj del slot (div=0 -> cclk_in, div>=1 -> cclk_in / (2*div)).
pub fn set_card_clock_div(slot: u8, div: u8) -> Result<(), SdHostError> {
    let _bus = acquire_bus(slot)?;
    set_card_clock_div_unlocked(slot, div)
}

fn set_bus_width_4bit_unlocked(slot: u8, enable_4bit: bool) {
    let bit = 1u32 << slot;
    unsafe {
        let mut ctype = mmio_read(REG_CTYPE);
        ctype &= !(bit << 16);
        if enable_4bit {
            ctype |= bit;
        } else {
            ctype &= !bit;
        }
        mmio_write(REG_CTYPE, ctype);
    }
}

pub fn set_bus_width_4bit(slot: u8, enable_4bit: bool) -> Result<(), SdHostError> {
    let _bus = acquire_bus(slot)?;
    set_bus_width_4bit_unlocked(slot, enable_4bit);
    Ok(())
}

fn ensure_host_init_unlocked() -> Result<(), SdHostError> {
    if HOST_INITIALIZED.load(Ordering::Acquire) {
        return Ok(());
    }
    enable_clocks_and_reset();

    let (verid, hcon, edge) = unsafe {
        (
            mmio_read(REG_VERID),
            mmio_read(REG_HCON),
            mmio_read(REG_CLK_EDGE_SEL),
        )
    };
    console::info!(
        "sdhost",
        "SDHOST listo: VERID=0x{:08X} HCON=0x{:08X} EDGE=0x{:08X}",
        verid,
        hcon,
        edge,
    );

    unsafe {
        mmio_write(REG_CTRL, 0x07);
        wait_ctrl_reset_clear(0x07)?;

        mmio_write(REG_CTRL, 0);
        mmio_write(REG_INTMASK, 0);
        mmio_write(REG_RINTSTS, 0xFFFF_FFFF);

        mmio_write(REG_TMOUT, 0xFFFF_FF40);
        mmio_write(REG_CTYPE, 0);
        mmio_write(REG_UHS, 0);
        mmio_write(REG_RST_N, 0x03);
        mmio_write(REG_FIFOTH, (2 << 28) | (7 << 16) | 8);
        mmio_write(REG_CARDTHRCTL, (512 << 16) | 1);
    }

    IDMAC_DIRTY.store(true, Ordering::Release);
    HOST_INITIALIZED.store(true, Ordering::Release);
    Ok(())
}

/// Inicializa un slot (0 = microSD, 1 = ESP32-C6) a 1-bit y ~400 kHz sin perturbar al otro.
pub fn init_slot(slot: u8) -> Result<(), SdHostError> {
    let _bus = acquire_bus(slot)?;
    ensure_host_init_unlocked()?;
    set_bus_width_4bit_unlocked(slot, false);
    set_card_clock_div_unlocked(slot, 50)?;
    Ok(())
}

pub fn wait_not_busy(timeout_ms: u64) -> Result<(), SdHostError> {
    let t0 = system::uptime_ms();
    unsafe {
        while (mmio_read(REG_STATUS) & (1 << 9)) != 0 {
            if system::uptime_ms().saturating_sub(t0) > timeout_ms {
                return Err(SdHostError::BusyTimeout);
            }
            core::hint::spin_loop();
        }
    }
    Ok(())
}

/// Envía un comando SD nativo y devuelve [RESP0, RESP1, RESP2, RESP3].
pub fn send_cmd(slot: u8, cmd_idx: u8, arg: u32, flags: u32) -> Result<[u32; 4], SdHostError> {
    let _bus = acquire_bus(slot)?;
    unsafe {
        mmio_write(REG_RINTSTS, 0xFFFF_FFFF);
        mmio_write(REG_CMDARG, arg);
        let cmd = u32::from(cmd_idx & 0x3F)
            | flags
            | (u32::from(slot & 0x1F) << 16)
            | CMD_USE_HOLD_REG
            | CMD_START;
        mmio_write(REG_CMD, cmd);

        let t0 = system::uptime_ms();
        loop {
            let rint = mmio_read(REG_RINTSTS);
            if (rint & CMD_ERR_MASK) != 0 {
                mmio_write(REG_RINTSTS, rint);
                return Err(SdHostError::CmdError { cmd: cmd_idx, rint });
            }
            if (rint & INT_CMD_DONE) != 0 {
                mmio_write(REG_RINTSTS, INT_CMD_DONE);
                break;
            }
            if system::uptime_ms().saturating_sub(t0) > 250 {
                let status = mmio_read(REG_STATUS);
                return Err(SdHostError::CmdTimeout {
                    cmd: cmd_idx,
                    rint,
                    status,
                });
            }
            core::hint::spin_loop();
        }

        Ok([
            mmio_read(REG_RESP0),
            mmio_read(REG_RESP1),
            mmio_read(REG_RESP2),
            mmio_read(REG_RESP3),
        ])
    }
}

fn dma_transfer(
    slot: u8,
    cmd_idx: u8,
    arg: u32,
    blk_size: u32,
    byte_count: usize,
    is_write: bool,
    auto_stop: bool,
    repeat_first_4k: bool,
) -> Result<u32, SdHostError> {
    if byte_count == 0 || byte_count > DMA_BUF_BYTES {
        return Err(SdHostError::InvalidLen);
    }
    wait_not_busy(500)?;
    let desc_base = (&raw mut DMA_DESCS) as *mut DmaDesc;
    let buf_addr = (&raw mut DMA_BUF) as u32;
    let n_descs = (byte_count + DMA_DESC_MAX_BYTES - 1) / DMA_DESC_MAX_BYTES;
    let cache_bytes = if repeat_first_4k {
        byte_count.min(DMA_DESC_MAX_BYTES)
    } else {
        byte_count
    };
    let cache_len = (cache_bytes + 63) & !63;

    unsafe {
        // 1) Reset completo FIFO + IDMAC solo tras boot o error previo; en operación sana
        //    basta CTRL_DMA_RESET para re-enganchar DSCADDR a DBADDR sin vaciar FIFO ni BMOD_SWR.
        if IDMAC_DIRTY.load(Ordering::Acquire) {
            mmio_write(REG_CTRL, CTRL_FIFO_RESET | CTRL_DMA_RESET);
            wait_ctrl_reset_clear(CTRL_FIFO_RESET | CTRL_DMA_RESET)?;
            mmio_write(REG_BMOD, BMOD_SWR);
            let t_swr = system::uptime_ms();
            while (mmio_read(REG_BMOD) & BMOD_SWR) != 0 {
                if system::uptime_ms().saturating_sub(t_swr) > 50 {
                    return Err(SdHostError::ResetTimeout);
                }
                core::hint::spin_loop();
            }
            mmio_write(REG_CTRL, CTRL_DMA_ENABLE | CTRL_USE_IDMAC);
            mmio_write(REG_BMOD, BMOD_FB | BMOD_DE);
            mmio_write(REG_IDINTEN, 0x0337);
            IDMAC_DIRTY.store(false, Ordering::Release);
        } else {
            mmio_write(REG_CTRL, CTRL_DMA_ENABLE | CTRL_USE_IDMAC | CTRL_DMA_RESET);
            wait_ctrl_reset_clear(CTRL_DMA_RESET)?;
        }

        mmio_write(REG_IDSTS, 0xFFFF_FFFF);
        mmio_write(REG_RINTSTS, 0xFFFF_FFFF);

        // 2) Sincronizar caché L1/L2 del buffer de datos (doble pasada en P4 v1.3)
        cache::writeback(buf_addr as usize, cache_len);
        if !is_write {
            cache::invalidate(buf_addr as usize, cache_len);
        }

        // 3) Cadena de 1..=8 descriptores IDMAC (4 KiB c/u -> hasta 32 KiB por CMD18/CMD25).
        //    DIC(1) en descriptores intermedios para que RI/TI dispare solo en LD.
        for i in 0..n_descs {
            let chunk = (byte_count - i * DMA_DESC_MAX_BYTES).min(DMA_DESC_MAX_BYTES);
            let mut des0 = (1u32 << 31) | (1u32 << 4); // OWN | CH
            if i == 0 {
                des0 |= 1 << 3; // FS
            }
            if i + 1 == n_descs {
                des0 |= 1 << 2; // LD (DIC=0 -> dispara RI/TI al completar toda la cadena)
            } else {
                des0 |= 1 << 1; // DIC
            }
            let d = desc_base.add(i);
            (*d).des0 = des0;
            (*d).des1 = chunk as u32;
            (*d).des2 = if repeat_first_4k {
                buf_addr
            } else {
                buf_addr + (i * DMA_DESC_MAX_BYTES) as u32
            };
            (*d).des3 = if i + 1 < n_descs {
                desc_base.add(i + 1) as u32
            } else {
                0
            };
        }
        cache::writeback(desc_base as usize, n_descs * core::mem::size_of::<DmaDesc>());

        // 4) Configurar bloque, dirección de la cadena de descriptores y lanzar comando
        mmio_write(REG_DBADDR, desc_base as u32);
        mmio_write(
            REG_CARDTHRCTL,
            if is_write { 0 } else { (blk_size << 16) | 1 },
        );
        mmio_write(REG_BLKSIZ, blk_size);
        mmio_write(REG_BYTCNT, byte_count as u32);
        mmio_write(REG_CMDARG, arg);

        let mut cmd = u32::from(cmd_idx & 0x3F)
            | CMD_RESP_EXPECT
            | CMD_CHECK_CRC
            | CMD_DATA_EXPECTED
            | CMD_WAIT_PRVDATA
            | (u32::from(slot & 0x1F) << 16)
            | CMD_USE_HOLD_REG
            | CMD_START;
        if is_write {
            cmd |= CMD_WRITE;
        }
        if auto_stop {
            cmd |= CMD_SEND_AUTO_STOP;
        }
        mmio_write(REG_CMD, cmd);
        mmio_write(REG_PLDMND, 1);

        // 5) Esperar DTO (+ ACD si hay auto-stop CMD12) + RI/TI del IDMAC
        let done_dma_bit = if is_write { 1u32 << 0 } else { 1u32 << 1 };
        let t0 = system::uptime_ms();
        loop {
            let rint = mmio_read(REG_RINTSTS);
            let idsts = mmio_read(REG_IDSTS);
            if (rint & DATA_ERR_MASK) != 0 {
                mmio_write(REG_RINTSTS, rint);
                mmio_write(REG_IDSTS, idsts);
                mmio_write(REG_CTRL, 0);
                mmio_write(REG_BMOD, 0);
                IDMAC_DIRTY.store(true, Ordering::Release);
                return Err(SdHostError::DataError { cmd: cmd_idx, rint });
            }
            if (idsts & ((1 << 2) | (1 << 4))) != 0 {
                mmio_write(REG_RINTSTS, rint);
                mmio_write(REG_IDSTS, idsts);
                mmio_write(REG_CTRL, 0);
                mmio_write(REG_BMOD, 0);
                IDMAC_DIRTY.store(true, Ordering::Release);
                return Err(SdHostError::DmaError { cmd: cmd_idx, idsts, rint });
            }
            let acd_ok = !auto_stop || (rint & INT_ACD) != 0;
            if (rint & INT_DTO) != 0 && acd_ok && (idsts & done_dma_bit) != 0 {
                mmio_write(REG_RINTSTS, 0xFFFF_FFFF);
                mmio_write(REG_IDSTS, 0xFFFF_FFFF);
                break;
            }
            if system::uptime_ms().saturating_sub(t0) > 1000 {
                let status = mmio_read(REG_STATUS);
                mmio_write(REG_CTRL, 0);
                mmio_write(REG_BMOD, 0);
                IDMAC_DIRTY.store(true, Ordering::Release);
                return Err(SdHostError::DataTimeout {
                    cmd: cmd_idx,
                    rint,
                    status,
                });
            }
            core::hint::spin_loop();
        }

        let resp0 = mmio_read(REG_RESP0);

        if is_write {
            wait_not_busy(1000)?;
        } else {
            cache::invalidate(buf_addr as usize, cache_len);
        }
        Ok(resp0)
    }
}

/// Lee `out.len()` bytes (múltiplo de 4, <= 512) usando IDMAC.
pub fn read_bytes_dma(slot: u8, cmd_idx: u8, arg: u32, out: &mut [u8]) -> Result<u32, SdHostError> {
    let _bus = acquire_bus(slot)?;
    let len = out.len();
    let buf_ptr = (&raw mut DMA_BUF) as *mut u8;
    let resp0 = dma_transfer(slot, cmd_idx, arg, len as u32, len, false, false, false)?;
    unsafe {
        core::ptr::copy_nonoverlapping(buf_ptr, out.as_mut_ptr(), len);
    }
    Ok(resp0)
}

/// Escribe un sector de 512 bytes (CMD24) usando IDMAC.
pub fn write_block_dma(slot: u8, cmd_idx: u8, arg: u32, buf: &[u8; 512]) -> Result<u32, SdHostError> {
    let _bus = acquire_bus(slot)?;
    let buf_ptr = (&raw mut DMA_BUF) as *mut u8;
    unsafe {
        core::ptr::copy_nonoverlapping(buf.as_ptr(), buf_ptr, 512);
    }
    dma_transfer(slot, cmd_idx, arg, 512, 512, true, false, false)
}

/// Escribe `sectors` sectores en cero (1..=64) usando CMD24 o CMD25 + AUTO_STOP por IDMAC encadenado.
pub fn write_zero_blocks_dma(slot: u8, addr: u32, sectors: usize) -> Result<u32, SdHostError> {
    let _bus = acquire_bus(slot)?;
    let n = sectors.clamp(1, MAX_DMA_SECTORS);
    let byte_count = n * 512;
    let zero_len = byte_count.min(DMA_DESC_MAX_BYTES);
    let buf_ptr = (&raw mut DMA_BUF) as *mut u8;
    unsafe {
        core::ptr::write_bytes(buf_ptr, 0, zero_len);
    }
    let (cmd_idx, auto_stop) = if n > 1 { (25, true) } else { (24, false) };
    dma_transfer(slot, cmd_idx, addr, 512, byte_count, true, auto_stop, true)
}

/// Lee 1..=64 sectores contiguos (512..=32768 B, múltiplo de 512) usando CMD17 o CMD18 + AUTO_STOP.
pub fn read_blocks_dma(slot: u8, addr: u32, out: &mut [u8]) -> Result<u32, SdHostError> {
    let len = out.len();
    if len == 0 || len > DMA_BUF_BYTES || (len % 512) != 0 {
        return Err(SdHostError::InvalidLen);
    }
    let _bus = acquire_bus(slot)?;
    let (cmd_idx, auto_stop) = if len > 512 { (18, true) } else { (17, false) };
    let resp0 = dma_transfer(slot, cmd_idx, addr, 512, len, false, auto_stop, false)?;
    let buf_ptr = (&raw mut DMA_BUF) as *const u8;
    unsafe {
        core::ptr::copy_nonoverlapping(buf_ptr, out.as_mut_ptr(), len);
    }
    Ok(resp0)
}

/// Escribe 1..=64 sectores contiguos (512..=32768 B, múltiplo de 512) usando CMD24 o CMD25 + AUTO_STOP.
pub fn write_blocks_dma(slot: u8, addr: u32, data: &[u8]) -> Result<u32, SdHostError> {
    let len = data.len();
    if len == 0 || len > DMA_BUF_BYTES || (len % 512) != 0 {
        return Err(SdHostError::InvalidLen);
    }
    let _bus = acquire_bus(slot)?;
    let buf_ptr = (&raw mut DMA_BUF) as *mut u8;
    unsafe {
        core::ptr::copy_nonoverlapping(data.as_ptr(), buf_ptr, len);
    }
    let (cmd_idx, auto_stop) = if len > 512 { (25, true) } else { (24, false) };
    dma_transfer(slot, cmd_idx, addr, 512, len, true, auto_stop, false)
}

/// Comando SDIO CMD52 (IO_RW_DIRECT): lee o escribe 1 byte en función 0..=7.
pub fn sdio_rw_direct(
    slot: u8,
    write: bool,
    func: u8,
    addr: u32,
    data: u8,
) -> Result<u8, SdHostError> {
    let arg = (if write { 1u32 << 31 } else { 0 })
        | (u32::from(func & 0x07) << 28)
        | ((addr & 0x1_FFFF) << 9)
        | u32::from(data);
    let resp = send_cmd(slot, 52, arg, CMD_RESP_EXPECT | CMD_CHECK_CRC)?;
    let flags = ((resp[0] >> 8) & 0xFF) as u8;
    // Máscara de errores R5: COM_CRC(7), ILLEGAL(6), ERR(3), FUNC_NUM(1), OUT_OF_RANGE(0)
    if (flags & 0xCB) != 0 {
        return Err(SdHostError::SdioRespErr(flags));
    }
    Ok((resp[0] & 0xFF) as u8)
}

/// Lee un registro de 32 bits little-endian de la función SDIO vía 4 CMD52.
pub fn sdio_read_u32(slot: u8, func: u8, addr: u32) -> Result<u32, SdHostError> {
    let b0 = sdio_rw_direct(slot, false, func, addr, 0)?;
    let b1 = sdio_rw_direct(slot, false, func, addr + 1, 0)?;
    let b2 = sdio_rw_direct(slot, false, func, addr + 2, 0)?;
    let b3 = sdio_rw_direct(slot, false, func, addr + 3, 0)?;
    Ok(u32::from_le_bytes([b0, b1, b2, b3]))
}

/// Escribe un registro de 32 bits little-endian de la función SDIO vía 4 CMD52.
pub fn sdio_write_u32(slot: u8, func: u8, addr: u32, val: u32) -> Result<(), SdHostError> {
    let bytes = val.to_le_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        sdio_rw_direct(slot, true, func, addr + i as u32, b)?;
    }
    Ok(())
}

/// Comando SDIO CMD53 (IO_RW_EXTENDED) vía IDMAC (modo byte <512 B o bloque hasta 4096 B).
/// Para el FIFO del ESP32-C6 usar `addr = 0x1F800 - actual_len` (el hardware detecta EOF en 0x1F800).
pub fn sdio_rw_extended(
    slot: u8,
    write: bool,
    func: u8,
    addr: u32,
    buf: &mut [u8],
    actual_len: usize,
) -> Result<(), SdHostError> {
    if actual_len == 0 || actual_len > buf.len() || actual_len > 4096 {
        return Err(SdHostError::InvalidLen);
    }

    let aligned = (actual_len + 3) & !3;
    let (block_mode, blk_size, xfer_len, count_field) = if aligned < 512 {
        (false, aligned as u32, aligned, aligned as u32)
    } else {
        let blocks = (actual_len + 511) / 512;
        (true, 512u32, blocks * 512, blocks as u32)
    };

    let arg = (if write { 1u32 << 31 } else { 0 })
        | (u32::from(func & 0x07) << 28)
        | (if block_mode { 1u32 << 27 } else { 0 })
        | (1u32 << 26) // OP_CODE = 1 (dirección incremental)
        | ((addr & 0x1_FFFF) << 9)
        | (count_field & 0x1FF);

    let _bus = acquire_bus(slot)?;
    let dma_ptr = (&raw mut DMA_BUF) as *mut u8;
    if write {
        unsafe {
            core::ptr::write_bytes(dma_ptr, 0, xfer_len);
            core::ptr::copy_nonoverlapping(buf.as_ptr(), dma_ptr, actual_len);
        }
    }

    let resp0 = dma_transfer(slot, 53, arg, blk_size, xfer_len, write, false, false)?;
    let flags = ((resp0 >> 8) & 0xFF) as u8;
    if (flags & 0xCB) != 0 {
        return Err(SdHostError::SdioRespErr(flags));
    }

    if !write {
        unsafe {
            core::ptr::copy_nonoverlapping(dma_ptr, buf.as_mut_ptr(), actual_len);
        }
    }
    Ok(())
}