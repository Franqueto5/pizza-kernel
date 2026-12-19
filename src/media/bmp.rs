/// Decoder BMP sin compresión (24-bit BGR y 32-bit BGRA, top-down y bottom-up).

use super::{ImageInfo, MediaError};

pub fn matches(raw: &[u8]) -> bool {
    raw.len() >= 54 && &raw[0..2] == b"BM"
}

pub fn decode(raw: &[u8], out_bgr: &mut [u8]) -> Result<ImageInfo, MediaError> {
    if !matches(raw) {
        return Err(MediaError::Corrupt("cabecera BMP incompleta"));
    }
    let pixel_offset = u32::from_le_bytes([raw[10], raw[11], raw[12], raw[13]]) as usize;
    let dib_size = u32::from_le_bytes([raw[14], raw[15], raw[16], raw[17]]);
    if dib_size < 40 {
        return Err(MediaError::Unsupported("BMP antiguo (DIB < 40 B)"));
    }

    let w_i32 = i32::from_le_bytes([raw[18], raw[19], raw[20], raw[21]]);
    let h_i32 = i32::from_le_bytes([raw[22], raw[23], raw[24], raw[25]]);
    let planes = u16::from_le_bytes([raw[26], raw[27]]);
    let bpp = u16::from_le_bytes([raw[28], raw[29]]);
    let compression = u32::from_le_bytes([raw[30], raw[31], raw[32], raw[33]]);

    if w_i32 <= 0 || h_i32 == 0 || planes != 1 {
        return Err(MediaError::Corrupt("dimensiones BMP invalidas"));
    }
    if compression != 0 || (bpp != 24 && bpp != 32) {
        return Err(MediaError::Unsupported("solo BMP sin compresion 24/32-bit"));
    }

    let width = w_i32 as usize;
    let height = h_i32.unsigned_abs() as usize;
    let top_down = h_i32 < 0;
    if width > u16::MAX as usize || height > u16::MAX as usize {
        return Err(MediaError::TooLarge);
    }

    let dst_row_bytes = width.checked_mul(3).ok_or(MediaError::TooLarge)?;
    let total_bgr = dst_row_bytes.checked_mul(height).ok_or(MediaError::TooLarge)?;
    if total_bgr > out_bgr.len() {
        return Err(MediaError::TooLarge);
    }

    let src_bpp = usize::from(bpp / 8);
    let src_stride = (width * src_bpp + 3) & !3;
    if pixel_offset.saturating_add(src_stride * height) > raw.len() {
        return Err(MediaError::Corrupt("datos de pixeles BMP truncados"));
    }

    for y in 0..height {
        let src_y = if top_down { y } else { height - 1 - y };
        let src_row = &raw[pixel_offset + src_y * src_stride..pixel_offset + src_y * src_stride + width * src_bpp];
        let dst_row = &mut out_bgr[y * dst_row_bytes..(y + 1) * dst_row_bytes];
        if src_bpp == 3 {
            dst_row.copy_from_slice(src_row);
        } else {
            for x in 0..width {
                let s = x * 4;
                let d = x * 3;
                dst_row[d] = src_row[s];
                dst_row[d + 1] = src_row[s + 1];
                dst_row[d + 2] = src_row[s + 2];
            }
        }
    }

    Ok(ImageInfo {
        width: width as u16,
        height: height as u16,
        format: if bpp == 24 { "BMP24" } else { "BMP32" },
    })
}