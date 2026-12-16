pub mod master;

#[allow(unused_imports)]
pub use master::{Bus, I2cError, write, write_bus, write_read, write_read_bus};

use esp_hal::{
    Blocking,
    gpio::{Input, InputConfig, Pull},
    i2c::master::{Config, I2c},
    peripherals::{GPIO20, GPIO21, GPIO37, GPIO38, I2C0, I2C1},
    time::Rate,
};

use crate::kernel::{Event, EventBus, I2cCommand, Slice};
use crate::platform::console;

pub struct I2cBus {
    _i2c0: I2c<'static, Blocking>,
    _i2c1: I2c<'static, Blocking>,
}

impl I2cBus {
    pub fn new(
        i2c0: I2C0<'static>,
        mut sda0: GPIO37<'static>,
        mut scl0: GPIO38<'static>,
        i2c1: I2C1<'static>,
        mut sda1: GPIO20<'static>,
        mut scl1: GPIO21<'static>,
    ) -> Self {
        let sda0_hi =
            Input::new(sda0.reborrow(), InputConfig::default().with_pull(Pull::None)).is_high();
        let scl0_hi =
            Input::new(scl0.reborrow(), InputConfig::default().with_pull(Pull::None)).is_high();
        console::info!(
            "i2c",
            "I2C0 reposo -> SDA(GPIO37): {}, SCL(GPIO38): {}",
            if sda0_hi { "HIGH" } else { "LOW" },
            if scl0_hi { "HIGH" } else { "LOW" },
        );

        let sda1_hi =
            Input::new(sda1.reborrow(), InputConfig::default().with_pull(Pull::None)).is_high();
        let scl1_hi =
            Input::new(scl1.reborrow(), InputConfig::default().with_pull(Pull::None)).is_high();
        console::info!(
            "i2c",
            "I2C1 reposo -> SDA(GPIO20): {}, SCL(GPIO21): {}",
            if sda1_hi { "HIGH" } else { "LOW" },
            if scl1_hi { "HIGH" } else { "LOW" },
        );

        let config0 = Config::default().with_frequency(Rate::from_khz(400));
        let bus0 = I2c::new(i2c0, config0)
            .expect("error al iniciar I2C0")
            .with_sda(sda0)
            .with_scl(scl0);
        master::mark_ready(Bus::I2c0);

        let config1 = Config::default().with_frequency(Rate::from_khz(100));
        let bus1 = I2c::new(i2c1, config1)
            .expect("error al iniciar I2C1")
            .with_sda(sda1)
            .with_scl(scl1);
        master::mark_ready(Bus::I2c1);

        Self {
            _i2c0: bus0,
            _i2c1: bus1,
        }
    }

    fn scan(&self, bus: Bus) {
        let label = match bus {
            Bus::I2c0 => "I2C0",
            Bus::I2c1 => "I2C1",
        };
        console::info!("i2c", "Escaneando bus {} (0x08..=0x77)...", label);
        let mut found: u8 = 0;

        for addr in 0x08..=0x77 {
            if write_bus(bus, addr, &[]).is_ok() {
                console::info!(
                    "i2c",
                    "  -> 0x{:02X} ({})",
                    addr,
                    known_device(bus, addr)
                );
                found += 1;
            }
        }

        console::info!("i2c", "Escaneo {} completo: {} dispositivo(s)", label, found);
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

fn known_device(bus: Bus, addr: u8) -> &'static str {
    match (bus, addr) {
        (Bus::I2c0, 0x10 | 0x26) => "Camera Sensor",
        (Bus::I2c0, 0x36) => "SC2356 MIPI-CSI Camera",
        (Bus::I2c0, 0x14 | 0x5D) => "GT911 Touch Controller",
        (Bus::I2c0, 0x15) => "CST Touch Controller",
        (Bus::I2c0, 0x38) => "FT5x06/FT6x36 Touch Controller",
        (Bus::I2c0, 0x40) => "GSL3670 Touch Controller",
        (Bus::I2c1, 0x18) => "ES8311 Audio Codec",
        (Bus::I2c1, 0x20) => "PCA9535 GPIO Expander",
        (Bus::I2c1, 0x40) => "ES7210 Audio ADC",
        (Bus::I2c1, 0x51) => "PCF8563 RTC",
        (Bus::I2c1, 0x6A) => "LSM6DS3TR-C IMU 6-DoF",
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
                console::info!(
                    "i2c",
                    "I2C0 (GPIO37/38, 400 kHz) e I2C1 (GPIO20/21, 100 kHz) activos"
                );
            }
            &Event::I2c(cmd) => match cmd {
                I2cCommand::Scan(0) => self.scan(Bus::I2c0),
                I2cCommand::Scan(_) => self.scan(Bus::I2c1),
                I2cCommand::WhoAmI => self.whoami(),
            },
            _ => {}
        }
    }
}