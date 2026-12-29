//! Registro dinámico de interfaces extra, dispositivos nombrados (PizzaDeviceApi),
//! propiedad de pines GPIO, canal "usb_serial" y puente síncrono FsBackend.

use core::cell::RefCell;
use core::ffi::c_void;

use critical_section::Mutex;

use crate::kernel::{Event, runtime::{self, FdOp}};

use super::guard::{emit_and_dispatch, pump_kernel_throttled};
use super::types::*;
// ---------------------------------------------------------------------------
// Registro dinámico de interfaces, dispositivos nombrados y propiedad de pines
// ---------------------------------------------------------------------------

const MAX_EXTRA_INTERFACES: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct RegisteredIface {
    pub(super) id: u32,
    pub(super) version: u32,
    pub(super) ptr_addr: usize,
}

impl RegisteredIface {
    const fn empty() -> Self {
        Self {
            id: 0,
            version: 0,
            ptr_addr: 0,
        }
    }
}

pub(super) static EXTRA_IFACES: Mutex<RefCell<[RegisteredIface; MAX_EXTRA_INTERFACES]>> =
    Mutex::new(RefCell::new([RegisteredIface::empty(); MAX_EXTRA_INTERFACES]));

/// Permite registrar nuevas interfaces C versionadas en tiempo de arranque para hardware futuro.
pub fn register_interface(id: u32, version: u32, ptr: *const c_void) -> bool {
    if id == 0 || ptr.is_null() {
        return false;
    }
    let addr = ptr as usize;
    critical_section::with(|cs| {
        let mut list = EXTRA_IFACES.borrow_ref_mut(cs);
        for slot in list.iter_mut() {
            if slot.id == id {
                slot.version = version;
                slot.ptr_addr = addr;
                return true;
            }
        }
        for slot in list.iter_mut() {
            if slot.id == 0 {
                *slot = RegisteredIface {
                    id,
                    version,
                    ptr_addr: addr,
                };
                return true;
            }
        }
        false
    })
}

/// Operaciones genéricas que cualquier driver futuro puede registrar para ser usado vía `PizzaDeviceApi`.
#[derive(Clone, Copy)]
pub struct DeviceOps {
    pub open: fn() -> i32,
    pub close: fn() -> i32,
    pub ioctl: fn(cmd: u32, arg: &mut [u8]) -> i32,
    pub read: fn(out: &mut [u8]) -> i32,
    pub write: fn(data: &[u8]) -> i32,
}

pub(super) const MAX_DEVICES: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct RegisteredDevice {
    pub(super) name: &'static str,
    pub(super) ops: Option<DeviceOps>,
    pub(super) opened: bool,
}

impl RegisteredDevice {
    const fn empty() -> Self {
        Self {
            name: "",
            ops: None,
            opened: false,
        }
    }
}

pub(super) static DEVICES: Mutex<RefCell<[RegisteredDevice; MAX_DEVICES]>> =
    Mutex::new(RefCell::new([RegisteredDevice::empty(); MAX_DEVICES]));

/// Registra un dispositivo nombrado (ej. `"i2c0"`, `"can0"`, `"uart1"`) accesible por `/bin`.
pub fn register_device(name: &'static str, ops: DeviceOps) -> bool {
    if name.is_empty() {
        return false;
    }
    critical_section::with(|cs| {
        let mut list = DEVICES.borrow_ref_mut(cs);
        for slot in list.iter_mut() {
            if slot.ops.is_some() && slot.name.eq_ignore_ascii_case(name) {
                slot.ops = Some(ops);
                return true;
            }
        }
        for slot in list.iter_mut() {
            if slot.ops.is_none() {
                *slot = RegisteredDevice {
                    name,
                    ops: Some(ops),
                    opened: false,
                };
                return true;
            }
        }
        false
    })
}

pub(super) static PIN_OWNERS: Mutex<RefCell<[u8; MAX_GPIOS]>> = Mutex::new(RefCell::new([PIN_FREE; MAX_GPIOS]));
static PIN_RESET_HOOK: Mutex<RefCell<Option<fn(usize)>>> = Mutex::new(RefCell::new(None));

/// Registra un hook físico para devolver pines GPIO liberados a entrada segura (alta impedancia)
/// sin acoplar `abi` a `drivers` ni `esp_hal`.
pub fn register_pin_reset_hook(hook: fn(usize)) {
    critical_section::with(|cs| {
        *PIN_RESET_HOOK.borrow_ref_mut(cs) = Some(hook);
    });
}

pub(super) fn reset_physical_pin(gpio: usize) {
    let hook = critical_section::with(|cs| *PIN_RESET_HOOK.borrow_ref(cs));
    if let Some(f) = hook {
        f(gpio);
    }
}

/// Marca un pin GPIO como reservado por el kernel (o lo libera si `owner == PIN_FREE`).
/// Consulta el propietario actual de un pin GPIO (`PIN_FREE`, `PIN_OWNER_KERNEL`, `PIN_OWNER_APP`).
pub fn pin_owner(gpio: usize) -> u8 {
    if gpio >= MAX_GPIOS {
        return PIN_OWNER_KERNEL;
    }
    critical_section::with(|cs| PIN_OWNERS.borrow_ref(cs)[gpio])
}

pub fn set_pin_owner(gpio: usize, owner: u8) {
    if gpio >= MAX_GPIOS {
        return;
    }
    critical_section::with(|cs| {
        PIN_OWNERS.borrow_ref_mut(cs)[gpio] = owner;
    });
}

/// Cierra todos los dispositivos abiertos por la app actual (se invoca automáticamente al salir).
pub fn close_all_devices() {
    let mut to_close: [Option<fn() -> i32>; MAX_DEVICES] = [None; MAX_DEVICES];
    critical_section::with(|cs| {
        let mut list = DEVICES.borrow_ref_mut(cs);
        for (i, slot) in list.iter_mut().enumerate() {
            if slot.opened {
                slot.opened = false;
                to_close[i] = slot.ops.map(|o| o.close);
            }
        }
    });
    for f in to_close.into_iter().flatten() {
        let _ = f();
    }
}

/// Libera todos los pines reclamados por la app actual y los devuelve a entrada segura (alta impedancia).
pub fn release_all_app_pins() {
    let mut released = [false; MAX_GPIOS];
    critical_section::with(|cs| {
        let mut pins = PIN_OWNERS.borrow_ref_mut(cs);
        for (idx, p) in pins.iter_mut().enumerate() {
            if *p == PIN_OWNER_APP {
                *p = PIN_FREE;
                released[idx] = true;
            }
        }
    });
    for (idx, was_app) in released.into_iter().enumerate() {
        if was_app {
            reset_physical_pin(idx);
        }
    }
}

/// Inicializa el mapa de pines cableados del reTerminal D1001 (ESP32-P4).
/// Los pines no listados quedan `PIN_FREE` para futuros periféricos o apps `/bin`.
pub fn init_board_pins() {
    const KERNEL_PINS: &[usize] = &[
        3,  // POWER_KEY IRQ
        4,  // Power ADC/status
        6, 7, 8, 9, 10, 11, 12, 13, // ESP32-C6 SDIO + control
        14, // Backlight PWM/enable
        15, // Power status
        16, // Touch INT_TP IRQ
        17, 18, // Power ADC
        20, 21, // I2C1
        22, 23, // RGB LED R/B
        30, 31, 32, 33, // Audio I2S0
        36, // RGB LED G
        37, 38, // I2C0
        39, 40, 41, 42, 43, 44, 45, 46, // microSD SDHOST Slot 0 + CD
        47, 48, // ESP32-C6 extra control
    ];
    critical_section::with(|cs| {
        let mut pins = PIN_OWNERS.borrow_ref_mut(cs);
        for &g in KERNEL_PINS {
            if g < MAX_GPIOS {
                pins[g] = PIN_OWNER_KERNEL;
            }
        }
    });
    let _ = register_device(
        "usb_serial",
        DeviceOps {
            open: usb_serial_open,
            close: usb_serial_close,
            ioctl: usb_serial_ioctl,
            read: usb_serial_read,
            write: usb_serial_write,
        },
    );
}
const IOCTL_USB_SERIAL_AVAILABLE: u32 = 0x01;
const IOCTL_USB_SERIAL_FLUSH: u32 = 0x02;

fn usb_serial_drain_isr() {
    while let Some(b) = crate::platform::usb_rx::take_byte() {
        runtime::usb_serial::push(b);
    }
}

fn usb_serial_open() -> i32 {
    if !runtime::usb_serial::claim() {
        return PIZZA_ERR_BUSY;
    }
    while crate::platform::usb_rx::take_byte().is_some() {}
    PIZZA_OK
}

fn usb_serial_close() -> i32 {
    runtime::usb_serial::release();
    PIZZA_OK
}

fn usb_serial_read(out: &mut [u8]) -> i32 {
    usb_serial_drain_isr();
    pump_kernel_throttled();
    runtime::usb_serial::pop_slice(out) as i32
}

fn usb_serial_write(data: &[u8]) -> i32 {
    crate::platform::usb_rx::write_bytes(data) as i32
}

fn usb_serial_ioctl(cmd: u32, arg: &mut [u8]) -> i32 {
    match cmd {
        IOCTL_USB_SERIAL_AVAILABLE => {
            if arg.len() < 4 {
                return PIZZA_ERR_INVALID;
            }
            usb_serial_drain_isr();
            let avail = runtime::usb_serial::available() as u32;
            arg[..4].copy_from_slice(&avail.to_le_bytes());
            PIZZA_OK
        }
        IOCTL_USB_SERIAL_FLUSH => {
            while crate::platform::usb_rx::take_byte().is_some() {}
            runtime::usb_serial::clear();
            PIZZA_OK
        }
        _ => PIZZA_ERR_UNSUPPORTED,
    }
}


// ---------------------------------------------------------------------------
// Backend VFS enchufable + Contexto RAII de ejecución de una app `/bin`
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct FsBackend {
    pub open: fn(path: &str, mode: u32) -> i32,
    pub open_dir: fn(path: &str) -> i32,
    pub read: fn(fd: i32, out: &mut [u8]) -> i32,
    pub write: fn(fd: i32, data: &[u8]) -> i32,
    pub seek: fn(fd: i32, offset: i32, whence: u32) -> i32,
    pub readdir: fn(fd: i32, out: &mut PizzaDirEntry) -> i32,
    pub stat: fn(path: &str, out: &mut PizzaFileStat) -> i32,
    pub remove: fn(path: &str) -> i32,
    pub close: fn(fd: i32) -> i32,
    pub rename: fn(src: &str, dst: &str) -> i32,
    pub mkdir: fn(path: &str) -> i32,
    pub close_all: fn(),
}

pub(super) static FS_BACKEND: Mutex<RefCell<Option<FsBackend>>> = Mutex::new(RefCell::new(None));

/// Registra el backend VFS síncrono (invocado por el loader/storage sin acoplar `abi` a `drivers`).
pub fn register_fs_backend(backend: FsBackend) {
    critical_section::with(|cs| {
        *FS_BACKEND.borrow_ref_mut(cs) = Some(backend);
    });
}

fn dispatch_fd_op(op: FdOp) -> i32 {
    runtime::fs_sync::set_req(op);
    let rc = emit_and_dispatch(Event::FsSync);
    if rc != PIZZA_OK {
        let _ = runtime::fs_sync::take_req();
        return rc;
    }
    runtime::fs_sync::take_result()
}

fn fs_be_open(path: &str, mode: u32) -> i32 {
    dispatch_fd_op(FdOp::Open {
        path_ptr: path.as_ptr() as usize,
        path_len: path.len(),
        mode,
    })
}

fn fs_be_open_dir(path: &str) -> i32 {
    dispatch_fd_op(FdOp::OpenDir {
        path_ptr: path.as_ptr() as usize,
        path_len: path.len(),
    })
}

fn fs_be_read(fd: i32, out: &mut [u8]) -> i32 {
    dispatch_fd_op(FdOp::Read {
        fd,
        out_ptr: out.as_mut_ptr() as usize,
        out_len: out.len(),
    })
}

fn fs_be_write(fd: i32, data: &[u8]) -> i32 {
    dispatch_fd_op(FdOp::Write {
        fd,
        data_ptr: data.as_ptr() as usize,
        data_len: data.len(),
    })
}

fn fs_be_seek(fd: i32, offset: i32, whence: u32) -> i32 {
    dispatch_fd_op(FdOp::Seek { fd, offset, whence })
}

fn fs_be_readdir(fd: i32, out: &mut PizzaDirEntry) -> i32 {
    dispatch_fd_op(FdOp::ReadDir {
        fd,
        out_entry_ptr: (out as *mut PizzaDirEntry) as usize,
    })
}

fn fs_be_stat(path: &str, out: &mut PizzaFileStat) -> i32 {
    dispatch_fd_op(FdOp::Stat {
        path_ptr: path.as_ptr() as usize,
        path_len: path.len(),
        out_stat_ptr: (out as *mut PizzaFileStat) as usize,
    })
}

fn fs_be_remove(path: &str) -> i32 {
    dispatch_fd_op(FdOp::Remove {
        path_ptr: path.as_ptr() as usize,
        path_len: path.len(),
    })
}

fn fs_be_close(fd: i32) -> i32 {
    dispatch_fd_op(FdOp::Close { fd })
}

fn fs_be_rename(src: &str, dst: &str) -> i32 {
    dispatch_fd_op(FdOp::Rename {
        src_ptr: src.as_ptr() as usize,
        src_len: src.len(),
        dst_ptr: dst.as_ptr() as usize,
        dst_len: dst.len(),
    })
}

fn fs_be_mkdir(path: &str) -> i32 {
    dispatch_fd_op(FdOp::Mkdir {
        path_ptr: path.as_ptr() as usize,
        path_len: path.len(),
    })
}

fn fs_be_close_all() {
    let _ = dispatch_fd_op(FdOp::CloseAll);
}

/// Conecta `PizzaFsApi` con `FdTable` en `drivers/sd.rs` a través de `Event::FsSync`.
pub fn init_fs_backend() {
    register_fs_backend(FsBackend {
        open: fs_be_open,
        open_dir: fs_be_open_dir,
        read: fs_be_read,
        write: fs_be_write,
        seek: fs_be_seek,
        readdir: fs_be_readdir,
        stat: fs_be_stat,
        remove: fs_be_remove,
        close: fs_be_close,
        rename: fs_be_rename,
        mkdir: fs_be_mkdir,
        close_all: fs_be_close_all,
    });
}
