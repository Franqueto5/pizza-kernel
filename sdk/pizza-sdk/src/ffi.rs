//! Definiciones FFI exactas de **PizzaOS Native ABI v1** (`v0.3`).
//!
//! Mantiene paridad 1-a-1 con `src/abi.rs`, `src/abi/contract.rs` y `sdk/pizza_api.h`,
//! con aserciones en tiempo de compilación para `riscv32` (`target_pointer_width = "32"`).

use core::ffi::c_void;
#[cfg(target_pointer_width = "32")]
use core::mem::{align_of, offset_of, size_of};

pub const PIZZA_ABI_MAGIC: u32 = 0x505A_4131; // "PZA1"
pub const PIZZA_ABI_VERSION: u32 = 1;

// Códigos de retorno estándar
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

// IDs de sub-interfaces
pub const IFACE_DISPLAY: u32 = 0x0001;
pub const IFACE_INPUT: u32 = 0x0002;
pub const IFACE_FS: u32 = 0x0003;
pub const IFACE_TELEMETRY: u32 = 0x0004;
pub const IFACE_AUDIO: u32 = 0x0005;
pub const IFACE_SMP: u32 = 0x0006;
pub const IFACE_DEVICE: u32 = 0x0007;
pub const IFACE_NET: u32 = 0x0008;
pub const IFACE_VENDOR_BASE: u32 = 0x8000;

// Niveles de log
pub const LOG_INFO: u32 = 0;
pub const LOG_WARN: u32 = 1;
pub const LOG_ERROR: u32 = 2;

// Colores LED RGB
pub const LED_OFF: u32 = 0;
pub const LED_RED: u32 = 1;
pub const LED_GREEN: u32 = 2;
pub const LED_BLUE: u32 = 3;
pub const LED_YELLOW: u32 = 4;
pub const LED_CYAN: u32 = 5;
pub const LED_MAGENTA: u32 = 6;
pub const LED_WHITE: u32 = 7;

// Orientaciones lógicas
pub const ORIENT_0: u8 = 0;
pub const ORIENT_90: u8 = 1;
pub const ORIENT_180: u8 = 2;
pub const ORIENT_270: u8 = 3;

// Flags para Display::present_scaled_rgb565 (IFACE_DISPLAY v3)
pub const PRESENT_SCALE_FIT: u32 = 0;
pub const PRESENT_SCALE_STRETCH: u32 = 1;

// Tipos de eventos de entrada
pub const INPUT_NONE: u32 = 0;
pub const INPUT_TOUCH_DOWN: u32 = 1;
pub const INPUT_TOUCH_MOVE: u32 = 2;
pub const INPUT_TOUCH_UP: u32 = 3;
pub const INPUT_KEY_BYTE: u32 = 4;
pub const INPUT_POWER_BTN: u32 = 5;

// Modos y seek VFS
pub const FS_MODE_READ: u32 = 0;
pub const FS_MODE_WRITE_TRUNCATE: u32 = 1;
pub const FS_MODE_APPEND: u32 = 2;
pub const FS_SEEK_START: u32 = 0;
pub const FS_SEEK_CURRENT: u32 = 1;
pub const FS_SEEK_END: u32 = 2;

// Bits de validez en TelemetrySnapshot.valid_mask
pub const TELEM_VALID_RTC: u32 = 1 << 0;
pub const TELEM_VALID_POWER: u32 = 1 << 1;
pub const TELEM_VALID_IMU: u32 = 1 << 2;

// Propiedad de pines GPIO (0..=54 en ESP32-P4)
pub const PIN_FREE: i32 = 0;
pub const PIN_OWNER_KERNEL: i32 = 1;
pub const PIN_OWNER_APP: i32 = 2;

// IOCTLs estándar para dispositivos registrados ("i2c0", "i2c1", "gpio")
pub const IOCTL_I2C_WRITE: u32 = 0x01;
pub const IOCTL_I2C_WRITE_READ: u32 = 0x02;
pub const IOCTL_I2C_SCAN: u32 = 0x03;

pub const IOCTL_GPIO_CONFIG: u32 = 0x01;
pub const IOCTL_GPIO_WRITE: u32 = 0x02;
pub const IOCTL_GPIO_READ: u32 = 0x03;
pub const GPIO_PULL_NONE: u8 = 0;
pub const GPIO_PULL_UP: u8 = 1;
pub const GPIO_PULL_DOWN: u8 = 2;

pub type PizzaCore1Fn = unsafe extern "C" fn(a0: usize, a1: usize, a2: usize) -> u32;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InputEvent {
    pub kind: u32,
    pub x: i32,
    pub y: i32,
    pub key: u32,
    pub flags: u32,
}

impl InputEvent {
    pub const fn empty() -> Self {
        Self {
            kind: INPUT_NONE,
            x: 0,
            y: 0,
            key: 0,
            flags: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AppSurface {
    pub fb_ptr: *mut u16,
    pub width: u16,
    pub height: u16,
    pub stride_px: u16,
    pub orientation: u8,
    pub ready: u8,
}

impl AppSurface {
    pub const fn empty() -> Self {
        Self {
            fb_ptr: core::ptr::null_mut(),
            width: 0,
            height: 0,
            stride_px: 0,
            orientation: 0,
            ready: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PizzaFileStat {
    pub size: u32,
    pub is_dir: u8,
    pub _pad: [u8; 3],
}

impl PizzaFileStat {
    pub const fn empty() -> Self {
        Self {
            size: 0,
            is_dir: 0,
            _pad: [0; 3],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PizzaDirEntry {
    pub name: [u8; 80],
    pub name_len: u8,
    pub is_dir: u8,
    pub _pad: [u8; 2],
    pub size: u32,
}

impl PizzaDirEntry {
    pub const fn empty() -> Self {
        Self {
            name: [0; 80],
            name_len: 0,
            is_dir: 0,
            _pad: [0; 2],
            size: 0,
        }
    }

    pub fn name_str(&self) -> &str {
        let n = (self.name_len as usize).min(self.name.len());
        core::str::from_utf8(&self.name[..n]).unwrap_or("")
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TelemetrySnapshot {
    pub valid_mask: u32,
    pub rtc_year: u16,
    pub rtc_month: u8,
    pub rtc_day: u8,
    pub rtc_hour: u8,
    pub rtc_min: u8,
    pub rtc_sec: u8,
    pub rtc_ok: u8,
    pub _pad0: u8,
    pub vbus_mv: u32,
    pub vbat_mv: u32,
    pub bat_pct: u8,
    pub usb_ok: u8,
    pub charging: u8,
    pub _pad1: u8,
    pub accel_mg: [i16; 3],
    pub temp_dc: i16,
    pub gyro_mdps: [i32; 3],
    pub updated_ms: u32,
}

impl TelemetrySnapshot {
    pub const fn empty() -> Self {
        Self {
            valid_mask: 0,
            rtc_year: 0,
            rtc_month: 0,
            rtc_day: 0,
            rtc_hour: 0,
            rtc_min: 0,
            rtc_sec: 0,
            rtc_ok: 0,
            _pad0: 0,
            vbus_mv: 0,
            vbat_mv: 0,
            bat_pct: 0,
            usb_ok: 0,
            charging: 0,
            _pad1: 0,
            accel_mg: [0; 3],
            temp_dc: 0,
            gyro_mdps: [0; 3],
            updated_ms: 0,
        }
    }
}

#[repr(C)]
pub struct PizzaApi {
    pub magic: u32,
    pub abi_version: u32,
    pub struct_size: u32,
    pub _reserved: u32,

    pub query_interface: extern "C" fn(iface_id: u32, min_version: u32) -> *const c_void,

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

    pub alloc: extern "C" fn(size: usize, align: usize) -> *mut u8,
    pub arena_used: extern "C" fn() -> usize,
    pub arena_free: extern "C" fn() -> usize,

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
    // Extensión append-only v2 (Fase 25)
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
    // Extensión append-only v3 (Fase 38)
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
    pub rename: extern "C" fn(
        src_ptr: *const u8,
        src_len: usize,
        dst_ptr: *const u8,
        dst_len: usize,
    ) -> i32,
    pub mkdir: extern "C" fn(path_ptr: *const u8, path_len: usize) -> i32,
}

#[repr(C)]
pub struct PizzaTelemetryApi {
    pub version: u32,
    pub struct_size: u32,
    pub snapshot: extern "C" fn(out_snap: *mut TelemetrySnapshot) -> i32,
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
    // Extensión append-only v2 (Fase 38)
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
    pub submit: extern "C" fn(func: PizzaCore1Fn, a0: usize, a1: usize, a2: usize) -> i32,
    pub wait: extern "C" fn(seq: u32, timeout_ms: u32, out_val: *mut u32) -> i32,
}

#[repr(C)]
pub struct PizzaDeviceApi {
    pub version: u32,
    pub struct_size: u32,
    pub dev_open: extern "C" fn(name_ptr: *const u8, name_len: usize) -> i32,
    pub dev_close: extern "C" fn(handle: i32) -> i32,
    pub dev_ioctl: extern "C" fn(handle: i32, cmd: u32, arg_ptr: *mut u8, arg_len: usize) -> i32,
    pub dev_read: extern "C" fn(handle: i32, out_ptr: *mut u8, out_len: usize) -> i32,
    pub dev_write: extern "C" fn(handle: i32, data_ptr: *const u8, data_len: usize) -> i32,
    pub pin_status: extern "C" fn(gpio: u32) -> i32,
    pub pin_claim: extern "C" fn(gpio: u32) -> i32,
    pub pin_release: extern "C" fn(gpio: u32) -> i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NetInfo {
    pub bound: u8,
    pub _pad: [u8; 3],
    pub ip: [u8; 4],
    pub subnet: [u8; 4],
    pub gateway: [u8; 4],
    pub dns: [u8; 4],
}

impl NetInfo {
    pub const fn empty() -> Self {
        Self {
            bound: 0,
            _pad: [0; 3],
            ip: [0; 4],
            subnet: [0; 4],
            gateway: [0; 4],
            dns: [0; 4],
        }
    }
}

pub const TCP_STATE_CLOSED: i32 = 0;
pub const TCP_STATE_CONNECTING: i32 = 1;
pub const TCP_STATE_ESTABLISHED: i32 = 2;
pub const TCP_STATE_CLOSE_WAIT: i32 = 3;
pub const TCP_STATE_CLOSING: i32 = 4;
pub const TCP_STATE_LISTEN: i32 = 5;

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
    pub tcp_listen: extern "C" fn(local_port: u16) -> i32,
    pub tcp_accept: extern "C" fn(listener: i32, out_ip: *mut u8, out_port: *mut u16) -> i32,
}

// Verificación en compilación de layout congelado RV32 (espejo de src/abi/contract.rs)
#[cfg(target_pointer_width = "32")]
const _: () = {
    assert!(size_of::<InputEvent>() == 20 && align_of::<InputEvent>() == 4);
    assert!(size_of::<AppSurface>() == 12 && align_of::<AppSurface>() == 4);
    assert!(size_of::<PizzaFileStat>() == 8 && align_of::<PizzaFileStat>() == 4);
    assert!(size_of::<PizzaDirEntry>() == 88 && align_of::<PizzaDirEntry>() == 4);
    assert!(size_of::<TelemetrySnapshot>() == 52 && align_of::<TelemetrySnapshot>() == 4);
    assert!(offset_of!(TelemetrySnapshot, vbus_mv) == 16);
    assert!(offset_of!(TelemetrySnapshot, updated_ms) == 48);

    assert!(size_of::<PizzaApi>() == 60 && align_of::<PizzaApi>() == 4);
    assert!(offset_of!(PizzaApi, query_interface) == 16);
    assert!(offset_of!(PizzaApi, backlight_set) == 56);
    assert!(size_of::<PizzaDisplayApi>() == 64);
    assert!(offset_of!(PizzaDisplayApi, present_rect) == 40);
    assert!(offset_of!(PizzaDisplayApi, blit_rgb565) == 52);
    assert!(offset_of!(PizzaDisplayApi, blit_rgb565_scaled) == 56);
    assert!(offset_of!(PizzaDisplayApi, present_scaled_rgb565) == 60);
    assert!(size_of::<PizzaInputApi>() == 20);
    assert!(size_of::<PizzaFsApi>() == 52);
    assert!(offset_of!(PizzaFsApi, rename) == 44);
    assert!(offset_of!(PizzaFsApi, mkdir) == 48);
    assert!(size_of::<PizzaTelemetryApi>() == 16);
    assert!(offset_of!(PizzaTelemetryApi, rtc_set) == 12);
    assert!(size_of::<PizzaAudioApi>() == 44);
    assert!(offset_of!(PizzaAudioApi, pcm_open) == 28);
    assert!(offset_of!(PizzaAudioApi, pcm_write) == 32);
    assert!(offset_of!(PizzaAudioApi, pcm_queued) == 36);
    assert!(offset_of!(PizzaAudioApi, pcm_close) == 40);
    assert!(size_of::<PizzaSmpApi>() == 20);
    assert!(size_of::<PizzaDeviceApi>() == 40);
    assert!(size_of::<NetInfo>() == 20 && align_of::<NetInfo>() == 1);
    assert!(size_of::<PizzaNetApi>() == 68);
    assert!(offset_of!(PizzaNetApi, tcp_listen) == 60);
    assert!(offset_of!(PizzaNetApi, tcp_accept) == 64);
};

pub const IOCTL_USB_SERIAL_AVAILABLE: u32 = 0x01;
pub const IOCTL_USB_SERIAL_FLUSH: u32 = 0x02;

pub const IOCTL_UART_AVAILABLE: u32 = 0x01;
pub const IOCTL_UART_FLUSH: u32 = 0x02;
pub const IOCTL_UART_CONFIG: u32 = 0x03;
pub const IOCTL_UART_SET_DE_RE: u32 = 0x04;
pub const UART_PARITY_NONE: u8 = 0;
pub const UART_PARITY_EVEN: u8 = 1;
pub const UART_PARITY_ODD: u8 = 2;
pub const UART_STOP_1: u8 = 1;
pub const UART_STOP_2: u8 = 2;
pub const UART_STOP_1P5: u8 = 3;
