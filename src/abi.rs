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

use core::cell::RefCell;
use core::ffi::c_void;
use core::mem::size_of;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use critical_section::Mutex;

use crate::gfx::{Canvas, Color, PANEL_H, PANEL_W};
use alloc::boxed::Box;

use crate::kernel::{
    AudioCommand, CompositorCommand, DisplayCommand, Event, ExpanderCommand, FsCommand, FsStr,
    Kernel, LedAction, LedColor, NetCommand, Orientation, WgetRequest,
    runtime::{
        self, AppSurface, FdDirOut, FdOp, FdStatOut, InputEvent, NetInfo, SockOp, TelemetrySnapshot,
    },
};
use crate::platform::{
    console,
    psram::app_arena,
    smp::{self, Core1Job},
    system,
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

// Identificadores estables de interfaces consultables por `query_interface`
pub const IFACE_DISPLAY: u32 = 0x0001;
pub const IFACE_INPUT: u32 = 0x0002;
pub const IFACE_FS: u32 = 0x0003;
pub const IFACE_TELEMETRY: u32 = 0x0004;
pub const IFACE_AUDIO: u32 = 0x0005;
pub const IFACE_SMP: u32 = 0x0006;
pub const IFACE_DEVICE: u32 = 0x0007;
pub const IFACE_NET: u32 = 0x0008; // Red síncrona + sockets TCP/UDP (v2)

// Estados de socket TCP (`IFACE_NET` v2)
pub const PIZZA_TCP_CLOSED: i32 = crate::net::TCP_STATE_CLOSED;
pub const PIZZA_TCP_CONNECTING: i32 = crate::net::TCP_STATE_CONNECTING;
pub const PIZZA_TCP_ESTABLISHED: i32 = crate::net::TCP_STATE_ESTABLISHED;
pub const PIZZA_TCP_CLOSE_WAIT: i32 = crate::net::TCP_STATE_CLOSE_WAIT;
pub const PIZZA_TCP_CLOSING: i32 = crate::net::TCP_STATE_CLOSING;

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
}

#[repr(C)]
pub struct PizzaTelemetryApi {
    pub version: u32,
    pub struct_size: u32,
    pub snapshot: extern "C" fn(out_snap: *mut TelemetrySnapshot) -> i32,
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

/// Libera todos los pines reclamados por la app actual (se invoca automáticamente al salir).
pub fn release_all_app_pins() {
    critical_section::with(|cs| {
        let mut pins = PIN_OWNERS.borrow_ref_mut(cs);
        for p in pins.iter_mut() {
            if *p == PIN_OWNER_APP {
                *p = PIN_FREE;
            }
        }
    });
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
    pub close_all: fn(),
}

static FS_BACKEND: Mutex<RefCell<Option<FsBackend>>> = Mutex::new(RefCell::new(None));
static ACTIVE_KERNEL: AtomicUsize = AtomicUsize::new(0);
static LAST_PUMP_MS: AtomicU32 = AtomicU32::new(0);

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

/// Guardia RAII que activa el contexto de ejecución de un binario `/bin` sobre `Kernel`.
/// Al hacer `Drop`, libera pines de app, cierra `fd` huérfanos, resetea arena PSRAM y sale de `ActiveView::App`.
pub struct AppExecGuard {
    _private: (),
}

impl AppExecGuard {
    pub fn enter(kernel: &mut Kernel) -> Self {
        app_arena::reset();
        ACTIVE_KERNEL.store((kernel as *mut Kernel) as usize, Ordering::Release);
        Self { _private: () }
    }
}

impl Drop for AppExecGuard {
    fn drop(&mut self) {
        if let Some(fs) = critical_section::with(|cs| *FS_BACKEND.borrow_ref(cs)) {
            (fs.close_all)();
        }
        let _ = dispatch_sock_op(SockOp::CloseAll);
        close_all_devices();
        release_all_app_pins();
        if runtime::display::is_app_active() {
            emit_and_dispatch(Event::Compositor(CompositorCommand::ExitApp));
        }
        app_arena::reset();
        ACTIVE_KERNEL.store(0, Ordering::Release);
    }
}

fn with_kernel<R>(f: impl FnOnce(&mut Kernel) -> R) -> Option<R> {
    let ptr = ACTIVE_KERNEL.load(Ordering::Acquire) as *mut Kernel;
    if ptr.is_null() {
        return None;
    }
    Some(f(unsafe { &mut *ptr }))
}

fn emit_and_dispatch(ev: Event) -> i32 {
    match with_kernel(|k| {
        k.emit(ev);
        k.dispatch_pending();
    }) {
        Some(()) => PIZZA_OK,
        None => PIZZA_ERR_NOT_READY,
    }
}

// ---------------------------------------------------------------------------
// Implementaciones `extern "C"` de la vtable raíz y sub-interfaces
// ---------------------------------------------------------------------------

unsafe fn slice_from_c<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(ptr, len) })
}

unsafe fn slice_mut_from_c<'a>(ptr: *mut u8, len: usize) -> Option<&'a mut [u8]> {
    if len == 0 {
        return Some(&mut []);
    }
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts_mut(ptr, len) })
}

extern "C" fn abi_query_interface(iface_id: u32, min_version: u32) -> *const c_void {
    match iface_id {
        IFACE_DISPLAY if min_version <= DISPLAY_API.version => {
            (&raw const DISPLAY_API) as *const c_void
        }
        IFACE_INPUT if min_version <= INPUT_API.version => (&raw const INPUT_API) as *const c_void,
        IFACE_FS if min_version <= FS_API.version => (&raw const FS_API) as *const c_void,
        IFACE_TELEMETRY if min_version <= TELEMETRY_API.version => {
            (&raw const TELEMETRY_API) as *const c_void
        }
        IFACE_AUDIO if min_version <= AUDIO_API.version => (&raw const AUDIO_API) as *const c_void,
        IFACE_SMP if min_version <= SMP_API.version => (&raw const SMP_API) as *const c_void,
        IFACE_DEVICE if min_version <= DEVICE_API.version => {
            (&raw const DEVICE_API) as *const c_void
        }
        IFACE_NET if min_version <= NET_API.version => (&raw const NET_API) as *const c_void,
        _ => critical_section::with(|cs| {
            let list = EXTRA_IFACES.borrow_ref(cs);
            for slot in list.iter() {
                if slot.id == iface_id && slot.version >= min_version && slot.ptr_addr != 0 {
                    return slot.ptr_addr as *const c_void;
                }
            }
            core::ptr::null()
        }),
    }
}

extern "C" fn abi_log_write(
    level: u32,
    tag_ptr: *const u8,
    tag_len: usize,
    msg_ptr: *const u8,
    msg_len: usize,
) {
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
}

extern "C" fn abi_uptime_ms() -> u64 {
    system::uptime_ms()
}

extern "C" fn abi_uptime_us() -> u64 {
    system::uptime_us()
}

extern "C" fn abi_yield_kernel() {
    let _ = with_kernel(|k| {
        k.poll_once();
    });
}

extern "C" fn abi_sleep_ms(ms: u32) {
    let start = system::uptime_ms();
    let target = u64::from(ms);
    while system::uptime_ms().saturating_sub(start) < target {
        let processed = with_kernel(|k| k.poll_once()).unwrap_or(false);
        if !processed {
            core::hint::spin_loop();
        }
    }
}

extern "C" fn abi_alloc(size: usize, align: usize) -> *mut u8 {
    app_arena::alloc(size, align)
}

extern "C" fn abi_arena_used() -> usize {
    app_arena::used()
}

extern "C" fn abi_arena_free() -> usize {
    app_arena::free()
}

extern "C" fn abi_led_set(color_code: u32) -> i32 {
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
}

extern "C" fn abi_backlight_set(on: u8) -> i32 {
    emit_and_dispatch(Event::Expander(ExpanderCommand::Backlight(on != 0)))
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

extern "C" fn abi_display_acquire(out_surface: *mut AppSurface) -> i32 {
    let rc = emit_and_dispatch(Event::Compositor(CompositorCommand::EnterApp));
    if rc != PIZZA_OK {
        return rc;
    }
    let surf = runtime::display::surface();
    if surf.ready == 0 || surf.fb_ptr.is_null() {
        return PIZZA_ERR_NOT_READY;
    }
    if !out_surface.is_null() {
        unsafe { *out_surface = surf };
    }
    PIZZA_OK
}

extern "C" fn abi_display_release() -> i32 {
    emit_and_dispatch(Event::Compositor(CompositorCommand::ExitApp))
}

extern "C" fn abi_display_surface(out_surface: *mut AppSurface) -> i32 {
    if out_surface.is_null() {
        return PIZZA_ERR_INVALID;
    }
    let surf = runtime::display::surface();
    if surf.ready == 0 || surf.fb_ptr.is_null() {
        return PIZZA_ERR_NOT_READY;
    }
    unsafe { *out_surface = surf };
    PIZZA_OK
}

extern "C" fn abi_display_present(dirty_offset: u32, dirty_len: u32) -> i32 {
    if !runtime::display::is_app_active() {
        return PIZZA_ERR_NO_PERM;
    }
    let rc = emit_and_dispatch(Event::Display(DisplayCommand::AppPresent {
        dirty_offset,
        dirty_len,
    }));
    pump_kernel_throttled();
    rc
}

extern "C" fn abi_display_set_orientation(orient: u8) -> i32 {
    let Some(o) = code_to_orient(orient) else {
        return PIZZA_ERR_INVALID;
    };
    emit_and_dispatch(Event::Compositor(CompositorCommand::SetOrientation(o)))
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

extern "C" fn abi_gfx_clear(r: u8, g: u8, b: u8) -> i32 {
    with_app_canvas(|c| c.clear(Color::rgb(r, g, b)))
}

extern "C" fn abi_gfx_fill_rect(x: i32, y: i32, w: i32, h: i32, r: u8, g: u8, b: u8) -> i32 {
    with_app_canvas(|c| c.fill_rect(x, y, w, h, Color::rgb(r, g, b)))
}

extern "C" fn abi_gfx_draw_text(
    x: i32,
    y: i32,
    text_ptr: *const u8,
    text_len: usize,
    scale: i32,
    r: u8,
    g: u8,
    b: u8,
) -> i32 {
    let Some(bytes) = (unsafe { slice_from_c(text_ptr, text_len) }) else {
        return PIZZA_ERR_INVALID;
    };
    let Ok(s) = core::str::from_utf8(bytes) else {
        return PIZZA_ERR_INVALID;
    };
    let sc = scale.clamp(1, 8);
    with_app_canvas(|c| c.draw_text(x, y, s, sc, Color::rgb(r, g, b), None))
}

// --- Input ---

extern "C" fn abi_input_poll(out_ev: *mut InputEvent) -> i32 {
    if out_ev.is_null() {
        return PIZZA_ERR_INVALID;
    }
    let _ = with_kernel(|k| {
        k.poll_once();
    });
    match runtime::input::pop() {
        Some(ev) => {
            unsafe { *out_ev = ev };
            1
        }
        None => 0,
    }
}

extern "C" fn abi_input_clear() {
    runtime::input::clear();
}

extern "C" fn abi_input_pending() -> u32 {
    runtime::input::pending() as u32
}

// --- FS (delegado a `FS_BACKEND`) ---

fn get_fs() -> Option<FsBackend> {
    critical_section::with(|cs| *FS_BACKEND.borrow_ref(cs))
}

extern "C" fn abi_fs_open(path_ptr: *const u8, path_len: usize, mode: u32) -> i32 {
    let Some(fs) = get_fs() else {
        return PIZZA_ERR_NOT_READY;
    };
    let Some(path) =
        unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
    else {
        return PIZZA_ERR_INVALID;
    };
    (fs.open)(path, mode)
}

extern "C" fn abi_fs_open_dir(path_ptr: *const u8, path_len: usize) -> i32 {
    let Some(fs) = get_fs() else {
        return PIZZA_ERR_NOT_READY;
    };
    let Some(path) =
        unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
    else {
        return PIZZA_ERR_INVALID;
    };
    (fs.open_dir)(path)
}

extern "C" fn abi_fs_read(fd: i32, out_ptr: *mut u8, out_len: usize) -> i32 {
    let Some(fs) = get_fs() else {
        return PIZZA_ERR_NOT_READY;
    };
    let Some(out) = (unsafe { slice_mut_from_c(out_ptr, out_len) }) else {
        return PIZZA_ERR_INVALID;
    };
    (fs.read)(fd, out)
}

extern "C" fn abi_fs_write(fd: i32, data_ptr: *const u8, data_len: usize) -> i32 {
    let Some(fs) = get_fs() else {
        return PIZZA_ERR_NOT_READY;
    };
    let Some(data) = (unsafe { slice_from_c(data_ptr, data_len) }) else {
        return PIZZA_ERR_INVALID;
    };
    (fs.write)(fd, data)
}

extern "C" fn abi_fs_seek(fd: i32, offset: i32, whence: u32) -> i32 {
    let Some(fs) = get_fs() else {
        return PIZZA_ERR_NOT_READY;
    };
    (fs.seek)(fd, offset, whence)
}

extern "C" fn abi_fs_readdir(fd: i32, out_entry: *mut PizzaDirEntry) -> i32 {
    let Some(fs) = get_fs() else {
        return PIZZA_ERR_NOT_READY;
    };
    if out_entry.is_null() {
        return PIZZA_ERR_INVALID;
    }
    (fs.readdir)(fd, unsafe { &mut *out_entry })
}

extern "C" fn abi_fs_stat(
    path_ptr: *const u8,
    path_len: usize,
    out_stat: *mut PizzaFileStat,
) -> i32 {
    let Some(fs) = get_fs() else {
        return PIZZA_ERR_NOT_READY;
    };
    if out_stat.is_null() {
        return PIZZA_ERR_INVALID;
    }
    let Some(path) =
        unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
    else {
        return PIZZA_ERR_INVALID;
    };
    (fs.stat)(path, unsafe { &mut *out_stat })
}

extern "C" fn abi_fs_remove(path_ptr: *const u8, path_len: usize) -> i32 {
    let Some(fs) = get_fs() else {
        return PIZZA_ERR_NOT_READY;
    };
    let Some(path) =
        unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
    else {
        return PIZZA_ERR_INVALID;
    };
    (fs.remove)(path)
}

extern "C" fn abi_fs_close(fd: i32) -> i32 {
    let Some(fs) = get_fs() else {
        return PIZZA_ERR_NOT_READY;
    };
    (fs.close)(fd)
}

// --- Telemetry ---

extern "C" fn abi_telemetry_snapshot(out_snap: *mut TelemetrySnapshot) -> i32 {
    if out_snap.is_null() {
        return PIZZA_ERR_INVALID;
    }
    unsafe { *out_snap = runtime::telemetry::snapshot() };
    PIZZA_OK
}

// --- Audio ---

extern "C" fn abi_audio_init() -> i32 {
    emit_and_dispatch(Event::Audio(AudioCommand::Init))
}

extern "C" fn abi_audio_set_volume(pct: u8) -> i32 {
    emit_and_dispatch(Event::Audio(AudioCommand::Volume(pct.min(100))))
}

extern "C" fn abi_audio_set_mute(muted: u8) -> i32 {
    emit_and_dispatch(Event::Audio(AudioCommand::Mute(muted != 0)))
}

extern "C" fn abi_audio_beep(freq_hz: u16, duration_ms: u16) -> i32 {
    emit_and_dispatch(Event::Audio(AudioCommand::Beep {
        freq_hz,
        duration_ms,
    }))
}

extern "C" fn abi_audio_stop() -> i32 {
    emit_and_dispatch(Event::Audio(AudioCommand::Stop))
}

// --- SMP (Core 1) ---

fn c_core1_trampoline(args: [usize; 4]) -> u32 {
    let func_addr = args[0];
    if func_addr == 0 {
        return 0;
    }
    let f: PizzaCore1Fn = unsafe { core::mem::transmute(func_addr) };
    unsafe { f(args[1], args[2], args[3]) }
}

extern "C" fn abi_smp_hart_id() -> u32 {
    smp::hart_id()
}

extern "C" fn abi_smp_submit(func: PizzaCore1Fn, a0: usize, a1: usize, a2: usize) -> i32 {
    let addr = func as usize;
    if addr == 0 {
        return PIZZA_ERR_INVALID;
    }
    match smp::submit_fn(Core1Job::Custom, c_core1_trampoline, [addr, a0, a1, a2], false) {
        Some(seq) => seq as i32,
        None => PIZZA_ERR_BUSY,
    }
}

extern "C" fn abi_smp_wait(seq: u32, timeout_ms: u32, out_val: *mut u32) -> i32 {
    match smp::wait_seq(seq, u64::from(timeout_ms)) {
        Some(val) => {
            if !out_val.is_null() {
                unsafe { *out_val = val };
            }
            PIZZA_OK
        }
        None => PIZZA_ERR_NOT_READY,
    }
}

// --- Devices & Pins ---

extern "C" fn abi_dev_open(name_ptr: *const u8, name_len: usize) -> i32 {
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
}

extern "C" fn abi_dev_close(handle: i32) -> i32 {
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
}

extern "C" fn abi_dev_ioctl(handle: i32, cmd: u32, arg_ptr: *mut u8, arg_len: usize) -> i32 {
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
}

extern "C" fn abi_dev_read(handle: i32, out_ptr: *mut u8, out_len: usize) -> i32 {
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
}

extern "C" fn abi_dev_write(handle: i32, data_ptr: *const u8, data_len: usize) -> i32 {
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
}

extern "C" fn abi_pin_status(gpio: u32) -> i32 {
    let g = gpio as usize;
    if g >= MAX_GPIOS {
        return PIZZA_ERR_INVALID;
    }
    critical_section::with(|cs| i32::from(PIN_OWNERS.borrow_ref(cs)[g]))
}

extern "C" fn abi_pin_claim(gpio: u32) -> i32 {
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
}

extern "C" fn abi_pin_release(gpio: u32) -> i32 {
    let g = gpio as usize;
    if g >= MAX_GPIOS {
        return PIZZA_ERR_INVALID;
    }
    critical_section::with(|cs| {
        let mut pins = PIN_OWNERS.borrow_ref_mut(cs);
        if pins[g] == PIN_OWNER_APP {
            pins[g] = PIN_FREE;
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

extern "C" fn abi_net_status(out_info: *mut NetInfo) -> i32 {
    if out_info.is_null() {
        return PIZZA_ERR_INVALID;
    }
    unsafe { *out_info = runtime::net::info() };
    PIZZA_OK
}

extern "C" fn abi_net_dns_resolve(
    host_ptr: *const u8,
    host_len: usize,
    timeout_ms: u32,
    out_ip: *mut u8,
) -> i32 {
    if out_ip.is_null() {
        return PIZZA_ERR_INVALID;
    }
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
            unsafe { core::ptr::copy_nonoverlapping(ip.as_ptr(), out_ip, 4) };
            PIZZA_OK
        }
        Some(None) => PIZZA_ERR_NOT_FOUND,
        None => PIZZA_ERR_NOT_READY,
    }
}

extern "C" fn abi_net_ping(ip_ptr: *const u8, timeout_ms: u32) -> i32 {
    if ip_ptr.is_null() {
        return PIZZA_ERR_INVALID;
    }
    if runtime::net::info().bound == 0 {
        return PIZZA_ERR_NOT_READY;
    }
    let ip = unsafe { [*ip_ptr, *ip_ptr.add(1), *ip_ptr.add(2), *ip_ptr.add(3)] };
    runtime::net::begin_ping();
    let rc = emit_and_dispatch(Event::Net(NetCommand::Ping(ip)));
    if rc != PIZZA_OK {
        return rc;
    }
    match poll_until(timeout_ms, runtime::net::take_ping) {
        Some(rtt) => rtt as i32,
        None => PIZZA_ERR_NOT_READY,
    }
}

extern "C" fn abi_net_http_get_to_file(
    url_ptr: *const u8,
    url_len: usize,
    dst_ptr: *const u8,
    dst_len: usize,
    timeout_ms: u32,
) -> i32 {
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
    let Ok((host, port, url_path, dst_path)) = crate::net::parse_wget_args(url, dst)
    else {
        return PIZZA_ERR_INVALID;
    };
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
        None => PIZZA_ERR_NOT_READY,
    }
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

extern "C" fn abi_net_tcp_connect(ip_ptr: *const u8, port: u16, timeout_ms: u32) -> i32 {
    if ip_ptr.is_null() || port == 0 {
        return PIZZA_ERR_INVALID;
    }
    if runtime::net::info().bound == 0 {
        return PIZZA_ERR_NOT_READY;
    }
    let ip = unsafe { [*ip_ptr, *ip_ptr.add(1), *ip_ptr.add(2), *ip_ptr.add(3)] };
    let sock = dispatch_sock_op(SockOp::TcpConnect { ip, port });
    if sock < 0 || timeout_ms == 0 {
        return sock;
    }
    match poll_until(timeout_ms, || {
        match dispatch_sock_op(SockOp::TcpState { sock }) {
            PIZZA_TCP_ESTABLISHED => Some(Ok(sock)),
            PIZZA_TCP_CLOSED | PIZZA_TCP_CLOSE_WAIT | PIZZA_TCP_CLOSING => Some(Err(PIZZA_ERR_IO)),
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
}

extern "C" fn abi_net_tcp_send(sock: i32, data_ptr: *const u8, data_len: usize) -> i32 {
    if data_len > 0 && data_ptr.is_null() {
        return PIZZA_ERR_INVALID;
    }
    let _ = with_kernel(|k| k.poll_once());
    dispatch_sock_op(SockOp::TcpSend {
        sock,
        data_ptr: data_ptr as usize,
        data_len,
    })
}

extern "C" fn abi_net_tcp_recv(sock: i32, out_ptr: *mut u8, out_len: usize) -> i32 {
    if out_len > 0 && out_ptr.is_null() {
        return PIZZA_ERR_INVALID;
    }
    let _ = with_kernel(|k| k.poll_once());
    dispatch_sock_op(SockOp::TcpRecv {
        sock,
        out_ptr: out_ptr as usize,
        out_len,
    })
}

extern "C" fn abi_net_tcp_close(sock: i32) -> i32 {
    dispatch_sock_op(SockOp::TcpClose { sock })
}

extern "C" fn abi_net_tcp_state(sock: i32) -> i32 {
    let _ = with_kernel(|k| k.poll_once());
    dispatch_sock_op(SockOp::TcpState { sock })
}

extern "C" fn abi_net_udp_open(local_port: u16) -> i32 {
    if runtime::net::info().bound == 0 {
        return PIZZA_ERR_NOT_READY;
    }
    dispatch_sock_op(SockOp::UdpOpen { local_port })
}

extern "C" fn abi_net_udp_send_to(
    sock: i32,
    ip_ptr: *const u8,
    port: u16,
    data_ptr: *const u8,
    data_len: usize,
) -> i32 {
    if ip_ptr.is_null() || port == 0 || (data_len > 0 && data_ptr.is_null()) {
        return PIZZA_ERR_INVALID;
    }
    if runtime::net::info().bound == 0 {
        return PIZZA_ERR_NOT_READY;
    }
    let ip = unsafe { [*ip_ptr, *ip_ptr.add(1), *ip_ptr.add(2), *ip_ptr.add(3)] };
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
}

extern "C" fn abi_net_udp_recv_from(
    sock: i32,
    out_ptr: *mut u8,
    out_len: usize,
    out_ip: *mut u8,
    out_port: *mut u16,
) -> i32 {
    if out_len > 0 && out_ptr.is_null() {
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
}

extern "C" fn abi_net_udp_close(sock: i32) -> i32 {
    dispatch_sock_op(SockOp::UdpClose { sock })
}

static NET_API: PizzaNetApi = PizzaNetApi {
    version: 2,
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
};

// ---------------------------------------------------------------------------
// Instancias estáticas inmutables de las tablas C
// ---------------------------------------------------------------------------

static DISPLAY_API: PizzaDisplayApi = PizzaDisplayApi {
    version: 1,
    struct_size: size_of::<PizzaDisplayApi>() as u32,
    acquire: abi_display_acquire,
    release: abi_display_release,
    surface: abi_display_surface,
    present: abi_display_present,
    set_orientation: abi_display_set_orientation,
    clear: abi_gfx_clear,
    fill_rect: abi_gfx_fill_rect,
    draw_text: abi_gfx_draw_text,
};

static INPUT_API: PizzaInputApi = PizzaInputApi {
    version: 1,
    struct_size: size_of::<PizzaInputApi>() as u32,
    poll: abi_input_poll,
    clear: abi_input_clear,
    pending: abi_input_pending,
};

static FS_API: PizzaFsApi = PizzaFsApi {
    version: 1,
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
};

static TELEMETRY_API: PizzaTelemetryApi = PizzaTelemetryApi {
    version: 1,
    struct_size: size_of::<PizzaTelemetryApi>() as u32,
    snapshot: abi_telemetry_snapshot,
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

/// Puntero a la tabla raíz `PizzaApi` que el loader entrega a `pizza_main`.
pub fn root_api() -> *const PizzaApi {
    &raw const ROOT_API
}

/// Ejecuta un binario ELF32 RISC-V previamente cargado en `MEDIA_RAW`, bajo `AppExecGuard`.
pub fn exec_elf_request(kernel: &mut Kernel, req: runtime::ExecRequest) {
    let name = req.name_str();
    let Some(raw_bytes) = (unsafe { crate::platform::psram::slice_at(req.raw_offset, req.raw_len) })
    else {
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

    // Preparar argv[0..argc] terminados en NUL (soporta comillas simples y dobles)
    const MAX_ARGV: usize = 16;
    let mut arg0 = [0u8; 65];
    let n0 = name.len().min(64);
    arg0[..n0].copy_from_slice(&name.as_bytes()[..n0]);

    let mut arg_pool = [0u8; 272];
    let mut arg_offsets = [0usize; MAX_ARGV];
    let mut argc: usize = 1;
    let mut pool_pos: usize = 0;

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
            if pool_pos + 1 < arg_pool.len() {
                arg_pool[pool_pos] = b;
                pool_pos += 1;
            }
            i += 1;
        }
        if pool_pos < arg_pool.len() {
            arg_pool[pool_pos] = 0;
            pool_pos += 1;
            arg_offsets[argc] = start_pool;
            argc += 1;
        } else {
            break;
        }
    }

    let mut argv: [*const u8; MAX_ARGV] = [core::ptr::null(); MAX_ARGV];
    argv[0] = arg0.as_ptr();
    for idx in 1..argc {
        argv[idx] = unsafe { arg_pool.as_ptr().add(arg_offsets[idx]) };
    }

    console::info!(
        "exec",
        "Ejecutando '/bin/{}' (argc={}, entry=0x{:08X}, segs={}, 0x{:08X}..0x{:08X}, {} B)",
        name,
        argc,
        loaded.entry_addr,
        loaded.segments,
        loaded.load_min,
        loaded.load_max,
        loaded.load_max.saturating_sub(loaded.load_min),
    );

    let t0 = system::uptime_ms();
    let guard = AppExecGuard::enter(kernel);
    let rc = unsafe { (loaded.entry)(root_api(), argc as i32, argv.as_ptr()) };
    drop(guard);

    console::info!(
        "exec",
        "'/bin/{}' termino con codigo {} ({} ms)",
        name,
        rc,
        system::uptime_ms().saturating_sub(t0),
    );
}

fn dispatch_fd_op(op: FdOp) -> i32 {
    runtime::fs_sync::set_req(op);
    let rc = emit_and_dispatch(Event::Fs(Box::new(FsCommand::FdSync)));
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

fn fs_be_close_all() {
    let _ = dispatch_fd_op(FdOp::CloseAll);
}

/// Conecta `PizzaFsApi` con `FdTable` en `drivers/sd.rs` a través de `FsCommand::FdSync`.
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
        close_all: fs_be_close_all,
    });
}
