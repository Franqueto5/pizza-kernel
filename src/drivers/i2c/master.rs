use core::sync::atomic::{AtomicBool, Ordering};

use esp_hal::peripherals::I2C1;

use crate::platform::system;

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

pub(super) fn mark_ready() {
    // Bug #1 de esp-hal-p4-pre-v3: sincronizar registros APB -> I2C_SCLK
    I2C1::regs().ctr().modify(|_, w| w.conf_upgate().set_bit());
    I2C1_READY.store(true, Ordering::Release);
}

/// Empuja 1 byte al TX FIFO de I2C1 por el registro DATA (`base + 0x1C`).
/// Workaround Bug #2 de esp-hal-p4-pre-v3 (escribía en `base + 0x100`).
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

/// Escribe `bytes` al dispositivo en `addr` (0..=31 bytes). Con `&[]` hace probe de dirección.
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

/// Escribe `write_buf` (ej. número de registro), hace Repeated START y lee `read_buf`.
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
