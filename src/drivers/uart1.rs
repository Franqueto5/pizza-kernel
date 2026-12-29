//! Driver extensible `"uart1"` (UART / RS-485) para `PizzaDeviceApi` (**EXPERIMENTAL — NO PROBADO**).
//!
//! **Estado:** El dispositivo `"uart1"` se registra en `PizzaDeviceApi`, pero arranca
//! **desconectado por defecto** (`dev_open("uart1")` devuelve `PIZZA_ERR_NOT_READY`) para no
//! reclamar pines físicos que todavía no fueron verificados en la placa del usuario.
//!
//! **Cómo conectarlo (1 bloque en `src/main.rs`):**
//! 1. Elegí 2 pines libres (`PIN_FREE`, ej. `GPIO24` = TX, `GPIO25` = RX) y opcionalmente un pin
//!    `DE/RE` para transceptor RS-485 (ej. `Some(26)`).
//! 2. Descomentá el bloque `drivers::uart1::attach(...)` en `src/main.rs` y compilá.
//! 3. Verificá físicamente niveles lógicos (3.3 V) y continuidad antes de conectar un PLC/sensor.

use core::cell::RefCell;

use critical_section::Mutex;
use esp_hal::{
    Blocking,
    peripherals::{GPIO, IO_MUX},
    uart::{Config, DataBits, Parity, StopBits, Uart},
};

use crate::abi::{
    self, DeviceOps, MAX_GPIOS, PIN_OWNER_KERNEL, PIZZA_ERR_INVALID, PIZZA_ERR_IO,
    PIZZA_ERR_NO_PERM, PIZZA_ERR_NOT_READY, PIZZA_ERR_UNSUPPORTED, PIZZA_OK,
};
use crate::platform::system;

/// Comandos `dev_ioctl` compatibles con `"usb_serial"` (`0x01`/`0x02`) + configuración UART/RS-485.
pub const IOCTL_UART_AVAILABLE: u32 = 0x01; // arg = u32 LE opcional -> retorna 1 si hay RX, 0 si no
pub const IOCTL_UART_FLUSH: u32 = 0x02;     // vacía el FIFO RX de hardware
pub const IOCTL_UART_CONFIG: u32 = 0x03;    // arg = [baud_le: 4 B, data_bits(5..8), parity(0..2), stop(1..3)]
pub const IOCTL_UART_SET_DE_RE: u32 = 0x04; // arg = [gpio_pin | 0xFF=deshabilitar RS-485 DE/RE]

const SIG_GPIO_OUT_IDX: u16 = 256;

struct Uart1State {
    uart: Uart<'static, Blocking>,
    de_re_pin: Option<u8>,
}

static UART1: Mutex<RefCell<Option<Uart1State>>> = Mutex::new(RefCell::new(None));

fn config_de_re_output(pin: usize) {
    IO_MUX::regs().gpio(pin).modify(|_, w| unsafe {
        w.mcu_sel().bits(1); // GPIO Matrix
        w.fun_ie().clear_bit();
        w.fun_wpu().clear_bit();
        w.fun_wpd().clear_bit();
        w.fun_drv().bits(2);
        w.slp_sel().clear_bit();
        w.filter_en().clear_bit()
    });
    let gpio = GPIO::regs();
    gpio.func_out_sel_cfg(pin).write(|w| unsafe {
        w.out_sel().bits(SIG_GPIO_OUT_IDX);
        w.inv_sel().clear_bit();
        w.oen_sel().set_bit();
        w.oen_inv_sel().clear_bit()
    });
    if pin < 32 {
        gpio.enable_w1ts().write(|w| unsafe { w.bits(1u32 << pin) });
    } else {
        gpio.enable1_w1ts()
            .write(|w| unsafe { w.bits(1u32 << (pin - 32)) });
    }
    set_de_re_level(pin, false);
}

fn set_de_re_level(pin: usize, high: bool) {
    let gpio = GPIO::regs();
    if pin < 32 {
        let bit = 1u32 << pin;
        if high {
            gpio.out_w1ts().write(|w| unsafe { w.bits(bit) });
        } else {
            gpio.out_w1tc().write(|w| unsafe { w.bits(bit) });
        }
    } else {
        let bit = 1u32 << (pin - 32);
        if high {
            gpio.out1_w1ts().write(|w| unsafe { w.bits(bit) });
        } else {
            gpio.out1_w1tc().write(|w| unsafe { w.bits(bit) });
        }
    }
}

fn take_state() -> Option<Uart1State> {
    critical_section::with(|cs| UART1.borrow_ref_mut(cs).take())
}

fn put_state(st: Uart1State) {
    critical_section::with(|cs| {
        *UART1.borrow_ref_mut(cs) = Some(st);
    });
}

/// Conecta una instancia `Uart<'static, Blocking>` (ej. `UART1`) al dispositivo `"uart1"`.
///
/// Si `de_re_gpio` es `Some(pin)`, configura ese GPIO (si no pertenece al kernel) como salida
/// en nivel bajo (modo RX RS-485) y lo sube automáticamente durante cada `dev_write` + `flush()`.
#[allow(dead_code)]
pub fn attach(uart: Uart<'static, Blocking>, de_re_gpio: Option<u8>) {
    let valid_de = de_re_gpio.filter(|&p| {
        let idx = p as usize;
        idx < MAX_GPIOS && abi::pin_owner(idx) != PIN_OWNER_KERNEL
    });
    if let Some(pin) = valid_de {
        config_de_re_output(pin as usize);
    }
    put_state(Uart1State {
        uart,
        de_re_pin: valid_de,
    });
}

fn dev_open() -> i32 {
    let ready = critical_section::with(|cs| UART1.borrow_ref(cs).is_some());
    if ready {
        PIZZA_OK
    } else {
        PIZZA_ERR_NOT_READY
    }
}

fn dev_close() -> i32 {
    if let Some(st) = take_state() {
        if let Some(pin) = st.de_re_pin {
            set_de_re_level(pin as usize, false);
        }
        put_state(st);
    }
    PIZZA_OK
}

fn dev_ioctl(cmd: u32, arg: &mut [u8]) -> i32 {
    let Some(mut st) = take_state() else {
        return PIZZA_ERR_NOT_READY;
    };

    let rc = match cmd {
        IOCTL_UART_AVAILABLE => {
            let ready = u32::from(st.uart.read_ready());
            if arg.len() >= 4 {
                arg[0..4].copy_from_slice(&ready.to_le_bytes());
            }
            ready as i32
        }
        IOCTL_UART_FLUSH => {
            let mut scratch = [0u8; 64];
            loop {
                match st.uart.read_buffered(&mut scratch) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            PIZZA_OK
        }
        IOCTL_UART_CONFIG => {
            if arg.len() < 7 {
                PIZZA_ERR_INVALID
            } else {
                let baud = u32::from_le_bytes([arg[0], arg[1], arg[2], arg[3]]);
                let data_bits = match arg[4] {
                    5 => Some(DataBits::_5),
                    6 => Some(DataBits::_6),
                    7 => Some(DataBits::_7),
                    8 => Some(DataBits::_8),
                    _ => None,
                };
                let parity = match arg[5] {
                    0 => Some(Parity::None),
                    1 => Some(Parity::Even),
                    2 => Some(Parity::Odd),
                    _ => None,
                };
                let stop_bits = match arg[6] {
                    1 => Some(StopBits::_1),
                    2 => Some(StopBits::_2),
                    3 => Some(StopBits::_1p5),
                    _ => None,
                };
                match (baud, data_bits, parity, stop_bits) {
                    (b, Some(db), Some(par), Some(sb)) if (300..=4_000_000).contains(&b) => {
                        let cfg = Config::default()
                            .with_baudrate(b)
                            .with_data_bits(db)
                            .with_parity(par)
                            .with_stop_bits(sb);
                        match st.uart.apply_config(&cfg) {
                            Ok(()) => PIZZA_OK,
                            Err(_) => PIZZA_ERR_INVALID,
                        }
                    }
                    _ => PIZZA_ERR_INVALID,
                }
            }
        }
        IOCTL_UART_SET_DE_RE => {
            if arg.is_empty() {
                PIZZA_ERR_INVALID
            } else if arg[0] == 0xFF {
                if let Some(old_pin) = st.de_re_pin.take() {
                    set_de_re_level(old_pin as usize, false);
                }
                PIZZA_OK
            } else {
                let pin = arg[0] as usize;
                if pin >= MAX_GPIOS {
                    PIZZA_ERR_INVALID
                } else if abi::pin_owner(pin) == PIN_OWNER_KERNEL {
                    PIZZA_ERR_NO_PERM
                } else {
                    config_de_re_output(pin);
                    st.de_re_pin = Some(arg[0]);
                    PIZZA_OK
                }
            }
        }
        _ => PIZZA_ERR_UNSUPPORTED,
    };

    put_state(st);
    rc
}

fn dev_read(out: &mut [u8]) -> i32 {
    if out.is_empty() {
        return 0;
    }
    let Some(mut st) = take_state() else {
        return PIZZA_ERR_NOT_READY;
    };
    let rc = match st.uart.read_buffered(out) {
        Ok(n) => n as i32,
        Err(_) => PIZZA_ERR_IO,
    };
    put_state(st);
    rc
}

fn dev_write(data: &[u8]) -> i32 {
    if data.is_empty() {
        return 0;
    }
    let Some(mut st) = take_state() else {
        return PIZZA_ERR_NOT_READY;
    };

    if let Some(pin) = st.de_re_pin {
        set_de_re_level(pin as usize, true);
        let t0 = system::uptime_us();
        while system::uptime_us().wrapping_sub(t0) < 2 {}
    }

    let mut sent = 0usize;
    let mut err = false;
    while sent < data.len() {
        match st.uart.write(&data[sent..]) {
            Ok(0) => break,
            Ok(n) => sent += n,
            Err(_) => {
                err = true;
                break;
            }
        }
    }

    if let Some(pin) = st.de_re_pin {
        let _ = st.uart.flush();
        set_de_re_level(pin as usize, false);
    }

    put_state(st);
    if err && sent == 0 {
        PIZZA_ERR_IO
    } else {
        sent as i32
    }
}

/// Registra `"uart1"` en `PizzaDeviceApi` (arranca desconectado hasta llamar a `attach()`).
pub fn register_abi_device() {
    let _ = abi::register_device(
        "uart1",
        DeviceOps {
            open: dev_open,
            close: dev_close,
            ioctl: dev_ioctl,
            read: dev_read,
            write: dev_write,
        },
    );
}
