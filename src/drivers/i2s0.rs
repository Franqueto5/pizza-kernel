/// Driver bare-metal ESP32-P4 v1.3 para `I2S0` Master TX (44.1 kHz 16-bit Philips, MCLK = 256*Fs)
/// alimentado por un anillo circular continuo AHB-GDMA (CH0 -> periférico 3 = I2S0) en L2MEM.

use core::sync::atomic::{AtomicBool, Ordering};

use esp_hal::{
    handler,
    interrupt,
    peripherals::{GPIO, IO_MUX, Interrupt},
};

use crate::platform::{cache, console, dma_irq, mmio, system};

pub const SAMPLE_RATE: u32 = 44_100;
pub const RING_SLOTS: usize = 8;
pub const SLOT_BYTES: usize = 2048; // 512 frames stereo 16-bit (~11.6 ms/slot, ~93 ms totales)

// Direcciones base verificadas para ESP32-P4 v1.3 (hw_ver1 / ESP-IDF v5.4)
const LP_CLKRST_HP_CLK_CTRL: usize = 0x5011_1040; // bit 12 = hp_pad_i2s0_mclk_en
const HP_CLKRST_BASE: usize = 0x500E_6000;
const CLKRST_SOC_CLK_CTRL1: usize = HP_CLKRST_BASE + 0x18; // bit 3  = ahb_pdma_sys_clk_en
const CLKRST_SOC_CLK_CTRL2: usize = HP_CLKRST_BASE + 0x1C; // bit 14 = i2s0_apb_clk_en
const CLKRST_PERI_CLK_CTRL13: usize = HP_CLKRST_BASE + 0x4C;
const CLKRST_PERI_CLK_CTRL14: usize = HP_CLKRST_BASE + 0x50;
const CLKRST_HP_RST_EN2: usize = HP_CLKRST_BASE + 0xC8; // bit 4 = rst_en_i2s0_apb

const I2S0_BASE: usize = 0x500C_6000;
const I2S_TX_CONF: usize = I2S0_BASE + 0x24;
const I2S_TX_CONF1: usize = I2S0_BASE + 0x2C;
const I2S_TX_PCM2PDM_CONF: usize = I2S0_BASE + 0x40;
const I2S_TX_TDM_CTRL: usize = I2S0_BASE + 0x54;

const AHB_DMA_BASE: usize = 0x5008_5000;
const DMA_OUT_INT_RAW_CH0: usize = AHB_DMA_BASE + 0x30;
const DMA_OUT_INT_ENA_CH0: usize = AHB_DMA_BASE + 0x38;
const DMA_OUT_INT_CLR_CH0: usize = AHB_DMA_BASE + 0x3C;
const DMA_OUT_EOF_BIT: u32 = 1 << 1;

static EOF_IRQ_BOUND: AtomicBool = AtomicBool::new(false);
static EOF_IRQ_ENABLED: AtomicBool = AtomicBool::new(false);

#[handler]
fn on_i2s0_dma_irq() {
    unsafe {
        mmio_write(DMA_OUT_INT_CLR_CH0, DMA_OUT_EOF_BIT);
    }
    dma_irq::notify_audio_eof();
}

/// Habilita o enmascara la interrupción `OUT_EOF` de AHB-GDMA CH0.
/// En reposo permanece apagada para no despertar Core 0 mientras el anillo emite silencio.
pub fn set_eof_irq_enabled(enabled: bool) {
    let prev = EOF_IRQ_ENABLED.swap(enabled, Ordering::AcqRel);
    if prev == enabled {
        return;
    }
    unsafe {
        if enabled {
            mmio_write(DMA_OUT_INT_CLR_CH0, DMA_OUT_EOF_BIT);
            mmio_write(DMA_OUT_INT_ENA_CH0, DMA_OUT_EOF_BIT);
        } else {
            mmio_write(DMA_OUT_INT_ENA_CH0, 0);
            mmio_write(DMA_OUT_INT_CLR_CH0, DMA_OUT_EOF_BIT);
            dma_irq::clear_audio_eof();
        }
    }
}
const DMA_OUT_CONF0_CH0: usize = AHB_DMA_BASE + 0xD0;
const DMA_OUT_CONF1_CH0: usize = AHB_DMA_BASE + 0xD4;
const DMA_OUT_LINK_CH0: usize = AHB_DMA_BASE + 0xE0;
const DMA_OUT_STATE_CH0: usize = AHB_DMA_BASE + 0xE4;
const DMA_OUT_EOF_DES_ADDR_CH0: usize = AHB_DMA_BASE + 0xE8;
const DMA_OUT_PERI_SEL_CH0: usize = AHB_DMA_BASE + 0x100;
const DMA_OUT_LINK_ADDR_CH0: usize = AHB_DMA_BASE + 0x3B8;

const GDMA_PERIPH_I2S0: u32 = 3;

// Índices GPIO Matrix de salida en ESP32-P4 (soc/gpio_sig_map.h)
const SIG_I2S0_BCK_OUT: u16 = 25;
const SIG_I2S0_MCLK_OUT: u16 = 26;
const SIG_I2S0_WS_OUT: u16 = 27;
const SIG_I2S0_SD_OUT: u16 = 28;

/// Descriptor AHB-GDMA (12 B útiles + padding a 64 B = 1 línea de caché exclusiva).
#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct DmaDesc {
    dw0: u32, // OWN(31) | SUC_EOF(30) | len[23:12] | size[11:0]
    buf: u32,
    next: u32,
    _pad: [u32; 13],
}

#[repr(C, align(64))]
struct SlotBuf([u8; SLOT_BYTES]);

const EMPTY_DESC: DmaDesc = DmaDesc {
    dw0: 0,
    buf: 0,
    next: 0,
    _pad: [0; 13],
};

static mut DESCS: [DmaDesc; RING_SLOTS] = [EMPTY_DESC; RING_SLOTS];
static mut BUFS: [SlotBuf; RING_SLOTS] = [const { SlotBuf([0u8; SLOT_BYTES]) }; RING_SLOTS];

use mmio::{read as mmio_read, rmw as mmio_rmw, write as mmio_write};

fn route_out_pin(pin: usize, sig: u16) {
    IO_MUX::regs().gpio(pin).modify(|_, w| unsafe {
        w.mcu_sel().bits(1); // GPIO Matrix
        w.fun_ie().clear_bit();
        w.fun_wpu().clear_bit();
        w.fun_wpd().clear_bit();
        w.fun_drv().bits(2);
        w.slp_sel().clear_bit();
        w.filter_en().clear_bit()
    });
    GPIO::regs().func_out_sel_cfg(pin).write(|w| unsafe {
        w.out_sel().bits(sig);
        w.inv_sel().clear_bit();
        w.oen_sel().set_bit();
        w.oen_inv_sel().clear_bit()
    });
    if pin < 32 {
        GPIO::regs()
            .enable_w1ts()
            .write(|w| unsafe { w.bits(1u32 << pin) });
    } else {
        GPIO::regs()
            .enable1_w1ts()
            .write(|w| unsafe { w.bits(1u32 << (pin - 32)) });
    }
}

/// Configura reloj TX de I2S0 desde XTAL (40 MHz) -> MCLK = 11.289593 MHz (44099.97 Hz, error 0.6 ppm).
/// Sigue la secuencia exacta del workaround de doble división en ESP32-P4 v1.3 (`i2s_ll.h`).
fn configure_i2s0_clock_44k1() {
    const CTRL13_CLK_EN: u32 = 1 << 10;
    const CTRL13_SRC_MASK: u32 = 0x3 << 11;
    const CTRL13_DIV_N_MASK: u32 = 0xFF << 13;
    const CTRL13_DIV_X_MASK: u32 = 0x1FF << 21;
    const CTRL14_DIV_Y_MASK: u32 = 0x1FF;
    const CTRL14_DIV_Z_MASK: u32 = 0x1FF << 9;
    const CTRL14_DIV_YN1_MASK: u32 = 1 << 18;

    unsafe {
        // Habilitar pad MCLK, bus AHB-PDMA y APB de I2S0
        mmio_rmw(LP_CLKRST_HP_CLK_CTRL, 1 << 12, 1 << 12);
        mmio_rmw(CLKRST_SOC_CLK_CTRL1, 1 << 3, 1 << 3);
        mmio_rmw(CLKRST_SOC_CLK_CTRL2, 1 << 14, 1 << 14);

        // Reset de periférico I2S0 APB
        mmio_rmw(CLKRST_HP_RST_EN2, 1 << 4, 1 << 4);
        system::delay_ms(1);
        mmio_rmw(CLKRST_HP_RST_EN2, 1 << 4, 0);

        // Fuente = XTAL 40 MHz (0) + habilitar reloj TX + atar salida MCLK al módulo TX (bit 19)
        mmio_rmw(CLKRST_PERI_CLK_CTRL13, CTRL13_SRC_MASK | CTRL13_CLK_EN, CTRL13_CLK_EN);
        mmio_rmw(CLKRST_PERI_CLK_CTRL14, 1 << 19, 1 << 19);

        // Paso 1 (workaround P4 v1.3): pasar primero por división entera pequeña (N=2, frac=0)
        mmio_rmw(CLKRST_PERI_CLK_CTRL13, CTRL13_DIV_N_MASK, 2 << 13);
        mmio_rmw(CLKRST_PERI_CLK_CTRL14, CTRL14_DIV_YN1_MASK, 0);
        mmio_rmw(CLKRST_PERI_CLK_CTRL14, CTRL14_DIV_Y_MASK, 1);
        mmio_rmw(CLKRST_PERI_CLK_CTRL14, CTRL14_DIV_Z_MASK, 0);
        mmio_rmw(CLKRST_PERI_CLK_CTRL13, CTRL13_DIV_X_MASK, 0);

        // Paso 2: divisores finales para 40 MHz / (3 + 271/499) = 11_289_592.76 Hz (256 * 44100 Hz)
        // yn1=1, z=499-271=228, x=499/228-1=1, y=499%228=43, N=3
        mmio_rmw(CLKRST_PERI_CLK_CTRL14, CTRL14_DIV_YN1_MASK, 1 << 18);
        mmio_rmw(CLKRST_PERI_CLK_CTRL14, CTRL14_DIV_Z_MASK, 228 << 9);
        mmio_rmw(CLKRST_PERI_CLK_CTRL14, CTRL14_DIV_Y_MASK, 43);
        mmio_rmw(CLKRST_PERI_CLK_CTRL13, CTRL13_DIV_X_MASK, 1 << 21);
        mmio_rmw(CLKRST_PERI_CLK_CTRL13, CTRL13_DIV_N_MASK, 3 << 13);
    }
}

/// Inicializa `I2S0` + `AHB_DMA CH0` en anillo circular continuo de silencio.
/// Deja `MCLK/BCK/LRCK` activos de inmediato para que el ES8311 enganche su máquina de estados.
pub fn init(mclk_pin: usize, sclk_pin: usize, lrck_pin: usize, sdin_pin: usize) -> Result<(), u32> {
    configure_i2s0_clock_44k1();

    // 1) Configurar I2S0 TX: Master, Philips 16-bit Stereo, BCK = MCLK / 8 (= 32 * Fs)
    unsafe {
        mmio_write(I2S_TX_CONF, (1 << 0) | (1 << 1)); // TX_RESET | TX_FIFO_RESET
        mmio_write(I2S_TX_CONF, 0);

        mmio_rmw(I2S_TX_PCM2PDM_CONF, 1 << 25, 0); // Desactivar PCM2PDM

        let tx_conf = (1 << 9)  // TX_MONO_FST_VLD (default 1)
            | (1 << 12)         // TX_PCM_BYPASS (default 1: PCM lineal sin comprimir)
            | (1 << 13)         // TX_MSB_SHIFT (estándar Philips I2S)
            | (1 << 14)         // TX_BCK_NO_DLY (default 1)
            | (1 << 15)         // TX_LEFT_ALIGN
            | (1 << 19)         // TX_TDM_EN (modo estándar/TDM)
            | (7 << 21);        // TX_BCK_DIV_NUM = 8 - 1 (MCLK/8 = 32*Fs)
        mmio_write(I2S_TX_CONF, tx_conf);

        let tx_conf1 = 15       // TX_TDM_WS_WIDTH = 16 - 1
            | (15 << 14)        // TX_BITS_MOD = 16 - 1
            | (15 << 19)        // TX_HALF_SAMPLE_BITS = 16 - 1
            | (15 << 27);       // TX_TDM_CHAN_BITS = 16 - 1
        mmio_write(I2S_TX_CONF1, tx_conf1);

        // 2 slots activos (L + R)
        mmio_write(I2S_TX_TDM_CTRL, (1 << 16) | 0x03);

        // Sincronizar registros APB -> dominio I2S_TX_CLK
        mmio_write(I2S_TX_CONF, tx_conf | (1 << 8));
        let t0 = system::uptime_ms();
        while (mmio_read(I2S_TX_CONF) & (1 << 8)) != 0 {
            if system::uptime_ms().saturating_sub(t0) > 50 {
                break;
            }
        }
    }

    // 2) Enrutar los 4 pines físicos por GPIO Matrix
    route_out_pin(mclk_pin, SIG_I2S0_MCLK_OUT);
    route_out_pin(sclk_pin, SIG_I2S0_BCK_OUT);
    route_out_pin(lrck_pin, SIG_I2S0_WS_OUT);
    route_out_pin(sdin_pin, SIG_I2S0_SD_OUT);

    // 3) Preparar anillo circular de 8 descriptores AHB-GDMA llenos de silencio (ceros)
    unsafe {
        let dw0 = (1u32 << 31) | (1u32 << 30) | ((SLOT_BYTES as u32) << 12) | (SLOT_BYTES as u32);
        let desc_base = (&raw mut DESCS) as *mut DmaDesc;
        let buf_base = (&raw mut BUFS) as *mut SlotBuf;
        for i in 0..RING_SLOTS {
            (*buf_base.add(i)).0.fill(0);
            let next_i = (i + 1) % RING_SLOTS;
            *desc_base.add(i) = DmaDesc {
                dw0,
                buf: (&raw mut (*buf_base.add(i)).0) as u32,
                next: desc_base.add(next_i) as u32,
                _pad: [0; 13],
            };
        }
        cache::writeback(buf_base as usize, RING_SLOTS * SLOT_BYTES);
        cache::writeback(
            desc_base as usize,
            RING_SLOTS * core::mem::size_of::<DmaDesc>(),
        );

        // 4) Configurar y arrancar AHB-GDMA TX CH0 conectado a I2S0 (periférico 3)
        mmio_write(DMA_OUT_CONF0_CH0, 1); // OUT_RST = 1
        mmio_write(DMA_OUT_CONF0_CH0, 0);
        mmio_write(DMA_OUT_PERI_SEL_CH0, GDMA_PERIPH_I2S0);
        mmio_write(DMA_OUT_CONF0_CH0, 1 << 5); // OUT_DATA_BURST_EN = 1, sin auto-wrback
        mmio_write(DMA_OUT_CONF1_CH0, 0); // OUT_CHECK_OWNER = 0 (anillo infinito)
        mmio_write(DMA_OUT_INT_ENA_CH0, 0);
        mmio_write(DMA_OUT_INT_CLR_CH0, 0xFFFF);
        if !EOF_IRQ_BOUND.swap(true, Ordering::AcqRel) {
            interrupt::bind_handler(Interrupt::AHB_PDMA_OUT_CH0, on_i2s0_dma_irq);
        }
        mmio_write(DMA_OUT_LINK_ADDR_CH0, desc_base as u32);
        mmio_write(DMA_OUT_LINK_CH0, 1 << 1); // OUTLINK_START = 1

        // 5) Arrancar TX en I2S0
        let conf = mmio_read(I2S_TX_CONF);
        mmio_write(I2S_TX_CONF, conf | (1 << 2)); // TX_START = 1
    }

    // 6) Verificar tras 30 ms que el DMA está consumiendo descriptores reales
    system::delay_ms(30);
    let eof_addr = unsafe { mmio_read(DMA_OUT_EOF_DES_ADDR_CH0) };
    if eof_addr == 0 {
        let raw = unsafe { mmio_read(DMA_OUT_INT_RAW_CH0) };
        let st = unsafe { mmio_read(DMA_OUT_STATE_CH0) };
        let conf = unsafe { mmio_read(I2S_TX_CONF) };
        console::warn!(
            "i2s0",
            "DMA no avanzo en 30 ms (EOF=0x{:08X} ST=0x{:08X} RAW=0x{:08X} CONF=0x{:08X})",
            eof_addr,
            st,
            raw,
            conf,
        );
        return Err(st);
    }

    Ok(())
}

/// Índice `[0..RING_SLOTS)` del último slot que el hardware DMA terminó de enviar.
pub fn done_slot() -> usize {
    let base = (&raw const DESCS) as u32;
    let addr = unsafe { mmio_read(DMA_OUT_EOF_DES_ADDR_CH0) };
    let stride = core::mem::size_of::<DmaDesc>() as u32;
    if addr >= base {
        let idx = ((addr - base) / stride) as usize;
        if idx < RING_SLOTS {
            return idx;
        }
    }
    0
}

/// Índice del slot que el DMA está leyendo en este instante.
#[inline]
pub fn active_dma_slot() -> usize {
    (done_slot() + 1) % RING_SLOTS
}

/// Devuelve el cursor inicial seguro (2 slots por delante del DMA) para empezar a empujar PCM.
pub fn begin_stream() -> usize {
    (done_slot() + 2) % RING_SLOTS
}

/// Escribe un slot del anillo esperando a que el DMA no lo esté leyendo (con timeout defensivo).
pub fn write_slot_blocking(
    write_idx: &mut usize,
    fill: impl FnOnce(&mut [u8; SLOT_BYTES]),
) -> bool {
    let target = *write_idx;
    let t0 = system::uptime_ms();
    while target == active_dma_slot() {
        if system::uptime_ms().saturating_sub(t0) > 150 {
            return false;
        }
        core::hint::spin_loop();
    }
    unsafe {
        let slot_ptr = (&raw mut BUFS) as *mut SlotBuf;
        let arr = &mut (*slot_ptr.add(target)).0;
        fill(arr);
        cache::writeback(arr.as_mut_ptr() as usize, SLOT_BYTES);
    }
    *write_idx = (target + 1) % RING_SLOTS;
    true
}

/// Rellena todos los slots restantes con silencio para cerrar la reproducción sin pops.
pub fn finish_stream(write_idx: &mut usize) {
    for _ in 0..RING_SLOTS {
        if !write_slot_blocking(write_idx, |b| b.fill(0)) {
            break;
        }
    }
}

/// Intenta escribir un slot del anillo sin bloquear.
/// Devuelve `false` si el anillo ya está lleno justo detrás del cursor activo del DMA.
pub fn try_write_slot(
    write_idx: &mut usize,
    fill: impl FnOnce(&mut [u8; SLOT_BYTES]),
) -> bool {
    let target = *write_idx;
    if target == active_dma_slot() {
        return false;
    }
    unsafe {
        let slot_ptr = (&raw mut BUFS) as *mut SlotBuf;
        let arr = &mut (*slot_ptr.add(target)).0;
        fill(arr);
        cache::writeback(arr.as_mut_ptr() as usize, SLOT_BYTES);
    }
    *write_idx = (target + 1) % RING_SLOTS;
    true
}

/// Rellena inmediatamente los 8 slots con silencio (útil en `stop` o `mute` sin bloquear).
pub fn clear_ring_now() {
    unsafe {
        let buf_base = (&raw mut BUFS) as *mut SlotBuf;
        for i in 0..RING_SLOTS {
            (*buf_base.add(i)).0.fill(0);
        }
        cache::writeback(buf_base as usize, RING_SLOTS * SLOT_BYTES);
    }
}

pub fn diag_summary() -> (u32, u32, u32) {
    unsafe {
        (
            mmio_read(DMA_OUT_EOF_DES_ADDR_CH0),
            mmio_read(DMA_OUT_STATE_CH0),
            mmio_read(I2S_TX_CONF),
        )
    }
}