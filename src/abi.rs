//! Capa ABI C estable (`PizzaApi` v1) para binarios nativos RISC-V cargados desde `/bin`.
//!
//! Diseño extensible orientado a capacidades (`query_interface` + registro dinámico de
//! dispositivos `dev_ioctl` + tabla de propiedad de pines GPIO):
//! - La tabla raíz `PizzaApi` nunca rompe offsets entre versiones.
//! - Cada subsistema (`DISPLAY`, `INPUT`, `FS`, `TELEMETRY`, `AUDIO`, `SMP`, `DEVICE`, ...)
//!   se consulta dinámicamente por `InterfaceId` y versión mínima.
//! - Hardware futuro o no registrado aún puede enchufarse vía `register_interface` o como
//!   dispositivo nombrado (`register_device`) sin modificar `PizzaApi`.
//! - La tabla de pines (`0..=54` en ESP32-P4) protege los pines cableados del kernel y permite
//!   reclamar/liberar pines libres para hardware nuevo o apps en `/bin`.

#![allow(dead_code)]

pub mod elf;
mod contract;
mod vdso;

use core::cell::RefCell;
use core::ffi::c_void;
use core::mem::{align_of, size_of};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use critical_section::Mutex;

use crate::gfx::{Canvas, Color, PANEL_H, PANEL_W};
use alloc::boxed::Box;

use crate::kernel::{
    AudioCommand, CompositorCommand, DateTime, DisplayCommand, Event, ExpanderCommand, FsStr,
    Kernel, LedAction, LedColor, NetCommand, Orientation, RtcCommand, WgetRequest,
    runtime::{
        self, AppSurface, FdDirOut, FdOp, FdStatOut, InputEvent, NetInfo, SockOp, TelemetrySnapshot,
    },
};
use crate::platform::{
    app_guard, console, gpio_irq,
    psram::{self, app_arena},
    smp::{self, Core1Job},
    system, timer, usb_rx,
};

// ---------------------------------------------------------------------------
// Constantes ABI y códigos de error estándar (C-compatible)
// ---------------------------------------------------------------------------

pub const PIZZA_ABI_MAGIC: u32 = 0x505A_4131; // "PZA1"
pub const PIZZA_ABI_VERSION: u32 = 1;

pub const PIZZA_OK: i32 = 0;
pub const PIZZA_ERR_INVALID: i32 = -1;
pub const PIZZA_ERR_NOT_FOUND: i32 = -2;
pub const PIZZA_ERR_NO_PERM: i32 = -3;
pub const PIZZA_ERR_BUSY: i32 = -4;
pub const PIZZA_ERR_NO_MEM: i32 = -5;
pub const PIZZA_ERR_IO: i32 = -6;
pub const PIZZA_ERR_NOT_READY: i32 = -7;
pub const PIZZA_ERR_UNSUPPORTED: i32 = -8;
pub const PIZZA_ERR_TOO_MANY: i32 = -9;
pub const PIZZA_ERR_TIMEOUT: i32 = -10;

// Identificadores estables de interfaces consultables por `query_interface`
pub const IFACE_DISPLAY: u32 = 0x0001;
pub const IFACE_INPUT: u32 = 0x0002;
pub const IFACE_FS: u32 = 0x0003;
pub const IFACE_TELEMETRY: u32 = 0x0004;
pub const IFACE_AUDIO: u32 = 0x0005;
pub const IFACE_SMP: u32 = 0x0006;
pub const IFACE_DEVICE: u32 = 0x0007;
pub const IFACE_NET: u32 = 0x0008; // Red síncrona + sockets TCP/UDP + servidor TCP (v3)

// Estados de socket TCP (`IFACE_NET` v2/v3)
pub const PIZZA_TCP_CLOSED: i32 = crate::net::TCP_STATE_CLOSED;
pub const PIZZA_TCP_CONNECTING: i32 = crate::net::TCP_STATE_CONNECTING;
pub const PIZZA_TCP_ESTABLISHED: i32 = crate::net::TCP_STATE_ESTABLISHED;
pub const PIZZA_TCP_CLOSE_WAIT: i32 = crate::net::TCP_STATE_CLOSE_WAIT;
pub const PIZZA_TCP_CLOSING: i32 = crate::net::TCP_STATE_CLOSING;
pub const PIZZA_TCP_LISTEN: i32 = crate::net::TCP_STATE_LISTEN;

// Niveles de log C
pub const LOG_INFO: u32 = 0;
pub const LOG_WARN: u32 = 1;
pub const LOG_ERROR: u32 = 2;

// Modos de apertura FS
pub const FS_MODE_READ: u32 = 0;
pub const FS_MODE_WRITE_TRUNCATE: u32 = 1;

// Orígenes de seek FS
pub const FS_SEEK_START: u32 = 0;
pub const FS_SEEK_CURRENT: u32 = 1;
pub const FS_SEEK_END: u32 = 2;

// Propiedad de pines GPIO (ESP32-P4: GPIO0..=GPIO54)
pub const MAX_GPIOS: usize = 55;
pub const PIN_FREE: u8 = 0;
pub const PIN_OWNER_KERNEL: u8 = 1;
pub const PIN_OWNER_APP: u8 = 2;

/// Firma estándar del punto de entrada de cualquier binario nativo en `/bin`.
pub type PizzaEntryFn =
    unsafe extern "C" fn(api: *const PizzaApi, argc: i32, argv: *const *const u8) -> i32;

/// Firma de función C ejecutable en HP Core 1 vía `PizzaSmpApi::submit`.
pub type PizzaCore1Fn = unsafe extern "C" fn(a0: usize, a1: usize, a2: usize) -> u32;

// ---------------------------------------------------------------------------
// Tipos C auxiliares (`#[repr(C)]`)
// ---------------------------------------------------------------------------

pub type PizzaFileStat = FdStatOut;
pub type PizzaDirEntry = FdDirOut;

// ---------------------------------------------------------------------------
// Tabla raíz `PizzaApi` y sub-interfaces versionadas (`#[repr(C)]`)
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct PizzaApi {
    pub magic: u32,
    pub abi_version: u32,
    pub struct_size: u32,
    pub _reserved: u32,

    /// Consulta una sub-interfaz por `iface_id` y `min_version`. Devuelve `NULL` si no existe.
    pub query_interface: extern "C" fn(iface_id: u32, min_version: u32) -> *const c_void,

    // Sistema y tiempo
    pub log_write: extern "C" fn(
        level: u32,
        tag_ptr: *const u8,
        tag_len: usize,
        msg_ptr: *const u8,
        msg_len: usize,
    ),
    pub uptime_ms: extern "C" fn() -> u64,
    pub uptime_us: extern "C" fn() -> u64,
    pub sleep_ms: extern "C" fn(ms: u32),
    pub yield_kernel: extern "C" fn(),

    // Memoria dinámica en arena PSRAM de la app (`6..8 MiB`)
    pub alloc: extern "C" fn(size: usize, align: usize) -> *mut u8,
    pub arena_used: extern "C" fn() -> usize,
    pub arena_free: extern "C" fn() -> usize,

    // Periféricos básicos de placa
    pub led_set: extern "C" fn(color_code: u32) -> i32,
    pub backlight_set: extern "C" fn(on: u8) -> i32,
}

#[repr(C)]
pub struct PizzaDisplayApi {
    pub version: u32,
    pub struct_size: u32,
    pub acquire: extern "C" fn(out_surface: *mut AppSurface) -> i32,
    pub release: extern "C" fn() -> i32,
    pub surface: extern "C" fn(out_surface: *mut AppSurface) -> i32,
    pub present: extern "C" fn(dirty_offset: u32, dirty_len: u32) -> i32,
    pub set_orientation: extern "C" fn(orient: u8) -> i32,
    pub clear: extern "C" fn(r: u8, g: u8, b: u8) -> i32,
    pub fill_rect: extern "C" fn(x: i32, y: i32, w: i32, h: i32, r: u8, g: u8, b: u8) -> i32,
    pub draw_text: extern "C" fn(
        x: i32,
        y: i32,
        text_ptr: *const u8,
        text_len: usize,
        scale: i32,
        r: u8,
        g: u8,
        b: u8,
    ) -> i32,
    // --- Extensión append-only v2 (Fase 25) ---
    pub present_rect: extern "C" fn(x: i32, y: i32, w: i32, h: i32) -> i32,
    pub draw_text_bg: extern "C" fn(
        x: i32,
        y: i32,
        text_ptr: *const u8,
        text_len: usize,
        scale: i32,
        fg_rgb565: u16,
        bg_rgb565: u16,
    ) -> i32,
    pub measure_text: extern "C" fn(
        text_ptr: *const u8,
        text_len: usize,
        scale: i32,
        out_w: *mut i32,
        out_h: *mut i32,
    ) -> i32,
    pub blit_rgb565: extern "C" fn(
        dst_x: i32,
        dst_y: i32,
        w: i32,
        h: i32,
        src_ptr: *const u16,
        src_stride_px: u32,
    ) -> i32,
}

#[repr(C)]
pub struct PizzaInputApi {
    pub version: u32,
    pub struct_size: u32,
    /// Devuelve `1` si escribió un evento en `out_ev`, `0` si la cola está vacía, `< 0` error.
    pub poll: extern "C" fn(out_ev: *mut InputEvent) -> i32,
    pub clear: extern "C" fn(),
    pub pending: extern "C" fn() -> u32,
}

#[repr(C)]
pub struct PizzaFsApi {
    pub version: u32,
    pub struct_size: u32,
    pub open: extern "C" fn(path_ptr: *const u8, path_len: usize, mode: u32) -> i32,
    pub open_dir: extern "C" fn(path_ptr: *const u8, path_len: usize) -> i32,
    pub read: extern "C" fn(fd: i32, out_ptr: *mut u8, out_len: usize) -> i32,
    pub write: extern "C" fn(fd: i32, data_ptr: *const u8, data_len: usize) -> i32,
    pub seek: extern "C" fn(fd: i32, offset: i32, whence: u32) -> i32,
    pub readdir: extern "C" fn(fd: i32, out_entry: *mut PizzaDirEntry) -> i32,
    pub stat: extern "C" fn(path_ptr: *const u8, path_len: usize, out_stat: *mut PizzaFileStat) -> i32,
    pub remove: extern "C" fn(path_ptr: *const u8, path_len: usize) -> i32,
    pub close: extern "C" fn(fd: i32) -> i32,
    // --- Extensión append-only v2 (Fase 23) ---
    pub rename: extern "C" fn(
        src_ptr: *const u8,
        src_len: usize,
        dst_ptr: *const u8,
        dst_len: usize,
    ) -> i32,
    // --- Extensión append-only v3 (Fase 29) ---
    pub mkdir: extern "C" fn(path_ptr: *const u8, path_len: usize) -> i32,
}

#[repr(C)]
pub struct PizzaTelemetryApi {
    pub version: u32,
    pub struct_size: u32,
    pub snapshot: extern "C" fn(out_snap: *mut TelemetrySnapshot) -> i32,
    /// Extensión append-only v2 (Fase 31): fija fecha y hora del RTC PCF8563.
    pub rtc_set: extern "C" fn(year: u16, month: u8, day: u8, hour: u8, min: u8, sec: u8) -> i32,
}

#[repr(C)]
pub struct PizzaAudioApi {
    pub version: u32,
    pub struct_size: u32,
    pub init: extern "C" fn() -> i32,
    pub set_volume: extern "C" fn(pct: u8) -> i32,
    pub set_mute: extern "C" fn(muted: u8) -> i32,
    pub beep: extern "C" fn(freq_hz: u16, duration_ms: u16) -> i32,
    pub stop: extern "C" fn() -> i32,
}

#[repr(C)]
pub struct PizzaSmpApi {
    pub version: u32,
    pub struct_size: u32,
    pub hart_id: extern "C" fn() -> u32,
    /// Encola `func(a0, a1, a2)` en Core 1. Devuelve `seq > 0` o `< 0` si offline/cola llena.
    pub submit: extern "C" fn(func: PizzaCore1Fn, a0: usize, a1: usize, a2: usize) -> i32,
    /// Espera a `seq` (timeout en ms) y guarda el valor de retorno en `out_val`.
    pub wait: extern "C" fn(seq: u32, timeout_ms: u32, out_val: *mut u32) -> i32,
}

#[repr(C)]
pub struct PizzaDeviceApi {
    pub version: u32,
    pub struct_size: u32,
    /// Abre un dispositivo registrado por nombre (ej. `"i2c0"`, `"gpio"`, `"can0"`). Devuelve `handle >= 0`.
    pub dev_open: extern "C" fn(name_ptr: *const u8, name_len: usize) -> i32,
    pub dev_close: extern "C" fn(handle: i32) -> i32,
    pub dev_ioctl: extern "C" fn(handle: i32, cmd: u32, arg_ptr: *mut u8, arg_len: usize) -> i32,
    pub dev_read: extern "C" fn(handle: i32, out_ptr: *mut u8, out_len: usize) -> i32,
    pub dev_write: extern "C" fn(handle: i32, data_ptr: *const u8, data_len: usize) -> i32,
    /// Consulta estado de un pin GPIO (`PIN_FREE`, `PIN_OWNER_KERNEL`, `PIN_OWNER_APP`) o `< 0` si fuera de rango.
    pub pin_status: extern "C" fn(gpio: u32) -> i32,
    /// Reclama un pin GPIO libre para la app actual (`PIZZA_OK` o `PIZZA_ERR_BUSY`/`PIZZA_ERR_NO_PERM`).
    pub pin_claim: extern "C" fn(gpio: u32) -> i32,
    /// Libera un pin GPIO reclamado por la app actual.
    pub pin_release: extern "C" fn(gpio: u32) -> i32,
}

#[repr(C)]
pub struct PizzaNetApi {
    pub version: u32,
    pub struct_size: u32,
    pub status: extern "C" fn(out_info: *mut NetInfo) -> i32,
    pub dns_resolve: extern "C" fn(
        host_ptr: *const u8,
        host_len: usize,
        timeout_ms: u32,
        out_ip: *mut u8,
    ) -> i32,
    pub ping: extern "C" fn(ip_ptr: *const u8, timeout_ms: u32) -> i32,
    pub http_get_to_file: extern "C" fn(
        url_ptr: *const u8,
        url_len: usize,
        dst_ptr: *const u8,
        dst_len: usize,
        timeout_ms: u32,
    ) -> i32,
    // --- Extensión append-only `IFACE_NET` v2 (sockets TCP/UDP no bloqueantes) ---
    pub tcp_connect: extern "C" fn(ip_ptr: *const u8, port: u16, timeout_ms: u32) -> i32,
    pub tcp_send: extern "C" fn(sock: i32, data_ptr: *const u8, data_len: usize) -> i32,
    pub tcp_recv: extern "C" fn(sock: i32, out_ptr: *mut u8, out_len: usize) -> i32,
    pub tcp_close: extern "C" fn(sock: i32) -> i32,
    pub tcp_state: extern "C" fn(sock: i32) -> i32,
    pub udp_open: extern "C" fn(local_port: u16) -> i32,
    pub udp_send_to: extern "C" fn(
        sock: i32,
        ip_ptr: *const u8,
        port: u16,
        data_ptr: *const u8,
        data_len: usize,
    ) -> i32,
    pub udp_recv_from: extern "C" fn(
        sock: i32,
        out_ptr: *mut u8,
        out_len: usize,
        out_ip: *mut u8,
        out_port: *mut u16,
    ) -> i32,
    pub udp_close: extern "C" fn(sock: i32) -> i32,
    // --- Extensión append-only `IFACE_NET` v3 (servidor TCP no bloqueante) ---
    pub tcp_listen: extern "C" fn(local_port: u16) -> i32,
    pub tcp_accept: extern "C" fn(listener: i32, out_ip: *mut u8, out_port: *mut u16) -> i32,
}

// ---------------------------------------------------------------------------
// Registro dinámico de interfaces, dispositivos nombrados y propiedad de pines
// ---------------------------------------------------------------------------

const MAX_EXTRA_INTERFACES: usize = 16;

#[derive(Clone, Copy)]
struct RegisteredIface {
    id: u32,
    version: u32,
    ptr_addr: usize,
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

static EXTRA_IFACES: Mutex<RefCell<[RegisteredIface; MAX_EXTRA_INTERFACES]>> =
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

const MAX_DEVICES: usize = 16;

#[derive(Clone, Copy)]
struct RegisteredDevice {
    name: &'static str,
    ops: Option<DeviceOps>,
    opened: bool,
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

static DEVICES: Mutex<RefCell<[RegisteredDevice; MAX_DEVICES]>> =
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

static PIN_OWNERS: Mutex<RefCell<[u8; MAX_GPIOS]>> = Mutex::new(RefCell::new([PIN_FREE; MAX_GPIOS]));
static PIN_RESET_HOOK: Mutex<RefCell<Option<fn(usize)>>> = Mutex::new(RefCell::new(None));

/// Registra un hook físico para devolver pines GPIO liberados a entrada segura (alta impedancia)
/// sin acoplar `abi` a `drivers` ni `esp_hal`.
pub fn register_pin_reset_hook(hook: fn(usize)) {
    critical_section::with(|cs| {
        *PIN_RESET_HOOK.borrow_ref_mut(cs) = Some(hook);
    });
}

fn reset_physical_pin(gpio: usize) {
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

static FS_BACKEND: Mutex<RefCell<Option<FsBackend>>> = Mutex::new(RefCell::new(None));
static ACTIVE_KERNEL: AtomicUsize = AtomicUsize::new(0);
static KERNEL_IN_USE: AtomicBool = AtomicBool::new(false);
static LAST_PUMP_MS: AtomicU32 = AtomicU32::new(0);
static APP_LAST_CORE1_SEQ: AtomicU32 = AtomicU32::new(0);

/// Garantiza bombeo cooperativo del kernel (touch, timers, red, rescate) al menos cada 5 ms
/// incluso si la app omite `sleep_ms()` / `yield_kernel()` bajo render o I/O pesado.
fn pump_kernel_throttled() {
    let now = system::uptime_ms() as u32;
    let prev = LAST_PUMP_MS.load(Ordering::Relaxed);
    if now.wrapping_sub(prev) >= 5 {
        LAST_PUMP_MS.store(now, Ordering::Relaxed);
        let _ = with_kernel(|k| k.poll_once());
    }
}

/// Registra el backend VFS síncrono (invocado por el loader/storage sin acoplar `abi` a `drivers`).
pub fn register_fs_backend(backend: FsBackend) {
    critical_section::with(|cs| {
        *FS_BACKEND.borrow_ref_mut(cs) = Some(backend);
    });
}

const APP_STACK_WORDS: usize = 6144; // 24 KiB dedicados en .bss (aislados de .data/DEVICES y del stack del kernel)
const APP_STACK_CANARY: u32 = 0xA5A5_5A5A;
const APP_STACK_GUARD_WORDS: usize = 64; // 256 B de zona roja al fondo (protegida por HW watchpoint tselect=1)
const APP_STACK_GUARD_BYTES: usize = APP_STACK_GUARD_WORDS * 4;

#[repr(C, align(256))]
struct AppStack {
    words: [u32; APP_STACK_WORDS],
}

// Inicializado a cero para vivir en `.bss` (fuera de `.data` / `DEVICES`, ahorrando 24 KiB de flash).
static mut APP_STACK: AppStack = AppStack {
    words: [0; APP_STACK_WORDS],
};
static APP_JMP_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Mapa de rangos de memoria válidos para la app `/bin` en ejecución (validación estricta ABI
/// y base directa de las regiones PMP para Etapa 2 en U-mode).
#[derive(Clone, Copy)]
struct AppMemMap {
    active: bool,
    load_min: usize,
    load_max: usize,
    exec_min: usize,
    exec_max: usize,
    rw_min: usize,
    rw_max: usize,
    stack_guard_end: usize,
    stack_usable_top: usize,
    stack_end: usize,
}

impl AppMemMap {
    const fn empty() -> Self {
        Self {
            active: false,
            load_min: 0,
            load_max: 0,
            exec_min: 0,
            exec_max: 0,
            rw_min: 0,
            rw_max: 0,
            stack_guard_end: 0,
            stack_usable_top: 0,
            stack_end: 0,
        }
    }
}

static APP_MEM_MAP: Mutex<RefCell<AppMemMap>> = Mutex::new(RefCell::new(AppMemMap::empty()));

fn set_app_mem_map(map: AppMemMap) {
    critical_section::with(|cs| {
        *APP_MEM_MAP.borrow_ref_mut(cs) = map;
    });
}

fn current_app_mem_map() -> AppMemMap {
    critical_section::with(|cs| *APP_MEM_MAP.borrow_ref(cs))
}

#[inline]
fn range_inside(start: usize, end: usize, r_start: usize, r_end: usize) -> bool {
    r_start < r_end && start >= r_start && end <= r_end
}

/// Valida que `[addr .. addr + len)` esté alineado a `align`, no desborde aritmética y pertenezca
/// íntegramente a una región legítima de la app (`APP_CODE`, `APP_HEAP`, `APP_STACK` o `APP_SHADOW_FB`).
fn validate_app_range(addr: usize, len: usize, align: usize, writable: bool) -> bool {
    if len == 0 {
        return true;
    }
    if addr == 0 || len > (isize::MAX as usize) {
        return false;
    }
    if align > 1 && (addr & (align - 1)) != 0 {
        return false;
    }
    let Some(end) = addr.checked_add(len) else {
        return false;
    };

    let m = current_app_mem_map();
    if !m.active {
        return false;
    }

    // 1) Stack aislado de la app (zona de lectura incluye argv; escritura excluye argv y zona roja)
    let stack_top = if writable {
        m.stack_usable_top
    } else {
        m.stack_end
    };
    if range_inside(addr, end, m.stack_guard_end, stack_top) {
        return true;
    }

    // 2) Imagen ELF cargada en APP_CODE (W^X respetado cuando el ELF separa RX y RW)
    if writable {
        if range_inside(addr, end, m.rw_min, m.rw_max) {
            return true;
        }
    } else if range_inside(addr, end, m.load_min, m.load_max) {
        return true;
    }

    // 3) Arena heap asignada de la app en PSRAM (`6..8 MiB`)
    let heap_base = app_arena::heap_base();
    let heap_used = app_arena::used();
    if heap_base != 0 && heap_used > 0 {
        if let Some(heap_end) = heap_base.checked_add(heap_used) {
            if range_inside(addr, end, heap_base, heap_end) {
                return true;
            }
        }
    }

    // 4) Shadow framebuffer RGB565 (`APP_SHADOW_FB_OFFSET`), solo si la app adquirió pantalla
    if runtime::display::is_app_active() {
        let pbase = psram::base();
        if pbase != 0 {
            let fb_start = pbase + psram::map::APP_SHADOW_FB_OFFSET;
            let fb_end = fb_start + psram::map::FB_BYTES;
            if range_inside(addr, end, fb_start, fb_end) {
                return true;
            }
        }
    }

    false
}

/// Bloquea por política de seguridad escrituras/borrados/renombrados desde apps `/bin`
/// sobre `/bin/*` y `/cfg/init.rc` (los comandos del shell del kernel siguen sin restricción).
fn is_protected_app_fs_write_path(path: &str) -> bool {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    let mut segs = trimmed.split('/').filter(|s| !s.is_empty());
    let Some(first) = segs.next() else {
        return true;
    };
    if first.eq_ignore_ascii_case("bin") {
        return true;
    }
    let second = segs.next();
    let third = segs.next();
    if first.eq_ignore_ascii_case("cfg")
        && second.is_some_and(|s| s.eq_ignore_ascii_case("init.rc"))
        && third.is_none()
    {
        return true;
    }
    // Bloquear nombres especiales o traversal
    for seg in trimmed.split('/') {
        if seg == ".." || seg.eq_ignore_ascii_case("~PIZZADL.PRT") {
            return true;
        }
    }
    false
}

/// Punto seguro de control cooperativo (llamar fuera de critical_section/RefCell):
/// alimenta el App Watchdog y, si se solicitó aborto limpio (3x Ctrl+C, POWER 1.5s o WDT 4.5s),
/// retorna inmediatamente a `exec_elf_request()` ejecutando `AppExecGuard::drop()` sin reiniciar la placa.
#[inline]
fn app_checkpoint() {
    timer::app_heartbeat();
    if APP_JMP_ACTIVE.load(Ordering::Acquire) && timer::app_abort_reason() != timer::ABORT_NONE {
        APP_JMP_ACTIVE.store(false, Ordering::Release);
        app_guard::abort_to_exec(PIZZA_ERR_TIMEOUT);
    }
}

/// Guardia RAII que activa el contexto de ejecución de un binario `/bin` sobre `Kernel`.
/// Al hacer `Drop`, desarma `MWDT0` y triggers HW, restaura `mtvec`, drena Core 1, aborta HTTP/audio,
/// libera y resetea pines GPIO, cierra `fd`/sockets/dispositivos, resetea arena PSRAM y sale de `ActiveView::App`.
pub struct AppExecGuard {
    _private: (),
}

impl AppExecGuard {
    pub fn enter(kernel: &mut Kernel) -> Self {
        app_arena::reset();
        APP_LAST_CORE1_SEQ.store(0, Ordering::Release);
        KERNEL_IN_USE.store(false, Ordering::Release);
        ACTIVE_KERNEL.store((kernel as *mut Kernel) as usize, Ordering::Release);
        runtime::exec::set_active(true);
        let _ = usb_rx::take_rescue_pending();
        let _ = gpio_irq::take_power_button();
        timer::clear_usb_rescue_timer();
        timer::app_wdt_arm();
        Self { _private: () }
    }
}

impl Drop for AppExecGuard {
    fn drop(&mut self) {
        APP_JMP_ACTIVE.store(false, Ordering::Release);
        timer::app_wdt_disarm();
        app_guard::disarm_app_guards();

        // Drenar cualquier trabajo enviado a Core 1 antes de desmontar APP_CODE / APP_HEAP
        if APP_LAST_CORE1_SEQ.swap(0, Ordering::AcqRel) != 0 && !smp::drain_app_jobs(500) {
            console::error!(
                "smp",
                "Core 1 no respondio en 500 ms tras salir de '/bin' — reiniciando SoC para evitar corrupcion"
            );
            system::reboot();
        }

        let _ = usb_rx::take_rescue_pending();
        let _ = gpio_irq::take_power_button();
        timer::clear_usb_rescue_timer();

        // Abortar descargas HTTP/streaming en curso, cerrar sockets, FDs y detener audio
        let _ = emit_and_dispatch(Event::Net(NetCommand::AbortWget));
        let _ = emit_and_dispatch(Event::FsStreamAbort);
        let _ = dispatch_sock_op(SockOp::CloseAll);
        if let Some(fs) = critical_section::with(|cs| *FS_BACKEND.borrow_ref(cs)) {
            (fs.close_all)();
        }
        let _ = emit_and_dispatch(Event::Audio(AudioCommand::Stop));
        close_all_devices();
        release_all_app_pins();
        if runtime::display::is_app_active() {
            let _ = emit_and_dispatch(Event::Compositor(CompositorCommand::ExitApp));
        }

        set_app_mem_map(AppMemMap::empty());
        app_arena::reset();
        runtime::exec::set_active(false);
        KERNEL_IN_USE.store(false, Ordering::Release);
        ACTIVE_KERNEL.store(0, Ordering::Release);
    }
}

fn with_kernel<R>(f: impl FnOnce(&mut Kernel) -> R) -> Option<R> {
    if smp::hart_id() != 0 {
        return None;
    }
    let ptr = ACTIVE_KERNEL.load(Ordering::Acquire) as *mut Kernel;
    if ptr.is_null() {
        return None;
    }
    if KERNEL_IN_USE.swap(true, Ordering::AcqRel) {
        return None;
    }
    struct BusyGuard;
    impl Drop for BusyGuard {
        fn drop(&mut self) {
            KERNEL_IN_USE.store(false, Ordering::Release);
        }
    }
    let _busy = BusyGuard;
    Some(f(unsafe { &mut *ptr }))
}

fn emit_and_dispatch(ev: Event) -> i32 {
    match with_kernel(|k| {
        k.dispatch_immediate(ev);
    }) {
        Some(()) => PIZZA_OK,
        None => PIZZA_ERR_NOT_READY,
    }
}

// ---------------------------------------------------------------------------
// Validadores estrictos de punteros y slices C en la frontera ABI
// ---------------------------------------------------------------------------

unsafe fn slice_from_c<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if !validate_app_range(ptr as usize, len, 1, false) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(ptr, len) })
}

unsafe fn slice_mut_from_c<'a>(ptr: *mut u8, len: usize) -> Option<&'a mut [u8]> {
    if len == 0 {
        return Some(&mut []);
    }
    if !validate_app_range(ptr as usize, len, 1, true) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts_mut(ptr, len) })
}

unsafe fn typed_mut_from_c<'a, T>(ptr: *mut T) -> Option<&'a mut T> {
    if !validate_app_range(ptr as usize, size_of::<T>(), align_of::<T>(), true) {
        return None;
    }
    Some(unsafe { &mut *ptr })
}

unsafe fn opt_typed_mut_from_c<'a, T>(ptr: *mut T) -> Result<Option<&'a mut T>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    match unsafe { typed_mut_from_c(ptr) } {
        Some(r) => Ok(Some(r)),
        None => Err(()),
    }
}

unsafe fn typed_slice_from_c<'a, T>(ptr: *const T, count: usize) -> Option<&'a [T]> {
    if count == 0 {
        return Some(&[]);
    }
    let byte_len = count.checked_mul(size_of::<T>())?;
    if !validate_app_range(ptr as usize, byte_len, align_of::<T>(), false) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(ptr, count) })
}

#[inline]
fn abi_i32(f: impl FnOnce() -> i32) -> i32 {
    app_guard::enter_kernel_abi(f).unwrap_or(PIZZA_ERR_NO_PERM)
}

#[inline]
fn abi_unit(f: impl FnOnce()) {
    let _ = app_guard::enter_kernel_abi(f);
}

// ---------------------------------------------------------------------------
// Implementaciones `extern "C"` de la vtable raíz y sub-interfaces
// ---------------------------------------------------------------------------

pub(crate) extern "C" fn abi_query_interface(iface_id: u32, min_version: u32) -> *const c_void {
    app_guard::enter_kernel_abi(|| {
        let builtin = vdso::query_builtin_interface(iface_id, min_version);
        if !builtin.is_null() {
            return builtin;
        }
        critical_section::with(|cs| {
            let list = EXTRA_IFACES.borrow_ref(cs);
            for slot in list.iter() {
                if slot.id == iface_id && slot.version >= min_version && slot.ptr_addr != 0 {
                    return slot.ptr_addr as *const c_void;
                }
            }
            core::ptr::null()
        })
    })
    .unwrap_or(core::ptr::null())
}

pub(crate) extern "C" fn abi_log_write(
    level: u32,
    tag_ptr: *const u8,
    tag_len: usize,
    msg_ptr: *const u8,
    msg_len: usize,
) {
    abi_unit(|| {
        let tag_len = tag_len.min(32);
        let msg_len = msg_len.min(512);
        let tag = unsafe { slice_from_c(tag_ptr, tag_len) }
            .and_then(|b| core::str::from_utf8(b).ok())
            .filter(|s| !s.is_empty())
            .unwrap_or("app");
        let Some(msg) =
            unsafe { slice_from_c(msg_ptr, msg_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return;
        };
        let lvl = match level {
            LOG_WARN => console::Level::Warn,
            LOG_ERROR => console::Level::Error,
            _ => console::Level::Info,
        };
        console::log(lvl, tag, format_args!("{}", msg));
    });
}

pub(crate) extern "C" fn abi_uptime_ms() -> u64 {
    system::uptime_ms()
}

pub(crate) extern "C" fn abi_uptime_us() -> u64 {
    system::uptime_us()
}

pub(crate) extern "C" fn abi_yield_kernel() {
    abi_unit(|| {
        app_checkpoint();
        let _ = with_kernel(|k| {
            k.poll_once();
        });
    });
}

pub(crate) extern "C" fn abi_sleep_ms(ms: u32) {
    abi_unit(|| {
        let start = system::uptime_ms();
        let target = u64::from(ms);
        loop {
            app_checkpoint();
            if system::uptime_ms().saturating_sub(start) >= target {
                break;
            }
            let processed = with_kernel(|k| k.poll_once()).unwrap_or(false);
            if !processed {
                core::hint::spin_loop();
            }
        }
    });
}

pub(crate) extern "C" fn abi_alloc(size: usize, align: usize) -> *mut u8 {
    app_arena::alloc(size, align)
}

pub(crate) extern "C" fn abi_arena_used() -> usize {
    app_arena::used()
}

pub(crate) extern "C" fn abi_arena_free() -> usize {
    app_arena::free()
}

pub(crate) extern "C" fn abi_led_set(color_code: u32) -> i32 {
    abi_i32(|| {
        let color = match color_code {
            0 => LedColor::Off,
            1 => LedColor::Red,
            2 => LedColor::Green,
            3 => LedColor::Blue,
            4 => LedColor::Yellow,
            5 => LedColor::Cyan,
            6 => LedColor::Magenta,
            7 => LedColor::White,
            _ => return PIZZA_ERR_INVALID,
        };
        emit_and_dispatch(Event::Led(LedAction::Set(color)))
    })
}

pub(crate) extern "C" fn abi_backlight_set(on: u8) -> i32 {
    abi_i32(|| emit_and_dispatch(Event::Expander(ExpanderCommand::Backlight(on != 0))))
}

// --- Display / GFX ---

fn code_to_orient(code: u8) -> Option<Orientation> {
    match code {
        0 => Some(Orientation::Portrait0),
        1 => Some(Orientation::Landscape90),
        2 => Some(Orientation::Portrait180),
        3 => Some(Orientation::Landscape270),
        _ => None,
    }
}

pub(crate) extern "C" fn abi_display_acquire(out_surface: *mut AppSurface) -> i32 {
    abi_i32(|| {
        let out_slot = match unsafe { opt_typed_mut_from_c(out_surface) } {
            Ok(s) => s,
            Err(()) => return PIZZA_ERR_INVALID,
        };
        let rc = emit_and_dispatch(Event::Compositor(CompositorCommand::EnterApp));
        if rc != PIZZA_OK {
            return rc;
        }
        let surf = runtime::display::surface();
        if surf.ready == 0 || surf.fb_ptr.is_null() {
            return PIZZA_ERR_NOT_READY;
        }
        // Habilitar acceso PMP (`pmp11`) de U-mode al shadow framebuffer RGB565
        app_guard::set_umode_shadow_fb_access(true);
        if let Some(dst) = out_slot {
            *dst = surf;
        }
        PIZZA_OK
    })
}

pub(crate) extern "C" fn abi_display_release() -> i32 {
    abi_i32(|| {
        app_guard::set_umode_shadow_fb_access(false);
        emit_and_dispatch(Event::Compositor(CompositorCommand::ExitApp))
    })
}

pub(crate) extern "C" fn abi_display_surface(out_surface: *mut AppSurface) -> i32 {
    abi_i32(|| {
        let Some(dst) = (unsafe { typed_mut_from_c(out_surface) }) else {
            return PIZZA_ERR_INVALID;
        };
        let surf = runtime::display::surface();
        if surf.ready == 0 || surf.fb_ptr.is_null() {
            return PIZZA_ERR_NOT_READY;
        }
        *dst = surf;
        PIZZA_OK
    })
}

pub(crate) extern "C" fn abi_display_present(dirty_offset: u32, dirty_len: u32) -> i32 {
    abi_i32(|| {
        app_checkpoint();
        if !runtime::display::is_app_active() {
            return PIZZA_ERR_NO_PERM;
        }
        let rc = emit_and_dispatch(Event::Display(DisplayCommand::AppPresent {
            dirty_offset,
            dirty_len,
        }));
        pump_kernel_throttled();
        rc
    })
}

pub(crate) extern "C" fn abi_display_set_orientation(orient: u8) -> i32 {
    abi_i32(|| {
        let Some(o) = code_to_orient(orient) else {
            return PIZZA_ERR_INVALID;
        };
        emit_and_dispatch(Event::Compositor(CompositorCommand::SetOrientation(o)))
    })
}

fn with_app_canvas(f: impl FnOnce(&mut Canvas<'_>)) -> i32 {
    if !runtime::display::is_app_active() {
        return PIZZA_ERR_NO_PERM;
    }
    let surf = runtime::display::surface();
    if surf.ready == 0 || surf.fb_ptr.is_null() {
        return PIZZA_ERR_NOT_READY;
    }
    let orient = code_to_orient(surf.orientation).unwrap_or(Orientation::Portrait0);
    let fb_bytes = PANEL_W * PANEL_H * 2;
    let fb = unsafe { core::slice::from_raw_parts_mut(surf.fb_ptr as *mut u8, fb_bytes) };
    let mut canvas = Canvas::new(fb, PANEL_W, PANEL_H, orient);
    f(&mut canvas);
    PIZZA_OK
}

#[inline]
fn logical_rect_to_phys(
    orient: Orientation,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> Option<(usize, usize, usize, usize)> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let (lw, lh) = match orient {
        Orientation::Landscape90 | Orientation::Landscape270 => (PANEL_H as i32, PANEL_W as i32),
        Orientation::Portrait0 | Orientation::Portrait180 => (PANEL_W as i32, PANEL_H as i32),
    };
    let x0 = x.max(0).min(lw);
    let y0 = y.max(0).min(lh);
    let x1 = x.saturating_add(w).max(0).min(lw);
    let y1 = y.saturating_add(h).max(0).min(lh);
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let (rx0, ry0, rx1, ry1) = match orient {
        Orientation::Portrait0 => (x0, y0, x1, y1),
        Orientation::Landscape90 => (PANEL_W as i32 - y1, x0, PANEL_W as i32 - y0, x1),
        Orientation::Portrait180 => (
            PANEL_W as i32 - x1,
            PANEL_H as i32 - y1,
            PANEL_W as i32 - x0,
            PANEL_H as i32 - y0,
        ),
        Orientation::Landscape270 => (y0, PANEL_H as i32 - x1, y1, PANEL_H as i32 - x0),
    };
    Some((
        rx0 as usize,
        ry0 as usize,
        (rx1 - rx0) as usize,
        (ry1 - ry0) as usize,
    ))
}

pub(crate) extern "C" fn abi_gfx_clear(r: u8, g: u8, b: u8) -> i32 {
    abi_i32(|| with_app_canvas(|c| c.clear(Color::rgb(r, g, b))))
}

pub(crate) extern "C" fn abi_gfx_fill_rect(x: i32, y: i32, w: i32, h: i32, r: u8, g: u8, b: u8) -> i32 {
    abi_i32(|| with_app_canvas(|c| c.fill_rect(x, y, w, h, Color::rgb(r, g, b))))
}

pub(crate) extern "C" fn abi_gfx_draw_text(
    x: i32,
    y: i32,
    text_ptr: *const u8,
    text_len: usize,
    scale: i32,
    r: u8,
    g: u8,
    b: u8,
) -> i32 {
    abi_i32(|| {
        let Some(bytes) = (unsafe { slice_from_c(text_ptr, text_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let Ok(s) = core::str::from_utf8(bytes) else {
            return PIZZA_ERR_INVALID;
        };
        let sc = scale.clamp(1, 8);
        with_app_canvas(|c| c.draw_text(x, y, s, sc, Color::rgb(r, g, b), None))
    })
}

pub(crate) extern "C" fn abi_display_present_rect(x: i32, y: i32, w: i32, h: i32) -> i32 {
    abi_i32(|| {
        app_checkpoint();
        if !runtime::display::is_app_active() {
            return PIZZA_ERR_NO_PERM;
        }
        let (px, py, pw, ph) = if x == 0 && y == 0 && w == 0 && h == 0 {
            (0u16, 0u16, 0u16, 0u16)
        } else if w <= 0 || h <= 0 {
            pump_kernel_throttled();
            return PIZZA_OK;
        } else {
            let surf = runtime::display::surface();
            let orient = code_to_orient(surf.orientation).unwrap_or(Orientation::Portrait0);
            let Some((rx, ry, rw, rh)) = logical_rect_to_phys(orient, x, y, w, h) else {
                pump_kernel_throttled();
                return PIZZA_OK;
            };
            (rx as u16, ry as u16, rw as u16, rh as u16)
        };
        let rc = emit_and_dispatch(Event::Display(DisplayCommand::AppPresentRect {
            x: px,
            y: py,
            w: pw,
            h: ph,
        }));
        pump_kernel_throttled();
        rc
    })
}

pub(crate) extern "C" fn abi_gfx_draw_text_bg(
    x: i32,
    y: i32,
    text_ptr: *const u8,
    text_len: usize,
    scale: i32,
    fg_rgb565: u16,
    bg_rgb565: u16,
) -> i32 {
    abi_i32(|| {
        let Some(bytes) = (unsafe { slice_from_c(text_ptr, text_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let Ok(s) = core::str::from_utf8(bytes) else {
            return PIZZA_ERR_INVALID;
        };
        let sc = scale.clamp(1, 8);
        let fg = Color::from_rgb565(fg_rgb565);
        let bg = Color::from_rgb565(bg_rgb565);
        with_app_canvas(|c| c.draw_text(x, y, s, sc, fg, Some(bg)))
    })
}

pub(crate) extern "C" fn abi_gfx_measure_text(
    text_ptr: *const u8,
    text_len: usize,
    scale: i32,
    out_w: *mut i32,
    out_h: *mut i32,
) -> i32 {
    abi_i32(|| {
        let out_w_slot = match unsafe { opt_typed_mut_from_c(out_w) } {
            Ok(s) => s,
            Err(()) => return PIZZA_ERR_INVALID,
        };
        let out_h_slot = match unsafe { opt_typed_mut_from_c(out_h) } {
            Ok(s) => s,
            Err(()) => return PIZZA_ERR_INVALID,
        };
        if text_len == 0 {
            if let Some(dst) = out_w_slot {
                *dst = 0;
            }
            if let Some(dst) = out_h_slot {
                *dst = 0;
            }
            return 0;
        }
        let Some(bytes) = (unsafe { slice_from_c(text_ptr, text_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let Ok(s) = core::str::from_utf8(bytes) else {
            return PIZZA_ERR_INVALID;
        };
        let sc = scale.clamp(1, 8);
        let step_x = 8 * sc;
        let line_h = 8 * sc;
        let line_step = 10 * sc;
        let mut cur_w: i32 = 0;
        let mut max_w: i32 = 0;
        let mut lines: i32 = 1;
        for ch in s.chars() {
            if ch == '\n' {
                if cur_w > max_w {
                    max_w = cur_w;
                }
                cur_w = 0;
                lines = lines.saturating_add(1);
            } else if ch != '\r' {
                cur_w = cur_w.saturating_add(step_x);
            }
        }
        if cur_w > max_w {
            max_w = cur_w;
        }
        let total_h = (lines - 1).saturating_mul(line_step).saturating_add(line_h);
        if let Some(dst) = out_w_slot {
            *dst = max_w;
        }
        if let Some(dst) = out_h_slot {
            *dst = total_h;
        }
        max_w
    })
}

pub(crate) extern "C" fn abi_gfx_blit_rgb565(
    dst_x: i32,
    dst_y: i32,
    w: i32,
    h: i32,
    src_ptr: *const u16,
    src_stride_px: u32,
) -> i32 {
    abi_i32(|| {
        if w <= 0 || h <= 0 {
            return if runtime::display::is_app_active() {
                PIZZA_OK
            } else {
                PIZZA_ERR_NO_PERM
            };
        }
        let stride = if src_stride_px == 0 {
            w as usize
        } else {
            src_stride_px as usize
        };
        if stride < w as usize {
            return PIZZA_ERR_INVALID;
        }
        let Some(total_px) = stride.checked_mul(h as usize) else {
            return PIZZA_ERR_INVALID;
        };
        if !runtime::display::is_app_active() {
            return PIZZA_ERR_NO_PERM;
        }
        // Validación estricta de rango y alineación (u16) ANTES de entregar puntero a PPA 2D-DMA CH1
        let Some(src) = (unsafe { typed_slice_from_c(src_ptr, total_px) }) else {
            return PIZZA_ERR_INVALID;
        };
        let surf = runtime::display::surface();
        if surf.ready == 0 || surf.fb_ptr.is_null() {
            return PIZZA_ERR_NOT_READY;
        }
        let orient = code_to_orient(surf.orientation).unwrap_or(Orientation::Portrait0);
        let fb_bytes = PANEL_W * PANEL_H * 2;
        let fb = unsafe { core::slice::from_raw_parts_mut(surf.fb_ptr as *mut u8, fb_bytes) };

        let (lw, lh) = match orient {
            Orientation::Landscape90 | Orientation::Landscape270 => (PANEL_H as i32, PANEL_W as i32),
            Orientation::Portrait0 | Orientation::Portrait180 => (PANEL_W as i32, PANEL_H as i32),
        };
        let x0 = dst_x.max(0).min(lw);
        let y0 = dst_y.max(0).min(lh);
        let x1 = dst_x.saturating_add(w).max(0).min(lw);
        let y1 = dst_y.saturating_add(h).max(0).min(lh);
        if x0 >= x1 || y0 >= y1 {
            return PIZZA_OK;
        }
        let sx0 = (x0 - dst_x) as usize;
        let sy0 = (y0 - dst_y) as usize;
        let copy_w = (x1 - x0) as usize;
        let copy_h = (y1 - y0) as usize;

        if copy_w.saturating_mul(copy_h).saturating_mul(2) >= 4096
            && (src_ptr as usize & 3) == 0
        {
            if let Some((px, py, _, _)) =
                logical_rect_to_phys(orient, x0, y0, copy_w as i32, copy_h as i32)
            {
                if runtime::display::ppa_blit_rect(
                    src, stride, sx0, sy0, copy_w, copy_h, fb, PANEL_W, PANEL_H, px, py, orient,
                ) {
                    return PIZZA_OK;
                }
            }
        }

        let mut canvas = Canvas::new(fb, PANEL_W, PANEL_H, orient);
        canvas.blit_rgb565(dst_x, dst_y, w, h, src, stride);
        PIZZA_OK
    })
}

// --- Input ---

pub(crate) extern "C" fn abi_input_poll(out_ev: *mut InputEvent) -> i32 {
    abi_i32(|| {
        app_checkpoint();
        let Some(dst) = (unsafe { typed_mut_from_c(out_ev) }) else {
            return PIZZA_ERR_INVALID;
        };
        let _ = with_kernel(|k| {
            k.poll_once();
        });
        match runtime::input::pop() {
            Some(ev) => {
                *dst = ev;
                1
            }
            None => 0,
        }
    })
}

pub(crate) extern "C" fn abi_input_clear() {
    abi_unit(|| runtime::input::clear());
}

pub(crate) extern "C" fn abi_input_pending() -> u32 {
    runtime::input::pending() as u32
}

// --- FS (delegado a `FS_BACKEND`) ---

fn get_fs() -> Option<FsBackend> {
    critical_section::with(|cs| *FS_BACKEND.borrow_ref(cs))
}

pub(crate) extern "C" fn abi_fs_open(path_ptr: *const u8, path_len: usize, mode: u32) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(path) =
            unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        if mode != FS_MODE_READ && is_protected_app_fs_write_path(path) {
            return PIZZA_ERR_NO_PERM;
        }
        (fs.open)(path, mode)
    })
}

pub(crate) extern "C" fn abi_fs_open_dir(path_ptr: *const u8, path_len: usize) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(path) =
            unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        (fs.open_dir)(path)
    })
}

pub(crate) extern "C" fn abi_fs_read(fd: i32, out_ptr: *mut u8, out_len: usize) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(out) = (unsafe { slice_mut_from_c(out_ptr, out_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        (fs.read)(fd, out)
    })
}

pub(crate) extern "C" fn abi_fs_write(fd: i32, data_ptr: *const u8, data_len: usize) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(data) = (unsafe { slice_from_c(data_ptr, data_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        (fs.write)(fd, data)
    })
}

pub(crate) extern "C" fn abi_fs_seek(fd: i32, offset: i32, whence: u32) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        (fs.seek)(fd, offset, whence)
    })
}

pub(crate) extern "C" fn abi_fs_readdir(fd: i32, out_entry: *mut PizzaDirEntry) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(dst) = (unsafe { typed_mut_from_c(out_entry) }) else {
            return PIZZA_ERR_INVALID;
        };
        (fs.readdir)(fd, dst)
    })
}

pub(crate) extern "C" fn abi_fs_stat(
    path_ptr: *const u8,
    path_len: usize,
    out_stat: *mut PizzaFileStat,
) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(dst) = (unsafe { typed_mut_from_c(out_stat) }) else {
            return PIZZA_ERR_INVALID;
        };
        let Some(path) =
            unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        (fs.stat)(path, dst)
    })
}

pub(crate) extern "C" fn abi_fs_remove(path_ptr: *const u8, path_len: usize) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(path) =
            unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        if is_protected_app_fs_write_path(path) {
            return PIZZA_ERR_NO_PERM;
        }
        (fs.remove)(path)
    })
}

pub(crate) extern "C" fn abi_fs_close(fd: i32) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        (fs.close)(fd)
    })
}

pub(crate) extern "C" fn abi_fs_rename(
    src_ptr: *const u8,
    src_len: usize,
    dst_ptr: *const u8,
    dst_len: usize,
) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(src) =
            unsafe { slice_from_c(src_ptr, src_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        let Some(dst) =
            unsafe { slice_from_c(dst_ptr, dst_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        if is_protected_app_fs_write_path(src) || is_protected_app_fs_write_path(dst) {
            return PIZZA_ERR_NO_PERM;
        }
        (fs.rename)(src, dst)
    })
}

pub(crate) extern "C" fn abi_fs_mkdir(path_ptr: *const u8, path_len: usize) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(path) =
            unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        if is_protected_app_fs_write_path(path) {
            return PIZZA_ERR_NO_PERM;
        }
        (fs.mkdir)(path)
    })
}

// --- Telemetry ---

pub(crate) extern "C" fn abi_telemetry_snapshot(out_snap: *mut TelemetrySnapshot) -> i32 {
    abi_i32(|| {
        let Some(dst) = (unsafe { typed_mut_from_c(out_snap) }) else {
            return PIZZA_ERR_INVALID;
        };
        *dst = runtime::telemetry::snapshot();
        PIZZA_OK
    })
}

pub(crate) extern "C" fn abi_telemetry_rtc_set(
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    min: u8,
    sec: u8,
) -> i32 {
    abi_i32(|| {
        if !(2000..=2099).contains(&year)
            || !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || hour > 23
            || min > 59
            || sec > 59
        {
            return PIZZA_ERR_INVALID;
        }
        let max_day = match month {
            4 | 6 | 9 | 11 => 30,
            2 => {
                let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
                if leap { 29 } else { 28 }
            }
            _ => 31,
        };
        if day > max_day {
            return PIZZA_ERR_INVALID;
        }
        emit_and_dispatch(Event::Rtc(RtcCommand::Set(DateTime {
            year,
            month,
            day,
            hour,
            min,
            sec,
        })))
    })
}

// --- Audio ---

pub(crate) extern "C" fn abi_audio_init() -> i32 {
    abi_i32(|| emit_and_dispatch(Event::Audio(AudioCommand::Init)))
}

pub(crate) extern "C" fn abi_audio_set_volume(pct: u8) -> i32 {
    abi_i32(|| emit_and_dispatch(Event::Audio(AudioCommand::Volume(pct.min(100)))))
}

pub(crate) extern "C" fn abi_audio_set_mute(muted: u8) -> i32 {
    abi_i32(|| emit_and_dispatch(Event::Audio(AudioCommand::Mute(muted != 0))))
}

pub(crate) extern "C" fn abi_audio_beep(freq_hz: u16, duration_ms: u16) -> i32 {
    abi_i32(|| {
        app_checkpoint();
        let rc = emit_and_dispatch(Event::Audio(AudioCommand::Beep {
            freq_hz,
            duration_ms,
        }));
        app_checkpoint();
        rc
    })
}

pub(crate) extern "C" fn abi_audio_stop() -> i32 {
    abi_i32(|| emit_and_dispatch(Event::Audio(AudioCommand::Stop)))
}

// --- SMP (Core 1) ---

fn log_pending_core1_fault(ctx: &str) {
    if let Some((f, was_preempt, is_stack_guard)) = app_guard::take_core1_fault_info() {
        let cause = f.mcause & 0xFFF;
        if was_preempt {
            console::warn!(
                "smp",
                "Core 1 U-mode abortado por preempción HW PMP-NX ({}) | PC=0x{:08X} SP=0x{:08X}",
                ctx,
                f.mepc,
                f.sp,
            );
        } else if is_stack_guard {
            console::error!(
                "smp",
                "FAULT STACK OVERFLOW CORE 1 (PMP/Watchpoint, mcause={}) en {} — recuperado sin reiniciar | mepc=0x{:08X} mtval=0x{:08X} sp=0x{:08X} ra=0x{:08X}",
                cause,
                ctx,
                f.mepc,
                f.mtval,
                f.sp,
                f.ra,
            );
        } else {
            console::error!(
                "smp",
                "FAULT U-MODE CORE 1 ({}, mcause={}) en {} — recuperado sin reiniciar | mepc=0x{:08X} mtval=0x{:08X} sp=0x{:08X} ra=0x{:08X}",
                app_guard::exception_name(f.mcause),
                cause,
                ctx,
                f.mepc,
                f.mtval,
                f.sp,
                f.ra,
            );
        }
    }
}

fn c_core1_trampoline(args: [usize; 4]) -> u32 {
    let func_addr = args[0];
    if func_addr == 0 {
        return 0;
    }
    unsafe {
        app_guard::run_core1_user_fn(
            func_addr,
            args[1],
            args[2],
            args[3],
            vdso::exit_trampoline_addr(),
        )
    }
}

pub(crate) extern "C" fn abi_smp_hart_id() -> u32 {
    smp::hart_id()
}

pub(crate) extern "C" fn abi_smp_submit(func: PizzaCore1Fn, a0: usize, a1: usize, a2: usize) -> i32 {
    abi_i32(|| {
        let addr = func as usize;
        let m = current_app_mem_map();
        // Validar que `func` pertenezca al rango ejecutable (`PF_X`) del binario cargado y esté alineado
        if !m.active || (addr & 1) != 0 || addr < m.exec_min || addr >= m.exec_max {
            return PIZZA_ERR_INVALID;
        }
        match smp::submit_fn(Core1Job::Custom, c_core1_trampoline, [addr, a0, a1, a2], false) {
            Some(seq) => {
                APP_LAST_CORE1_SEQ.store(seq, Ordering::Release);
                seq as i32
            }
            None => PIZZA_ERR_BUSY,
        }
    })
}

pub(crate) extern "C" fn abi_smp_wait(seq: u32, timeout_ms: u32, out_val: *mut u32) -> i32 {
    abi_i32(|| {
        let out_slot = match unsafe { opt_typed_mut_from_c(out_val) } {
            Ok(s) => s,
            Err(()) => return PIZZA_ERR_INVALID,
        };
        let start = system::uptime_ms();
        let limit = u64::from(timeout_ms);
        loop {
            app_checkpoint();
            let elapsed = system::uptime_ms().saturating_sub(start);
            let rem = limit.saturating_sub(elapsed);
            let slice_ms = rem.min(20);
            if let Some(val) = smp::wait_seq(seq, slice_ms) {
                log_pending_core1_fault("IFACE_SMP");
                if let Some(dst) = out_slot {
                    *dst = val;
                }
                return PIZZA_OK;
            }
            if elapsed >= limit {
                return PIZZA_ERR_NOT_READY;
            }
        }
    })
}

// --- Devices & Pins ---

pub(crate) extern "C" fn abi_dev_open(name_ptr: *const u8, name_len: usize) -> i32 {
    abi_i32(|| {
        let Some(name) =
            unsafe { slice_from_c(name_ptr, name_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        let found = critical_section::with(|cs| {
            let mut list = DEVICES.borrow_ref_mut(cs);
            for (idx, slot) in list.iter_mut().enumerate() {
                if let Some(ops) = slot.ops {
                    if slot.name.eq_ignore_ascii_case(name) {
                        if slot.opened {
                            return Err(PIZZA_ERR_BUSY);
                        }
                        slot.opened = true;
                        return Ok((idx as i32, ops.open));
                    }
                }
            }
            Err(PIZZA_ERR_NOT_FOUND)
        });
        match found {
            Ok((handle, open_fn)) => {
                let rc = open_fn();
                if rc < 0 {
                    critical_section::with(|cs| {
                        DEVICES.borrow_ref_mut(cs)[handle as usize].opened = false;
                    });
                    rc
                } else {
                    handle
                }
            }
            Err(e) => e,
        }
    })
}

pub(crate) extern "C" fn abi_dev_close(handle: i32) -> i32 {
    abi_i32(|| {
        if handle < 0 || (handle as usize) >= MAX_DEVICES {
            return PIZZA_ERR_INVALID;
        }
        let close_fn = critical_section::with(|cs| {
            let mut list = DEVICES.borrow_ref_mut(cs);
            let slot = &mut list[handle as usize];
            if !slot.opened {
                return None;
            }
            slot.opened = false;
            slot.ops.map(|o| o.close)
        });
        match close_fn {
            Some(f) => f(),
            None => PIZZA_ERR_INVALID,
        }
    })
}

pub(crate) extern "C" fn abi_dev_ioctl(handle: i32, cmd: u32, arg_ptr: *mut u8, arg_len: usize) -> i32 {
    abi_i32(|| {
        if handle < 0 || (handle as usize) >= MAX_DEVICES {
            return PIZZA_ERR_INVALID;
        }
        let Some(arg) = (unsafe { slice_mut_from_c(arg_ptr, arg_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let ioctl_fn = critical_section::with(|cs| {
            let list = DEVICES.borrow_ref(cs);
            let slot = &list[handle as usize];
            if !slot.opened {
                return None;
            }
            slot.ops.map(|o| o.ioctl)
        });
        match ioctl_fn {
            Some(f) => f(cmd, arg),
            None => PIZZA_ERR_INVALID,
        }
    })
}

pub(crate) extern "C" fn abi_dev_read(handle: i32, out_ptr: *mut u8, out_len: usize) -> i32 {
    abi_i32(|| {
        if handle < 0 || (handle as usize) >= MAX_DEVICES {
            return PIZZA_ERR_INVALID;
        }
        let Some(out) = (unsafe { slice_mut_from_c(out_ptr, out_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let read_fn = critical_section::with(|cs| {
            let list = DEVICES.borrow_ref(cs);
            let slot = &list[handle as usize];
            if !slot.opened {
                return None;
            }
            slot.ops.map(|o| o.read)
        });
        match read_fn {
            Some(f) => f(out),
            None => PIZZA_ERR_INVALID,
        }
    })
}

pub(crate) extern "C" fn abi_dev_write(handle: i32, data_ptr: *const u8, data_len: usize) -> i32 {
    abi_i32(|| {
        if handle < 0 || (handle as usize) >= MAX_DEVICES {
            return PIZZA_ERR_INVALID;
        }
        let Some(data) = (unsafe { slice_from_c(data_ptr, data_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let write_fn = critical_section::with(|cs| {
            let list = DEVICES.borrow_ref(cs);
            let slot = &list[handle as usize];
            if !slot.opened {
                return None;
            }
            slot.ops.map(|o| o.write)
        });
        match write_fn {
            Some(f) => f(data),
            None => PIZZA_ERR_INVALID,
        }
    })
}

pub(crate) extern "C" fn abi_pin_status(gpio: u32) -> i32 {
    let g = gpio as usize;
    if g >= MAX_GPIOS {
        return PIZZA_ERR_INVALID;
    }
    critical_section::with(|cs| i32::from(PIN_OWNERS.borrow_ref(cs)[g]))
}

pub(crate) extern "C" fn abi_pin_claim(gpio: u32) -> i32 {
    abi_i32(|| {
        let g = gpio as usize;
        if g >= MAX_GPIOS {
            return PIZZA_ERR_INVALID;
        }
        critical_section::with(|cs| {
            let mut pins = PIN_OWNERS.borrow_ref_mut(cs);
            match pins[g] {
                PIN_FREE => {
                    pins[g] = PIN_OWNER_APP;
                    PIZZA_OK
                }
                PIN_OWNER_KERNEL => PIZZA_ERR_NO_PERM,
                _ => PIZZA_ERR_BUSY,
            }
        })
    })
}

pub(crate) extern "C" fn abi_pin_release(gpio: u32) -> i32 {
    abi_i32(|| {
        let g = gpio as usize;
        if g >= MAX_GPIOS {
            return PIZZA_ERR_INVALID;
        }
        let released = critical_section::with(|cs| {
            let mut pins = PIN_OWNERS.borrow_ref_mut(cs);
            if pins[g] == PIN_OWNER_APP {
                pins[g] = PIN_FREE;
                true
            } else {
                false
            }
        });
        if released {
            reset_physical_pin(g);
            PIZZA_OK
        } else {
            PIZZA_ERR_NO_PERM
        }
    })
}

// --- Net (IFACE_NET) ---

fn poll_until<T>(timeout_ms: u32, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let start = system::uptime_ms();
    let limit = u64::from(timeout_ms.max(10));
    loop {
        app_checkpoint();
        if let Some(v) = check() {
            return Some(v);
        }
        if system::uptime_ms().saturating_sub(start) >= limit {
            return None;
        }
        let processed = with_kernel(|k| k.poll_once()).unwrap_or(false);
        if !processed {
            core::hint::spin_loop();
        }
    }
}

pub(crate) extern "C" fn abi_net_status(out_info: *mut NetInfo) -> i32 {
    abi_i32(|| {
        let Some(dst) = (unsafe { typed_mut_from_c(out_info) }) else {
            return PIZZA_ERR_INVALID;
        };
        *dst = runtime::net::info();
        PIZZA_OK
    })
}

pub(crate) extern "C" fn abi_net_dns_resolve(
    host_ptr: *const u8,
    host_len: usize,
    timeout_ms: u32,
    out_ip: *mut u8,
) -> i32 {
    abi_i32(|| {
        let Some(out_ip_slice) = (unsafe { slice_mut_from_c(out_ip, 4) }) else {
            return PIZZA_ERR_INVALID;
        };
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        let Some(host) =
            unsafe { slice_from_c(host_ptr, host_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        if host.is_empty() || host.len() > 48 {
            return PIZZA_ERR_INVALID;
        }
        runtime::net::begin_dns();
        let rc = emit_and_dispatch(Event::Net(NetCommand::Dns(FsStr::from_str(host))));
        if rc != PIZZA_OK {
            return rc;
        }
        match poll_until(timeout_ms, runtime::net::take_dns) {
            Some(Some(ip)) => {
                out_ip_slice.copy_from_slice(&ip);
                PIZZA_OK
            }
            Some(None) => PIZZA_ERR_NOT_FOUND,
            None => PIZZA_ERR_NOT_READY,
        }
    })
}

pub(crate) extern "C" fn abi_net_ping(ip_ptr: *const u8, timeout_ms: u32) -> i32 {
    abi_i32(|| {
        let Some(ip_slice) = (unsafe { slice_from_c(ip_ptr, 4) }) else {
            return PIZZA_ERR_INVALID;
        };
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        let ip = [ip_slice[0], ip_slice[1], ip_slice[2], ip_slice[3]];
        runtime::net::begin_ping();
        let rc = emit_and_dispatch(Event::Net(NetCommand::Ping(ip)));
        if rc != PIZZA_OK {
            return rc;
        }
        match poll_until(timeout_ms, runtime::net::take_ping) {
            Some(rtt) => rtt as i32,
            None => PIZZA_ERR_NOT_READY,
        }
    })
}

pub(crate) extern "C" fn abi_net_http_get_to_file(
    url_ptr: *const u8,
    url_len: usize,
    dst_ptr: *const u8,
    dst_len: usize,
    timeout_ms: u32,
) -> i32 {
    abi_i32(|| {
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        let Some(url) =
            unsafe { slice_from_c(url_ptr, url_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        let Some(dst) =
            unsafe { slice_from_c(dst_ptr, dst_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        let Ok((host, port, url_path, dst_path)) = crate::net::parse_wget_args(url, dst) else {
            return PIZZA_ERR_INVALID;
        };
        if is_protected_app_fs_write_path(dst_path.as_str()) {
            return PIZZA_ERR_NO_PERM;
        }
        runtime::net::begin_http();
        let rc = emit_and_dispatch(Event::Net(NetCommand::Wget(Box::new(WgetRequest {
            host,
            port,
            url_path,
            dst_path,
        }))));
        if rc != PIZZA_OK {
            return rc;
        }
        match poll_until(timeout_ms, runtime::net::take_http) {
            Some((true, bytes)) => bytes as i32,
            Some((false, _)) => PIZZA_ERR_IO,
            None => {
                let _ = emit_and_dispatch(Event::Net(NetCommand::AbortWget));
                let _ = emit_and_dispatch(Event::FsStreamAbort);
                PIZZA_ERR_NOT_READY
            }
        }
    })
}

fn dispatch_sock_op(op: SockOp) -> i32 {
    runtime::net_sock::set_req(op);
    let rc = emit_and_dispatch(Event::Net(NetCommand::SocketSync));
    if rc != PIZZA_OK {
        let _ = runtime::net_sock::take_req();
        return rc;
    }
    runtime::net_sock::take_result()
}

pub(crate) extern "C" fn abi_net_tcp_connect(ip_ptr: *const u8, port: u16, timeout_ms: u32) -> i32 {
    abi_i32(|| {
        if port == 0 {
            return PIZZA_ERR_INVALID;
        }
        let Some(ip_slice) = (unsafe { slice_from_c(ip_ptr, 4) }) else {
            return PIZZA_ERR_INVALID;
        };
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        let ip = [ip_slice[0], ip_slice[1], ip_slice[2], ip_slice[3]];
        let sock = dispatch_sock_op(SockOp::TcpConnect { ip, port });
        if sock < 0 || timeout_ms == 0 {
            return sock;
        }
        match poll_until(timeout_ms, || {
            match dispatch_sock_op(SockOp::TcpState { sock }) {
                PIZZA_TCP_ESTABLISHED => Some(Ok(sock)),
                PIZZA_TCP_CLOSED | PIZZA_TCP_CLOSE_WAIT | PIZZA_TCP_CLOSING => {
                    Some(Err(PIZZA_ERR_IO))
                }
                _ => None,
            }
        }) {
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                let _ = dispatch_sock_op(SockOp::TcpClose { sock });
                e
            }
            None => {
                let _ = dispatch_sock_op(SockOp::TcpClose { sock });
                PIZZA_ERR_NOT_READY
            }
        }
    })
}

pub(crate) extern "C" fn abi_net_tcp_send(sock: i32, data_ptr: *const u8, data_len: usize) -> i32 {
    abi_i32(|| {
        if data_len > 0 && !validate_app_range(data_ptr as usize, data_len, 1, false) {
            return PIZZA_ERR_INVALID;
        }
        let _ = with_kernel(|k| k.poll_once());
        dispatch_sock_op(SockOp::TcpSend {
            sock,
            data_ptr: data_ptr as usize,
            data_len,
        })
    })
}

pub(crate) extern "C" fn abi_net_tcp_recv(sock: i32, out_ptr: *mut u8, out_len: usize) -> i32 {
    abi_i32(|| {
        if out_len > 0 && !validate_app_range(out_ptr as usize, out_len, 1, true) {
            return PIZZA_ERR_INVALID;
        }
        let _ = with_kernel(|k| k.poll_once());
        dispatch_sock_op(SockOp::TcpRecv {
            sock,
            out_ptr: out_ptr as usize,
            out_len,
        })
    })
}

pub(crate) extern "C" fn abi_net_tcp_close(sock: i32) -> i32 {
    abi_i32(|| {
        let drain_start = system::uptime_ms();
        while crate::net::tcp_tx_pending(sock) > 0
            && system::uptime_ms().saturating_sub(drain_start) < 150
        {
            app_checkpoint();
            let _ = with_kernel(|k| k.poll_once());
            system::delay_ms(2);
        }
        dispatch_sock_op(SockOp::TcpClose { sock })
    })
}

pub(crate) extern "C" fn abi_net_tcp_state(sock: i32) -> i32 {
    abi_i32(|| {
        let _ = with_kernel(|k| k.poll_once());
        dispatch_sock_op(SockOp::TcpState { sock })
    })
}

pub(crate) extern "C" fn abi_net_udp_open(local_port: u16) -> i32 {
    abi_i32(|| {
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        dispatch_sock_op(SockOp::UdpOpen { local_port })
    })
}

pub(crate) extern "C" fn abi_net_udp_send_to(
    sock: i32,
    ip_ptr: *const u8,
    port: u16,
    data_ptr: *const u8,
    data_len: usize,
) -> i32 {
    abi_i32(|| {
        if port == 0 {
            return PIZZA_ERR_INVALID;
        }
        let Some(ip_slice) = (unsafe { slice_from_c(ip_ptr, 4) }) else {
            return PIZZA_ERR_INVALID;
        };
        if data_len > 0 && !validate_app_range(data_ptr as usize, data_len, 1, false) {
            return PIZZA_ERR_INVALID;
        }
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        let ip = [ip_slice[0], ip_slice[1], ip_slice[2], ip_slice[3]];
        let op = SockOp::UdpSendTo {
            sock,
            ip,
            port,
            data_ptr: data_ptr as usize,
            data_len,
        };
        let rc = dispatch_sock_op(op);
        if rc != PIZZA_ERR_NOT_READY {
            return rc;
        }
        // Si falló solo por caché ARP fría, esperar brevemente a que resuelva ARP y reintentar
        match poll_until(500, || {
            let r = dispatch_sock_op(op);
            if r == PIZZA_ERR_NOT_READY { None } else { Some(r) }
        }) {
            Some(r) => r,
            None => PIZZA_ERR_NOT_READY,
        }
    })
}

pub(crate) extern "C" fn abi_net_udp_recv_from(
    sock: i32,
    out_ptr: *mut u8,
    out_len: usize,
    out_ip: *mut u8,
    out_port: *mut u16,
) -> i32 {
    abi_i32(|| {
        if out_len > 0 && !validate_app_range(out_ptr as usize, out_len, 1, true) {
            return PIZZA_ERR_INVALID;
        }
        if !out_ip.is_null() && !validate_app_range(out_ip as usize, 4, 1, true) {
            return PIZZA_ERR_INVALID;
        }
        if !out_port.is_null() && !validate_app_range(out_port as usize, 2, 2, true) {
            return PIZZA_ERR_INVALID;
        }
        let _ = with_kernel(|k| k.poll_once());
        dispatch_sock_op(SockOp::UdpRecvFrom {
            sock,
            out_ptr: out_ptr as usize,
            out_len,
            out_ip_ptr: out_ip as usize,
            out_port_ptr: out_port as usize,
        })
    })
}

pub(crate) extern "C" fn abi_net_udp_close(sock: i32) -> i32 {
    abi_i32(|| dispatch_sock_op(SockOp::UdpClose { sock }))
}

pub(crate) extern "C" fn abi_net_tcp_listen(local_port: u16) -> i32 {
    abi_i32(|| {
        if local_port == 0 {
            return PIZZA_ERR_INVALID;
        }
        if runtime::net::info().bound == 0 {
            return PIZZA_ERR_NOT_READY;
        }
        dispatch_sock_op(SockOp::TcpListen { local_port })
    })
}

pub(crate) extern "C" fn abi_net_tcp_accept(listener: i32, out_ip: *mut u8, out_port: *mut u16) -> i32 {
    abi_i32(|| {
        if !out_ip.is_null() && !validate_app_range(out_ip as usize, 4, 1, true) {
            return PIZZA_ERR_INVALID;
        }
        if !out_port.is_null() && !validate_app_range(out_port as usize, 2, 2, true) {
            return PIZZA_ERR_INVALID;
        }
        let _ = with_kernel(|k| k.poll_once());
        dispatch_sock_op(SockOp::TcpAccept {
            listener,
            out_ip_ptr: out_ip as usize,
            out_port_ptr: out_port as usize,
        })
    })
}

static NET_API: PizzaNetApi = PizzaNetApi {
    version: 3,
    struct_size: size_of::<PizzaNetApi>() as u32,
    status: abi_net_status,
    dns_resolve: abi_net_dns_resolve,
    ping: abi_net_ping,
    http_get_to_file: abi_net_http_get_to_file,
    tcp_connect: abi_net_tcp_connect,
    tcp_send: abi_net_tcp_send,
    tcp_recv: abi_net_tcp_recv,
    tcp_close: abi_net_tcp_close,
    tcp_state: abi_net_tcp_state,
    udp_open: abi_net_udp_open,
    udp_send_to: abi_net_udp_send_to,
    udp_recv_from: abi_net_udp_recv_from,
    udp_close: abi_net_udp_close,
    tcp_listen: abi_net_tcp_listen,
    tcp_accept: abi_net_tcp_accept,
};

// ---------------------------------------------------------------------------
// Instancias estáticas inmutables de las tablas C
// ---------------------------------------------------------------------------

static DISPLAY_API: PizzaDisplayApi = PizzaDisplayApi {
    version: 2,
    struct_size: size_of::<PizzaDisplayApi>() as u32,
    acquire: abi_display_acquire,
    release: abi_display_release,
    surface: abi_display_surface,
    present: abi_display_present,
    set_orientation: abi_display_set_orientation,
    clear: abi_gfx_clear,
    fill_rect: abi_gfx_fill_rect,
    draw_text: abi_gfx_draw_text,
    present_rect: abi_display_present_rect,
    draw_text_bg: abi_gfx_draw_text_bg,
    measure_text: abi_gfx_measure_text,
    blit_rgb565: abi_gfx_blit_rgb565,
};

static INPUT_API: PizzaInputApi = PizzaInputApi {
    version: 1,
    struct_size: size_of::<PizzaInputApi>() as u32,
    poll: abi_input_poll,
    clear: abi_input_clear,
    pending: abi_input_pending,
};

static FS_API: PizzaFsApi = PizzaFsApi {
    version: 3,
    struct_size: size_of::<PizzaFsApi>() as u32,
    open: abi_fs_open,
    open_dir: abi_fs_open_dir,
    read: abi_fs_read,
    write: abi_fs_write,
    seek: abi_fs_seek,
    readdir: abi_fs_readdir,
    stat: abi_fs_stat,
    remove: abi_fs_remove,
    close: abi_fs_close,
    rename: abi_fs_rename,
    mkdir: abi_fs_mkdir,
};

static TELEMETRY_API: PizzaTelemetryApi = PizzaTelemetryApi {
    version: 2,
    struct_size: size_of::<PizzaTelemetryApi>() as u32,
    snapshot: abi_telemetry_snapshot,
    rtc_set: abi_telemetry_rtc_set,
};

static AUDIO_API: PizzaAudioApi = PizzaAudioApi {
    version: 1,
    struct_size: size_of::<PizzaAudioApi>() as u32,
    init: abi_audio_init,
    set_volume: abi_audio_set_volume,
    set_mute: abi_audio_set_mute,
    beep: abi_audio_beep,
    stop: abi_audio_stop,
};

static SMP_API: PizzaSmpApi = PizzaSmpApi {
    version: 1,
    struct_size: size_of::<PizzaSmpApi>() as u32,
    hart_id: abi_smp_hart_id,
    submit: abi_smp_submit,
    wait: abi_smp_wait,
};

static DEVICE_API: PizzaDeviceApi = PizzaDeviceApi {
    version: 1,
    struct_size: size_of::<PizzaDeviceApi>() as u32,
    dev_open: abi_dev_open,
    dev_close: abi_dev_close,
    dev_ioctl: abi_dev_ioctl,
    dev_read: abi_dev_read,
    dev_write: abi_dev_write,
    pin_status: abi_pin_status,
    pin_claim: abi_pin_claim,
    pin_release: abi_pin_release,
};

static ROOT_API: PizzaApi = PizzaApi {
    magic: PIZZA_ABI_MAGIC,
    abi_version: PIZZA_ABI_VERSION,
    struct_size: size_of::<PizzaApi>() as u32,
    _reserved: 0,
    query_interface: abi_query_interface,
    log_write: abi_log_write,
    uptime_ms: abi_uptime_ms,
    uptime_us: abi_uptime_us,
    sleep_ms: abi_sleep_ms,
    yield_kernel: abi_yield_kernel,
    alloc: abi_alloc,
    arena_used: abi_arena_used,
    arena_free: abi_arena_free,
    led_set: abi_led_set,
    backlight_set: abi_backlight_set,
};

/// Puntero a la tabla raíz `PizzaApi` en la página vDSO (4 KiB `-R-X`) que se entrega a `pizza_main` en U-mode.
pub fn root_api() -> *const PizzaApi {
    vdso::root_api_ptr()
}

/// Ejecuta un binario ELF32 RISC-V previamente cargado en `MEDIA_RAW`, bajo `AppExecGuard`
/// con pila aislada en `.bss`, `argv` copiado al tope de `APP_STACK`, watchpoint hardware (`tselect=1`),
/// manejador de excepciones síncronas recuperable (`mtvec`) y preempción hardware (`tselect=2`).
pub fn exec_elf_request(kernel: &mut Kernel, req: runtime::ExecRequest) {
    let name = req.name_str();
    let Some(raw_bytes) = (unsafe { psram::slice_at(req.raw_offset, req.raw_len) }) else {
        console::warn!("exec", "PSRAM no disponible para cargar '/bin/{}'", name);
        return;
    };

    let loaded = match elf::load_elf32_riscv(raw_bytes) {
        Ok(l) => l,
        Err(e) => {
            console::warn!("exec", "ELF invalido '/bin/{}': {:?}", name, e);
            return;
        }
    };

    // Parsear argv[0..argc] en buffers temporales antes de copiarlos al tope de APP_STACK (listo para U-mode PMP)
    const MAX_ARGV: usize = 16;
    let mut str_pool = [0u8; 340];
    let mut arg_offsets = [0usize; MAX_ARGV];

    let n0 = name.len().min(64);
    str_pool[..n0].copy_from_slice(&name.as_bytes()[..n0]);
    str_pool[n0] = 0;
    arg_offsets[0] = 0;
    let mut pool_pos: usize = n0 + 1;

    let mut argc: usize = 1;
    let raw_args = req.args_str().as_bytes();
    let mut i = 0usize;
    while i < raw_args.len() && argc < MAX_ARGV {
        while i < raw_args.len() && raw_args[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= raw_args.len() {
            break;
        }
        let quote = if raw_args[i] == b'"' || raw_args[i] == b'\'' {
            let q = raw_args[i];
            i += 1;
            Some(q)
        } else {
            None
        };
        let start_pool = pool_pos;
        while i < raw_args.len() {
            let b = raw_args[i];
            if let Some(q) = quote {
                if b == q {
                    i += 1;
                    break;
                }
            } else if b.is_ascii_whitespace() {
                break;
            }
            if pool_pos + 1 < str_pool.len() {
                str_pool[pool_pos] = b;
                pool_pos += 1;
            }
            i += 1;
        }
        if pool_pos < str_pool.len() {
            str_pool[pool_pos] = 0;
            pool_pos += 1;
            arg_offsets[argc] = start_pool;
            argc += 1;
        } else {
            break;
        }
    }

    // Pintar stack aislado de 24 KiB en `.bss` con canary y colocar bloque `argv` en su extremo superior
    let (stack_base, stack_end, app_sp_top, argv_ptr_addr, usable_words) = unsafe {
        let base = (&raw mut APP_STACK.words) as *mut u32;
        for idx in 0..APP_STACK_WORDS {
            core::ptr::write_volatile(base.add(idx), APP_STACK_CANARY);
        }
        let s_base = base as usize;
        let s_end = base.add(APP_STACK_WORDS) as usize;

        // Bloque de cadenas NUL-terminadas al tope de APP_STACK (alineado a 4 B)
        let str_bytes_aligned = (pool_pos + 3) & !3usize;
        let str_dst_addr = (s_end - str_bytes_aligned) & !3usize;
        core::ptr::copy_nonoverlapping(str_pool.as_ptr(), str_dst_addr as *mut u8, pool_pos);

        // Tabla de punteros `argv[0..=argc]` (con terminador NULL POSIX) debajo de las cadenas
        let argv_slots = argc + 1;
        let argv_bytes = argv_slots * size_of::<*const u8>();
        let argv_addr = (str_dst_addr - argv_bytes) & !3usize;
        let argv_tbl = argv_addr as *mut *const u8;
        for idx in 0..argc {
            core::ptr::write(argv_tbl.add(idx), (str_dst_addr + arg_offsets[idx]) as *const u8);
        }
        core::ptr::write(argv_tbl.add(argc), core::ptr::null());

        // `app_sp_top` alineado a 16 B estrictamente debajo del bloque `argv`
        let sp_top = argv_addr & !0xFusize;
        let usable_w = (sp_top - s_base) / 4;
        (s_base, s_end, sp_top, argv_addr, usable_w)
    };

    let code_base = psram::app_arena::code_base();
    let heap_base = psram::app_arena::heap_base();
    let pbase = psram::base();
    let shadow_fb_base = if pbase != 0 {
        pbase + psram::map::APP_SHADOW_FB_OFFSET
    } else {
        0
    };
    let vdso_base = vdso::page_base();
    let vdso_size = vdso::page_size();
    if (vdso_base & (vdso::VDSO_PAGE_SIZE - 1)) != 0 || vdso_size != vdso::VDSO_PAGE_SIZE {
        console::error!(
            "exec",
            "vDSO desalineado (base=0x{:08X}, size={}) — abortando ejecucion",
            vdso_base,
            vdso_size,
        );
        return;
    }

    // Registrar los despachadores `ecall` de Core 0 y Core 1 antes de pasar a U-mode
    vdso::init();

    let rw_min = if loaded.rw_min < loaded.rw_max {
        loaded.rw_min
    } else {
        loaded.load_min
    };
    let rw_max = if loaded.rw_min < loaded.rw_max {
        loaded.rw_max
    } else {
        loaded.load_max
    };

    set_app_mem_map(AppMemMap {
        active: true,
        load_min: loaded.load_min,
        load_max: loaded.load_max,
        exec_min: loaded.exec_min,
        exec_max: loaded.exec_max,
        rw_min,
        rw_max,
        stack_guard_end: stack_base + APP_STACK_GUARD_BYTES,
        stack_usable_top: app_sp_top,
        stack_end,
    });

    let pmp_regions = app_guard::UmodePmpRegions {
        load_min: loaded.load_min,
        load_max: loaded.load_max,
        ro_min: loaded.ro_min,
        ro_max: loaded.ro_max,
        rw_min: loaded.rw_min,
        rw_max: loaded.rw_max,
        has_wx_split: loaded.has_wx_split,
        heap_base,
        heap_size: psram::map::APP_HEAP_MAX,
        stack_guard_end: stack_base + APP_STACK_GUARD_BYTES,
        stack_end,
        vdso_base,
        vdso_size,
        shadow_fb_base,
        shadow_fb_size: 2 * 1024 * 1024, // 2 MiB exacto NAPOT (24..26 MiB en PSRAM)
    };

    let wp_armed = app_guard::arm_umode_guards(
        &pmp_regions,
        stack_base,
        APP_STACK_GUARD_BYTES,
        code_base,
        psram::map::APP_CODE_MAX,
    );

    console::info!(
        "exec",
        "Ejecutando '/bin/{}' en U-mode + PMP (argc={}, entry=0x{:08X}, segs={}, 0x{:08X}..0x{:08X}, {} B, W^X={}, wp={})",
        name,
        argc,
        loaded.entry_addr,
        loaded.segments,
        loaded.load_min,
        loaded.load_max,
        loaded.load_max.saturating_sub(loaded.load_min),
        if loaded.has_wx_split { "SI" } else { "NO" },
        if wp_armed { "HW" } else { "SW" },
    );

    let t0 = system::uptime_ms();
    let guard = AppExecGuard::enter(kernel);
    APP_JMP_ACTIVE.store(true, Ordering::Release);
    let rc = unsafe {
        app_guard::run_umode_trampoline(
            loaded.entry_addr,
            root_api() as usize,
            argc as i32,
            argv_ptr_addr,
            app_sp_top,
            vdso::exit_trampoline_addr(),
        )
    };
    APP_JMP_ACTIVE.store(false, Ordering::Release);
    let abort_reason = timer::app_abort_reason();
    let fault_info = app_guard::take_fault_info();
    // `drop(guard)` desarma `tselect=1`, restaura `mtvec`/`mtvt`/PMP ROM, preempciona y drena Core 1 y libera todos los recursos
    drop(guard);
    log_pending_core1_fault(name);

    // Medir pico real de stack debajo del bloque `argv` y verificar la zona roja (256 B inferiores)
    let first_dirty = unsafe {
        let base = (&raw const APP_STACK.words) as *const u32;
        let mut idx = usable_words;
        for w in 0..usable_words {
            if core::ptr::read_volatile(base.add(w)) != APP_STACK_CANARY {
                idx = w;
                break;
            }
        }
        idx
    };
    let stack_total = usable_words * 4;
    let stack_peak = usable_words.saturating_sub(first_dirty) * 4;
    let elapsed_ms = system::uptime_ms().saturating_sub(t0);

    if first_dirty < APP_STACK_GUARD_WORDS {
        console::warn!(
            "exec",
            "ALERTA STACK CANARY: '/bin/{}' toco la zona roja ({}/{} B)!",
            name,
            stack_peak,
            stack_total,
        );
    }

    if abort_reason != timer::ABORT_NONE {
        let why = match abort_reason {
            timer::ABORT_WATCHDOG => "watchdog (>4.5 s sin cooperar)",
            timer::ABORT_USB => "rescate COM4 (3x Ctrl+C)",
            timer::ABORT_POWER => "boton POWER (>=1.5 s)",
            _ => "desconocido",
        };
        if let Some(f) = fault_info {
            console::warn!(
                "exec",
                "'/bin/{}' abortado por preempción HW sin reiniciar (motivo: {}, PC=0x{:08X}, SP=0x{:08X}, {} ms, stack={}/{} B)",
                name,
                why,
                f.mepc,
                f.sp,
                elapsed_ms,
                stack_peak,
                stack_total,
            );
        } else {
            console::warn!(
                "exec",
                "'/bin/{}' abortado limpiamente sin reiniciar (motivo: {}, {} ms, stack={}/{} B)",
                name,
                why,
                elapsed_ms,
                stack_peak,
                stack_total,
            );
        }
    } else if let Some(f) = fault_info {
        let cause = f.mcause & 0xFFF;
        let is_stack_guard = matches!(cause, 3 | 5 | 7)
            && (f.mtval as usize) >= stack_base
            && (f.mtval as usize) < stack_base + APP_STACK_GUARD_BYTES;
        if is_stack_guard {
            console::error!(
                "exec",
                "FAULT STACK OVERFLOW (PMP/Watchpoint, mcause={}) en '/bin/{}' — recuperado sin reiniciar | mepc=0x{:08X} mtval=0x{:08X} sp=0x{:08X} ra=0x{:08X} ({} ms)",
                cause,
                name,
                f.mepc,
                f.mtval,
                f.sp,
                f.ra,
                elapsed_ms,
            );
        } else {
            console::error!(
                "exec",
                "FAULT U-MODE ({}, mcause={}) en '/bin/{}' — recuperado sin reiniciar | mepc=0x{:08X} mtval=0x{:08X} sp=0x{:08X} ra=0x{:08X} ({} ms)",
                app_guard::exception_name(f.mcause),
                cause,
                name,
                f.mepc,
                f.mtval,
                f.sp,
                f.ra,
                elapsed_ms,
            );
        }
    } else {
        console::info!(
            "exec",
            "'/bin/{}' termino con codigo {} ({} ms, stack={}/{} B)",
            name,
            rc,
            elapsed_ms,
            stack_peak,
            stack_total,
        );
    }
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
