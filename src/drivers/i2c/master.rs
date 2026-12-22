use core::sync::atomic::{AtomicBool, Ordering};

use esp_hal::peripherals::{I2C0, I2C1};

use crate::platform::system;

const TX_FIFO_SIZE: usize = 32;
const RX_FIFO_SIZE: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Bus {
    I2c0 = 0,
    I2c1 = 1,
}

static READY: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];
static BUS_LOCK: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

struct BusGuard(usize);

impl Drop for BusGuard {
    #[inline]
    fn drop(&mut self) {
        BUS_LOCK[self.0].store(false, Ordering::Release);
    }
}

#[inline]
fn lock_bus(bus: Bus) -> BusGuard {
    let idx = bus as usize;
    while BUS_LOCK[idx]
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    BusGuard(idx)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum I2cError {
    NotInitialized,
    InvalidLen,
    Nack,
    ArbitrationLost,
    Timeout,
}

pub fn is_ready(bus: Bus) -> bool {
    READY[bus as usize].load(Ordering::Acquire)
}

pub(super) fn mark_ready(bus: Bus) {
    let regs = match bus {
        Bus::I2c0 => I2C0::regs(),
        Bus::I2c1 => I2C1::regs(),
    };
    // Bug #1 de esp-hal-p4-pre-v3: sincronizar registros APB -> I2C_SCLK
    regs.ctr().modify(|_, w| w.conf_upgate().set_bit());
    READY[bus as usize].store(true, Ordering::Release);
}

/// Empuja 1 byte al TX FIFO por el registro DATA (`base + 0x1C`).
fn write_tx_fifo(bus: Bus, byte: u8) {
    let base = match bus {
        Bus::I2c0 => I2C0::PTR as usize,
        Bus::I2c1 => I2C1::PTR as usize,
    };
    let data_reg = (base + 0x1C) as *mut u32;
    unsafe { data_reg.write_volatile(byte as u32) };
}

fn prepare_bus(bus: Bus) -> Result<(), I2cError> {
    if !READY[bus as usize].load(Ordering::Acquire) {
        return Err(I2cError::NotInitialized);
    }

    let regs = match bus {
        Bus::I2c0 => I2C0::regs(),
        Bus::I2c1 => I2C1::regs(),
    };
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

fn wait_done(bus: Bus) -> Result<(), I2cError> {
    let regs = match bus {
        Bus::I2c0 => I2C0::regs(),
        Bus::I2c1 => I2C1::regs(),
    };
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
        if raw.time_out().bit_is_set() || system::uptime_ms().saturating_sub(start) >= 10 {
            regs.ctr().modify(|_, w| w.fsm_rst().set_bit());
            return Err(I2cError::Timeout);
        }
    }
}

pub fn write_bus(bus: Bus, addr: u8, bytes: &[u8]) -> Result<(), I2cError> {
    if bytes.len() >= TX_FIFO_SIZE {
        return Err(I2cError::InvalidLen);
    }
    let _guard = lock_bus(bus);
    prepare_bus(bus)?;

    let regs = match bus {
        Bus::I2c0 => I2C0::regs(),
        Bus::I2c1 => I2C1::regs(),
    };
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
    write_tx_fifo(bus, addr << 1);
    for &b in bytes {
        write_tx_fifo(bus, b);
    }

    regs.ctr().modify(|_, w| w.trans_start().set_bit());
    wait_done(bus)
}

pub fn write_read_bus(
    bus: Bus,
    addr: u8,
    write_buf: &[u8],
    read_buf: &mut [u8],
) -> Result<(), I2cError> {
    if write_buf.is_empty()
        || write_buf.len() + 2 > TX_FIFO_SIZE
        || read_buf.is_empty()
        || read_buf.len() > RX_FIFO_SIZE
    {
        return Err(I2cError::InvalidLen);
    }
    let _guard = lock_bus(bus);
    prepare_bus(bus)?;

    let regs = match bus {
        Bus::I2c0 => I2C0::regs(),
        Bus::I2c1 => I2C1::regs(),
    };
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
                .clear_bit()
                .byte_num()
                .bits((read_buf.len() - 1) as u8)
        });
        regs.comd(5).write(|w| unsafe {
            w.opcode()
                .read()
                .ack_value()
                .set_bit()
                .byte_num()
                .bits(1)
        });
        regs.comd(6).write(|w| w.opcode().stop());
    } else {
        regs.comd(4).write(|w| unsafe {
            w.opcode()
                .read()
                .ack_value()
                .set_bit()
                .byte_num()
                .bits(1)
        });
        regs.comd(5).write(|w| w.opcode().stop());
    }

    regs.ctr().modify(|_, w| w.conf_upgate().set_bit());
    write_tx_fifo(bus, addr << 1);
    for &b in write_buf {
        write_tx_fifo(bus, b);
    }
    write_tx_fifo(bus, (addr << 1) | 1);

    regs.ctr().modify(|_, w| w.trans_start().set_bit());
    wait_done(bus)?;

    for slot in read_buf.iter_mut() {
        *slot = regs.data().read().fifo_rdata().bits();
    }
    Ok(())
}

/// Atajos para el bus principal de placa (`I2C1`).
pub fn write(addr: u8, bytes: &[u8]) -> Result<(), I2cError> {
    write_bus(Bus::I2c1, addr, bytes)
}

pub fn write_read(addr: u8, write_buf: &[u8], read_buf: &mut [u8]) -> Result<(), I2cError> {
    write_read_bus(Bus::I2c1, addr, write_buf, read_buf)
}