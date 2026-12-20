/// Subsistema multimedia modular `#![no_std]` (decoders de imagen y futura base para video MJPEG).
/// Cada formato vive en su propio submódulo (`bmp`, `jpeg`, y a futuro `png`, `qoi`, etc.).

pub mod avi;
pub mod bmp;
pub mod jpeg;
pub mod wav;

use core::sync::atomic::{AtomicBool, Ordering};
use crate::drivers::hw_jpeg::{self, HwJpegError};
use crate::platform::{console, psram};

/// Región PSRAM para archivo crudo leído desde microSD (8 MiB @ 16 MiB).
pub const MEDIA_RAW_OFFSET: usize = 16 * 1024 * 1024;
pub const MEDIA_RAW_MAX: usize = 8 * 1024 * 1024;

/// Región PSRAM para superficie decodificada BGR888 lista para Display (8 MiB @ 24 MiB).
pub const MEDIA_RGB_OFFSET: usize = 24 * 1024 * 1024;
pub const MEDIA_RGB_MAX: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct ImageInfo {
    pub width: u16,
    pub height: u16,
    pub format: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub enum MediaError {
    Unsupported(&'static str),
    Corrupt(&'static str),
    TooLarge,
    NoPsram,
}

static HW_JPEG_ERR_LOGGED: AtomicBool = AtomicBool::new(false);
static LAST_DECODE_HW: AtomicBool = AtomicBool::new(false);

/// Devuelve `true` si la última decodificación escribió directo en PSRAM por DMA (`JPEG-HW`).
pub fn last_decode_was_hw() -> bool {
    LAST_DECODE_HW.load(Ordering::Relaxed)
}

/// Decodifica JPEG usando el acelerador HW del ESP32-P4 (`JPEG` + `2D-DMA`),
/// con fallback transparente a software (`media::jpeg`) si no es soportado o falla.
pub fn decode_jpeg(raw: &[u8], out_bgr: &mut [u8]) -> Result<ImageInfo, MediaError> {
    let out_dirty = !LAST_DECODE_HW.load(Ordering::Relaxed);
    match hw_jpeg::decode_bgr888_ex(raw, out_bgr, out_dirty, false) {
        Ok((width, height)) => {
            LAST_DECODE_HW.store(true, Ordering::Relaxed);
            Ok(ImageInfo {
                width,
                height,
                format: "JPEG-HW",
            })
        }
        Err(HwJpegError::Unsupported) => {
            LAST_DECODE_HW.store(false, Ordering::Relaxed);
            jpeg::decode(raw, out_bgr)
        }
        Err(err) => {
            if !HW_JPEG_ERR_LOGGED.swap(true, Ordering::Relaxed) {
                console::warn!(
                    "hw_jpeg",
                    "Fallback a SW por error HW: {:?} (aviso unico)",
                    err
                );
            }
            LAST_DECODE_HW.store(false, Ordering::Relaxed);
            jpeg::decode(raw, out_bgr)
        }
    }
}

/// Despachador modular de codecs por firma (magic bytes).
/// Para agregar un formato nuevo: crear `src/media/<fmt>.rs` y sumar una rama acá.
pub fn decode_image(raw: &[u8], out_bgr: &mut [u8]) -> Result<ImageInfo, MediaError> {
    if jpeg::matches(raw) {
        return decode_jpeg(raw, out_bgr);
    }
    if bmp::matches(raw) {
        LAST_DECODE_HW.store(false, Ordering::Relaxed);
        return bmp::decode(raw, out_bgr);
    }
    Err(MediaError::Unsupported(
        "formato aun sin decoder (actualmente: JPEG Baseline y BMP 24/32-bit)",
    ))
}

/// Decodifica una imagen cargada en `MEDIA_RAW` hacia la superficie `MEDIA_RGB` en PSRAM.
pub fn decode_from_psram(raw_offset: usize, raw_len: usize) -> Result<ImageInfo, MediaError> {
    let raw = unsafe { psram::slice_at(raw_offset, raw_len) }.ok_or(MediaError::NoPsram)?;
    let out = unsafe { psram::slice_at(MEDIA_RGB_OFFSET, MEDIA_RGB_MAX) }.ok_or(MediaError::NoPsram)?;
    decode_image(raw, out)
}