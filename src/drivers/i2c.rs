pub mod master;

#[allow(unused_imports)]
pub use master::{Bus, I2cError, write, write_bus, write_read, write_read_bus};

use esp_hal::{
    Blocking,
    i2c::master::{Config, I2c},
    peripherals::{GPIO20, GPIO21, GPIO37, GPIO38, I2C0, I2C1},
    time::Rate,
};

use crate::abi::{
    self, DeviceOps, PIZZA_ERR_BUSY, PIZZA_ERR_INVALID, PIZZA_ERR_IO, PIZZA_ERR_NO_PERM,
    PIZZA_ERR_NOT_READY, PIZZA_ERR_UNSUPPORTED, PIZZA_OK,
};
use crate::kernel::{Event, EventBus, EventMask, I2cCommand, Slice};
use crate::platform::console;

pub const IOCTL_I2C_WRITE: u32 = 0x01;      // arg = [addr_7bit, tx_bytes...]
pub const IOCTL_I2C_WRITE_READ: u32 = 0x02; // arg = [addr_7bit, tx_len, rx_len, buf...]
pub const IOCTL_I2C_SCAN: u32 = 0x03;       // arg = out_addrs[] -> retorna cantidad encontrada

pub struct I2cBus {
    _i2c0: I2c<'static, Blocking>,
    _i2c1: I2c<'static, Blocking>,
}

impl I2cBus {
    pub fn new(
        i2c0: I2C0<'static>,
        sda0: GPIO37<'static>,
        scl0: GPIO38<'static>,
        i2c1: I2C1<'static>,
        sda1: GPIO20<'static>,
        scl1: GPIO21<'static>,
    ) -> Self {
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

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE.union(EventMask::I2C)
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
            },
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Fachada `PizzaDeviceApi` para `"i2c0"` e `"i2c1"`
// ---------------------------------------------------------------------------

fn map_i2c_err(e: I2cError) -> i32 {
    match e {
        I2cError::NotInitialized => PIZZA_ERR_NOT_READY,
        I2cError::InvalidLen => PIZZA_ERR_INVALID,
        I2cError::ArbitrationLost => PIZZA_ERR_BUSY,
        I2cError::Nack | I2cError::Timeout => PIZZA_ERR_IO,
    }
}

fn i2c_open(bus: Bus) -> i32 {
    if master::is_ready(bus) {
        PIZZA_OK
    } else {
        PIZZA_ERR_NOT_READY
    }
}

/// Direcciones I2C críticas del hardware integrado de la reTerminal D1001 bloqueadas para `/bin`:
/// - `0x20`: PCA9535 GPIO Expander (backlight, LCD power/reset, amplificador audio)
/// - `0x18`: ES8311 Audio Codec
/// - `0x40`: GSL3670 Touch Controller (I2C0) / ES7210 Audio ADC (I2C1)
/// - `0x51`: PCF8563 RTC
fn is_protected_i2c_addr(bus: Bus, addr: u8) -> bool {
    match bus {
        Bus::I2c0 => addr == 0x40,
        Bus::I2c1 => matches!(addr, 0x18 | 0x20 | 0x40 | 0x51),
    }
}

fn i2c_ioctl(bus: Bus, cmd: u32, arg: &mut [u8]) -> i32 {
    match cmd {
        IOCTL_I2C_WRITE => {
            if arg.is_empty() {
                return PIZZA_ERR_INVALID;
            }
            let addr = arg[0];
            if !(0x08..=0x77).contains(&addr) {
                return PIZZA_ERR_INVALID;
            }
            if is_protected_i2c_addr(bus, addr) {
                return PIZZA_ERR_NO_PERM;
            }
            match write_bus(bus, addr, &arg[1..]) {
                Ok(()) => PIZZA_OK,
                Err(e) => map_i2c_err(e),
            }
        }
        IOCTL_I2C_WRITE_READ => {
            if arg.len() < 3 {
                return PIZZA_ERR_INVALID;
            }
            let addr = arg[0];
            if !(0x08..=0x77).contains(&addr) {
                return PIZZA_ERR_INVALID;
            }
            if is_protected_i2c_addr(bus, addr) {
                return PIZZA_ERR_NO_PERM;
            }
            let tx_len = arg[1] as usize;
            let rx_len = arg[2] as usize;
            if tx_len == 0 || tx_len > 30 || rx_len == 0 || rx_len > 32 {
                return PIZZA_ERR_INVALID;
            }
            let payload = &mut arg[3..];
            if payload.len() < tx_len || payload.len() < rx_len {
                return PIZZA_ERR_INVALID;
            }
            let mut tx_copy = [0u8; 30];
            tx_copy[..tx_len].copy_from_slice(&payload[..tx_len]);
            match write_read_bus(bus, addr, &tx_copy[..tx_len], &mut payload[..rx_len]) {
                Ok(()) => rx_len as i32,
                Err(e) => map_i2c_err(e),
            }
        }
        IOCTL_I2C_SCAN => {
            if !master::is_ready(bus) {
                return PIZZA_ERR_NOT_READY;
            }
            let mut count = 0usize;
            for addr in 0x08u8..=0x77 {
                if write_bus(bus, addr, &[]).is_ok() {
                    if count < arg.len() {
                        arg[count] = addr;
                    }
                    count += 1;
                }
            }
            count as i32
        }
        _ => PIZZA_ERR_UNSUPPORTED,
    }
}

fn i2c0_open() -> i32 {
    i2c_open(Bus::I2c0)
}
fn i2c0_ioctl(cmd: u32, arg: &mut [u8]) -> i32 {
    i2c_ioctl(Bus::I2c0, cmd, arg)
}
fn i2c1_open() -> i32 {
    i2c_open(Bus::I2c1)
}
fn i2c1_ioctl(cmd: u32, arg: &mut [u8]) -> i32 {
    i2c_ioctl(Bus::I2c1, cmd, arg)
}
fn i2c_close() -> i32 {
    PIZZA_OK
}
fn i2c_nop_read(_out: &mut [u8]) -> i32 {
    PIZZA_ERR_UNSUPPORTED
}
fn i2c_nop_write(_data: &[u8]) -> i32 {
    PIZZA_ERR_UNSUPPORTED
}

/// Registra los buses `"i2c0"` e `"i2c1"` en `PizzaDeviceApi`.
pub fn register_abi_devices() {
    let _ = abi::register_device(
        "i2c0",
        DeviceOps {
            open: i2c0_open,
            close: i2c_close,
            ioctl: i2c0_ioctl,
            read: i2c_nop_read,
            write: i2c_nop_write,
        },
    );
    let _ = abi::register_device(
        "i2c1",
        DeviceOps {
            open: i2c1_open,
            close: i2c_close,
            ioctl: i2c1_ioctl,
            read: i2c_nop_read,
            write: i2c_nop_write,
        },
    );
}