/// Slice `Audio`: I2S0 bare-metal (44.1 kHz 16-bit Philips, anillo AHB-GDMA) + códec ES8311 + NS4150B por EventBus.

use esp_hal::peripherals::{DMA_CH0, GPIO30, GPIO31, GPIO32, GPIO33};

use crate::drivers::{es8311, i2s0};
use crate::kernel::{
    AudioCommand, Event, EventBus, EventMask, ExpanderCommand, Slice,
    runtime::{self, AudioPcmOp},
};
use crate::media::wav::{self, StreamResampler, WavResampler};
use crate::platform::{console, dma_irq, psram, system};

/// Cuarto de onda senoidal (0°..90° en 16 pasos, amplitud pico ±14000 para cero recorte en 2 W 8 Ω).
const SIN_Q16: [i16; 17] = [
    0, 1372, 2731, 4064, 5358, 6600, 7778, 8882, 9899, 10822, 11641, 12347, 12934, 13397, 13731,
    13933, 14000,
];

/// Evalúa `14000 * sin(2π * phase / 2^32)` con interpolación lineal entera (sin floats ni heap).
#[inline]
fn sine_sample(phase: u32) -> i16 {
    let quad = phase >> 30;
    let mut u = ((phase >> 16) & 0x3FFF) as usize;
    if (quad & 1) != 0 {
        u = 16_384 - u;
    }
    let val = if u >= 16_384 {
        i32::from(SIN_Q16[16])
    } else {
        let idx = u >> 10;
        let frac = (u & 0x3FF) as i32;
        let a = i32::from(SIN_Q16[idx]);
        let b = i32::from(SIN_Q16[idx + 1]);
        a + (((b - a) * frac) >> 10)
    };
    if quad >= 2 { -val as i16 } else { val as i16 }
}

struct WavStream {
    raw_offset: usize,
    raw_len: usize,
    resampler: WavResampler,
    write_idx: usize,
    tail_silence: u8,
}

/// Anillo PCM de 1 MiB en PSRAM (`MEDIA_RAW + 4 MiB`, ~5.9 s @ 44.1 kHz stereo 16-bit).
const VIDEO_PCM_RING_OFFSET: usize = psram::map::VIDEO_PCM_RING_OFFSET;
const VIDEO_PCM_RING_CAP: usize = psram::map::VIDEO_PCM_RING_CAP;
/// Ventana acotada de baja latencia (~185 ms @ 44.1 kHz stereo 16-bit) para `IFACE_AUDIO` v2.
const APP_PCM_RING_CAP: usize = 32 * 1024;
/// Arranque de baja latencia: 2 slots I2S0 (`4096 B` ≈ 23 ms).
const APP_PCM_PRIME_BYTES: usize = i2s0::SLOT_BYTES * 2;

struct AppPcmStream {
    sample_rate: u32,
    channels: u8,
    bits: u8,
    resampler: StreamResampler,
    read_pos: usize,
    write_pos: usize,
    used: usize,
    primed: bool,
    write_idx: usize,
}

impl AppPcmStream {
    fn free_bytes(&self) -> usize {
        APP_PCM_RING_CAP.saturating_sub(self.used)
    }

    fn push_stereo_44k(&mut self, ring: &mut [u8], data: &[u8]) -> usize {
        let cap = APP_PCM_RING_CAP.min(ring.len());
        let free = cap.saturating_sub(self.used);
        let to_write = data.len().min(free) & !3;
        if to_write == 0 {
            return 0;
        }
        let first = to_write.min(cap - self.write_pos);
        ring[self.write_pos..self.write_pos + first].copy_from_slice(&data[..first]);
        let rem = to_write - first;
        if rem > 0 {
            ring[..rem].copy_from_slice(&data[first..to_write]);
        }
        self.write_pos = (self.write_pos + to_write) % cap;
        self.used += to_write;
        to_write
    }

    fn pop_stereo_44k(&mut self, ring: &[u8], out: &mut [u8]) -> usize {
        let cap = APP_PCM_RING_CAP.min(ring.len());
        let avail = self.used.min(out.len()) & !3;
        if avail > 0 {
            let first = avail.min(cap - self.read_pos);
            out[..first].copy_from_slice(&ring[self.read_pos..self.read_pos + first]);
            let rem = avail - first;
            if rem > 0 {
                out[first..avail].copy_from_slice(&ring[..rem]);
            }
            self.read_pos = (self.read_pos + avail) % cap;
            self.used -= avail;
        }
        if avail < out.len() {
            out[avail..].fill(0);
        }
        avail
    }
}

struct VideoAudioStream {
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    resampler: StreamResampler,
    read_pos: usize,
    write_pos: usize,
    used: usize,
    paused: bool,
    primed: bool,
    pushed_bytes: u32,
    write_idx: usize,
}

impl VideoAudioStream {
    fn push_stereo_44k(&mut self, ring: &mut [u8], data: &[u8]) {
        let free = ring.len().saturating_sub(self.used);
        let to_write = data.len().min(free) & !3; // siempre múltiplo de 4 B (1 frame stereo)
        if to_write == 0 {
            return;
        }
        let first = to_write.min(ring.len() - self.write_pos);
        ring[self.write_pos..self.write_pos + first].copy_from_slice(&data[..first]);
        let rem = to_write - first;
        if rem > 0 {
            ring[..rem].copy_from_slice(&data[first..to_write]);
        }
        self.write_pos = (self.write_pos + to_write) % ring.len();
        self.used += to_write;
        self.pushed_bytes = self.pushed_bytes.wrapping_add(to_write as u32);
    }

    fn pop_stereo_44k(&mut self, ring: &[u8], out: &mut [u8]) -> usize {
        let avail = self.used.min(out.len()) & !3;
        if avail > 0 {
            let first = avail.min(ring.len() - self.read_pos);
            out[..first].copy_from_slice(&ring[self.read_pos..self.read_pos + first]);
            let rem = avail - first;
            if rem > 0 {
                out[first..avail].copy_from_slice(&ring[..rem]);
            }
            self.read_pos = (self.read_pos + avail) % ring.len();
            self.used -= avail;
        }
        if avail < out.len() {
            out[avail..].fill(0);
        }
        avail
    }
}

pub struct Audio {
    // Propiedad exclusiva de pines I2S0 y canal DMA_CH0 para evitar colisiones en compilación
    _dma: DMA_CH0<'static>,
    _mclk: GPIO33<'static>,
    _sclk: GPIO32<'static>,
    _lrck: GPIO31<'static>,
    _sdin: GPIO30<'static>,
    ready: bool,
    volume: u8,
    muted: bool,
    amp_on: bool,
    chip_id: [u8; 3],
    stream: Option<WavStream>,
    video_stream: Option<VideoAudioStream>,
    app_pcm: Option<AppPcmStream>,
}

impl Audio {
    pub fn new(
        dma: DMA_CH0<'static>,
        mclk: GPIO33<'static>,
        sclk: GPIO32<'static>,
        lrck: GPIO31<'static>,
        sdin: GPIO30<'static>,
    ) -> Self {
        Self {
            _dma: dma,
            _mclk: mclk,
            _sclk: sclk,
            _lrck: lrck,
            _sdin: sdin,
            ready: false,
            volume: 70,
            muted: false,
            amp_on: false,
            chip_id: [0; 3],
            stream: None,
            video_stream: None,
            app_pcm: None,
        }
    }

    fn init(&mut self, bus: &mut EventBus) {
        if self.ready {
            console::warn!("audio", "Audio ya inicializado");
            return;
        }

        // 1) Levantar I2S0 + anillo AHB-GDMA (deja MCLK/BCK/LRCK estables antes del ES8311)
        if let Err(st) = i2s0::init(33, 32, 31, 30) {
            console::warn!("audio", "Fallo al iniciar I2S0/AHB-GDMA (ST=0x{:08X})", st);
            return;
        }
        system::delay_ms(5);

        // 2) Configurar códec ES8311 por I2C1 (0x18)
        match es8311::init_dac_256fs(self.volume) {
            Ok(id) => {
                self.chip_id = id;
                if self.muted {
                    let _ = es8311::set_mute(true);
                }
                self.ready = true;
                // 3) Encender NS4150B por EventBus después de estabilizar DAC (anti-pop)
                self.amp_on = !self.muted;
                bus.emit(Event::Expander(ExpanderCommand::AmpPower(self.amp_on)));
                console::info!(
                    "audio",
                    "ES8311 (ID={:02X}{:02X} rev={:02X}) + I2S0 {} Hz 16-bit listo | vol={}% mute={} amp={}",
                    id[0],
                    id[1],
                    id[2],
                    i2s0::SAMPLE_RATE,
                    self.volume,
                    self.muted,
                    if self.amp_on { "ON" } else { "OFF" },
                );
            }
            Err(e) => {
                console::warn!("audio", "Fallo al iniciar ES8311 (I2C1 0x18): {:?}", e);
            }
        }
    }

    fn set_volume(&mut self, pct: u8) {
        self.volume = pct.min(100);
        if !self.ready {
            console::info!(
                "audio",
                "Volumen preconfigurado -> {}% (falta 'audio init')",
                self.volume
            );
            return;
        }
        match es8311::set_volume(self.volume) {
            Ok(reg) => console::info!(
                "audio",
                "Volumen ES8311 -> {}% (REG32=0x{:02X})",
                self.volume,
                reg
            ),
            Err(e) => console::warn!("audio", "Error ajustando volumen ES8311: {:?}", e),
        }
    }

    fn set_mute(&mut self, muted: bool, bus: &mut EventBus) {
        self.muted = muted;
        if !self.ready {
            console::info!("audio", "Flag mute -> {} (falta 'audio init')", self.muted);
            return;
        }
        if muted {
            i2s0::clear_ring_now();
            self.amp_on = false;
            bus.emit(Event::Expander(ExpanderCommand::AmpPower(false)));
            let _ = es8311::set_mute(true);
            console::info!("audio", "Audio silenciado (mute=ON, NS4150B OFF)");
        } else {
            let _ = es8311::set_mute(false);
            self.amp_on = true;
            bus.emit(Event::Expander(ExpanderCommand::AmpPower(true)));
            console::info!("audio", "Audio activo (mute=OFF, NS4150B ON)");
        }
    }

    fn set_amp(&mut self, on: bool, bus: &mut EventBus) {
        self.amp_on = on;
        bus.emit(Event::Expander(ExpanderCommand::AmpPower(on)));
    }

    fn play_tone(&mut self, freq_hz: u16, duration_ms: u16) {
        if !self.ready {
            console::warn!("audio", "Audio no iniciado (ejecuta 'audio init' primero)");
            return;
        }
        if self.muted {
            console::info!("audio", "Tono omitido: audio en mute (usa 'audio unmute')");
            return;
        }
        self.stop_stream(true);

        let freq = u32::from(freq_hz.clamp(80, 12_000));
        let dur_ms = u32::from(duration_ms.clamp(20, 5_000));
        let total_frames = (i2s0::SAMPLE_RATE * dur_ms) / 1000;
        let fade_frames = ((i2s0::SAMPLE_RATE * 5) / 1000).min(total_frames / 2).max(1);
        let phase_inc = ((u64::from(freq) << 32) / u64::from(i2s0::SAMPLE_RATE)) as u32;

        let mut write_idx = i2s0::begin_stream();
        let mut phase = 0u32;
        let mut frame = 0u32;
        let frames_per_slot = (i2s0::SLOT_BYTES / 4) as u32;

        while frame < total_frames {
            // Cooperar con el supervisor de `/bin`: evita falsos resets en beeps largos (hasta 5 s)
            // y detiene inmediatamente el tono si se solicitó aborto (3x Ctrl+C / POWER / WDT).
            crate::platform::timer::app_heartbeat();
            if crate::platform::timer::app_abort_reason() != crate::platform::timer::ABORT_NONE {
                i2s0::clear_ring_now();
                return;
            }
            let ok = i2s0::write_slot_blocking(&mut write_idx, |buf| {
                for i in 0..frames_per_slot {
                    let s = if frame < total_frames {
                        let mut v = i32::from(sine_sample(phase));
                        if frame < fade_frames {
                            v = (v * frame as i32) / fade_frames as i32;
                        } else if frame >= total_frames - fade_frames {
                            v = (v * (total_frames - 1 - frame) as i32) / fade_frames as i32;
                        }
                        phase = phase.wrapping_add(phase_inc);
                        frame += 1;
                        v as i16
                    } else {
                        0i16
                    };
                    let [lo, hi] = s.to_le_bytes();
                    let o = (i as usize) * 4;
                    buf[o] = lo;
                    buf[o + 1] = hi;
                    buf[o + 2] = lo;
                    buf[o + 3] = hi;
                }
            });
            if !ok {
                console::warn!("audio", "Timeout esperando slot DMA I2S0");
                return;
            }
        }
        i2s0::finish_stream(&mut write_idx);
    }

    fn play_test_chime(&mut self) {
        if !self.ready {
            console::warn!("audio", "Audio no iniciado (ejecuta 'audio init' primero)");
            return;
        }
        if self.muted {
            console::info!("audio", "Test omitido: audio en mute (usa 'audio unmute')");
            return;
        }
        console::info!("audio", "Reproduciendo acorde de prueba (C5-E5-G5)...");
        self.play_tone(523, 130);
        self.play_tone(659, 130);
        self.play_tone(784, 220);
    }

    fn play_psram(&mut self, offset: usize, len: usize, bus: &mut EventBus) {
        if !self.ready {
            self.init(bus);
            if !self.ready {
                return;
            }
        }
        self.stop_stream(true);

        let Some(raw) = (unsafe { psram::slice_at(offset, len) }) else {
            console::warn!("audio", "Rango PSRAM invalido (off={}, len={})", offset, len);
            return;
        };

        let info = match wav::parse(raw) {
            Ok(i) => i,
            Err(e) => {
                console::warn!("audio", "Error decodificando WAV: {:?}", e);
                return;
            }
        };

        let resampler = WavResampler::new(info, i2s0::SAMPLE_RATE);
        self.stream = Some(WavStream {
            raw_offset: offset,
            raw_len: len,
            resampler,
            write_idx: i2s0::begin_stream(),
            tail_silence: i2s0::RING_SLOTS as u8,
        });

        console::info!(
            "audio",
            "Reproduciendo WAV: {} Hz {}ch {}b ({} ms) -> {} Hz stereo | mute={}",
            info.sample_rate,
            info.channels,
            info.bits_per_sample,
            info.duration_ms,
            i2s0::SAMPLE_RATE,
            self.muted,
        );

        // Pre-llenar el anillo DMA (~81 ms) antes del primer FastTick
        self.pump_stream();
    }

    fn stop_stream(&mut self, quiet: bool) {
        let had_any = self.stream.take().is_some()
            || self.video_stream.take().is_some()
            || self.app_pcm.take().is_some();
        if had_any {
            if self.ready {
                i2s0::clear_ring_now();
            }
            if !quiet {
                console::info!("audio", "Reproduccion detenida");
            }
        } else if !quiet {
            console::info!("audio", "No hay reproduccion activa");
        }
    }

    fn video_start(
        &mut self,
        sample_rate: u32,
        channels: u16,
        bits_per_sample: u16,
        bus: &mut EventBus,
    ) {
        if !self.ready {
            self.init(bus);
            if !self.ready {
                return;
            }
        }
        self.stop_stream(true);
        self.video_stream = Some(VideoAudioStream {
            sample_rate,
            channels,
            bits_per_sample,
            resampler: StreamResampler::new(sample_rate, channels, bits_per_sample, i2s0::SAMPLE_RATE),
            read_pos: 0,
            write_pos: 0,
            used: 0,
            paused: false,
            primed: false,
            pushed_bytes: 0,
            write_idx: i2s0::begin_stream(),
        });
    }

    fn video_push_pcm(&mut self, offset: usize, len: usize) {
        if !self.ready || len == 0 {
            return;
        }
        let stage_base = psram::map::VIDEO_PCM_STAGE_OFFSET;
        let stage_max = psram::map::VIDEO_PCM_STAGE_MAX;
        if offset < stage_base || offset.saturating_add(len) > stage_base + stage_max {
            return;
        }
        let rel = offset - stage_base;
        let Some(vs) = self.video_stream.as_mut() else {
            return;
        };
        let Some(stage) = (unsafe { psram::slice_at(stage_base, stage_max) }) else {
            return;
        };
        let src = &stage[rel..rel + len];
        let Some(ring) = (unsafe { psram::slice_at(VIDEO_PCM_RING_OFFSET, VIDEO_PCM_RING_CAP) }) else {
            return;
        };

        // Camino rápido sin resampleo: 44.1 kHz 16-bit stereo directo al anillo.
        if vs.sample_rate == i2s0::SAMPLE_RATE && vs.channels == 2 && vs.bits_per_sample == 16 {
            vs.push_stereo_44k(ring, src);
        } else {
            let mut resampler = vs.resampler;
            resampler.process_chunk(src, |out_chunk| {
                vs.push_stereo_44k(ring, out_chunk);
            });
            vs.resampler = resampler;
        }

        if !vs.paused {
            self.pump_video_stream();
        }
    }

    fn video_pause(&mut self, paused: bool) {
        let Some(vs) = self.video_stream.as_mut() else {
            return;
        };
        vs.paused = paused;
        if paused && self.ready {
            i2s0::clear_ring_now();
        } else if !paused && self.ready {
            vs.primed = false;
            vs.write_idx = i2s0::begin_stream();
            self.pump_video_stream();
        }
    }

    fn video_flush(&mut self) {
        let Some(vs) = self.video_stream.as_mut() else {
            return;
        };
        vs.resampler.reset();
        vs.read_pos = 0;
        vs.write_pos = 0;
        vs.used = 0;
        vs.primed = false;
        if self.ready {
            i2s0::clear_ring_now();
            vs.write_idx = i2s0::begin_stream();
        }
    }

    fn pump_video_stream(&mut self) {
        if !self.ready {
            return;
        }
        let Some(vs) = self.video_stream.as_mut() else {
            return;
        };
        if vs.paused {
            return;
        }
        let Some(ring) = (unsafe { psram::slice_at(VIDEO_PCM_RING_OFFSET, VIDEO_PCM_RING_CAP) }) else {
            return;
        };

        if !vs.primed {
            if vs.used < 26_460 {
                return;
            }
            vs.primed = true;
            vs.write_idx = i2s0::begin_stream();
        }

        let muted = self.muted;
        let mut write_idx = vs.write_idx;
        while vs.used >= i2s0::SLOT_BYTES {
            if !i2s0::try_write_slot(&mut write_idx, |buf| {
                vs.pop_stereo_44k(ring, buf);
                if muted {
                    buf.fill(0);
                }
            }) {
                break;
            }
        }
        vs.write_idx = write_idx;
    }

    fn handle_app_pcm_sync(&mut self, bus: &mut EventBus) {
        let Some(op) = runtime::audio_pcm::take_req() else {
            return;
        };
        let rc = match op {
            AudioPcmOp::Open {
                sample_rate,
                channels,
                bits,
            } => {
                if !(8000..=48000).contains(&sample_rate)
                    || (channels != 1 && channels != 2)
                    || (bits != 8 && bits != 16)
                {
                    -1 // PIZZA_ERR_INVALID
                } else {
                    if !self.ready {
                        self.init(bus);
                    }
                    if !self.ready {
                        -7 // PIZZA_ERR_NOT_READY
                    } else if unsafe { psram::slice_at(VIDEO_PCM_RING_OFFSET, APP_PCM_RING_CAP) }
                        .is_none()
                    {
                        -5 // PIZZA_ERR_NO_MEM
                    } else {
                        self.stop_stream(true);
                        self.app_pcm = Some(AppPcmStream {
                            sample_rate,
                            channels,
                            bits,
                            resampler: StreamResampler::new(
                                sample_rate,
                                u16::from(channels),
                                u16::from(bits),
                                i2s0::SAMPLE_RATE,
                            ),
                            read_pos: 0,
                            write_pos: 0,
                            used: 0,
                            primed: false,
                            write_idx: i2s0::begin_stream(),
                        });
                        0
                    }
                }
            }
            AudioPcmOp::Write { data_ptr, data_len } => {
                if !self.ready {
                    -7
                } else if data_len == 0 {
                    if self.app_pcm.is_some() { 0 } else { -7 }
                } else if let Some(ap) = self.app_pcm.as_mut() {
                    let Some(ring) =
                        (unsafe { psram::slice_at(VIDEO_PCM_RING_OFFSET, APP_PCM_RING_CAP) })
                    else {
                        runtime::audio_pcm::set_result(-5);
                        return;
                    };
                    let in_frame = usize::from(ap.channels) * usize::from(ap.bits / 8);
                    let aligned_len = data_len - (data_len % in_frame);
                    if aligned_len == 0 {
                        0
                    } else {
                        let src = unsafe {
                            core::slice::from_raw_parts(data_ptr as *const u8, aligned_len)
                        };
                        let accepted = if ap.sample_rate == i2s0::SAMPLE_RATE
                            && ap.channels == 2
                            && ap.bits == 16
                        {
                            ap.push_stereo_44k(ring, src)
                        } else {
                            // Estimar cuántos bytes de entrada caben en el espacio libre del ring 44.1 kHz
                            let free_out_frames = ap.free_bytes() / 4;
                            let max_in_frames = ((free_out_frames as u64)
                                * u64::from(ap.sample_rate)
                                / u64::from(i2s0::SAMPLE_RATE))
                                as usize;
                            let take_bytes = (max_in_frames * in_frame).min(aligned_len);
                            if take_bytes > 0 {
                                let mut resampler = ap.resampler;
                                resampler.process_chunk(&src[..take_bytes], |out_chunk| {
                                    let _ = ap.push_stereo_44k(ring, out_chunk);
                                });
                                ap.resampler = resampler;
                            }
                            take_bytes
                        };
                        self.pump_app_pcm();
                        accepted as i32
                    }
                } else {
                    -7
                }
            }
            AudioPcmOp::Queued => match self.app_pcm.as_ref() {
                Some(ap) if self.ready => ap.used as i32,
                _ => -7,
            },
            AudioPcmOp::Close => {
                if self.app_pcm.take().is_some() && self.ready {
                    i2s0::clear_ring_now();
                }
                0
            }
        };
        runtime::audio_pcm::set_result(rc);
    }

    fn pump_app_pcm(&mut self) {
        if !self.ready {
            return;
        }
        let Some(ap) = self.app_pcm.as_mut() else {
            return;
        };
        let Some(ring) = (unsafe { psram::slice_at(VIDEO_PCM_RING_OFFSET, APP_PCM_RING_CAP) })
        else {
            return;
        };

        if !ap.primed {
            if ap.used < APP_PCM_PRIME_BYTES {
                return;
            }
            ap.primed = true;
            ap.write_idx = i2s0::begin_stream();
        }

        let muted = self.muted;
        let mut write_idx = ap.write_idx;
        // Rellenar siempre los slots libres del anillo circular (silencio si hay underrun breve)
        // para que AHB-GDMA jamás repita un slot antiguo del anillo.
        while i2s0::try_write_slot(&mut write_idx, |buf| {
            if ap.used > 0 {
                ap.pop_stereo_44k(ring, buf);
                if muted {
                    buf.fill(0);
                }
            } else {
                buf.fill(0);
            }
        }) {}
        ap.write_idx = write_idx;
    }

    fn pump_stream(&mut self) {
        if !self.ready {
            return;
        }
        if self.app_pcm.is_some() {
            self.pump_app_pcm();
            return;
        }
        if self.video_stream.is_some() {
            self.pump_video_stream();
            return;
        }
        let Some(st) = self.stream.as_mut() else {
            return;
        };
        let Some(raw) = (unsafe { psram::slice_at(st.raw_offset, st.raw_len) }) else {
            self.stream = None;
            return;
        };

        let muted = self.muted;
        let mut write_idx = st.write_idx;
        let mut finished = false;

        while i2s0::try_write_slot(&mut write_idx, |buf| {
            if !st.resampler.is_finished() {
                st.resampler.fill_stereo_i16(raw, buf);
                if muted {
                    buf.fill(0);
                }
            } else {
                buf.fill(0);
                st.tail_silence = st.tail_silence.saturating_sub(1);
                if st.tail_silence == 0 {
                    finished = true;
                }
            }
        }) {
            if finished {
                break;
            }
        }

        st.write_idx = write_idx;
        if finished {
            self.stream = None;
            console::info!("audio", "Reproduccion WAV finalizada");
        }
    }

    fn log_status(&self) {
        let (eof, st, conf) = if self.ready {
            i2s0::diag_summary()
        } else {
            (0, 0, 0)
        };
        console::info!(
            "audio",
            "Estado={} | ES8311 ID={:02X}{:02X} rev={:02X} | {} Hz 16b | vol={}% | mute={} | NS4150B={} | DMA EOF=0x{:08X} ST=0x{:08X} TX=0x{:08X} irqs={}",
            if self.ready { "ACTIVO" } else { "IDLE" },
            self.chip_id[0],
            self.chip_id[1],
            self.chip_id[2],
            i2s0::SAMPLE_RATE,
            self.volume,
            self.muted,
            if self.amp_on { "ON" } else { "OFF" },
            eof,
            st,
            conf,
            dma_irq::audio_eof_irqs(),
        );
        if let Some(s) = &self.stream {
            console::info!(
                "audio",
                "Stream WAV: {}/{} ms ({} Hz {}ch {}b)",
                s.resampler.progress_ms(),
                s.resampler.info.duration_ms,
                s.resampler.info.sample_rate,
                s.resampler.info.channels,
                s.resampler.info.bits_per_sample,
            );
        }
        if let Some(vs) = &self.video_stream {
            console::info!(
                "audio",
                "Stream VideoAudio: {} Hz {}ch {}b | ring={}/{} B | pushed={} B | paused={}",
                vs.sample_rate,
                vs.channels,
                vs.bits_per_sample,
                vs.used,
                VIDEO_PCM_RING_CAP,
                vs.pushed_bytes,
                vs.paused,
            );
        }
    }
}
impl Slice for Audio {
    fn name(&self) -> &'static str {
        "audio"
    }

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE.union(EventMask::AUDIO_DMA_EOF).union(EventMask::AUDIO)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                console::info!(
                    "audio",
                    "Driver Audio ES8311 + I2S0 bare-metal (GPIO33/32/31/30) registrado (usa 'audio init')"
                );
            }
            Event::AudioDmaEof => self.pump_stream(),
            &Event::Audio(cmd) => match cmd {
                AudioCommand::Init => self.init(bus),
                AudioCommand::Status => self.log_status(),
                AudioCommand::Volume(v) => self.set_volume(v),
                AudioCommand::Mute(m) => self.set_mute(m, bus),
                AudioCommand::Amp(on) => self.set_amp(on, bus),
                AudioCommand::Beep {
                    freq_hz,
                    duration_ms,
                } => {
                    console::info!("audio", "Beep {} Hz ({} ms)...", freq_hz, duration_ms);
                    self.play_tone(freq_hz, duration_ms);
                }
                AudioCommand::Test => self.play_test_chime(),
                AudioCommand::PlayPsram { offset, len } => {
                    self.play_psram(offset as usize, len as usize, bus);
                }
                AudioCommand::Stop => self.stop_stream(false),
                AudioCommand::VideoStart {
                    sample_rate,
                    channels,
                    bits_per_sample,
                } => self.video_start(sample_rate, channels, bits_per_sample, bus),
                AudioCommand::VideoPcm { offset, len } => {
                    self.video_push_pcm(offset as usize, len as usize);
                }
                AudioCommand::VideoPause(paused) => self.video_pause(paused),
                AudioCommand::VideoFlush => self.video_flush(),
                AudioCommand::AppPcmSync => self.handle_app_pcm_sync(bus),
            },
            _ => {}
        }
        i2s0::set_eof_irq_enabled(
            self.ready
                && (self.stream.is_some()
                    || self.video_stream.is_some()
                    || self.app_pcm.is_some()),
        );
    }
}