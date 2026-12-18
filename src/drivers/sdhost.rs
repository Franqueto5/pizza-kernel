use esp_hal::peripherals::{GPIO, HP_SYS_CLKRST, IO_MUX, PMU};

use crate::platform::{console, system};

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

const CACHE_MAP_DATA: u32 = (1 << 4) | (1 << 5); // L1 DCache + L2 Cache (sin tocar ICache)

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

unsafe extern "C" {
    fn Cache_WriteBack_Addr(map: u32, addr: u32, size: u32) -> i32;
    fn Cache_Invalidate_Addr(map: u32, addr: u32, size: u32) -> i32;
}

/// Descriptor IDMAC Synopsys DW-MSHC (16 B útiles + padding a 64 B = 1 línea de caché exclusiva).
#[repr(C, align(64))]
struct DmaDesc {
    des0: u32, // OWN(31) | CH(4) | FS(3) | LD(2) | DIC(1)
    des1: u32, // BS1 = bits [12:0] (bytes)
    des2: u32, // Puntero físico al buffer de datos
    des3: u32, // Puntero al siguiente descriptor (0)
    _pad: [u32; 12],
}

/// Buffer DMA estático en L2MEM alineado a 64 B (4 KiB = 8 sectores = 1 descriptor IDMAC).
#[repr(C, align(64))]
struct DmaBuf([u8; 4096]);

static mut DMA_DESC: DmaDesc = DmaDesc {
    des0: 0,
    des1: 0,
    des2: 0,
    des3: 0,
    _pad: [0; 12],
};
static mut DMA_BUF: DmaBuf = DmaBuf([0; 4096]);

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
}

#[inline]
unsafe fn mmio_read(addr: usize) -> u32 {
    unsafe { (addr as *const u32).read_volatile() }
}

#[inline]
unsafe fn mmio_write(addr: usize, val: u32) {
    unsafe { (addr as *mut u32).write_volatile(val) }
}

fn delay_us(us: u64) {
    let t0 = system::uptime_us();
    while system::uptime_us().saturating_sub(t0) < us {
        core::hint::spin_loop();
    }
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

fn enable_clocks_and_reset() {
    // Asegurar PLLs e ICG globales activos (bug esp-hal v1.3, igual que display.rs)
    PMU::regs().imm_hp_ck_power().write(|w| unsafe {
        w.tie_high_xpd_pll().bits(0xF);
        w.tie_high_xpd_pll_i2c().bits(0xF);
        w.tie_high_global_pll_icg().bits(0xF)
    });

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
pub fn set_card_clock_div(slot: u8, div: u8) -> Result<(), SdHostError> {
    let slot_bit = 1u32 << slot;
    unsafe {
        // 1) Apagar clock del slot
        let cur = mmio_read(REG_CLKENA);
        mmio_write(REG_CLKENA, cur & !slot_bit);
        update_clock(slot)?;

        // 2) Asignar divisor 0 al slot 0 (o divisor 1 al slot 1)
        let shift = u32::from(slot) * 8;
        let clkdiv = (mmio_read(REG_CLKDIV) & !(0xFF << shift)) | (u32::from(div) << shift);
        mmio_write(REG_CLKDIV, clkdiv);
        let clksrc = (mmio_read(REG_CLKSRC) & !(0x3 << (u32::from(slot) * 2)))
            | (u32::from(slot) << (u32::from(slot) * 2));
        mmio_write(REG_CLKSRC, clksrc);
        update_clock(slot)?;

        // 3) Encender clock del slot (sin low-power gating durante init)
        let cur = mmio_read(REG_CLKENA);
        mmio_write(REG_CLKENA, (cur | slot_bit) & !(slot_bit << 16));
        update_clock(slot)?;
    }
    Ok(())
}

pub fn set_bus_width_4bit(slot: u8, enable_4bit: bool) {
    let bit = 1u32 << slot;
    unsafe {
        let mut ctype = mmio_read(REG_CTYPE);
        ctype &= !(bit << 16); // asegurar no 8-bit
        if enable_4bit {
            ctype |= bit;
        } else {
            ctype &= !bit;
        }
        mmio_write(REG_CTYPE, ctype);
    }
}

/// Inicializa el controlador SDHOST en modo PIO (FIFO interna) para Slot 0 @ 200-400 kHz.
pub fn init_slot0() -> Result<(), SdHostError> {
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
        // Reset completo de controlador + FIFO + DMA
        mmio_write(REG_CTRL, 0x07);
        wait_ctrl_reset_clear(0x07)?;

        // Modo PIO puro (sin interrupciones ni IDMAC)
        mmio_write(REG_CTRL, 0);
        mmio_write(REG_INTMASK, 0);
        mmio_write(REG_RINTSTS, 0xFFFF_FFFF);

        // Timeouts amplios (data=0xFFFFFF, resp=0x40)
        mmio_write(REG_TMOUT, 0xFFFF_FF40);
        // 1-bit para identificación, sin DDR, tarjetas fuera de reset
        mmio_write(REG_CTYPE, 0);
        mmio_write(REG_UHS, 0);
        mmio_write(REG_RST_N, 0x03);
        // Umbral FIFO + Card Read Threshold = 512 B (clave en DesignWare MSHC)
        mmio_write(REG_FIFOTH, (2 << 28) | (7 << 16) | 8);
        mmio_write(REG_CARDTHRCTL, (512 << 16) | 1);
    }

    // Reloj lento de identificación: div=50 -> 200-400 kHz (dentro de especificación SD)
    set_card_clock_div(0, 50)?;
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
) -> Result<u32, SdHostError> {
    wait_not_busy(500)?;
    let desc_ptr = &raw mut DMA_DESC;
    let buf_ptr = &raw mut DMA_BUF;
    let desc_addr = desc_ptr as u32;
    let buf_addr = buf_ptr as u32;
    let cache_len = ((byte_count + 63) & !63) as u32;

    unsafe {
        // 1) Reset FIFO + DMA y software reset del IDMAC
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

        // 2) Habilitar IDMAC (Fixed Burst + Enable)
        mmio_write(REG_CTRL, CTRL_DMA_ENABLE | CTRL_USE_IDMAC);
        mmio_write(REG_BMOD, BMOD_FB | BMOD_DE);
        mmio_write(REG_IDSTS, 0xFFFF_FFFF);
        mmio_write(REG_IDINTEN, 0x0337);
        mmio_write(REG_RINTSTS, 0xFFFF_FFFF);

        // 3) Sincronizar caché L1 del buffer de datos (doble write-back en P4)
        Cache_WriteBack_Addr(CACHE_MAP_DATA, buf_addr, cache_len);
        Cache_WriteBack_Addr(CACHE_MAP_DATA, buf_addr, cache_len);
        if !is_write {
            Cache_Invalidate_Addr(CACHE_MAP_DATA, buf_addr, cache_len);
        }

        // 4) Descriptor único (OWN | CH | FS | LD), BS1 <= 4096 B
        (*desc_ptr).des0 = (1 << 31) | (1 << 4) | (1 << 3) | (1 << 2);
        (*desc_ptr).des1 = byte_count as u32;
        (*desc_ptr).des2 = buf_addr;
        (*desc_ptr).des3 = 0;
        Cache_WriteBack_Addr(CACHE_MAP_DATA, desc_addr, 64);
        Cache_WriteBack_Addr(CACHE_MAP_DATA, desc_addr, 64);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);

        // 5) Configurar bloque, dirección del descriptor y lanzar comando
        mmio_write(REG_DBADDR, desc_addr);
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

        // 6) Esperar DTO (+ ACD si hay auto-stop CMD12) + RI/TI del IDMAC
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
                return Err(SdHostError::DataError { cmd: cmd_idx, rint });
            }
            if (idsts & ((1 << 2) | (1 << 4))) != 0 {
                mmio_write(REG_RINTSTS, rint);
                mmio_write(REG_IDSTS, idsts);
                mmio_write(REG_CTRL, 0);
                mmio_write(REG_BMOD, 0);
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
                return Err(SdHostError::DataTimeout {
                    cmd: cmd_idx,
                    rint,
                    status,
                });
            }
            core::hint::spin_loop();
        }

        let resp0 = mmio_read(REG_RESP0);
        mmio_write(REG_CTRL, 0);
        mmio_write(REG_BMOD, 0);

        if is_write {
            wait_not_busy(1000)?;
        } else {
            Cache_Invalidate_Addr(CACHE_MAP_DATA, buf_addr, cache_len);
            Cache_Invalidate_Addr(CACHE_MAP_DATA, buf_addr, cache_len);
        }
        Ok(resp0)
    }
}

/// Lee `out.len()` bytes (múltiplo de 4, <= 512) usando IDMAC.
pub fn read_bytes_dma(slot: u8, cmd_idx: u8, arg: u32, out: &mut [u8]) -> Result<u32, SdHostError> {
    let len = out.len();
    let buf_ptr = (&raw mut DMA_BUF) as *mut u8;
    let resp0 = dma_transfer(slot, cmd_idx, arg, len as u32, len, false, false)?;
    unsafe {
        core::ptr::copy_nonoverlapping(buf_ptr, out.as_mut_ptr(), len);
    }
    Ok(resp0)
}

/// Escribe un sector de 512 bytes (CMD24) usando IDMAC.
pub fn write_block_dma(slot: u8, cmd_idx: u8, arg: u32, buf: &[u8; 512]) -> Result<u32, SdHostError> {
    let buf_ptr = (&raw mut DMA_BUF) as *mut u8;
    unsafe {
        core::ptr::copy_nonoverlapping(buf.as_ptr(), buf_ptr, 512);
    }
    dma_transfer(slot, cmd_idx, arg, 512, 512, true, false)
}

/// Escribe `sectors` sectores en cero (1..=8) usando CMD24 o CMD25 + AUTO_STOP por IDMAC.
pub fn write_zero_blocks_dma(slot: u8, addr: u32, sectors: usize) -> Result<u32, SdHostError> {
    let n = sectors.clamp(1, 8);
    let byte_count = n * 512;
    let buf_ptr = (&raw mut DMA_BUF) as *mut u8;
    unsafe {
        core::ptr::write_bytes(buf_ptr, 0, byte_count);
    }
    let (cmd_idx, auto_stop) = if n > 1 { (25, true) } else { (24, false) };
    dma_transfer(slot, cmd_idx, addr, 512, byte_count, true, auto_stop)
}