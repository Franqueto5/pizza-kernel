pub mod master;

pub use master::{I2cError, write, write_read};

use esp_hal::{
    Blocking,
    gpio::{Input, InputConfig, Pull},
    i2c::master::{Config, I2c},
    peripherals::{GPIO20, GPIO21, I2C1},
    time::Rate,
};

use crate::kernel::{Event, EventBus, I2cCommand, Slice};
use crate::platform::console;

pub struct I2cBus {
    /// Guardia RAII: mantiene encendido el clock de I2C1 y el ruteo de GPIO20/GPIO21.
    _bus: I2c<'static, Blocking>,
}

impl I2cBus {
    pub fn new(i2c1: I2C1<'static>, mut sda: GPIO20<'static>, mut scl: GPIO21<'static>) -> Self {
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
        let bus = I2c::new(i2c1, config)
            .expect("error al iniciar I2C1")
            .with_sda(sda)
            .with_scl(scl);

        master::mark_ready();

        Self { _bus: bus }
    }

    fn scan(&self) {
        console::info!("i2c", "Escaneando bus I2C1 (0x08..=0x77)...");
        let mut found: u8 = 0;

        for addr in 0x08..=0x77 {
            if write(addr, &[]).is_ok() {
                console::info!("i2c", "  -> 0x{:02X} ({})", addr, known_device(addr));
                found += 1;
            }
        }

        console::info!("i2c", "Escaneo completo: {} dispositivo(s)", found);
    }

    fn whoami(&self) {
        let mut id = [0u8; 1];
        match write_read(0x6A, &[0x0F], &mut id) {
            Ok(()) => console::info!(
                "i2c",
                "LSM6DS3TR-C (0x6A) WHO_AM_I = 0x{:02X} (esperado: 0x6A)",
                id[0]
            ),
            Err(e) => console::warn!("i2c", "Error leyendo IMU (0x6A): {:?}", e),
        }

        let mut ports = [0u8; 2];
        match write_read(0x20, &[0x00], &mut ports) {
            Ok(()) => console::info!(
                "i2c",
                "PCA9535 (0x20) Input Ports = P0: 0x{:02X}, P1: 0x{:02X}",
                ports[0],
                ports[1]
            ),
            Err(e) => console::warn!("i2c", "Error leyendo PCA9535 (0x20): {:?}", e),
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
                console::info!("i2c", "Bus I2C1 activo en GPIO20(SDA)/GPIO21(SCL) a 100 kHz");
            }
            &Event::I2c(cmd) => match cmd {
                I2cCommand::Scan => self.scan(),
                I2cCommand::WhoAmI => self.whoami(),
            },
            _ => {}
        }
    }
}
