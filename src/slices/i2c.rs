use core::sync::atomic::{AtomicBool, Ordering};

use esp_hal::{
    Blocking,
    gpio::{Input, InputConfig, Pull},
    i2c::master::{Config, I2c},
    peripherals::{GPIO20, GPIO21, I2C1},
    time::Rate,
};

use crate::kernel::{Event, EventBus, I2cCommand, Slice};
use crate::slices::{console, system};

const TX_FIFO_SIZE: usize = 32;
const RX_FIFO_SIZE: usize = 32;

static I2C1_READY: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum I2cError {
    NotInitialized,
    InvalidLen,
    Nack,
    ArbitrationLost,
    Timeout,
}

pub struct I2cBus {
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

        // Bug #1 de esp-hal-p4-pre-v3: sincronizar registros APB -> I2C_SCLK
        I2C1::regs().ctr().modify(|_, w| w.conf_upgate().set_bit());
        I2C1_READY.store(true, Ordering::Release);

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

fn write_tx_fifo(byte: u8) {
    let data_reg = (I2C1::PTR as usize + 0x1C) as *mut u32;
    unsafe { data_reg.write_volatile(byte as u32) };
}

fn prepare_bus() -> Result<(), I2cError> {
    if !I2C1_READY.load(Ordering::Acquire) {
        return Err(I2cError::NotInitialized);
    }

    let regs = I2C1::regs();
    regs.int_clr().write(|w| unsafe { w.bits(0x3FFFF) });
    regs.fifo_conf()
        .modify(|_, w| w.tx_fifo_rst().set_bit().rx_fifo_rst().set_bit());
    regs.fifo_conf()
        .modify(|_, w| w.tx_fifo_rst().clear_bit().rx_fifo_rst().clear_bit());

    for cmd in regs.comd_iter() {
        cmd.reset();
    }
    Ok(())
}

fn wait_done() -> Result<(), I2cError> {
    let regs = I2C1::regs();
    let start = system::uptime_ms();

    loop {
        let raw = regs.int_raw().read();
        if raw.nack().bit_is_set() {
            regs.ctr().modify(|_, w| w.fsm_rst().set_bit());
            return Err(I2cError::Nack);
        }
        if raw.arbitration_lost().bit_is_set() {
            regs.ctr().modify(|_, w| w.fsm_rst().set_bit());
            return Err(I2cError::ArbitrationLost);
        }
        if raw.trans_complete().bit_is_set() {
            return Ok(());
        }
        if raw.time_out().bit_is_set()
            || system::uptime_ms().saturating_sub(start) >= 10
        {
            regs.ctr().modify(|_, w| w.fsm_rst().set_bit());
            return Err(I2cError::Timeout);
        }
    }
}

pub fn write(addr: u8, bytes: &[u8]) -> Result<(), I2cError> {
    if bytes.len() >= TX_FIFO_SIZE {
        return Err(I2cError::InvalidLen);
    }
    prepare_bus()?;

    let regs = I2C1::regs();
    regs.comd(0).write(|w| w.opcode().rstart());
    regs.comd(1).write(|w| unsafe {
        w.opcode()
            .write()
            .ack_exp()
            .clear_bit()
            .ack_check_en()
            .set_bit()
            .byte_num()
            .bits((1 + bytes.len()) as u8)
    });
    regs.comd(2).write(|w| w.opcode().stop());

    regs.ctr().modify(|_, w| w.conf_upgate().set_bit());
    write_tx_fifo(addr << 1);
    for &b in bytes {
        write_tx_fifo(b);
    }

    regs.ctr().modify(|_, w| w.trans_start().set_bit());
    wait_done()
}

pub fn write_read(addr: u8, write_buf: &[u8], read_buf: &mut [u8]) -> Result<(), I2cError> {
    if write_buf.is_empty()
        || write_buf.len() + 2 > TX_FIFO_SIZE
        || read_buf.is_empty()
        || read_buf.len() > RX_FIFO_SIZE
    {
        return Err(I2cError::InvalidLen);
    }
    prepare_bus()?;

    let regs = I2C1::regs();
    regs.comd(0).write(|w| w.opcode().rstart());
    regs.comd(1).write(|w| unsafe {
        w.opcode()
            .write()
            .ack_exp()
            .clear_bit()
            .ack_check_en()
            .set_bit()
            .byte_num()
            .bits((1 + write_buf.len()) as u8)
    });
    regs.comd(2).write(|w| w.opcode().rstart());
    regs.comd(3).write(|w| unsafe {
        w.opcode()
            .write()
            .ack_exp()
            .clear_bit()
            .ack_check_en()
            .set_bit()
            .byte_num()
            .bits(1)
    });

    if read_buf.len() > 1 {
        regs.comd(4).write(|w| unsafe {
            w.opcode()
                .read()
                .ack_value()
                .clear_bit() // ACK en los primeros N-1 bytes
                .byte_num()
                .bits((read_buf.len() - 1) as u8)
        });
        regs.comd(5).write(|w| unsafe {
            w.opcode()
                .read()
                .ack_value()
                .set_bit() // NACK en el último byte (estándar I2C)
                .byte_num()
                .bits(1)
        });
        regs.comd(6).write(|w| w.opcode().stop());
    } else {
        regs.comd(4).write(|w| unsafe {
            w.opcode()
                .read()
                .ack_value()
                .set_bit() // NACK (único byte)
                .byte_num()
                .bits(1)
        });
        regs.comd(5).write(|w| w.opcode().stop());
    }

    regs.ctr().modify(|_, w| w.conf_upgate().set_bit());
    write_tx_fifo(addr << 1);
    for &b in write_buf {
        write_tx_fifo(b);
    }
    write_tx_fifo((addr << 1) | 1);

    regs.ctr().modify(|_, w| w.trans_start().set_bit());
    wait_done()?;

    for slot in read_buf.iter_mut() {
        *slot = regs.data().read().fifo_rdata().bits();
    }
    Ok(())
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