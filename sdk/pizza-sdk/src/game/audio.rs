//! Mezclador software de 8 voces PCM + sintetizador retro SFX (`pizza_game_audio.h`).

use crate::{Audio, Result};

pub const MIXER_VOICES: usize = 8;
pub const MIXER_CHUNK_FRAMES: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wave {
    Square,
    Triangle,
    Saw,
    Noise,
}

#[derive(Clone, Copy)]
struct Voice {
    active: bool,
    kind: u8, // 0 = i16 sample, 1 = u8 DMX sample, 2 = synth
    wave: Wave,
    looping: bool,
    vol_l: u8,
    vol_r: u8,
    data_ptr: *const u8,
    len_frames: u32,
    pos_q16: u32,
    step_q16: u32,
    phase: u32,
    phase_inc: u32,
    phase_delta: i32,
    env_q16: u32,
    env_decay: u32,
    lfsr: u32,
}

impl Voice {
    const fn empty() -> Self {
        Self {
            active: false,
            kind: 2,
            wave: Wave::Square,
            looping: false,
            vol_l: 0,
            vol_r: 0,
            data_ptr: core::ptr::null(),
            len_frames: 0,
            pos_q16: 0,
            step_q16: 0,
            phase: 0,
            phase_inc: 0,
            phase_delta: 0,
            env_q16: 0,
            env_decay: 0,
            lfsr: 0xACE1,
        }
    }
}

pub struct AudioMixer {
    pub sample_rate: u32,
    pub target_queued_bytes: usize,
    pub master_vol: u8,
    opened: bool,
    voices: [Voice; MIXER_VOICES],
    mix_buf: [i16; MIXER_CHUNK_FRAMES * 2],
}

fn udiv_shl(num: u32, shift: u32, den: u32) -> u32 {
    if den == 0 {
        return 0;
    }
    let mut rem = num % den;
    let mut q = 0u32;
    for _ in 0..shift {
        q <<= 1;
        rem <<= 1;
        if rem >= den {
            rem -= den;
            q |= 1;
        }
    }
    q
}

fn compute_pan(vol: u8, pan: i8) -> (u8, u8) {
    let mut l = vol as u32;
    let mut r = vol as u32;
    if pan > 0 {
        l = (l * (127 - pan as u32)) / 127;
    } else if pan < 0 {
        r = (r * (127 + pan as i32) as u32) / 127;
    }
    (l as u8, r as u8)
}

impl AudioMixer {
    pub const fn new(sample_rate: u32) -> Self {
        let sr = if sample_rate >= 8000 && sample_rate <= 48000 {
            sample_rate
        } else {
            22050
        };
        Self {
            sample_rate: sr,
            target_queued_bytes: 6144,
            master_vol: 200,
            opened: false,
            voices: [Voice::empty(); MIXER_VOICES],
            mix_buf: [0; MIXER_CHUNK_FRAMES * 2],
        }
    }

    pub fn open(&mut self, aud: &Audio) -> Result<()> {
        aud.pcm_open(self.sample_rate, 2, 16)?;
        self.opened = true;
        Ok(())
    }

    pub fn close(&mut self, aud: &Audio) {
        if self.opened {
            let _ = aud.pcm_close();
            self.opened = false;
        }
    }

    fn alloc_voice(&self) -> usize {
        for (i, v) in self.voices.iter().enumerate() {
            if !v.active {
                return i;
            }
        }
        0
    }

    #[allow(clippy::too_many_arguments)]
    pub fn play_sfx(
        &mut self,
        wave: Wave,
        freq_start_hz: u32,
        freq_end_hz: u32,
        duration_ms: u32,
        volume: u8,
        pan: i8,
    ) -> usize {
        let idx = self.alloc_voice();
        let total_samples = ((self.sample_rate * duration_ms) / 1000).max(1);
        let f0 = freq_start_hz.min(self.sample_rate - 1);
        let f1 = freq_end_hz.min(self.sample_rate - 1);
        let inc0 = udiv_shl(f0, 32, self.sample_rate);
        let inc1 = udiv_shl(f1, 32, self.sample_rate);
        let (vl, vr) = compute_pan(volume, pan);
        let delta = (((inc1 >> 1) as i32 - (inc0 >> 1) as i32) / total_samples as i32) * 2;
        self.voices[idx] = Voice {
            active: true,
            kind: 2,
            wave,
            looping: false,
            vol_l: vl,
            vol_r: vr,
            data_ptr: core::ptr::null(),
            len_frames: 0,
            pos_q16: 0,
            step_q16: 0,
            phase: 0,
            phase_inc: inc0,
            phase_delta: delta,
            env_q16: 65535,
            env_decay: (65535 / total_samples) + 1,
            lfsr: 0xACE1 ^ freq_start_hz.wrapping_mul(17),
        };
        idx
    }

    /// Reproduce un sample PCM u8 sin signo (DMX) de vida `'static`.
    pub fn play_pcm_u8(
        &mut self,
        data: &'static [u8],
        src_rate_hz: u32,
        looping: bool,
        volume: u8,
        pan: i8,
    ) -> Option<usize> {
        if data.is_empty() || src_rate_hz == 0 {
            return None;
        }
        let idx = self.alloc_voice();
        let (vl, vr) = compute_pan(volume, pan);
        let int_part = src_rate_hz / self.sample_rate;
        let frac_part = udiv_shl(src_rate_hz % self.sample_rate, 16, self.sample_rate);
        self.voices[idx] = Voice {
            active: true,
            kind: 1,
            wave: Wave::Square,
            looping,
            vol_l: vl,
            vol_r: vr,
            data_ptr: data.as_ptr(),
            len_frames: data.len() as u32,
            pos_q16: 0,
            step_q16: (int_part << 16) | frac_part,
            ..Voice::empty()
        };
        Some(idx)
    }

    pub fn render(&mut self, out_lr: &mut [i16]) {
        let frames = out_lr.len() / 2;
        for f in 0..frames {
            let mut acc_l = 0i32;
            let mut acc_r = 0i32;
            for v in &mut self.voices {
                if !v.active {
                    continue;
                }
                let sample: i32 = if v.kind == 2 {
                    if v.env_q16 == 0 {
                        v.active = false;
                        continue;
                    }
                    let raw = match v.wave {
                        Wave::Square => if (v.phase & 0x8000_0000) != 0 { 16000 } else { -16000 },
                        Wave::Triangle => {
                            let p = (v.phase >> 16) as i32;
                            if p < 32768 { p - 16384 } else { 49152 - p }
                        }
                        Wave::Saw => (v.phase >> 17) as i32 - 16384,
                        Wave::Noise => {
                            let bit = ((v.lfsr) ^ (v.lfsr >> 2) ^ (v.lfsr >> 3) ^ (v.lfsr >> 5)) & 1;
                            v.lfsr = (v.lfsr >> 1) | (bit << 15);
                            (v.lfsr & 0x7FFF) as i32 - 16384
                        }
                    };
                    let s = (raw * (v.env_q16 >> 8) as i32) >> 8;
                    v.phase = v.phase.wrapping_add(v.phase_inc);
                    v.phase_inc = v.phase_inc.wrapping_add(v.phase_delta as u32);
                    v.env_q16 = v.env_q16.saturating_sub(v.env_decay);
                    s
                } else {
                    let mut idx = v.pos_q16 >> 16;
                    if idx >= v.len_frames {
                        if v.looping {
                            v.pos_q16 = 0;
                            idx = 0;
                        } else {
                            v.active = false;
                            continue;
                        }
                    }
                    let s = unsafe {
                        if v.kind == 0 {
                            *(v.data_ptr as *const i16).add(idx as usize) as i32
                        } else {
                            ((*v.data_ptr.add(idx as usize) as i32) - 128) << 8
                        }
                    };
                    v.pos_q16 = v.pos_q16.wrapping_add(v.step_q16);
                    s
                };
                acc_l += (sample * v.vol_l as i32) >> 8;
                acc_r += (sample * v.vol_r as i32) >> 8;
            }
            acc_l = ((acc_l * self.master_vol as i32) >> 8).clamp(-32768, 32767);
            acc_r = ((acc_r * self.master_vol as i32) >> 8).clamp(-32768, 32767);
            out_lr[f * 2] = acc_l as i16;
            out_lr[f * 2 + 1] = acc_r as i16;
        }
    }

    pub fn pump(&mut self, aud: &Audio) {
        if !self.opened {
            return;
        }
        for _ in 0..4 {
            let Ok(q) = aud.pcm_queued() else {
                break;
            };
            if q >= self.target_queued_bytes {
                break;
            }
            let mut tmp = [0i16; MIXER_CHUNK_FRAMES * 2];
            self.render(&mut tmp);
            self.mix_buf = tmp;
            match aud.pcm_write_i16(&self.mix_buf) {
                Ok(n) if n > 0 => {}
                _ => break,
            }
        }
    }
}
