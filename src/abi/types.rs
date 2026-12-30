//! Constantes ABI v1 y definiciones de vtables #[repr(C)] congeladas.

use core::ffi::c_void;

use crate::kernel::runtime::{
    AppSurface, FdDirOut, FdStatOut, InputEvent, NetInfo, TelemetrySnapshot,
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
    // --- Extensión append-only v3 (Fase 38: escalado PPA SRM para juegos / emuladores) ---
    pub blit_rgb565_scaled: extern "C" fn(
        dst_x: i32,
        dst_y: i32,
        dst_w: i32,
        dst_h: i32,
        src_ptr: *const u16,
        src_w: u16,
        src_h: u16,
        src_stride_px: u16,
    ) -> i32,
    pub present_scaled_rgb565: extern "C" fn(
        src_ptr: *const u16,
        src_w: u16,
        src_h: u16,
        src_stride_px: u16,
        flags: u32,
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
    // --- Extensión append-only v2 (Fase 38: streaming PCM no bloqueante sobre I2S0 GDMA) ---
    pub pcm_open: extern "C" fn(sample_rate_hz: u32, channels: u8, bits: u8) -> i32,
    pub pcm_write: extern "C" fn(data_ptr: *const u8, data_len: usize) -> i32,
    pub pcm_queued: extern "C" fn() -> i32,
    pub pcm_close: extern "C" fn() -> i32,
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

