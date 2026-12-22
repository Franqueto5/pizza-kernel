/// Subsistema multimedia modular `#![no_std]` (decoders de imagen y video MJPEG).
/// Desacoplado de `drivers/` mediante hook registrable de aceleración JPEG HW (`C3-M05`) y
/// sin estado global mutable de decodificación (`DecodeResult` explícito).

pub mod avi;
pub mod bmp;
pub mod jpeg;
pub mod wav;

use core::sync::atomic::{AtomicUsize, Ordering};
use crate::platform::psram;

/// Regiones PSRAM de multimedia centralizadas en `platform::psram::map`.
pub use crate::platform::psram::map::{
    MEDIA_RAW_MAX, MEDIA_RAW_OFFSET, MEDIA_RGB_MAX, MEDIA_RGB_OFFSET, MEDIA_RGB_SLOT_BYTES,
};

#[derive(Clone, Copy, Debug)]
pub struct ImageInfo {
    pub width: u16,
    pub height: u16,
    pub format: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct DecodeResult {
    pub info: ImageInfo,
    pub used_hw: bool,
    pub is_rgb565: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum MediaError {
    Unsupported(&'static str),
    Corrupt(&'static str),
    TooLarge,
    NoPsram,
    Overlap,
}

/// Firma del acelerador JPEG por hardware registrado desde `main.rs` (evita dependencia `media -> drivers`).
pub type HwJpegDecodeFn =
    fn(raw: &[u8], out_buf: &mut [u8], out_dirty: bool, rgb565: bool) -> Option<(u16, u16)>;

static HW_JPEG_DECODER: AtomicUsize = AtomicUsize::new(0);

/// Registra el decodificador JPEG por hardware (se invoca una sola vez en el arranque).
pub fn register_hw_jpeg(f: HwJpegDecodeFn) {
    HW_JPEG_DECODER.store(f as usize, Ordering::Release);
}

#[inline]
fn hw_jpeg_decoder() -> Option<HwJpegDecodeFn> {
    let ptr = HW_JPEG_DECODER.load(Ordering::Acquire);
    if ptr == 0 {
        None
    } else {
        // SAFETY: únicamente `register_hw_jpeg` almacena un `HwJpegDecodeFn` válido.
        Some(unsafe { core::mem::transmute::<usize, HwJpegDecodeFn>(ptr) })
    }
}

/// Helper unificado de decodificación JPEG HW con fallback transparente a software (`C3-X04`).
fn decode_jpeg_inner(
    raw: &[u8],
    out_buf: &mut [u8],
    out_dirty: bool,
    rgb565: bool,
) -> Result<DecodeResult, MediaError> {
    if let Some(hw_decode) = hw_jpeg_decoder() {
        if let Some((width, height)) = hw_decode(raw, out_buf, out_dirty, rgb565) {
            return Ok(DecodeResult {
                info: ImageInfo {
                    width,
                    height,
                    format: "JPEG-HW",
                },
                used_hw: true,
                is_rgb565: rgb565,
            });
        }
    }
    jpeg::decode(raw, out_buf).map(|info| DecodeResult {
        info,
        used_hw: false,
        is_rgb565: false,
    })
}

/// Decodifica un frame MJPEG al slot `0` o `1` dentro de `MEDIA_RGB` para el pipeline de video.
/// El caller indica `out_dirty` según el estado de su propio slot y recibe `DecodeResult` explícito.
pub fn decode_jpeg_video(
    raw: &[u8],
    slot: u8,
    out_dirty: bool,
) -> Result<(DecodeResult, usize), MediaError> {
    let slot_idx = usize::from(slot & 1);
    let rgb_offset = MEDIA_RGB_OFFSET + slot_idx * MEDIA_RGB_SLOT_BYTES;
    let out_bgr =
        unsafe { psram::slice_at(rgb_offset, MEDIA_RGB_SLOT_BYTES) }.ok_or(MediaError::NoPsram)?;

    let res = decode_jpeg_inner(raw, out_bgr, out_dirty, true)?;
    Ok((res, rgb_offset))
}

/// Decodifica JPEG usando el acelerador HW si está registrado, con fallback transparente a software.
pub fn decode_jpeg(
    raw: &[u8],
    out_bgr: &mut [u8],
    out_dirty: bool,
) -> Result<DecodeResult, MediaError> {
    decode_jpeg_inner(raw, out_bgr, out_dirty, false)
}

/// Despachador modular de codecs por firma (magic bytes).
pub fn decode_image(raw: &[u8], out_bgr: &mut [u8]) -> Result<DecodeResult, MediaError> {
    if jpeg::matches(raw) {
        return decode_jpeg(raw, out_bgr, true);
    }
    if bmp::matches(raw) {
        return bmp::decode(raw, out_bgr).map(|info| DecodeResult {
            info,
            used_hw: false,
            is_rgb565: false,
        });
    }
    Err(MediaError::Unsupported(
        "formato aun sin decoder (actualmente: JPEG Baseline y BMP 24/32-bit)",
    ))
}

/// Decodifica una imagen cargada en PSRAM hacia `MEDIA_RGB`, validando que origen y destino
/// no se solapen (`C3-M05`).
pub fn decode_from_psram(raw_offset: usize, raw_len: usize) -> Result<DecodeResult, MediaError> {
    let raw_end = raw_offset.checked_add(raw_len).ok_or(MediaError::TooLarge)?;
    let rgb_end = MEDIA_RGB_OFFSET + MEDIA_RGB_MAX;
    if raw_offset < rgb_end && raw_end > MEDIA_RGB_OFFSET {
        return Err(MediaError::Overlap);
    }
    let raw = unsafe { psram::slice_at(raw_offset, raw_len) }.ok_or(MediaError::NoPsram)?;
    let out = unsafe { psram::slice_at(MEDIA_RGB_OFFSET, MEDIA_RGB_MAX) }.ok_or(MediaError::NoPsram)?;
    decode_image(raw, out)
}