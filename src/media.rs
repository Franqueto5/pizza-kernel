/// Subsistema multimedia modular `#![no_std]` (decoders de imagen y futura base para video MJPEG).
/// Cada formato vive en su propio submódulo (`bmp`, `jpeg`, y a futuro `png`, `qoi`, etc.).

pub mod bmp;
pub mod jpeg;
pub mod wav;

use crate::platform::psram;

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

/// Despachador modular de codecs por firma (magic bytes).
/// Para agregar un formato nuevo: crear `src/media/<fmt>.rs` y sumar una rama acá.
pub fn decode_image(raw: &[u8], out_bgr: &mut [u8]) -> Result<ImageInfo, MediaError> {
    if jpeg::matches(raw) {
        return jpeg::decode(raw, out_bgr);
    }
    if bmp::matches(raw) {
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