/// Demuxer streaming `#![no_std]` para video AVI (MJPEG + PCM opcional) y MJPEG crudo.
/// Sin heap ni `unsafe`, desacoplado del filesystem mediante `ByteReader`.

use super::MediaError;

/// Fuente secuencial de bytes (implementada luego sobre `Fat32FileReader`).
pub trait ByteReader {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()>;
    fn skip(&mut self, n: u32) -> Result<u32, ()>;
    fn pos(&self) -> u32;
    fn remaining(&self) -> u32;
}

#[derive(Clone, Copy, Debug)]
pub struct AviAudioInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct VideoInfo {
    pub width: u16,
    pub height: u16,
    pub fps_num: u32,
    pub fps_den: u32,
    pub frame_us: u32,
    pub total_frames: u32,
    pub audio: Option<AviAudioInfo>,
    pub is_raw_mjpeg: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum AviChunk {
    /// Frame JPEG completo en `video_dst[..len]` (`len == 0` = frame vacío/duplicado o salteado).
    VideoFrame { len: usize },
    /// Bloque PCM crudo escrito directamente en `audio_ring[offset..offset + len]`.
    AudioPcm { offset: usize, len: usize },
    /// Fin del stream (`movi` terminado o EOF).
    Eof,
}

#[derive(Clone, Copy, Debug)]
pub enum SkippedChunk {
    VideoFrame,
    AudioPcm,
    Eof,
}

pub struct AviDemuxer {
    info: VideoInfo,
    movi_end: u32,
    video_stream_id: u8,
    audio_stream_id: u8,
    // Buffer de lectura adelantada solo para MJPEG crudo (evita retroceder el reader).
    carry: [u8; 512],
    carry_pos: usize,
    carry_len: usize,
}

impl AviDemuxer {
    pub fn info(&self) -> VideoInfo {
        self.info
    }

    /// Inspecciona la cabecera del archivo y deja el reader posicionado al inicio del stream.
    pub fn open<R: ByteReader>(r: &mut R) -> Result<Self, MediaError> {
        let mut hdr = [0u8; 12];
        read_exact(r, &mut hdr)?;

        // Caso 1: MJPEG crudo (frames JPEG concatenados FF D8 .. FF D9).
        if hdr[0] == 0xFF && hdr[1] == 0xD8 && hdr[2] == 0xFF {
            let mut carry = [0u8; 512];
            carry[..12].copy_from_slice(&hdr);
            return Ok(Self {
                info: VideoInfo {
                    width: 0,
                    height: 0,
                    fps_num: 15,
                    fps_den: 1,
                    frame_us: 66_667,
                    total_frames: 0,
                    audio: None,
                    is_raw_mjpeg: true,
                },
                movi_end: u32::MAX,
                video_stream_id: 0,
                audio_stream_id: 0xFF,
                carry,
                carry_pos: 0,
                carry_len: 12,
            });
        }

        // Caso 2: Contenedor AVI (`RIFF....AVI `).
        if &hdr[0..4] != b"RIFF" || &hdr[8..12] != b"AVI " {
            return Err(MediaError::Unsupported(
                "formato de video no soportado (usa AVI MJPEG o MJPEG crudo)",
            ));
        }

        let mut width: u16 = 0;
        let mut height: u16 = 0;
        let mut avih_frame_us: u32 = 0;
        let mut total_frames: u32 = 0;
        let mut fps_num: u32 = 0;
        let mut fps_den: u32 = 0;
        let mut strh_frame_us: u32 = 0;
        let mut video_stream_id: Option<u8> = None;
        let mut video_is_mjpeg = false;
        let mut audio_stream_id: Option<u8> = None;
        let mut audio_info: Option<AviAudioInfo> = None;

        while r.remaining() >= 8 {
            let (fourcc, size) = read_chunk_hdr(r)?;
            let padded = size.saturating_add(size & 1);

            if &fourcc == b"LIST" {
                if size < 4 {
                    skip_exact(r, padded)?;
                    continue;
                }
                let mut list_type = [0u8; 4];
                read_exact(r, &mut list_type)?;
                let body_len = size - 4;
                let list_end = r.pos().saturating_add(body_len);

                if &list_type == b"hdrl" {
                    parse_hdrl(
                        r,
                        list_end,
                        &mut width,
                        &mut height,
                        &mut avih_frame_us,
                        &mut total_frames,
                        &mut fps_num,
                        &mut fps_den,
                        &mut strh_frame_us,
                        &mut video_stream_id,
                        &mut video_is_mjpeg,
                        &mut audio_stream_id,
                        &mut audio_info,
                    )?;
                    if r.pos() < list_end {
                        skip_exact(r, list_end - r.pos())?;
                    }
                    if (size & 1) != 0 {
                        let _ = r.skip(1);
                    }
                } else if &list_type == b"movi" {
                    let vid_id = video_stream_id.ok_or(MediaError::Corrupt(
                        "AVI sin pista de video (vids)",
                    ))?;
                    if !video_is_mjpeg {
                        return Err(MediaError::Unsupported(
                            "AVI requiere codec de video MJPEG (MJPG)",
                        ));
                    }

                    let frame_us = if strh_frame_us > 0 {
                        strh_frame_us
                    } else if avih_frame_us > 0 {
                        avih_frame_us
                    } else {
                        50_000 // fallback 20 fps
                    };

                    if fps_num == 0 || fps_den == 0 {
                        fps_num = (1_000_000 / frame_us.max(1)).max(1);
                        fps_den = 1;
                    }

                    return Ok(Self {
                        info: VideoInfo {
                            width,
                            height,
                            fps_num,
                            fps_den,
                            frame_us,
                            total_frames,
                            audio: audio_info,
                            is_raw_mjpeg: false,
                        },
                        movi_end: list_end,
                        video_stream_id: vid_id,
                        audio_stream_id: audio_stream_id.unwrap_or(0xFF),
                        carry: [0u8; 512],
                        carry_pos: 0,
                        carry_len: 0,
                    });
                } else {
                    skip_exact(r, body_len.saturating_add(size & 1))?;
                }
            } else {
                skip_exact(r, padded)?;
            }
        }

        Err(MediaError::Corrupt("AVI sin bloque 'movi'"))
    }

    /// Saltea el siguiente chunk relevante sin leer su payload a PSRAM (para `seek` rápido).
    pub fn skip_next_chunk<R: ByteReader>(
        &mut self,
        r: &mut R,
    ) -> Result<SkippedChunk, MediaError> {
        if self.info.is_raw_mjpeg {
            return self.skip_raw_mjpeg(r);
        }

        loop {
            if r.pos() >= self.movi_end || r.remaining() < 8 {
                return Ok(SkippedChunk::Eof);
            }

            let (fourcc, size) = read_chunk_hdr(r)?;

            if &fourcc == b"LIST" {
                if size < 4 {
                    skip_exact(r, size.saturating_add(size & 1))?;
                } else {
                    let mut list_type = [0u8; 4];
                    read_exact(r, &mut list_type)?;
                }
                continue;
            }

            if &fourcc == b"idx1" {
                return Ok(SkippedChunk::Eof);
            }

            let padded = size.saturating_add(size & 1);
            let stream_id = parse_hex2(fourcc[0], fourcc[1]);
            let kind = &fourcc[2..4];

            skip_exact(r, padded)?;

            if stream_id == Some(self.video_stream_id) && (kind == b"dc" || kind == b"db") {
                return Ok(SkippedChunk::VideoFrame);
            }
            if self.info.audio.is_some()
                && stream_id == Some(self.audio_stream_id)
                && kind == b"wb"
            {
                return Ok(SkippedChunk::AudioPcm);
            }
        }
    }

    /// Lee el siguiente chunk relevante: video hacia `video_dst` (o lo saltea en SD si `skip_video`)
    /// y audio PCM directamente hacia el anillo compartido `audio_ring` sin copia intermedia.
    pub fn next_chunk<R: ByteReader>(
        &mut self,
        r: &mut R,
        video_dst: &mut [u8],
        audio_ring: &mut [u8],
        audio_pos: &mut usize,
        skip_video: bool,
    ) -> Result<AviChunk, MediaError> {
        if self.info.is_raw_mjpeg {
            if skip_video {
                return match self.skip_raw_mjpeg(r)? {
                    SkippedChunk::VideoFrame => Ok(AviChunk::VideoFrame { len: 0 }),
                    _ => Ok(AviChunk::Eof),
                };
            }
            return self.next_raw_mjpeg(r, video_dst);
        }

        loop {
            if r.pos() >= self.movi_end || r.remaining() < 8 {
                return Ok(AviChunk::Eof);
            }

            let (fourcc, size) = read_chunk_hdr(r)?;

            // Sub-lista `rec ` dentro de `movi`: consumir los 4 bytes de tipo y seguir.
            if &fourcc == b"LIST" {
                if size < 4 {
                    skip_exact(r, size.saturating_add(size & 1))?;
                } else {
                    let mut list_type = [0u8; 4];
                    read_exact(r, &mut list_type)?;
                }
                continue;
            }

            if &fourcc == b"idx1" {
                return Ok(AviChunk::Eof);
            }

            let pad = size & 1;
            let stream_id = parse_hex2(fourcc[0], fourcc[1]);
            let kind = &fourcc[2..4];

            if stream_id == Some(self.video_stream_id) && (kind == b"dc" || kind == b"db") {
                if size == 0 || skip_video {
                    if size > 0 {
                        skip_exact(r, size.saturating_add(pad))?;
                    }
                    return Ok(AviChunk::VideoFrame { len: 0 });
                }
                let len = size as usize;
                if len > video_dst.len() {
                    skip_exact(r, size.saturating_add(pad))?;
                    return Err(MediaError::TooLarge);
                }
                read_exact(r, &mut video_dst[..len])?;
                if pad != 0 {
                    let _ = r.skip(1);
                }
                return Ok(AviChunk::VideoFrame { len });
            }

            if self.info.audio.is_some()
                && stream_id == Some(self.audio_stream_id)
                && kind == b"wb"
            {
                if size == 0 {
                    continue;
                }
                let len = size as usize;
                if len > audio_ring.len() {
                    skip_exact(r, size.saturating_add(pad))?;
                    continue;
                }
                if *audio_pos + len > audio_ring.len() {
                    *audio_pos = 0;
                }
                let off = *audio_pos;
                read_exact(r, &mut audio_ring[off..off + len])?;
                *audio_pos = off + len;
                if pad != 0 {
                    let _ = r.skip(1);
                }
                return Ok(AviChunk::AudioPcm { offset: off, len });
            }

            // Chunk desconocido (`JUNK`, `00pc`, otra pista): saltear.
            skip_exact(r, size.saturating_add(pad))?;
        }
    }

    fn skip_raw_mjpeg<R: ByteReader>(&mut self, r: &mut R) -> Result<SkippedChunk, MediaError> {
        let mut started = false;
        let mut prev: u8 = 0;

        loop {
            if self.carry_pos >= self.carry_len {
                let n = r
                    .read(&mut self.carry)
                    .map_err(|_| MediaError::Corrupt("error leyendo MJPEG"))?;
                if n == 0 {
                    return Ok(if started {
                        SkippedChunk::VideoFrame
                    } else {
                        SkippedChunk::Eof
                    });
                }
                self.carry_pos = 0;
                self.carry_len = n;
            }

            let b = self.carry[self.carry_pos];
            self.carry_pos += 1;

            if !started {
                if prev == 0xFF && b == 0xD8 {
                    started = true;
                }
            } else if prev == 0xFF && b == 0xD9 {
                return Ok(SkippedChunk::VideoFrame);
            }
            prev = b;
        }
    }

    fn next_raw_mjpeg<R: ByteReader>(
        &mut self,
        r: &mut R,
        dst: &mut [u8],
    ) -> Result<AviChunk, MediaError> {
        let mut started = false;
        let mut prev: u8 = 0;
        let mut out_len: usize = 0;

        loop {
            if self.carry_pos >= self.carry_len {
                let n = r
                    .read(&mut self.carry)
                    .map_err(|_| MediaError::Corrupt("error leyendo MJPEG"))?;
                if n == 0 {
                    if started && out_len > 2 {
                        return Ok(AviChunk::VideoFrame { len: out_len });
                    }
                    return Ok(AviChunk::Eof);
                }
                self.carry_pos = 0;
                self.carry_len = n;
            }

            let b = self.carry[self.carry_pos];
            self.carry_pos += 1;

            if !started {
                if prev == 0xFF && b == 0xD8 {
                    if dst.len() < 2 {
                        return Err(MediaError::TooLarge);
                    }
                    dst[0] = 0xFF;
                    dst[1] = 0xD8;
                    out_len = 2;
                    started = true;
                }
                prev = b;
                continue;
            }

            if out_len >= dst.len() {
                return Err(MediaError::TooLarge);
            }
            dst[out_len] = b;
            out_len += 1;

            if prev == 0xFF && b == 0xD9 {
                return Ok(AviChunk::VideoFrame { len: out_len });
            }
            prev = b;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_hdrl<R: ByteReader>(
    r: &mut R,
    hdrl_end: u32,
    width: &mut u16,
    height: &mut u16,
    avih_frame_us: &mut u32,
    total_frames: &mut u32,
    fps_num: &mut u32,
    fps_den: &mut u32,
    strh_frame_us: &mut u32,
    video_stream_id: &mut Option<u8>,
    video_is_mjpeg: &mut bool,
    audio_stream_id: &mut Option<u8>,
    audio_info: &mut Option<AviAudioInfo>,
) -> Result<(), MediaError> {
    let mut stream_idx: u8 = 0;

    while r.pos().saturating_add(8) <= hdrl_end {
        let (fourcc, size) = read_chunk_hdr(r)?;
        let padded = size.saturating_add(size & 1);

        if &fourcc == b"avih" && size >= 40 {
            let mut buf = [0u8; 40];
            read_exact(r, &mut buf)?;
            *avih_frame_us = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            *total_frames = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
            let w = u32::from_le_bytes([buf[32], buf[33], buf[34], buf[35]]);
            let h = u32::from_le_bytes([buf[36], buf[37], buf[38], buf[39]]);
            if w > 0 && w <= u16::MAX as u32 {
                *width = w as u16;
            }
            if h > 0 && h <= u16::MAX as u32 {
                *height = h as u16;
            }
            skip_exact(r, padded.saturating_sub(40))?;
        } else if &fourcc == b"LIST" && size >= 4 {
            let mut list_type = [0u8; 4];
            read_exact(r, &mut list_type)?;
            let body_len = size - 4;
            let list_end = r.pos().saturating_add(body_len);

            if &list_type == b"strl" {
                parse_strl(
                    r,
                    list_end,
                    stream_idx,
                    width,
                    height,
                    fps_num,
                    fps_den,
                    strh_frame_us,
                    video_stream_id,
                    video_is_mjpeg,
                    audio_stream_id,
                    audio_info,
                )?;
                stream_idx = stream_idx.saturating_add(1);
                if r.pos() < list_end {
                    skip_exact(r, list_end - r.pos())?;
                }
                if (size & 1) != 0 {
                    let _ = r.skip(1);
                }
            } else {
                skip_exact(r, body_len.saturating_add(size & 1))?;
            }
        } else {
            skip_exact(r, padded)?;
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn parse_strl<R: ByteReader>(
    r: &mut R,
    strl_end: u32,
    stream_idx: u8,
    width: &mut u16,
    height: &mut u16,
    fps_num: &mut u32,
    fps_den: &mut u32,
    strh_frame_us: &mut u32,
    video_stream_id: &mut Option<u8>,
    video_is_mjpeg: &mut bool,
    audio_stream_id: &mut Option<u8>,
    audio_info: &mut Option<AviAudioInfo>,
) -> Result<(), MediaError> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Other,
        Vids,
        Auds,
    }
    let mut cur_kind = Kind::Other;

    while r.pos().saturating_add(8) <= strl_end {
        let (fourcc, size) = read_chunk_hdr(r)?;
        let padded = size.saturating_add(size & 1);

        if &fourcc == b"strh" && size >= 48 {
            let mut buf = [0u8; 48];
            read_exact(r, &mut buf)?;
            let fcc_type = &buf[0..4];
            let fcc_handler = &buf[4..8];
            let dw_scale = u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]);
            let dw_rate = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);

            if fcc_type == b"vids" && video_stream_id.is_none() {
                cur_kind = Kind::Vids;
                *video_stream_id = Some(stream_idx);
                if is_mjpeg_fourcc(fcc_handler) {
                    *video_is_mjpeg = true;
                }
                if dw_scale > 0 && dw_rate > 0 {
                    *fps_num = dw_rate;
                    *fps_den = dw_scale;
                    let us = (u64::from(dw_scale) * 1_000_000) / u64::from(dw_rate);
                    if us > 0 && us <= u32::MAX as u64 {
                        *strh_frame_us = us as u32;
                    }
                }
            } else if fcc_type == b"auds" && audio_stream_id.is_none() {
                cur_kind = Kind::Auds;
                *audio_stream_id = Some(stream_idx);
            } else {
                cur_kind = Kind::Other;
            }
            skip_exact(r, padded.saturating_sub(48))?;
        } else if &fourcc == b"strf" {
            if cur_kind == Kind::Vids && size >= 40 {
                let mut buf = [0u8; 40];
                read_exact(r, &mut buf)?;
                let w = i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]).unsigned_abs();
                let h = i32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]).unsigned_abs();
                if *width == 0 && w > 0 && w <= u16::MAX as u32 {
                    *width = w as u16;
                }
                if *height == 0 && h > 0 && h <= u16::MAX as u32 {
                    *height = h as u16;
                }
                if is_mjpeg_fourcc(&buf[16..20]) {
                    *video_is_mjpeg = true;
                }
                skip_exact(r, padded.saturating_sub(40))?;
            } else if cur_kind == Kind::Auds && size >= 16 {
                let mut buf = [0u8; 16];
                read_exact(r, &mut buf)?;
                let format_tag = u16::from_le_bytes([buf[0], buf[1]]);
                let channels = u16::from_le_bytes([buf[2], buf[3]]);
                let sample_rate = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
                let bits = u16::from_le_bytes([buf[14], buf[15]]);
                if format_tag == 1
                    && (1..=2).contains(&channels)
                    && (8_000..=192_000).contains(&sample_rate)
                    && (bits == 8 || bits == 16)
                {
                    *audio_info = Some(AviAudioInfo {
                        sample_rate,
                        channels,
                        bits_per_sample: bits,
                    });
                }
                skip_exact(r, padded.saturating_sub(16))?;
            } else {
                skip_exact(r, padded)?;
            }
        } else {
            skip_exact(r, padded)?;
        }
    }

    Ok(())
}

fn is_mjpeg_fourcc(tag: &[u8]) -> bool {
    matches!(tag, b"MJPG" | b"mjpg" | b"JPEG" | b"jpeg" | b"MJPA" | b"MJPB")
}

fn parse_hex2(b0: u8, b1: u8) -> Option<u8> {
    let hi = hex_nibble(b0)?;
    let lo = hex_nibble(b1)?;
    Some((hi << 4) | lo)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn read_chunk_hdr<R: ByteReader>(r: &mut R) -> Result<([u8; 4], u32), MediaError> {
    let mut hdr = [0u8; 8];
    read_exact(r, &mut hdr)?;
    let fourcc = [hdr[0], hdr[1], hdr[2], hdr[3]];
    let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    Ok((fourcc, size))
}

fn read_exact<R: ByteReader>(r: &mut R, mut dst: &mut [u8]) -> Result<(), MediaError> {
    while !dst.is_empty() {
        let n = r
            .read(dst)
            .map_err(|_| MediaError::Corrupt("error leyendo stream de video"))?;
        if n == 0 {
            return Err(MediaError::Corrupt("fin de archivo inesperado en video"));
        }
        dst = &mut dst[n..];
    }
    Ok(())
}

fn skip_exact<R: ByteReader>(r: &mut R, mut n: u32) -> Result<(), MediaError> {
    while n > 0 {
        let skipped = r
            .skip(n)
            .map_err(|_| MediaError::Corrupt("error salteando chunk de video"))?;
        if skipped == 0 {
            return Err(MediaError::Corrupt("fin de archivo inesperado al saltear"));
        }
        n -= skipped;
    }
    Ok(())
}