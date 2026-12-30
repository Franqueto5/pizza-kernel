//! SDK ergonómico `#![no_std]` en Rust 2024 para binarios nativos `/bin` de `pizza-kernel` (ABI v1).
//!
//! Cero dependencias externas, RAII automático para archivos (`File`), directorios (`Dir`)
//! y dispositivos (`DevHandle`), formateo de logs sin heap (`fmt`) y parser seguro de `argc`/`argv`.

#![cfg_attr(not(test), no_std)]

pub mod fb;
pub mod ffi;
pub mod game;
pub mod ui;

#[cfg(test)]
mod tests;

use core::ffi::c_void;
use core::fmt::{self, Write as _};

pub use ffi::{
    AppSurface, InputEvent, NetInfo, PizzaApi, PizzaCore1Fn, PizzaDirEntry, PizzaFileStat,
    TelemetrySnapshot,
};

/// Código de error estándar de PizzaOS ABI v1 (`< 0`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PizzaError(pub i32);

pub type Result<T> = core::result::Result<T, PizzaError>;

#[inline]
fn check(rc: i32) -> Result<()> {
    if rc >= 0 { Ok(()) } else { Err(PizzaError(rc)) }
}

#[inline]
fn check_val(rc: i32) -> Result<i32> {
    if rc >= 0 { Ok(rc) } else { Err(PizzaError(rc)) }
}

// ---------------------------------------------------------------------------
// Argumentos CLI (`argc` / `argv`)
// ---------------------------------------------------------------------------

/// Vista segura sobre `(argc, argv)` entregados por el kernel a `pizza_main`.
#[derive(Clone, Copy)]
pub struct Args<'a> {
    argc: usize,
    argv: *const *const u8,
    _marker: core::marker::PhantomData<&'a [&'a str]>,
}

impl<'a> Args<'a> {
    /// # Safety
    /// `argv` debe apuntar a al menos `argc` punteros válidos a cadenas UTF-8 terminadas en NUL.
    pub unsafe fn from_raw(argc: i32, argv: *const *const u8) -> Self {
        let count = if argc > 0 && !argv.is_null() {
            argc as usize
        } else {
            0
        };
        Self {
            argc: count,
            argv,
            _marker: core::marker::PhantomData,
        }
    }

    pub fn len(&self) -> usize {
        self.argc
    }

    pub fn is_empty(&self) -> bool {
        self.argc == 0
    }

    /// Nombre del binario (`argv[0]`), o `""` si no está presente.
    pub fn program(&self) -> &'a str {
        self.get(0).unwrap_or("")
    }

    /// Obtiene el argumento en `index` (`0` = nombre del binario, `1..` = argumentos de usuario).
    pub fn get(&self, index: usize) -> Option<&'a str> {
        if index >= self.argc || self.argv.is_null() {
            return None;
        }
        let ptr = unsafe { *self.argv.add(index) };
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while len < 256 {
            let b = unsafe { *ptr.add(len) };
            if b == 0 {
                break;
            }
            len += 1;
        }
        let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
        core::str::from_utf8(bytes).ok()
    }

    pub fn iter(&self) -> ArgsIter<'a> {
        ArgsIter {
            args: *self,
            idx: 0,
        }
    }
}

pub struct ArgsIter<'a> {
    args: Args<'a>,
    idx: usize,
}

impl<'a> Iterator for ArgsIter<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let item = self.args.get(self.idx)?;
        self.idx += 1;
        Some(item)
    }
}

// Buffer stack para formatear logs sin alloc
struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> fmt::Write for StackBuf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let avail = N.saturating_sub(self.len);
        let n = bytes.len().min(avail);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Fachada principal `App`
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct App {
    raw: &'static PizzaApi,
}

impl App {
    /// Valida y construye `App` desde el puntero crudo entregado a `pizza_main`.
    ///
    /// # Safety
    /// `api_ptr` debe ser el puntero válido entregado por `pizza-kernel`.
    pub unsafe fn from_raw(api_ptr: *const PizzaApi) -> Result<Self> {
        if api_ptr.is_null() {
            return Err(PizzaError(ffi::PIZZA_ERR_INVALID));
        }
        let raw = unsafe { &*api_ptr };
        if raw.magic != ffi::PIZZA_ABI_MAGIC || raw.abi_version < ffi::PIZZA_ABI_VERSION {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        Ok(Self { raw })
    }

    pub fn raw(&self) -> &'static PizzaApi {
        self.raw
    }

    pub fn log_write(&self, level: u32, tag: &str, msg: &str) {
        (self.raw.log_write)(
            level,
            tag.as_ptr(),
            tag.len(),
            msg.as_ptr(),
            msg.len(),
        );
    }

    pub fn info(&self, tag: &str, msg: &str) {
        self.log_write(ffi::LOG_INFO, tag, msg);
    }

    pub fn warn(&self, tag: &str, msg: &str) {
        self.log_write(ffi::LOG_WARN, tag, msg);
    }

    pub fn error(&self, tag: &str, msg: &str) {
        self.log_write(ffi::LOG_ERROR, tag, msg);
    }

    /// Formatea un mensaje en stack (hasta 192 B, cero heap) y lo imprime por consola.
    pub fn log_fmt(&self, level: u32, tag: &str, args: fmt::Arguments<'_>) {
        let mut sb = StackBuf::<192>::new();
        let _ = sb.write_fmt(args);
        self.log_write(level, tag, sb.as_str());
    }

    pub fn uptime_ms(&self) -> u64 {
        (self.raw.uptime_ms)()
    }

    pub fn uptime_us(&self) -> u64 {
        (self.raw.uptime_us)()
    }

    pub fn sleep_ms(&self, ms: u32) {
        (self.raw.sleep_ms)(ms);
    }

    pub fn yield_kernel(&self) {
        (self.raw.yield_kernel)();
    }

    pub fn alloc(&self, size: usize, align: usize) -> *mut u8 {
        (self.raw.alloc)(size, align)
    }

    pub fn arena_used(&self) -> usize {
        (self.raw.arena_used)()
    }

    pub fn arena_free(&self) -> usize {
        (self.raw.arena_free)()
    }

    pub fn led_set(&self, color_code: u32) -> Result<()> {
        check((self.raw.led_set)(color_code))
    }

    pub fn backlight_set(&self, on: bool) -> Result<()> {
        check((self.raw.backlight_set)(u8::from(on)))
    }

    pub fn query_interface_raw(&self, iface_id: u32, min_version: u32) -> *const c_void {
        (self.raw.query_interface)(iface_id, min_version)
    }

    pub fn display(&self) -> Option<Display> {
        let p = self.query_interface_raw(ffi::IFACE_DISPLAY, 1) as *const ffi::PizzaDisplayApi;
        if p.is_null() { None } else { Some(Display { raw: unsafe { &*p } }) }
    }

    pub fn input(&self) -> Option<Input> {
        let p = self.query_interface_raw(ffi::IFACE_INPUT, 1) as *const ffi::PizzaInputApi;
        if p.is_null() { None } else { Some(Input { raw: unsafe { &*p } }) }
    }

    pub fn fs(&self) -> Option<Fs> {
        let p = self.query_interface_raw(ffi::IFACE_FS, 1) as *const ffi::PizzaFsApi;
        if p.is_null() { None } else { Some(Fs { raw: unsafe { &*p } }) }
    }

    pub fn telemetry(&self) -> Option<Telemetry> {
        let p = self.query_interface_raw(ffi::IFACE_TELEMETRY, 1) as *const ffi::PizzaTelemetryApi;
        if p.is_null() { None } else { Some(Telemetry { raw: unsafe { &*p } }) }
    }

    pub fn audio(&self) -> Option<Audio> {
        let p = self.query_interface_raw(ffi::IFACE_AUDIO, 1) as *const ffi::PizzaAudioApi;
        if p.is_null() { None } else { Some(Audio { raw: unsafe { &*p } }) }
    }

    pub fn smp(&self) -> Option<Smp> {
        let p = self.query_interface_raw(ffi::IFACE_SMP, 1) as *const ffi::PizzaSmpApi;
        if p.is_null() { None } else { Some(Smp { raw: unsafe { &*p } }) }
    }

    pub fn device(&self) -> Option<Device> {
        let p = self.query_interface_raw(ffi::IFACE_DEVICE, 1) as *const ffi::PizzaDeviceApi;
        if p.is_null() { None } else { Some(Device { raw: unsafe { &*p } }) }
    }

    pub fn net(&self) -> Option<Net> {
        let p = self.query_interface_raw(ffi::IFACE_NET, 1) as *const ffi::PizzaNetApi;
        if p.is_null() { None } else { Some(Net { raw: unsafe { &*p } }) }
    }
}

// ---------------------------------------------------------------------------
// Sub-interfaces seguras
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Display {
    raw: &'static ffi::PizzaDisplayApi,
}

impl Display {
    pub fn version(&self) -> u32 {
        self.raw.version
    }

    pub fn acquire(&self) -> Result<AppSurface> {
        let mut surf = AppSurface::empty();
        check((self.raw.acquire)(&mut surf))?;
        Ok(surf)
    }

    pub fn release(&self) -> Result<()> {
        check((self.raw.release)())
    }

    pub fn surface(&self) -> Result<AppSurface> {
        let mut surf = AppSurface::empty();
        check((self.raw.surface)(&mut surf))?;
        Ok(surf)
    }

    pub fn present(&self, dirty_offset: u32, dirty_len: u32) -> Result<()> {
        check((self.raw.present)(dirty_offset, dirty_len))
    }

    /// Presenta el backbuffer y refresca `surf` con el puntero del nuevo backbuffer (doble buffer ping-pong).
    pub fn present_and_swap(
        &self,
        surf: &mut AppSurface,
        dirty_offset: u32,
        dirty_len: u32,
    ) -> Result<()> {
        self.present(dirty_offset, dirty_len)?;
        *surf = self.surface()?;
        Ok(())
    }

    pub fn present_all(&self) -> Result<()> {
        self.present(0, 0)
    }

    pub fn set_orientation(&self, orient: u8) -> Result<()> {
        check((self.raw.set_orientation)(orient))
    }

    pub fn clear(&self, r: u8, g: u8, b: u8) -> Result<()> {
        check((self.raw.clear)(r, g, b))
    }

    pub fn fill_rect(&self, x: i32, y: i32, w: i32, h: i32, r: u8, g: u8, b: u8) -> Result<()> {
        check((self.raw.fill_rect)(x, y, w, h, r, g, b))
    }

    pub fn draw_text(&self, x: i32, y: i32, text: &str, scale: i32, r: u8, g: u8, b: u8) -> Result<()> {
        check((self.raw.draw_text)(x, y, text.as_ptr(), text.len(), scale, r, g, b))
    }

    /// Presenta un rectángulo 2D en coordenadas lógicas (`IFACE_DISPLAY` v2).
    pub fn present_rect(&self, x: i32, y: i32, w: i32, h: i32) -> Result<()> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        check((self.raw.present_rect)(x, y, w, h))
    }

    /// Dibuja texto con fondo sólido RGB565 en una sola pasada (`IFACE_DISPLAY` v2).
    pub fn draw_text_bg(
        &self,
        x: i32,
        y: i32,
        text: &str,
        scale: i32,
        fg_rgb565: u16,
        bg_rgb565: u16,
    ) -> Result<()> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        check((self.raw.draw_text_bg)(
            x,
            y,
            text.as_ptr(),
            text.len(),
            scale,
            fg_rgb565,
            bg_rgb565,
        ))
    }

    /// Mide ancho y alto exactos en píxeles de `text` al `scale` dado (`IFACE_DISPLAY` v2).
    pub fn measure_text(&self, text: &str, scale: i32) -> Result<(i32, i32)> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        let mut w: i32 = 0;
        let mut h: i32 = 0;
        let rc = (self.raw.measure_text)(text.as_ptr(), text.len(), scale, &mut w, &mut h);
        if rc < 0 {
            Err(PizzaError(rc))
        } else {
            Ok((w, h))
        }
    }

    /// Copia un bloque/sprite RGB565 al shadow framebuffer respetando rotación y clipping (`IFACE_DISPLAY` v2).
    pub fn blit_rgb565(
        &self,
        dst_x: i32,
        dst_y: i32,
        w: i32,
        h: i32,
        src: &[u16],
        src_stride_px: u32,
    ) -> Result<()> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        if w <= 0 || h <= 0 {
            return Ok(());
        }
        let stride = if src_stride_px == 0 {
            w as usize
        } else {
            src_stride_px as usize
        };
        let Some(needed) = stride.checked_mul(h as usize) else {
            return Err(PizzaError(ffi::PIZZA_ERR_INVALID));
        };
        if stride < w as usize || src.len() < needed {
            return Err(PizzaError(ffi::PIZZA_ERR_INVALID));
        }
        check((self.raw.blit_rgb565)(dst_x, dst_y, w, h, src.as_ptr(), src_stride_px))
    }

    /// Escala y copia un buffer `RGB565` (`src_w × src_h`) hacia `(dst_x, dst_y, dst_w, dst_h)`
    /// en `APP_SHADOW_FB` usando PPA SRM (`IFACE_DISPLAY` v3, vía `APP_DMA_BOUNCE`).
    #[allow(clippy::too_many_arguments)]
    pub fn blit_rgb565_scaled(
        &self,
        dst_x: i32,
        dst_y: i32,
        dst_w: i32,
        dst_h: i32,
        src: &[u16],
        src_w: u16,
        src_h: u16,
        src_stride_px: u16,
    ) -> Result<()> {
        if self.raw.version < 3 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        if dst_w <= 0 || dst_h <= 0 {
            return Ok(());
        }
        let stride = if src_stride_px == 0 {
            src_w as usize
        } else {
            src_stride_px as usize
        };
        let Some(needed) = stride.checked_mul(src_h as usize) else {
            return Err(PizzaError(ffi::PIZZA_ERR_INVALID));
        };
        if src_w == 0 || src_h == 0 || stride < src_w as usize || src.len() < needed {
            return Err(PizzaError(ffi::PIZZA_ERR_INVALID));
        }
        check((self.raw.blit_rgb565_scaled)(
            dst_x,
            dst_y,
            dst_w,
            dst_h,
            src.as_ptr(),
            src_w,
            src_h,
            src_stride_px,
        ))
    }

    /// Escala por hardware PPA SRM directo al backbuffer HW (`FB0`/`FB1`) en 1 pasada DMA
    /// (`IFACE_DISPLAY` v3). `stretch = false` preserva aspecto centrado con bandas negras.
    pub fn present_scaled_rgb565(
        &self,
        src: &[u16],
        src_w: u16,
        src_h: u16,
        src_stride_px: u16,
        stretch: bool,
    ) -> Result<()> {
        if self.raw.version < 3 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        let stride = if src_stride_px == 0 {
            src_w as usize
        } else {
            src_stride_px as usize
        };
        let Some(needed) = stride.checked_mul(src_h as usize) else {
            return Err(PizzaError(ffi::PIZZA_ERR_INVALID));
        };
        if src_w == 0 || src_h == 0 || stride < src_w as usize || src.len() < needed {
            return Err(PizzaError(ffi::PIZZA_ERR_INVALID));
        }
        let flags = if stretch {
            ffi::PRESENT_SCALE_STRETCH
        } else {
            ffi::PRESENT_SCALE_FIT
        };
        check((self.raw.present_scaled_rgb565)(
            src.as_ptr(),
            src_w,
            src_h,
            src_stride_px,
            flags,
        ))
    }
}

#[derive(Clone, Copy)]
pub struct Input {
    raw: &'static ffi::PizzaInputApi,
}

impl Input {
    pub fn poll(&self) -> Option<InputEvent> {
        let mut ev = InputEvent::empty();
        if (self.raw.poll)(&mut ev) == 1 {
            Some(ev)
        } else {
            None
        }
    }

    pub fn clear(&self) {
        (self.raw.clear)();
    }

    pub fn pending(&self) -> u32 {
        (self.raw.pending)()
    }
}

#[derive(Clone, Copy)]
pub struct Fs {
    raw: &'static ffi::PizzaFsApi,
}

impl Fs {
    pub fn version(&self) -> u32 {
        self.raw.version
    }

    pub fn open_read(&self, path: &str) -> Result<File> {
        let fd = check_val((self.raw.open)(path.as_ptr(), path.len(), ffi::FS_MODE_READ))?;
        Ok(File { raw: self.raw, fd })
    }

    pub fn open_write(&self, path: &str) -> Result<File> {
        let fd = check_val((self.raw.open)(
            path.as_ptr(),
            path.len(),
            ffi::FS_MODE_WRITE_TRUNCATE,
        ))?;
        Ok(File { raw: self.raw, fd })
    }

    pub fn open_append(&self, path: &str) -> Result<File> {
        let fd = check_val((self.raw.open)(
            path.as_ptr(),
            path.len(),
            ffi::FS_MODE_APPEND,
        ))?;
        Ok(File { raw: self.raw, fd })
    }

    pub fn open_dir(&self, path: &str) -> Result<Dir> {
        let fd = check_val((self.raw.open_dir)(path.as_ptr(), path.len()))?;
        Ok(Dir { raw: self.raw, fd })
    }

    pub fn stat(&self, path: &str) -> Result<PizzaFileStat> {
        let mut st = PizzaFileStat::empty();
        check((self.raw.stat)(path.as_ptr(), path.len(), &mut st))?;
        Ok(st)
    }

    pub fn remove(&self, path: &str) -> Result<()> {
        check((self.raw.remove)(path.as_ptr(), path.len()))
    }

    /// Renombra o mueve un archivo regular de forma segura ante cortes de luz (`IFACE_FS` v2).
    pub fn rename(&self, src: &str, dst: &str) -> Result<()> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        check((self.raw.rename)(
            src.as_ptr(),
            src.len(),
            dst.as_ptr(),
            dst.len(),
        ))
    }

    /// Crea un subdirectorio 8.3 (idempotente si ya existe como carpeta, `IFACE_FS` v3).
    pub fn mkdir(&self, path: &str) -> Result<()> {
        if self.raw.version < 3 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        check((self.raw.mkdir)(path.as_ptr(), path.len()))
    }
}

/// Archivo abierto en VFS con cierre automático (`Drop`).
pub struct File {
    raw: &'static ffi::PizzaFsApi,
    fd: i32,
}

impl File {
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        let n = check_val((self.raw.read)(self.fd, out.as_mut_ptr(), out.len()))?;
        Ok(n as usize)
    }

    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        let n = check_val((self.raw.write)(self.fd, data.as_ptr(), data.len()))?;
        Ok(n as usize)
    }

    pub fn seek(&mut self, offset: i32, whence: u32) -> Result<u32> {
        let pos = check_val((self.raw.seek)(self.fd, offset, whence))?;
        Ok(pos as u32)
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = (self.raw.close)(self.fd);
    }
}

/// Directorio abierto en VFS con cierre automático (`Drop`).
pub struct Dir {
    raw: &'static ffi::PizzaFsApi,
    fd: i32,
}

impl Dir {
    pub fn next_entry(&mut self) -> Result<Option<PizzaDirEntry>> {
        let mut entry = PizzaDirEntry::empty();
        let rc = (self.raw.readdir)(self.fd, &mut entry);
        if rc == 1 {
            Ok(Some(entry))
        } else if rc == 0 {
            Ok(None)
        } else {
            Err(PizzaError(rc))
        }
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = (self.raw.close)(self.fd);
    }
}

#[derive(Clone, Copy)]
pub struct Telemetry {
    raw: &'static ffi::PizzaTelemetryApi,
}

impl Telemetry {
    pub fn version(&self) -> u32 {
        self.raw.version
    }

    pub fn snapshot(&self) -> Result<TelemetrySnapshot> {
        let mut snap = TelemetrySnapshot::empty();
        check((self.raw.snapshot)(&mut snap))?;
        Ok(snap)
    }

    /// Fija la fecha y hora en el RTC PCF8563 (requiere `IFACE_TELEMETRY` v2 / Fase 31).
    pub fn rtc_set(&self, year: u16, month: u8, day: u8, hour: u8, min: u8, sec: u8) -> Result<()> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        check((self.raw.rtc_set)(year, month, day, hour, min, sec))
    }
}

#[derive(Clone, Copy)]
pub struct Audio {
    raw: &'static ffi::PizzaAudioApi,
}

impl Audio {
    pub fn version(&self) -> u32 {
        self.raw.version
    }

    pub fn init(&self) -> Result<()> {
        check((self.raw.init)())
    }

    pub fn set_volume(&self, pct: u8) -> Result<()> {
        check((self.raw.set_volume)(pct))
    }

    pub fn set_mute(&self, muted: bool) -> Result<()> {
        check((self.raw.set_mute)(u8::from(muted)))
    }

    pub fn beep(&self, freq_hz: u16, duration_ms: u16) -> Result<()> {
        check((self.raw.beep)(freq_hz, duration_ms))
    }

    pub fn stop(&self) -> Result<()> {
        check((self.raw.stop)())
    }

    /// Abre stream PCM no bloqueante (`8000..=48000 Hz`, `1|2` canales, `8|16` bits, `IFACE_AUDIO` v2).
    pub fn pcm_open(&self, sample_rate_hz: u32, channels: u8, bits: u8) -> Result<()> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        check((self.raw.pcm_open)(sample_rate_hz, channels, bits))
    }

    /// Empuja bytes PCM al anillo de baja latencia del kernel (devuelve bytes aceptados).
    pub fn pcm_write(&self, data: &[u8]) -> Result<usize> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        let n = check_val((self.raw.pcm_write)(data.as_ptr(), data.len()))?;
        Ok(n as usize)
    }

    /// Empuja muestras `i16` LE (mono o estéreo intercalado) al stream PCM (`IFACE_AUDIO` v2).
    pub fn pcm_write_i16(&self, samples: &[i16]) -> Result<usize> {
        let bytes = unsafe {
            core::slice::from_raw_parts(samples.as_ptr() as *const u8, samples.len() * 2)
        };
        let written = self.pcm_write(bytes)?;
        Ok(written / 2)
    }

    /// Bytes actualmente en cola en el anillo de salida 44.1 kHz estéreo 16-bit (`IFACE_AUDIO` v2).
    pub fn pcm_queued(&self) -> Result<usize> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        let n = check_val((self.raw.pcm_queued)())?;
        Ok(n as usize)
    }

    /// Cierra el stream PCM y silencia el anillo I2S0 (`IFACE_AUDIO` v2).
    pub fn pcm_close(&self) -> Result<()> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        check((self.raw.pcm_close)())
    }
}

#[derive(Clone, Copy)]
pub struct Smp {
    raw: &'static ffi::PizzaSmpApi,
}

impl Smp {
    pub fn hart_id(&self) -> u32 {
        (self.raw.hart_id)()
    }

    pub fn submit(&self, func: PizzaCore1Fn, a0: usize, a1: usize, a2: usize) -> Result<u32> {
        let seq = check_val((self.raw.submit)(func, a0, a1, a2))?;
        Ok(seq as u32)
    }

    pub fn wait(&self, seq: u32, timeout_ms: u32) -> Result<u32> {
        let mut val = 0u32;
        check((self.raw.wait)(seq, timeout_ms, &mut val))?;
        Ok(val)
    }

    /// Encola `func` en Core 1 y espera su resultado hasta `timeout_ms`.
    pub fn run(
        &self,
        func: PizzaCore1Fn,
        a0: usize,
        a1: usize,
        a2: usize,
        timeout_ms: u32,
    ) -> Result<u32> {
        let seq = self.submit(func, a0, a1, a2)?;
        self.wait(seq, timeout_ms)
    }
}

#[derive(Clone, Copy)]
pub struct Device {
    raw: &'static ffi::PizzaDeviceApi,
}

impl Device {
    pub fn open(&self, name: &str) -> Result<DevHandle> {
        let handle = check_val((self.raw.dev_open)(name.as_ptr(), name.len()))?;
        Ok(DevHandle {
            raw: self.raw,
            handle,
        })
    }

    pub fn pin_status(&self, gpio: u32) -> Result<i32> {
        check_val((self.raw.pin_status)(gpio))
    }

    pub fn pin_claim(&self, gpio: u32) -> Result<()> {
        check((self.raw.pin_claim)(gpio))
    }

    pub fn pin_release(&self, gpio: u32) -> Result<()> {
        check((self.raw.pin_release)(gpio))
    }
}

/// Dispositivo abierto vía `PizzaDeviceApi` con cierre automático (`Drop`).
pub struct DevHandle {
    raw: &'static ffi::PizzaDeviceApi,
    handle: i32,
}

impl DevHandle {
    pub fn ioctl(&mut self, cmd: u32, arg: &mut [u8]) -> Result<i32> {
        check_val((self.raw.dev_ioctl)(
            self.handle,
            cmd,
            arg.as_mut_ptr(),
            arg.len(),
        ))
    }

    pub fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        let n = check_val((self.raw.dev_read)(self.handle, out.as_mut_ptr(), out.len()))?;
        Ok(n as usize)
    }

    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        let n = check_val((self.raw.dev_write)(self.handle, data.as_ptr(), data.len()))?;
        Ok(n as usize)
    }
}

impl Drop for DevHandle {
    fn drop(&mut self) {
        let _ = (self.raw.dev_close)(self.handle);
    }
}

/// Envoltorio ergonómico para los buses `"i2c0"` / `"i2c1"` registrados en `PizzaDeviceApi`.
pub struct I2cDev(DevHandle);

impl Device {
    pub fn open_i2c(&self, bus: u8) -> Result<I2cDev> {
        let name = if bus == 0 { "i2c0" } else { "i2c1" };
        Ok(I2cDev(self.open(name)?))
    }

    pub fn open_gpio(&self) -> Result<GpioDev> {
        Ok(GpioDev(self.open("gpio")?))
    }

    /// Abre el canal binario `"usb_serial"` (ring RX 4 KiB + TX crudo, ideal para streaming >100 Hz).
    pub fn open_usb_serial(&self) -> Result<UsbSerial> {
        Ok(UsbSerial(self.open("usb_serial")?))
    }

    /// Abre `"uart1"` / RS-485 (EXPERIMENTAL: desconectado por defecto, devuelve `ERR_NOT_READY` hasta conectar en `main.rs`).
    pub fn open_uart1(&self) -> Result<Uart1> {
        Ok(Uart1(self.open("uart1")?))
    }
}

impl I2cDev {
    pub fn write(&mut self, addr: u8, data: &[u8]) -> Result<()> {
        if data.len() > 31 {
            return Err(PizzaError(ffi::PIZZA_ERR_INVALID));
        }
        let mut buf = [0u8; 32];
        buf[0] = addr;
        buf[1..1 + data.len()].copy_from_slice(data);
        self.0.ioctl(ffi::IOCTL_I2C_WRITE, &mut buf[..1 + data.len()])?;
        Ok(())
    }

    pub fn write_read(&mut self, addr: u8, tx: &[u8], rx: &mut [u8]) -> Result<()> {
        if tx.is_empty() || tx.len() > 30 || rx.is_empty() || rx.len() > 32 {
            return Err(PizzaError(ffi::PIZZA_ERR_INVALID));
        }
        let payload_len = tx.len().max(rx.len());
        let mut buf = [0u8; 35];
        buf[0] = addr;
        buf[1] = tx.len() as u8;
        buf[2] = rx.len() as u8;
        buf[3..3 + tx.len()].copy_from_slice(tx);
        self.0
            .ioctl(ffi::IOCTL_I2C_WRITE_READ, &mut buf[..3 + payload_len])?;
        rx.copy_from_slice(&buf[3..3 + rx.len()]);
        Ok(())
    }

    pub fn scan(&mut self, out_addrs: &mut [u8]) -> Result<usize> {
        let n = self.0.ioctl(ffi::IOCTL_I2C_SCAN, out_addrs)?;
        Ok(n as usize)
    }
}

/// Envoltorio ergonómico para `"gpio"` (requiere haber reclamado el pin con `device.pin_claim(pin)`).
pub struct GpioDev(DevHandle);

impl GpioDev {
    pub fn config_input(&mut self, pin: u8, pull: u8) -> Result<()> {
        let mut arg = [pin, 0, pull];
        self.0.ioctl(ffi::IOCTL_GPIO_CONFIG, &mut arg)?;
        Ok(())
    }

    pub fn config_output(&mut self, pin: u8) -> Result<()> {
        let mut arg = [pin, 1, ffi::GPIO_PULL_NONE];
        self.0.ioctl(ffi::IOCTL_GPIO_CONFIG, &mut arg)?;
        Ok(())
    }

    pub fn write(&mut self, pin: u8, high: bool) -> Result<()> {
        let mut arg = [pin, u8::from(high)];
        self.0.ioctl(ffi::IOCTL_GPIO_WRITE, &mut arg)?;
        Ok(())
    }

    pub fn read(&mut self, pin: u8) -> Result<bool> {
        let mut arg = [pin, 0];
        let v = self.0.ioctl(ffi::IOCTL_GPIO_READ, &mut arg)?;
        Ok(v != 0)
    }
}


/// Canal serie binario de alta capacidad sobre USB-Serial-JTAG (`"usb_serial"`).
/// Mientras esté abierto, los bytes RX van directo a un ring de 4 KiB sin saturar `InputEvent`.
pub struct UsbSerial(DevHandle);

impl UsbSerial {
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        self.0.read(out)
    }

    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        self.0.write(data)
    }

    pub fn available(&mut self) -> Result<u32> {
        let mut arg = [0u8; 4];
        self.0.ioctl(ffi::IOCTL_USB_SERIAL_AVAILABLE, &mut arg)?;
        Ok(u32::from_le_bytes(arg))
    }

    pub fn flush(&mut self) -> Result<()> {
        let mut empty = [];
        self.0.ioctl(ffi::IOCTL_USB_SERIAL_FLUSH, &mut empty)?;
        Ok(())
    }
}

/// Wrapper RAII para `"uart1"` / RS-485 (EXPERIMENTAL — requiere conectar `drivers::uart1::attach` en `src/main.rs`).
pub struct Uart1(DevHandle);

impl Uart1 {
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        self.0.read(out)
    }

    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        self.0.write(data)
    }

    pub fn config(&mut self, baud: u32, data_bits: u8, parity: u8, stop_bits: u8) -> Result<()> {
        let b = baud.to_le_bytes();
        let mut arg = [b[0], b[1], b[2], b[3], data_bits, parity, stop_bits];
        self.0.ioctl(ffi::IOCTL_UART_CONFIG, &mut arg)?;
        Ok(())
    }

    pub fn set_de_re(&mut self, pin: Option<u8>) -> Result<()> {
        let mut arg = [pin.unwrap_or(0xFF)];
        self.0.ioctl(ffi::IOCTL_UART_SET_DE_RE, &mut arg)?;
        Ok(())
    }

    pub fn available(&mut self) -> Result<u32> {
        let mut arg = [0u8; 4];
        self.0.ioctl(ffi::IOCTL_UART_AVAILABLE, &mut arg)?;
        Ok(u32::from_le_bytes(arg))
    }

    pub fn flush(&mut self) -> Result<()> {
        let mut empty = [];
        self.0.ioctl(ffi::IOCTL_UART_FLUSH, &mut empty)?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct Net {
    raw: &'static ffi::PizzaNetApi,
}

impl Net {
    pub fn version(&self) -> u32 {
        self.raw.version
    }

    pub fn status(&self) -> Result<NetInfo> {
        let mut info = NetInfo::empty();
        check((self.raw.status)(&mut info))?;
        Ok(info)
    }

    pub fn dns_resolve(&self, host: &str, timeout_ms: u32) -> Result<[u8; 4]> {
        let mut ip = [0u8; 4];
        check((self.raw.dns_resolve)(
            host.as_ptr(),
            host.len(),
            timeout_ms,
            ip.as_mut_ptr(),
        ))?;
        Ok(ip)
    }

    /// Devuelve RTT en ms (`>= 0`).
    pub fn ping(&self, ip: [u8; 4], timeout_ms: u32) -> Result<u32> {
        let rtt = check_val((self.raw.ping)(ip.as_ptr(), timeout_ms))?;
        Ok(rtt as u32)
    }

    /// Descarga `url` por HTTP GET hacia `dst` en el VFS y devuelve bytes escritos.
    pub fn http_get_to_file(&self, url: &str, dst: &str, timeout_ms: u32) -> Result<u32> {
        let n = check_val((self.raw.http_get_to_file)(
            url.as_ptr(),
            url.len(),
            dst.as_ptr(),
            dst.len(),
            timeout_ms,
        ))?;
        Ok(n as u32)
    }

    /// Abre una conexión TCP (`IFACE_NET` v2). Si `timeout_ms > 0`, espera hasta `ESTABLISHED`.
    pub fn tcp_connect(&self, ip: [u8; 4], port: u16, timeout_ms: u32) -> Result<TcpStream> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        let sock = check_val((self.raw.tcp_connect)(ip.as_ptr(), port, timeout_ms))?;
        Ok(TcpStream {
            raw: self.raw,
            sock,
        })
    }

    /// Abre un socket UDP (`IFACE_NET` v2). `local_port = 0` asigna un puerto efímero.
    pub fn udp_open(&self, local_port: u16) -> Result<UdpSocket> {
        if self.raw.version < 2 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        let sock = check_val((self.raw.udp_open)(local_port))?;
        Ok(UdpSocket {
            raw: self.raw,
            sock,
        })
    }

    /// Abre un servidor TCP en `local_port` (`IFACE_NET` v3).
    pub fn tcp_listen(&self, local_port: u16) -> Result<TcpListener> {
        if self.raw.version < 3 {
            return Err(PizzaError(ffi::PIZZA_ERR_UNSUPPORTED));
        }
        let sock = check_val((self.raw.tcp_listen)(local_port))?;
        Ok(TcpListener {
            raw: self.raw,
            sock,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TcpState {
    Closed,
    Connecting,
    Established,
    CloseWait,
    Closing,
    Listen,
}

pub struct TcpListener {
    raw: &'static ffi::PizzaNetApi,
    sock: i32,
}

impl TcpListener {
    /// Acepta una conexión entrante sin bloquear (`Ok(None)` si aún no hay clientes).
    pub fn accept(&self) -> Result<Option<(TcpStream, [u8; 4], u16)>> {
        let mut ip = [0u8; 4];
        let mut port = 0u16;
        let rc = (self.raw.tcp_accept)(self.sock, ip.as_mut_ptr(), &mut port);
        if rc == ffi::PIZZA_ERR_NOT_READY {
            return Ok(None);
        }
        let client_sock = check_val(rc)?;
        Ok(Some((
            TcpStream {
                raw: self.raw,
                sock: client_sock,
            },
            ip,
            port,
        )))
    }
}

impl Drop for TcpListener {
    fn drop(&mut self) {
        let _ = (self.raw.tcp_close)(self.sock);
    }
}

pub struct TcpStream {
    raw: &'static ffi::PizzaNetApi,
    sock: i32,
}

impl TcpStream {
    pub fn send(&self, data: &[u8]) -> Result<usize> {
        let n = check_val((self.raw.tcp_send)(self.sock, data.as_ptr(), data.len()))?;
        Ok(n as usize)
    }

    /// Lectura no bloqueante: `Ok(0)` si aún no hay datos, `Err(PizzaError(PIZZA_ERR_NOT_READY))` en EOF.
    pub fn recv(&self, out: &mut [u8]) -> Result<usize> {
        let n = check_val((self.raw.tcp_recv)(self.sock, out.as_mut_ptr(), out.len()))?;
        Ok(n as usize)
    }

    pub fn state(&self) -> Result<TcpState> {
        let st = check_val((self.raw.tcp_state)(self.sock))?;
        Ok(match st {
            ffi::TCP_STATE_CONNECTING => TcpState::Connecting,
            ffi::TCP_STATE_ESTABLISHED => TcpState::Established,
            ffi::TCP_STATE_CLOSE_WAIT => TcpState::CloseWait,
            ffi::TCP_STATE_CLOSING => TcpState::Closing,
            ffi::TCP_STATE_LISTEN => TcpState::Listen,
            _ => TcpState::Closed,
        })
    }
}

impl Drop for TcpStream {
    fn drop(&mut self) {
        let _ = (self.raw.tcp_close)(self.sock);
    }
}

pub struct UdpSocket {
    raw: &'static ffi::PizzaNetApi,
    sock: i32,
}

impl UdpSocket {
    /// Envía un datagrama UDP (hasta 458 B). Devuelve bytes enviados.
    pub fn send_to(&self, ip: [u8; 4], port: u16, data: &[u8]) -> Result<usize> {
        let n = check_val((self.raw.udp_send_to)(
            self.sock,
            ip.as_ptr(),
            port,
            data.as_ptr(),
            data.len(),
        ))?;
        Ok(n as usize)
    }

    /// Lectura no bloqueante: `Ok(None)` si no hay datagramas pendientes.
    pub fn recv_from(&self, out: &mut [u8]) -> Result<Option<(usize, [u8; 4], u16)>> {
        let mut src_ip = [0u8; 4];
        let mut src_port = 0u16;
        let n = check_val((self.raw.udp_recv_from)(
            self.sock,
            out.as_mut_ptr(),
            out.len(),
            src_ip.as_mut_ptr(),
            &mut src_port,
        ))?;
        if n == 0 {
            Ok(None)
        } else {
            Ok(Some((n as usize, src_ip, src_port)))
        }
    }
}

impl Drop for UdpSocket {
    fn drop(&mut self) {
        let _ = (self.raw.udp_close)(self.sock);
    }
}

// ---------------------------------------------------------------------------
// Macros de entrada y panic handler
// ---------------------------------------------------------------------------

/// Genera el punto de entrada `pizza_main` en `.text.pizza_main` validando ABI v1
/// y entregando `(&App, Args<'_>)` a la función `fn(&pizza_sdk::App, pizza_sdk::Args<'_>) -> i32`.
#[macro_export]
macro_rules! pizza_entry {
    ($main_fn:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text.pizza_main")]
        pub extern "C" fn pizza_main(
            api_ptr: *const $crate::ffi::PizzaApi,
            argc: i32,
            argv: *const *const u8,
        ) -> i32 {
            let Ok(app) = (unsafe { $crate::App::from_raw(api_ptr) }) else {
                return $crate::ffi::PIZZA_ERR_UNSUPPORTED;
            };
            let args = unsafe { $crate::Args::from_raw(argc, argv) };
            $main_fn(&app, args)
        }
    };
}

/// Instala un `#[panic_handler]` minimalista `#![no_std]` para apps `/bin`.
#[macro_export]
macro_rules! default_panic_handler {
    () => {
        #[panic_handler]
        fn _pizza_panic(_info: &core::panic::PanicInfo) -> ! {
            loop {
                core::hint::spin_loop();
            }
        }
    };
}
