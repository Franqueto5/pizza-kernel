use esp_hal::{
    Blocking,
    gpio::{Input, InputConfig, Pull},
    i2c::master::{Config, I2c},
    peripherals::{GPIO20, GPIO21, I2C0},
    time::Rate,
};

use crate::kernel::{Event, EventBus, Slice};
use crate::slices::{console, system};

pub struct I2cBus {
    _bus: I2c<'static, Blocking>,
}

impl I2cBus {
    pub fn new(i2c0: I2C0<'static>, mut sda: GPIO20<'static>, mut scl: GPIO21<'static>) -> Self {
        let sda_high =
            Input::new(sda.reborrow(), InputConfig::default().with_pull(Pull::None)).is_high();
        let scl_high =
            Input::new(scl.reborrow(), InputConfig::default().with_pull(Pull::None)).is_high();
        console::info!(
            "i2c",
            "Lineas en reposo -> SDA(GPIO20): {}, SCL(GPIO21): {}",
            if sda_high { "HIGH" } else { "LOW" },
            if scl_high { "HIGH" } else { "LOW" },
        );

        let config = Config::default().with_frequency(Rate::from_khz(100));
        let bus = I2c::new(i2c0, config)
            .expect("error al iniciar I2C0")
            .with_sda(sda)
            .with_scl(scl);

        I2C0::regs().ctr().modify(|_, w| w.conf_upgate().set_bit());

        Self { _bus: bus }
    }

    fn scan(&mut self) {
        console::info!("i2c", "Escaneando bus I2C0 (0x08..=0x77)...");
        let mut found: u8 = 0;

        for addr in 0x08..=0x77 {
            if probe_addr(addr) {
                console::info!("i2c", "  -> 0x{:02X} ({})", addr, known_device(addr));
                found += 1;
            }
        }

        console::info!("i2c", "Escaneo completo: {} dispositivo(s)", found);
    }
}

fn write_tx_fifo(byte: u8) {
    let data_reg = (I2C0::PTR as usize + 0x1C) as *mut u32;
    unsafe { data_reg.write_volatile(byte as u32) };
}

fn probe_addr(addr: u8) -> bool {
    let regs = I2C0::regs();

    // 1. Limpiar flags y resetear FIFOs
    regs.int_clr().write(|w| unsafe { w.bits(0x3FFFF) });
    regs.fifo_conf()
        .modify(|_, w| w.tx_fifo_rst().set_bit().rx_fifo_rst().set_bit());
    regs.fifo_conf()
        .modify(|_, w| w.tx_fifo_rst().clear_bit().rx_fifo_rst().clear_bit());

    // 2. Secuencia de comandos en hardware: START -> WRITE(1 byte + check ACK) -> STOP
    regs.comd(0).write(|w| w.opcode().rstart());
    regs.comd(1).write(|w| unsafe {
        w.opcode()
            .write()
            .ack_exp()
            .clear_bit()
            .ack_check_en()
            .set_bit()
            .byte_num()
            .bits(1)
    });
    regs.comd(2).write(|w| w.opcode().stop());

    // 3. Sincronizar configuración y cargar (dirección << 1 | W=0) en el TX FIFO
    regs.ctr().modify(|_, w| w.conf_upgate().set_bit());
    write_tx_fifo(addr << 1);

    // 4. Disparar transacción
    regs.ctr().modify(|_, w| w.trans_start().set_bit());

    // 5. Esperar ACK (trans_complete) o NACK / timeout
    let start = system::uptime_ms();
    loop {
        let raw = regs.int_raw().read();
        if raw.nack().bit_is_set() {
            regs.ctr().modify(|_, w| w.fsm_rst().set_bit());
            return false;
        }
        if raw.trans_complete().bit_is_set() {
            return true;
        }
        if raw.time_out().bit_is_set()
            || raw.arbitration_lost().bit_is_set()
            || system::uptime_ms().saturating_sub(start) >= 10
        {
            regs.ctr().modify(|_, w| w.fsm_rst().set_bit());
            return false;
        }
    }
}

fn known_device(addr: u8) -> &'static str {
    match addr {
        0x18 => "ES8311 Audio Codec",
        0x20 => "PCA9535 GPIO Expander",
        0x40 => "ES7210 Audio ADC",
        0x51 => "PCF8563 RTC",
        0x6A => "LSM6DS3TR-C IMU 6-DoF",
        0x6B => "Battery Charger",
        _ => "Desconocido",
    }
}

impl Slice for I2cBus {
    fn name(&self) -> &'static str {
        "i2c"
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                console::info!("i2c", "Bus I2C0 activo en GPIO20(SDA)/GPIO21(SCL) a 100 kHz");
            }
            Event::I2cScanRequested => {
                self.scan();
            }
            _ => {}
        }
    }
}