//! Dispositivo extensible `"gpio"` registrado en `PizzaDeviceApi` para binarios `/bin`.
//!
//! Solo permite operar sobre pines previamente reclamados por la app (`pin_claim(gpio)` ->
//! `PIN_OWNER_APP`). Cualquier intento sobre un pin reservado por el kernel (`PIN_OWNER_KERNEL`)
//! o no reclamado (`PIN_FREE`) devuelve `PIZZA_ERR_NO_PERM`.

use esp_hal::peripherals::{GPIO, IO_MUX};

use crate::abi::{
    self, DeviceOps, MAX_GPIOS, PIN_OWNER_APP, PIZZA_ERR_INVALID, PIZZA_ERR_NO_PERM,
    PIZZA_ERR_UNSUPPORTED, PIZZA_OK,
};

pub const IOCTL_GPIO_CONFIG: u32 = 0x01; // arg = [pin, mode (0=in, 1=out), pull (0=none, 1=up, 2=down)]
pub const IOCTL_GPIO_WRITE: u32 = 0x02;  // arg = [pin, level (0=low, !=0=high)]
pub const IOCTL_GPIO_READ: u32 = 0x03;   // arg = [pin] o [pin, out_level] -> retorna 0 o 1

const SIG_GPIO_OUT_IDX: u16 = 256;

fn check_app_pin(pin: usize) -> Result<(), i32> {
    if pin >= MAX_GPIOS {
        return Err(PIZZA_ERR_INVALID);
    }
    if abi::pin_owner(pin) != PIN_OWNER_APP {
        return Err(PIZZA_ERR_NO_PERM);
    }
    Ok(())
}

fn gpio_config(pin: usize, output: bool, pull: u8) {
    let wpu = pull == 1;
    let wpd = pull == 2;
    IO_MUX::regs().gpio(pin).modify(|_, w| unsafe {
        w.mcu_sel().bits(1); // GPIO Matrix
        w.fun_ie().set_bit();
        w.fun_wpu().bit(wpu);
        w.fun_wpd().bit(wpd);
        w.fun_drv().bits(2);
        w.slp_sel().clear_bit();
        w.filter_en().clear_bit()
    });

    let gpio = GPIO::regs();
    if output {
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
    } else if pin < 32 {
        gpio.enable_w1tc().write(|w| unsafe { w.bits(1u32 << pin) });
    } else {
        gpio.enable1_w1tc()
            .write(|w| unsafe { w.bits(1u32 << (pin - 32)) });
    }
}

fn gpio_write(pin: usize, high: bool) {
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

fn gpio_read(pin: usize) -> i32 {
    let gpio = GPIO::regs();
    let val = if pin < 32 {
        (gpio.in_().read().bits() >> pin) & 1
    } else {
        (gpio.in1().read().bits() >> (pin - 32)) & 1
    };
    val as i32
}

fn dev_open() -> i32 {
    PIZZA_OK
}

fn dev_close() -> i32 {
    PIZZA_OK
}

fn dev_ioctl(cmd: u32, arg: &mut [u8]) -> i32 {
    match cmd {
        IOCTL_GPIO_CONFIG => {
            if arg.len() < 2 {
                return PIZZA_ERR_INVALID;
            }
            let pin = arg[0] as usize;
            if let Err(e) = check_app_pin(pin) {
                return e;
            }
            let output = arg[1] != 0;
            let pull = if arg.len() >= 3 { arg[2] } else { 0 };
            gpio_config(pin, output, pull);
            PIZZA_OK
        }
        IOCTL_GPIO_WRITE => {
            if arg.len() < 2 {
                return PIZZA_ERR_INVALID;
            }
            let pin = arg[0] as usize;
            if let Err(e) = check_app_pin(pin) {
                return e;
            }
            gpio_write(pin, arg[1] != 0);
            PIZZA_OK
        }
        IOCTL_GPIO_READ => {
            if arg.is_empty() {
                return PIZZA_ERR_INVALID;
            }
            let pin = arg[0] as usize;
            if let Err(e) = check_app_pin(pin) {
                return e;
            }
            let lvl = gpio_read(pin);
            if arg.len() >= 2 {
                arg[1] = lvl as u8;
            }
            lvl
        }
        _ => PIZZA_ERR_UNSUPPORTED,
    }
}

fn dev_read(_out: &mut [u8]) -> i32 {
    PIZZA_ERR_UNSUPPORTED
}

fn dev_write(_data: &[u8]) -> i32 {
    PIZZA_ERR_UNSUPPORTED
}

/// Devuelve un pin GPIO liberado por una app `/bin` a estado seguro (entrada hi-Z sin pull).
fn reset_pin_safe_input(pin: usize) {
    if pin >= MAX_GPIOS {
        return;
    }
    gpio_config(pin, false, 0);
}

/// Registra el dispositivo `"gpio"` y el hook de reset seguro de pines en `PizzaDeviceApi`.
pub fn register_abi_device() {
    abi::register_pin_reset_hook(reset_pin_safe_input);
    let _ = abi::register_device(
        "gpio",
        DeviceOps {
            open: dev_open,
            close: dev_close,
            ioctl: dev_ioctl,
            read: dev_read,
            write: dev_write,
        },
    );
}
