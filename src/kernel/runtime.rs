//! Estado síncrono compartido del runtime para binarios nativos (`/bin`) y futuras llamadas ABI.
//!
//! Contiene:
//! - Cola ring-buffer de eventos de entrada (`input`: touch lógico, teclado serial, botón power).
//! - Snapshot atómico de telemetría (`telemetry`: última lectura de RTC, batería/potencia e IMU).
//! - Descriptor de superficie RGB565 activa (`display`: puntero al backbuffer y estado `app_active`).
//!
//! Sin `static mut` ni dependencias hacia `drivers` o `services`.

#![allow(dead_code)]

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};

use critical_section::Mutex;

use crate::kernel::event::{DateTime, ImuData, Orientation, PowerSample};
use crate::platform::system;

/// Tipo de evento de entrada entregado a binarios `/bin` (estable para ABI C).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum InputKind {
    None = 0,
    TouchDown = 1,
    TouchMove = 2,
    TouchUp = 3,
    KeyByte = 4,
    PowerButton = 5,
}

/// Evento de entrada con layout C estable (`#[repr(C)]`).
#[derive(Clone, Copy, Debug)]
#[repr(C)]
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
            kind: InputKind::None as u32,
            x: 0,
            y: 0,
            key: 0,
            flags: 0,
        }
    }

    pub const fn touch(kind: InputKind, x: i32, y: i32, id: u8) -> Self {
        Self {
            kind: kind as u32,
            x,
            y,
            key: 0,
            flags: id as u32,
        }
    }

    pub const fn key_byte(byte: u8) -> Self {
        Self {
            kind: InputKind::KeyByte as u32,
            x: 0,
            y: 0,
            key: byte as u32,
            flags: 0,
        }
    }

    pub const fn power_button() -> Self {
        Self {
            kind: InputKind::PowerButton as u32,
            x: 0,
            y: 0,
            key: 0,
            flags: 0,
        }
    }
}

pub mod input {
    use core::sync::atomic::AtomicU32;
    use super::*;

    const CAP: usize = 64;

    struct Ring {
        buf: [InputEvent; CAP],
        head: usize,
        tail: usize,
        len: usize,
    }

    impl Ring {
        const fn new() -> Self {
            Self {
                buf: [InputEvent::empty(); CAP],
                head: 0,
                tail: 0,
                len: 0,
            }
        }
    }

    static QUEUE: Mutex<RefCell<Ring>> = Mutex::new(RefCell::new(Ring::new()));
    static CLEAR_GEN: AtomicU32 = AtomicU32::new(0);

    pub fn push(ev: InputEvent) {
        critical_section::with(|cs| {
            let mut q = QUEUE.borrow_ref_mut(cs);

            // Coalescer `TouchMove` consecutivos del mismo `finger_id` (sin cruzar Down/Up)
            if ev.kind == InputKind::TouchMove as u32 && q.len > 0 {
                for rev in 0..q.len {
                    let pos = (q.head + q.len - 1 - rev) % CAP;
                    let cur = q.buf[pos];
                    if (cur.kind == InputKind::TouchDown as u32
                        || cur.kind == InputKind::TouchMove as u32
                        || cur.kind == InputKind::TouchUp as u32)
                        && cur.flags == ev.flags
                    {
                        if cur.kind == InputKind::TouchMove as u32 {
                            q.buf[pos].x = ev.x;
                            q.buf[pos].y = ev.y;
                            return;
                        }
                        break;
                    }
                }
            }

            if q.len == CAP {
                // Evict inteligente: descartar el `TouchMove` más antiguo antes de perder un `Down`/`Up`
                let mut drop_off = None;
                for off in 0..q.len {
                    let idx = (q.head + off) % CAP;
                    if q.buf[idx].kind == InputKind::TouchMove as u32 {
                        drop_off = Some(off);
                        break;
                    }
                }
                if let Some(off) = drop_off {
                    for k in off..(q.len - 1) {
                        let dst = (q.head + k) % CAP;
                        let src = (q.head + k + 1) % CAP;
                        q.buf[dst] = q.buf[src];
                    }
                    q.tail = (q.tail + CAP - 1) % CAP;
                    q.len -= 1;
                } else {
                    // Sin moves descartables: descartar el más antiguo para no congelar entrada reciente
                    q.head = (q.head + 1) % CAP;
                    q.len -= 1;
                }
            }
            let t = q.tail;
            q.buf[t] = ev;
            q.tail = (t + 1) % CAP;
            q.len += 1;
        });
    }

    pub fn pop() -> Option<InputEvent> {
        critical_section::with(|cs| {
            let mut q = QUEUE.borrow_ref_mut(cs);
            if q.len == 0 {
                return None;
            }
            let h = q.head;
            let ev = q.buf[h];
            q.head = (h + 1) % CAP;
            q.len -= 1;
            Some(ev)
        })
    }

    pub fn clear() {
        CLEAR_GEN.fetch_add(1, Ordering::Release);
        critical_section::with(|cs| {
            let mut q = QUEUE.borrow_ref_mut(cs);
            q.head = 0;
            q.tail = 0;
            q.len = 0;
        });
    }

    #[inline]
    pub fn clear_gen() -> u32 {
        CLEAR_GEN.load(Ordering::Acquire)
    }

    pub fn pending() -> usize {
        critical_section::with(|cs| QUEUE.borrow_ref(cs).len)
    }
}

pub const TELEM_VALID_RTC: u32 = 1 << 0;
pub const TELEM_VALID_POWER: u32 = 1 << 1;
pub const TELEM_VALID_IMU: u32 = 1 << 2;

/// Snapshot síncrono de telemetría con layout C estable (`#[repr(C)]`).
#[derive(Clone, Copy, Debug)]
#[repr(C)]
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

pub mod telemetry {
    use super::*;

    static STATE: Mutex<RefCell<TelemetrySnapshot>> =
        Mutex::new(RefCell::new(TelemetrySnapshot::empty()));

    pub fn update_rtc(dt: DateTime, ok: bool) {
        let now = system::uptime_ms() as u32;
        critical_section::with(|cs| {
            let mut s = STATE.borrow_ref_mut(cs);
            s.valid_mask |= TELEM_VALID_RTC;
            s.rtc_year = dt.year;
            s.rtc_month = dt.month;
            s.rtc_day = dt.day;
            s.rtc_hour = dt.hour;
            s.rtc_min = dt.min;
            s.rtc_sec = dt.sec;
            s.rtc_ok = u8::from(ok);
            s.updated_ms = now;
        });
    }

    pub fn update_power(p: PowerSample) {
        let now = system::uptime_ms() as u32;
        critical_section::with(|cs| {
            let mut s = STATE.borrow_ref_mut(cs);
            s.valid_mask |= TELEM_VALID_POWER;
            s.vbus_mv = p.vbus_mv;
            s.vbat_mv = p.vbat_mv;
            s.bat_pct = p.bat_pct;
            s.usb_ok = u8::from(p.usb_ok);
            s.charging = u8::from(p.charging);
            s.updated_ms = now;
        });
    }

    pub fn update_imu(imu: ImuData) {
        let now = system::uptime_ms() as u32;
        critical_section::with(|cs| {
            let mut s = STATE.borrow_ref_mut(cs);
            s.valid_mask |= TELEM_VALID_IMU;
            s.accel_mg = imu.accel_mg;
            s.temp_dc = imu.temp_dc;
            s.gyro_mdps = imu.gyro_mdps;
            s.updated_ms = now;
        });
    }

    pub fn snapshot() -> TelemetrySnapshot {
        critical_section::with(|cs| *STATE.borrow_ref(cs))
    }
}

/// Descriptor de framebuffer RGB565 expuesto a binarios `/bin` (`#[repr(C)]`).
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct AppSurface {
    pub fb_ptr: *mut u16,
    pub width: u16,
    pub height: u16,
    pub stride_px: u16,
    pub orientation: u8,
    pub ready: u8,
}

pub mod display {
    use super::*;

    #[derive(Clone, Copy)]
    struct SurfaceState {
        fb_addr: usize,
        width: u16,
        height: u16,
        orientation: u8,
        ready: bool,
    }

    impl SurfaceState {
        const fn empty() -> Self {
            Self {
                fb_addr: 0,
                width: 0,
                height: 0,
                orientation: 0,
                ready: false,
            }
        }
    }

    pub type PpaFillRectFn = fn(
        dst: &mut [u8],
        dst_w: usize,
        dst_h: usize,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        rgb565: u16,
    ) -> bool;

    pub type PpaBlitRectFn = fn(
        src: &[u16],
        src_stride_px: usize,
        src_x: usize,
        src_y: usize,
        w: usize,
        h: usize,
        dst: &mut [u8],
        dst_w: usize,
        dst_h: usize,
        dst_x: usize,
        dst_y: usize,
        orientation: Orientation,
    ) -> bool;

    pub type PpaBlitScaledFn = fn(
        src: &[u16],
        src_w: usize,
        src_h: usize,
        dst: &mut [u8],
        dst_w: usize,
        dst_h: usize,
        dst_x: usize,
        dst_y: usize,
        dst_phys_w: usize,
        dst_phys_h: usize,
        orientation: Orientation,
    ) -> bool;

    #[derive(Clone, Copy)]
    struct PpaOps {
        fill_rect: Option<PpaFillRectFn>,
        blit_rect: Option<PpaBlitRectFn>,
        blit_scaled: Option<PpaBlitScaledFn>,
    }

    static SURFACE: Mutex<RefCell<SurfaceState>> =
        Mutex::new(RefCell::new(SurfaceState::empty()));
    static APP_ACTIVE: AtomicBool = AtomicBool::new(false);
    static PPA_OPS: Mutex<RefCell<PpaOps>> = Mutex::new(RefCell::new(PpaOps {
        fill_rect: None,
        blit_rect: None,
        blit_scaled: None,
    }));

    pub fn register_ppa_ops(
        fill_rect: PpaFillRectFn,
        blit_rect: PpaBlitRectFn,
        blit_scaled: PpaBlitScaledFn,
    ) {
        critical_section::with(|cs| {
            let mut ops = PPA_OPS.borrow_ref_mut(cs);
            ops.fill_rect = Some(fill_rect);
            ops.blit_rect = Some(blit_rect);
            ops.blit_scaled = Some(blit_scaled);
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ppa_fill_rect(
        dst: &mut [u8],
        dst_w: usize,
        dst_h: usize,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        rgb565: u16,
    ) -> bool {
        let f = critical_section::with(|cs| PPA_OPS.borrow_ref(cs).fill_rect);
        match f {
            Some(func) => func(dst, dst_w, dst_h, x, y, w, h, rgb565),
            None => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ppa_blit_rect(
        src: &[u16],
        src_stride_px: usize,
        src_x: usize,
        src_y: usize,
        w: usize,
        h: usize,
        dst: &mut [u8],
        dst_w: usize,
        dst_h: usize,
        dst_x: usize,
        dst_y: usize,
        orientation: Orientation,
    ) -> bool {
        let f = critical_section::with(|cs| PPA_OPS.borrow_ref(cs).blit_rect);
        match f {
            Some(func) => func(
                src,
                src_stride_px,
                src_x,
                src_y,
                w,
                h,
                dst,
                dst_w,
                dst_h,
                dst_x,
                dst_y,
                orientation,
            ),
            None => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ppa_blit_scaled(
        src: &[u16],
        src_w: usize,
        src_h: usize,
        dst: &mut [u8],
        dst_w: usize,
        dst_h: usize,
        dst_x: usize,
        dst_y: usize,
        dst_phys_w: usize,
        dst_phys_h: usize,
        orientation: Orientation,
    ) -> bool {
        let f = critical_section::with(|cs| PPA_OPS.borrow_ref(cs).blit_scaled);
        match f {
            Some(func) => func(
                src,
                src_w,
                src_h,
                dst,
                dst_w,
                dst_h,
                dst_x,
                dst_y,
                dst_phys_w,
                dst_phys_h,
                orientation,
            ),
            None => false,
        }
    }

    #[inline]
    fn orient_code(o: Orientation) -> u8 {
        match o {
            Orientation::Portrait0 => 0,
            Orientation::Landscape90 => 1,
            Orientation::Portrait180 => 2,
            Orientation::Landscape270 => 3,
        }
    }

    pub fn publish(fb_ptr: *mut u16, width: u16, height: u16, orientation: Orientation, ready: bool) {
        let addr = fb_ptr as usize;
        let oc = orient_code(orientation);
        critical_section::with(|cs| {
            let mut s = SURFACE.borrow_ref_mut(cs);
            s.fb_addr = addr;
            s.width = width;
            s.height = height;
            s.orientation = oc;
            s.ready = ready;
        });
    }

    #[inline]
    pub fn set_app_active(active: bool) {
        APP_ACTIVE.store(active, Ordering::Release);
    }

    #[inline]
    pub fn is_app_active() -> bool {
        APP_ACTIVE.load(Ordering::Acquire)
    }

    pub fn surface() -> AppSurface {
        critical_section::with(|cs| {
            let s = *SURFACE.borrow_ref(cs);
            AppSurface {
                fb_ptr: s.fb_addr as *mut u16,
                width: s.width,
                height: s.height,
                stride_px: s.width,
                orientation: s.orientation,
                ready: u8::from(s.ready),
            }
        })
    }
}

/// Petición diferida para ejecutar un binario ELF cargado en `MEDIA_RAW`.
#[derive(Clone, Copy)]
pub struct ExecRequest {
    pub raw_offset: usize,
    pub raw_len: usize,
    pub name: [u8; 64],
    pub name_len: u8,
    pub args: [u8; 256],
    pub args_len: u16,
}

impl ExecRequest {
    pub fn name_str(&self) -> &str {
        let n = (self.name_len as usize).min(self.name.len());
        core::str::from_utf8(&self.name[..n]).unwrap_or("app")
    }

    pub fn args_str(&self) -> &str {
        let n = (self.args_len as usize).min(self.args.len());
        core::str::from_utf8(&self.args[..n]).unwrap_or("")
    }
}

pub mod exec {
    use super::*;

    static PENDING: Mutex<RefCell<Option<ExecRequest>>> = Mutex::new(RefCell::new(None));
    static PENDING_ARGS: Mutex<RefCell<([u8; 256], u16)>> =
        Mutex::new(RefCell::new(([0u8; 256], 0)));
    static ACTIVE: AtomicBool = AtomicBool::new(false);

    #[inline]
    pub fn set_active(active: bool) {
        ACTIVE.store(active, Ordering::Release);
    }

    #[inline]
    pub fn is_active() -> bool {
        ACTIVE.load(Ordering::Acquire)
    }

    pub fn set_pending_args(args: &str) {
        let bytes = args.as_bytes();
        let n = bytes.len().min(256);
        critical_section::with(|cs| {
            let mut slot = PENDING_ARGS.borrow_ref_mut(cs);
            slot.0[..n].copy_from_slice(&bytes[..n]);
            slot.1 = n as u16;
        });
    }

    pub fn take_pending_args() -> ([u8; 256], u16) {
        critical_section::with(|cs| {
            let mut slot = PENDING_ARGS.borrow_ref_mut(cs);
            let out = *slot;
            slot.1 = 0;
            out
        })
    }

    pub fn queue(raw_offset: usize, raw_len: usize, name: &str, args: &str) -> bool {
        let bytes = name.as_bytes();
        let n = bytes.len().min(64);
        let mut buf = [0u8; 64];
        buf[..n].copy_from_slice(&bytes[..n]);

        let ab = args.as_bytes();
        let an = ab.len().min(256);
        let mut abuf = [0u8; 256];
        abuf[..an].copy_from_slice(&ab[..an]);

        let req = ExecRequest {
            raw_offset,
            raw_len,
            name: buf,
            name_len: n as u8,
            args: abuf,
            args_len: an as u16,
        };
        critical_section::with(|cs| {
            if ACTIVE.load(Ordering::Acquire) {
                return false;
            }
            let mut slot = PENDING.borrow_ref_mut(cs);
            if slot.is_some() {
                return false;
            }
            *slot = Some(req);
            true
        })
    }

    pub fn take_pending() -> Option<ExecRequest> {
        critical_section::with(|cs| PENDING.borrow_ref_mut(cs).take())
    }

    pub fn has_pending() -> bool {
        critical_section::with(|cs| PENDING.borrow_ref(cs).is_some())
    }
}

/// Metadatos de archivo con layout C estable (`#[repr(C)]`), compartidos entre `abi` y `drivers/sd`.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FdStatOut {
    pub size: u32,
    pub is_dir: u8,
    pub _pad: [u8; 3],
}

/// Entrada de directorio con layout C estable (`#[repr(C)]`), compartida entre `abi` y `drivers/sd`.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FdDirOut {
    pub name: [u8; 80],
    pub name_len: u8,
    pub is_dir: u8,
    pub _pad: [u8; 2],
    pub size: u32,
}

/// Operación VFS síncrona puenteada de `abi` hacia `drivers/sd` vía `Event::FsSync`
/// (cero punteros crudos a `SdCard` y cero acoplamiento `abi -> drivers`).
#[derive(Clone, Copy)]
pub enum FdOp {
    Open {
        path_ptr: usize,
        path_len: usize,
        mode: u32,
    },
    OpenDir {
        path_ptr: usize,
        path_len: usize,
    },
    Read {
        fd: i32,
        out_ptr: usize,
        out_len: usize,
    },
    Write {
        fd: i32,
        data_ptr: usize,
        data_len: usize,
    },
    Seek {
        fd: i32,
        offset: i32,
        whence: u32,
    },
    ReadDir {
        fd: i32,
        out_entry_ptr: usize,
    },
    Stat {
        path_ptr: usize,
        path_len: usize,
        out_stat_ptr: usize,
    },
    Remove {
        path_ptr: usize,
        path_len: usize,
    },
    Rename {
        src_ptr: usize,
        src_len: usize,
        dst_ptr: usize,
        dst_len: usize,
    },
    Mkdir {
        path_ptr: usize,
        path_len: usize,
    },
    Close {
        fd: i32,
    },
    CloseAll,
}

pub mod fs_sync {
    use super::*;

    static REQ: Mutex<RefCell<Option<FdOp>>> = Mutex::new(RefCell::new(None));
    static RESULT: Mutex<RefCell<i32>> = Mutex::new(RefCell::new(-7)); // PIZZA_ERR_NOT_READY

    pub fn set_req(op: FdOp) {
        critical_section::with(|cs| {
            *REQ.borrow_ref_mut(cs) = Some(op);
            *RESULT.borrow_ref_mut(cs) = -7;
        });
    }

    pub fn take_req() -> Option<FdOp> {
        critical_section::with(|cs| REQ.borrow_ref_mut(cs).take())
    }

    pub fn set_result(rc: i32) {
        critical_section::with(|cs| {
            *RESULT.borrow_ref_mut(cs) = rc;
        });
    }

    pub fn take_result() -> i32 {
        critical_section::with(|cs| *RESULT.borrow_ref(cs))
    }
}

/// Configuración IPv4 activa expuesta a binarios `/bin` vía `IFACE_NET` (`#[repr(C)]`).
#[derive(Clone, Copy, Debug)]
#[repr(C)]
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

pub mod net {
    use super::*;

    static INFO: Mutex<RefCell<NetInfo>> = Mutex::new(RefCell::new(NetInfo::empty()));
    static DNS_RES: Mutex<RefCell<Option<Option<[u8; 4]>>>> = Mutex::new(RefCell::new(None));
    static PING_RES: Mutex<RefCell<Option<u32>>> = Mutex::new(RefCell::new(None));
    static HTTP_RES: Mutex<RefCell<Option<(bool, u32)>>> = Mutex::new(RefCell::new(None));

    pub fn publish_info(bound: bool, ip: [u8; 4], subnet: [u8; 4], gateway: [u8; 4], dns: [u8; 4]) {
        critical_section::with(|cs| {
            *INFO.borrow_ref_mut(cs) = NetInfo {
                bound: u8::from(bound),
                _pad: [0; 3],
                ip,
                subnet,
                gateway,
                dns,
            };
        });
    }

    pub fn info() -> NetInfo {
        critical_section::with(|cs| *INFO.borrow_ref(cs))
    }

    pub fn begin_dns() {
        critical_section::with(|cs| *DNS_RES.borrow_ref_mut(cs) = None);
    }

    pub fn finish_dns(ip: Option<[u8; 4]>) {
        critical_section::with(|cs| *DNS_RES.borrow_ref_mut(cs) = Some(ip));
    }

    pub fn take_dns() -> Option<Option<[u8; 4]>> {
        critical_section::with(|cs| DNS_RES.borrow_ref_mut(cs).take())
    }

    pub fn begin_ping() {
        critical_section::with(|cs| *PING_RES.borrow_ref_mut(cs) = None);
    }

    pub fn finish_ping(rtt_ms: u32) {
        critical_section::with(|cs| *PING_RES.borrow_ref_mut(cs) = Some(rtt_ms));
    }

    pub fn take_ping() -> Option<u32> {
        critical_section::with(|cs| PING_RES.borrow_ref_mut(cs).take())
    }

    pub fn begin_http() {
        critical_section::with(|cs| *HTTP_RES.borrow_ref_mut(cs) = None);
    }

    pub fn finish_http(ok: bool, bytes: u32) {
        critical_section::with(|cs| *HTTP_RES.borrow_ref_mut(cs) = Some((ok, bytes)));
    }

    pub fn take_http() -> Option<(bool, u32)> {
        critical_section::with(|cs| HTTP_RES.borrow_ref_mut(cs).take())
    }
}

/// Operación de socket TCP/UDP síncrona puenteada de `abi` hacia `drivers/c6` (`NetStack`)
/// vía `NetCommand::SocketSync` (cero acoplamiento `abi -> drivers`).
#[derive(Clone, Copy)]
pub enum SockOp {
    TcpConnect {
        ip: [u8; 4],
        port: u16,
    },
    TcpSend {
        sock: i32,
        data_ptr: usize,
        data_len: usize,
    },
    TcpRecv {
        sock: i32,
        out_ptr: usize,
        out_len: usize,
    },
    TcpClose {
        sock: i32,
    },
    TcpState {
        sock: i32,
    },
    UdpOpen {
        local_port: u16,
    },
    UdpSendTo {
        sock: i32,
        ip: [u8; 4],
        port: u16,
        data_ptr: usize,
        data_len: usize,
    },
    UdpRecvFrom {
        sock: i32,
        out_ptr: usize,
        out_len: usize,
        out_ip_ptr: usize,
        out_port_ptr: usize,
    },
    UdpClose {
        sock: i32,
    },
    TcpListen {
        local_port: u16,
    },
    TcpAccept {
        listener: i32,
        out_ip_ptr: usize,
        out_port_ptr: usize,
    },
    CloseAll,
}

pub mod net_sock {
    use super::*;

    static REQ: Mutex<RefCell<Option<SockOp>>> = Mutex::new(RefCell::new(None));
    static RESULT: Mutex<RefCell<i32>> = Mutex::new(RefCell::new(-7)); // PIZZA_ERR_NOT_READY

    pub fn set_req(op: SockOp) {
        critical_section::with(|cs| {
            *REQ.borrow_ref_mut(cs) = Some(op);
            *RESULT.borrow_ref_mut(cs) = -7;
        });
    }

    pub fn take_req() -> Option<SockOp> {
        critical_section::with(|cs| REQ.borrow_ref_mut(cs).take())
    }

    pub fn set_result(rc: i32) {
        critical_section::with(|cs| {
            *RESULT.borrow_ref_mut(cs) = rc;
        });
    }

    pub fn take_result() -> i32 {
        critical_section::with(|cs| *RESULT.borrow_ref(cs))
    }
}

/// Cola de ejecución secuencial y no bloqueante para `/cfg/init.rc` + staging de guardado.
pub mod init_rc {
    use super::*;

    pub const MAX_SCRIPT_LEN: usize = 1024;
    pub const MAX_CMD_LEN: usize = 224;

    struct Runner {
        buf: [u8; MAX_SCRIPT_LEN],
        len: u16,
        cursor: u16,
        active: bool,
        wait_until_ms: u64,
    }

    impl Runner {
        const fn new() -> Self {
            Self {
                buf: [0u8; MAX_SCRIPT_LEN],
                len: 0,
                cursor: 0,
                active: false,
                wait_until_ms: 0,
            }
        }
    }

    struct PendingSave {
        buf: [u8; MAX_SCRIPT_LEN],
        len: u16,
        ready: bool,
    }

    impl PendingSave {
        const fn new() -> Self {
            Self {
                buf: [0u8; MAX_SCRIPT_LEN],
                len: 0,
                ready: false,
            }
        }
    }

    static RUNNER: Mutex<RefCell<Runner>> = Mutex::new(RefCell::new(Runner::new()));
    static SAVE: Mutex<RefCell<PendingSave>> = Mutex::new(RefCell::new(PendingSave::new()));

    pub fn load(bytes: &[u8]) {
        let n = bytes.len().min(MAX_SCRIPT_LEN);
        critical_section::with(|cs| {
            let mut r = RUNNER.borrow_ref_mut(cs);
            r.buf[..n].copy_from_slice(&bytes[..n]);
            r.len = n as u16;
            r.cursor = 0;
            r.active = n > 0;
            r.wait_until_ms = 0;
        });
    }

    pub fn is_active() -> bool {
        critical_section::with(|cs| RUNNER.borrow_ref(cs).active)
    }

    pub fn stop() {
        critical_section::with(|cs| {
            let mut r = RUNNER.borrow_ref_mut(cs);
            r.active = false;
            r.cursor = r.len;
            r.wait_until_ms = 0;
        });
    }

    pub fn delay_ms(ms: u32, now_ms: u64) {
        critical_section::with(|cs| {
            let mut r = RUNNER.borrow_ref_mut(cs);
            let target = now_ms.saturating_add(u64::from(ms));
            if target > r.wait_until_ms {
                r.wait_until_ms = target;
            }
        });
    }

    /// Devuelve la próxima línea ejecutable (saltando vacías y comentarios `#`).
    pub fn next_line(now_ms: u64, out: &mut [u8; MAX_CMD_LEN]) -> Option<usize> {
        critical_section::with(|cs| {
            let mut r = RUNNER.borrow_ref_mut(cs);
            if !r.active || now_ms < r.wait_until_ms {
                return None;
            }
            let total = r.len as usize;
            let mut pos = r.cursor as usize;
            while pos < total {
                let start = pos;
                while pos < total && r.buf[pos] != b'\n' {
                    pos += 1;
                }
                let mut end = pos;
                if pos < total && r.buf[pos] == b'\n' {
                    pos += 1;
                }
                let mut s = start;
                while s < end && matches!(r.buf[s], b' ' | b'\t' | b'\r') {
                    s += 1;
                }
                while end > s && matches!(r.buf[end - 1], b' ' | b'\t' | b'\r') {
                    end -= 1;
                }
                if s >= end || r.buf[s] == b'#' {
                    continue;
                }
                let line_len = (end - s).min(MAX_CMD_LEN);
                out[..line_len].copy_from_slice(&r.buf[s..s + line_len]);
                r.cursor = pos as u16;
                return Some(line_len);
            }
            r.cursor = total as u16;
            r.active = false;
            None
        })
    }

    pub fn set_pending_save(bytes: &[u8]) {
        let n = bytes.len().min(MAX_SCRIPT_LEN);
        critical_section::with(|cs| {
            let mut s = SAVE.borrow_ref_mut(cs);
            s.buf[..n].copy_from_slice(&bytes[..n]);
            s.len = n as u16;
            s.ready = true;
        });
    }

    pub fn take_pending_save(out: &mut [u8; MAX_SCRIPT_LEN]) -> Option<usize> {
        critical_section::with(|cs| {
            let mut s = SAVE.borrow_ref_mut(cs);
            if !s.ready {
                return None;
            }
            let n = (s.len as usize).min(MAX_SCRIPT_LEN);
            out[..n].copy_from_slice(&s.buf[..n]);
            s.ready = false;
            s.len = 0;
            Some(n)
        })
    }
}

/// Buffer circular de bytes de alta capacidad (4 KiB) para el dispositivo `"usb_serial"`.
/// Mientras esté abierto por una app `/bin`, los bytes RX de USB-Serial-JTAG van directo aquí
/// sin pasar por el `EventBus` ni saturar la cola de 32 eventos de `INPUT_KEY_BYTE`.
pub mod usb_serial {
    use super::*;

    pub const RX_CAP: usize = 4096;

    struct ByteRing {
        buf: [u8; RX_CAP],
        head: usize,
        tail: usize,
        len: usize,
    }

    impl ByteRing {
        const fn new() -> Self {
            Self {
                buf: [0u8; RX_CAP],
                head: 0,
                tail: 0,
                len: 0,
            }
        }
    }

    static CLAIMED: AtomicBool = AtomicBool::new(false);
    static RING: Mutex<RefCell<ByteRing>> = Mutex::new(RefCell::new(ByteRing::new()));

    #[inline]
    pub fn is_claimed() -> bool {
        CLAIMED.load(Ordering::Acquire)
    }

    pub fn claim() -> bool {
        if CLAIMED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        clear();
        true
    }

    pub fn release() {
        CLAIMED.store(false, Ordering::Release);
        clear();
    }

    pub fn clear() {
        critical_section::with(|cs| {
            let mut r = RING.borrow_ref_mut(cs);
            r.head = 0;
            r.tail = 0;
            r.len = 0;
        });
    }

    pub fn push(byte: u8) {
        critical_section::with(|cs| {
            let mut r = RING.borrow_ref_mut(cs);
            if r.len == RX_CAP {
                r.head = (r.head + 1) % RX_CAP;
                r.len -= 1;
            }
            let t = r.tail;
            r.buf[t] = byte;
            r.tail = (t + 1) % RX_CAP;
            r.len += 1;
        });
    }

    pub fn pop_slice(out: &mut [u8]) -> usize {
        if out.is_empty() {
            return 0;
        }
        critical_section::with(|cs| {
            let mut r = RING.borrow_ref_mut(cs);
            let n = out.len().min(r.len);
            for slot in out.iter_mut().take(n) {
                let h = r.head;
                *slot = r.buf[h];
                r.head = (h + 1) % RX_CAP;
            }
            r.len -= n;
            n
        })
    }

    pub fn available() -> usize {
        critical_section::with(|cs| RING.borrow_ref(cs).len)
    }
}

/// Operación síncrona de streaming PCM para `/bin` (`IFACE_AUDIO` v2, 0 heap).
#[derive(Clone, Copy)]
pub enum AudioPcmOp {
    Open {
        sample_rate: u32,
        channels: u8,
        bits: u8,
    },
    Write {
        data_ptr: usize,
        data_len: usize,
    },
    Queued,
    Close,
}

/// Puente síncrono sin heap entre `abi::sys_misc` (`IFACE_AUDIO` v2) y `drivers::audio`.
pub mod audio_pcm {
    use core::sync::atomic::AtomicI32;

    use super::*;

    static REQ: Mutex<RefCell<Option<AudioPcmOp>>> = Mutex::new(RefCell::new(None));
    static RESULT: AtomicI32 = AtomicI32::new(-7);

    pub fn set_req(op: AudioPcmOp) {
        RESULT.store(-7, Ordering::Release);
        critical_section::with(|cs| {
            *REQ.borrow_ref_mut(cs) = Some(op);
        });
    }

    pub fn take_req() -> Option<AudioPcmOp> {
        critical_section::with(|cs| REQ.borrow_ref_mut(cs).take())
    }

    pub fn set_result(rc: i32) {
        RESULT.store(rc, Ordering::Release);
    }

    pub fn take_result() -> i32 {
        RESULT.load(Ordering::Acquire)
    }
}
