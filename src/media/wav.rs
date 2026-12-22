/// Decoder modular `#![no_std]` para audio WAV PCM lineal (`RIFF..WAVE`)
/// con resampleo lineal entero (punto fijo Q16) hacia 44.1 kHz 16-bit stereo.

use super::MediaError;

#[derive(Clone, Copy, Debug)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub data_offset: usize,
    pub data_len: usize,
    pub total_src_frames: u32,
    pub duration_ms: u32,
}

/// Verifica la firma mínima `RIFF....WAVE`.
pub fn matches(raw: &[u8]) -> bool {
    raw.len() >= 12 && &raw[0..4] == b"RIFF" && &raw[8..12] == b"WAVE"
}

/// Parsea cabecera WAV (`fmt ` + `data`) tolerando chunks de metadatos intermedios.
pub fn parse(raw: &[u8]) -> Result<WavInfo, MediaError> {
    if !matches(raw) {
        return Err(MediaError::Unsupported("no es un archivo RIFF/WAVE valido"));
    }

    let mut pos = 12usize;
    let mut fmt_found = false;
    let mut sample_rate = 0u32;
    let mut channels = 0u16;
    let mut bits_per_sample = 0u16;
    let mut data_span: Option<(usize, usize)> = None;

    while pos + 8 <= raw.len() {
        let id = &raw[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            raw[pos + 4],
            raw[pos + 5],
            raw[pos + 6],
            raw[pos + 7],
        ]) as usize;
        let payload_start = pos + 8;
        let avail = raw.len().saturating_sub(payload_start);

        if id == b"fmt " {
            if chunk_size < 16 || avail < 16 {
                return Err(MediaError::Corrupt("chunk 'fmt ' WAV truncado"));
            }
            let fmt = &raw[payload_start..payload_start + 16];
            let audio_format = u16::from_le_bytes([fmt[0], fmt[1]]);
            channels = u16::from_le_bytes([fmt[2], fmt[3]]);
            sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            bits_per_sample = u16::from_le_bytes([fmt[14], fmt[15]]);

            if audio_format != 1 {
                return Err(MediaError::Unsupported(
                    "solo WAV PCM sin compresion (audio_format=1)",
                ));
            }
            if channels != 1 && channels != 2 {
                return Err(MediaError::Unsupported("solo WAV mono (1ch) o stereo (2ch)"));
            }
            if bits_per_sample != 8 && bits_per_sample != 16 {
                return Err(MediaError::Unsupported("solo WAV PCM de 8 o 16 bits"));
            }
            if !(8_000..=192_000).contains(&sample_rate) {
                return Err(MediaError::Unsupported("sample rate WAV fuera de 8..192 kHz"));
            }
            fmt_found = true;
        } else if id == b"data" {
            let clamped = chunk_size.min(avail);
            data_span = Some((payload_start, clamped));
            if fmt_found {
                break;
            }
        }

        // En RIFF los chunks de tamaño impar llevan 1 byte de padding
        let step = chunk_size.saturating_add(chunk_size & 1);
        pos = match payload_start.checked_add(step) {
            Some(next) if next > pos => next,
            _ => break,
        };
    }

    if !fmt_found {
        return Err(MediaError::Corrupt("WAV sin chunk 'fmt '"));
    }
    let Some((data_offset, data_len)) = data_span else {
        return Err(MediaError::Corrupt("WAV sin chunk 'data'"));
    };

    let block_align = usize::from(channels) * usize::from(bits_per_sample / 8);
    if block_align == 0 || data_len < block_align {
        return Err(MediaError::Corrupt("WAV con chunk 'data' vacio"));
    }

    let total_src_frames = (data_len / block_align) as u32;
    let duration_ms = ((u64::from(total_src_frames) * 1000) / u64::from(sample_rate)) as u32;

    Ok(WavInfo {
        sample_rate,
        channels,
        bits_per_sample,
        data_offset,
        data_len,
        total_src_frames,
        duration_ms,
    })
}

/// Estado de streaming/resampleo PCM lineal en punto fijo `Q16` (sin heap ni floats).
#[derive(Clone, Copy)]
pub struct WavResampler {
    pub info: WavInfo,
    pos_fp: u64,
    step_fp: u64,
}

impl WavResampler {
    pub fn new(info: WavInfo, dst_rate: u32) -> Self {
        let step_fp = ((u64::from(info.sample_rate) << 16) + u64::from(dst_rate / 2))
            / u64::from(dst_rate.max(1));
        Self {
            info,
            pos_fp: 0,
            step_fp: step_fp.max(1),
        }
    }

    #[inline]
    pub fn is_finished(&self) -> bool {
        (self.pos_fp >> 16) >= u64::from(self.info.total_src_frames)
    }

    #[inline]
    pub fn progress_ms(&self) -> u32 {
        let cur_frame = (self.pos_fp >> 16).min(u64::from(self.info.total_src_frames));
        ((cur_frame * 1000) / u64::from(self.info.sample_rate.max(1))) as u32
    }

    #[inline]
    fn read_frame(&self, pcm: &[u8], frame_idx: usize) -> (i32, i32) {
        match (self.info.channels, self.info.bits_per_sample) {
            (1, 8) => {
                let s = (i32::from(pcm[frame_idx]) - 128) << 8;
                (s, s)
            }
            (2, 8) => {
                let o = frame_idx * 2;
                (
                    (i32::from(pcm[o]) - 128) << 8,
                    (i32::from(pcm[o + 1]) - 128) << 8,
                )
            }
            (1, 16) => {
                let o = frame_idx * 2;
                let s = i32::from(i16::from_le_bytes([pcm[o], pcm[o + 1]]));
                (s, s)
            }
            (2, 16) => {
                let o = frame_idx * 4;
                let l = i32::from(i16::from_le_bytes([pcm[o], pcm[o + 1]]));
                let r = i32::from(i16::from_le_bytes([pcm[o + 2], pcm[o + 3]]));
                (l, r)
            }
            _ => (0, 0),
        }
    }

    /// Rellena un slot de salida (`16-bit LE stereo`, 4 B/frame).
    /// Si se termina el audio antes del final del slot, completa con ceros (silencio).
    /// Devuelve la cantidad de frames de audio reales escritos.
    pub fn fill_stereo_i16(&mut self, raw: &[u8], out: &mut [u8]) -> usize {
        let end = self
            .info
            .data_offset
            .saturating_add(self.info.data_len)
            .min(raw.len());
        let pcm = &raw[self.info.data_offset.min(end)..end];
        let total = self.info.total_src_frames as usize;
        let out_frames = out.len() / 4;
        let mut produced = 0usize;

        for i in 0..out_frames {
            let idx = (self.pos_fp >> 16) as usize;
            let o = i * 4;
            if idx >= total {
                out[o..o + 4].fill(0);
                continue;
            }

            let frac = (self.pos_fp & 0xFFFF) as i32;
            let (l0, r0) = self.read_frame(pcm, idx);
            let (l, r) = if frac == 0 || idx + 1 >= total {
                (l0, r0)
            } else {
                let (l1, r1) = self.read_frame(pcm, idx + 1);
                (
                    l0 + (((l1 - l0) * frac) >> 16),
                    r0 + (((r1 - r0) * frac) >> 16),
                )
            };

            let [llo, lhi] = (l.clamp(-32768, 32767) as i16).to_le_bytes();
            let [rlo, rhi] = (r.clamp(-32768, 32767) as i16).to_le_bytes();
            out[o] = llo;
            out[o + 1] = lhi;
            out[o + 2] = rlo;
            out[o + 3] = rhi;

            self.pos_fp += self.step_fp;
            produced += 1;
        }

        produced
    }
}

#[inline]
fn read_pcm_frame(pcm: &[u8], channels: u16, bits_per_sample: u16, frame_idx: usize) -> (i32, i32) {
    match (channels, bits_per_sample) {
        (1, 8) => {
            let s = (i32::from(pcm[frame_idx]) - 128) << 8;
            (s, s)
        }
        (2, 8) => {
            let o = frame_idx * 2;
            (
                (i32::from(pcm[o]) - 128) << 8,
                (i32::from(pcm[o + 1]) - 128) << 8,
            )
        }
        (1, 16) => {
            let o = frame_idx * 2;
            let s = i32::from(i16::from_le_bytes([pcm[o], pcm[o + 1]]));
            (s, s)
        }
        (2, 16) => {
            let o = frame_idx * 4;
            let l = i32::from(i16::from_le_bytes([pcm[o], pcm[o + 1]]));
            let r = i32::from(i16::from_le_bytes([pcm[o + 2], pcm[o + 3]]));
            (l, r)
        }
        _ => (0, 0),
    }
}

/// Resampler PCM continuo para streaming por chunks (mantiene fase Q16 y última muestra
/// entre bloques para evitar clics y deriva de tiempo en bordes de chunk).
#[derive(Clone, Copy)]
pub struct StreamResampler {
    channels: u16,
    bits_per_sample: u16,
    step_fp: u64,
    pos_fp: u64,
    prev_frame: (i32, i32),
    has_prev: bool,
}

impl StreamResampler {
    pub fn new(src_rate: u32, channels: u16, bits_per_sample: u16, dst_rate: u32) -> Self {
        let step_fp = ((u64::from(src_rate) << 16) + u64::from(dst_rate / 2))
            / u64::from(dst_rate.max(1));
        Self {
            channels,
            bits_per_sample,
            step_fp: step_fp.max(1),
            pos_fp: 0,
            prev_frame: (0, 0),
            has_prev: false,
        }
    }

    pub fn reset(&mut self) {
        self.pos_fp = 0;
        self.prev_frame = (0, 0);
        self.has_prev = false;
    }

    /// Resamplea un chunk PCM crudo a 16-bit LE stereo invocando `on_out` con bloques listos.
    pub fn process_chunk(&mut self, pcm: &[u8], mut on_out: impl FnMut(&[u8])) {
        let block_align = usize::from(self.channels) * usize::from(self.bits_per_sample / 8);
        if block_align == 0 || pcm.len() < block_align {
            return;
        }
        let total = pcm.len() / block_align;
        let v_total = if self.has_prev { total + 1 } else { total };

        let get_frame = |v_idx: usize| -> (i32, i32) {
            if self.has_prev {
                if v_idx == 0 {
                    self.prev_frame
                } else {
                    read_pcm_frame(pcm, self.channels, self.bits_per_sample, v_idx - 1)
                }
            } else {
                read_pcm_frame(pcm, self.channels, self.bits_per_sample, v_idx)
            }
        };

        let mut tmp = [0u8; 1024];
        let mut out_pos = 0usize;

        while (self.pos_fp >> 16) + 1 < v_total as u64 {
            let idx = (self.pos_fp >> 16) as usize;
            let frac = (self.pos_fp & 0xFFFF) as i32;
            let (l0, r0) = get_frame(idx);
            let (l1, r1) = get_frame(idx + 1);

            let l = (l0 + (((l1 - l0) * frac) >> 16)).clamp(-32768, 32767) as i16;
            let r = (r0 + (((r1 - r0) * frac) >> 16)).clamp(-32768, 32767) as i16;
            let lb = l.to_le_bytes();
            let rb = r.to_le_bytes();
            tmp[out_pos] = lb[0];
            tmp[out_pos + 1] = lb[1];
            tmp[out_pos + 2] = rb[0];
            tmp[out_pos + 3] = rb[1];
            out_pos += 4;

            if out_pos == tmp.len() {
                on_out(&tmp);
                out_pos = 0;
            }
            self.pos_fp += self.step_fp;
        }

        if out_pos > 0 {
            on_out(&tmp[..out_pos]);
        }

        self.prev_frame = read_pcm_frame(pcm, self.channels, self.bits_per_sample, total - 1);
        self.has_prev = true;
        self.pos_fp = self.pos_fp.saturating_sub(((v_total - 1) as u64) << 16);
    }
}
