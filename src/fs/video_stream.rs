/// Reproductor de video por streaming sobre `Fat32FileReader` + `AviDemuxer`.
/// Lee frame a frame desde microSD (sin límite de tamaño de archivo), decodifica JPEG en doble
/// buffer dentro de `MEDIA_RGB` y envía chunks PCM al anillo de `Audio` vía `EventBus`.

use crate::fs::BlockDevice;
use crate::fs::fat32::{DirEntry, Fat32FileReader, Fat32Volume};
use crate::fs::{DirKind, PERM_PLAY_VID, vfs};
use crate::kernel::{AudioCommand, DisplayCommand, Event, EventBus, VideoCommand};
use crate::media::avi::{AviChunk, AviDemuxer, ByteReader, SkippedChunk, VideoInfo};
use crate::media::{self, MediaError};
use crate::platform::{console, psram, system};

/// Sub-partición temporal dentro de `MEDIA_RAW` (16..24 MiB):
/// - 16..18 MiB (2 MiB): frame JPEG actual
/// - 18..20 MiB (2 MiB): staging de chunks PCM para `Audio`
/// - 20..21 MiB (1 MiB): anillo PCM de `Audio` (propiedad exclusiva de `audio.rs`)
const VIDEO_FRAME_BUF_OFFSET: usize = psram::map::VIDEO_FRAME_BUF_OFFSET;
const VIDEO_FRAME_BUF_MAX: usize = psram::map::VIDEO_FRAME_BUF_MAX;
const VIDEO_PCM_STAGE_OFFSET: usize = psram::map::VIDEO_PCM_STAGE_OFFSET;
const VIDEO_PCM_STAGE_MAX: usize = psram::map::VIDEO_PCM_STAGE_MAX;

struct FatByteReader<'a, D: BlockDevice> {
    reader: &'a mut Fat32FileReader,
    vol: &'a Fat32Volume,
    dev: &'a mut D,
}

impl<D: BlockDevice> ByteReader for FatByteReader<'_, D> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
        self.reader.read(self.vol, self.dev, buf).map_err(|_| ())
    }

    fn skip(&mut self, n: u32) -> Result<u32, ()> {
        self.reader.skip(self.vol, self.dev, n).map_err(|_| ())
    }

    fn pos(&self) -> u32 {
        self.reader.pos()
    }

    fn remaining(&self) -> u32 {
        self.reader.remaining()
    }
}

pub struct ActiveVideo {
    entry: DirEntry,
    reader: Fat32FileReader,
    demux: AviDemuxer,
    info: VideoInfo,
    looping: bool,
    paused: bool,
    frame_idx: u32,
    last_frame_us: u64,
    pcm_stage_pos: usize,
    started_ms: u64,
    decoded_frames: u32,
    sd_ms_total: u64,
    dec_ms_total: u64,
    last_codec: &'static str,
    rgb_slot: u8,
    rgb_slot_hw_clean: u8,
    clock_origin_us: u64,
    dropped_frames: u32,
}

impl ActiveVideo {
    fn current_sec(&self) -> u32 {
        ((u64::from(self.frame_idx) * u64::from(self.info.frame_us)) / 1_000_000) as u32
    }

    fn total_sec(&self) -> u32 {
        ((u64::from(self.info.total_frames) * u64::from(self.info.frame_us)) / 1_000_000) as u32
    }

    fn reopen<D: BlockDevice>(&mut self, vol: &Fat32Volume, dev: &mut D) -> Result<(), MediaError> {
        let mut reader = Fat32FileReader::open(&self.entry);
        let mut br = FatByteReader {
            reader: &mut reader,
            vol,
            dev,
        };
        let demux = AviDemuxer::open(&mut br)?;
        self.reader = reader;
        self.demux = demux;
        self.frame_idx = 0;
        self.pcm_stage_pos = 0;
        self.last_frame_us = 0;
        self.clock_origin_us = 0;
        Ok(())
    }
}

pub fn handle_command<D: BlockDevice>(
    vol_slot: &Option<Fat32Volume>,
    video_slot: &mut Option<ActiveVideo>,
    dev: &mut D,
    cmd: &VideoCommand,
    bus: &mut EventBus,
) {
    match cmd {
        VideoCommand::Play(req) => {
            let target = &req.target;
            let looping = req.looping;
            let Some(vol) = vol_slot.as_ref() else {
                console::warn!("vid", "microSD no montada (ejecuta 'sd init' primero)");
                return;
            };
            if let Some(prev) = video_slot.take() {
                if prev.info.audio.is_some() {
                    bus.emit(Event::Audio(AudioCommand::Stop));
                }
            }
            let entry = match vfs::resolve_typed(
                vol,
                dev,
                Some(DirKind::Vid),
                PERM_PLAY_VID,
                target.as_str(),
            ) {
                Ok((_, e)) => e,
                Err(e) => {
                    console::warn!("vid", "No se pudo abrir '{}': {:?}", target.as_str(), e);
                    return;
                }
            };

            let mut reader = Fat32FileReader::open(&entry);
            let demux = {
                let mut br = FatByteReader {
                    reader: &mut reader,
                    vol,
                    dev,
                };
                match AviDemuxer::open(&mut br) {
                    Ok(d) => d,
                    Err(e) => {
                        console::warn!("vid", "Error abriendo video '{}': {:?}", entry.name_str(), e);
                        return;
                    }
                }
            };
            let info = demux.info();
            if let Some(a) = info.audio {
                bus.emit(Event::Audio(AudioCommand::VideoStart {
                    sample_rate: a.sample_rate,
                    channels: a.channels,
                    bits_per_sample: a.bits_per_sample,
                }));
            }

            let fps_x10 = (u64::from(info.fps_num) * 10) / u64::from(info.fps_den.max(1));
            if let Some(a) = info.audio {
                console::info!(
                    "vid",
                    "Reproduciendo '{}' ({} B) | {}x{} @{}.{} fps ({} frames) | Audio {} Hz {}ch {}b | loop={}",
                    entry.name_str(),
                    reader.size(),
                    info.width,
                    info.height,
                    fps_x10 / 10,
                    fps_x10 % 10,
                    info.total_frames,
                    a.sample_rate,
                    a.channels,
                    a.bits_per_sample,
                    if looping { "ON" } else { "OFF" },
                );
            } else {
                console::info!(
                    "vid",
                    "Reproduciendo '{}' ({} B) | {}x{} @{}.{} fps ({} frames) | sin audio | loop={}",
                    entry.name_str(),
                    reader.size(),
                    info.width,
                    info.height,
                    fps_x10 / 10,
                    fps_x10 % 10,
                    info.total_frames,
                    if looping { "ON" } else { "OFF" },
                );
            }

            let now_ms = system::uptime_ms();
            *video_slot = Some(ActiveVideo {
                entry,
                reader,
                demux,
                info,
                looping,
                paused: false,
                frame_idx: 0,
                last_frame_us: 0,
                pcm_stage_pos: 0,
                started_ms: now_ms,
                decoded_frames: 0,
                sd_ms_total: 0,
                dec_ms_total: 0,
                last_codec: "-",
                rgb_slot: 0,
                rgb_slot_hw_clean: 0,
                clock_origin_us: 0,
                dropped_frames: 0,
            });

            // Mostrar el primer frame de inmediato
            step_once(vol, video_slot, dev, bus);
        }
        VideoCommand::Pause => set_paused(video_slot, true, bus),
        VideoCommand::Resume => set_paused(video_slot, false, bus),
        VideoCommand::TogglePause => {
            if let Some(v) = video_slot.as_ref() {
                let next = !v.paused;
                set_paused(video_slot, next, bus);
            } else {
                console::info!("vid", "No hay video activo");
            }
        }
        VideoCommand::Stop => {
            if let Some(v) = video_slot.take() {
                if v.info.audio.is_some() {
                    bus.emit(Event::Audio(AudioCommand::Stop));
                }
                log_summary("detenido", &v);
            } else {
                console::info!("vid", "No hay video activo");
            }
        }
        &VideoCommand::Seek { seconds, absolute } => {
            let Some(vol) = vol_slot.as_ref() else {
                return;
            };
            seek_video(vol, video_slot, dev, seconds, absolute, bus);
        }
        VideoCommand::Status => {
            let Some(v) = video_slot.as_ref() else {
                console::info!("vid", "Sin reproduccion de video activa");
                return;
            };
            let elapsed_ms = system::uptime_ms().saturating_sub(v.started_ms).max(1);
            let real_fps_x10 = (u64::from(v.decoded_frames) * 10_000) / elapsed_ms;
            let frames = u64::from(v.decoded_frames).max(1);
            console::info!(
                "vid",
                "'{}' [{}] | frame {}/{} ({}/{} s) | {}/{} B | real {}.{} fps | {} (sd={}ms dec={}ms) | loop={}",
                v.entry.name_str(),
                if v.paused { "PAUSA" } else { "PLAY" },
                v.frame_idx,
                v.info.total_frames,
                v.current_sec(),
                v.total_sec(),
                v.reader.pos(),
                v.reader.size(),
                real_fps_x10 / 10,
                real_fps_x10 % 10,
                v.last_codec,
                v.sd_ms_total / frames,
                v.dec_ms_total / frames,
                if v.looping { "ON" } else { "OFF" },
            );
        }
    }
}

pub fn tick<D: BlockDevice>(
    vol_slot: &Option<Fat32Volume>,
    video_slot: &mut Option<ActiveVideo>,
    dev: &mut D,
    bus: &mut EventBus,
) {
    let Some(vol) = vol_slot.as_ref() else {
        return;
    };
    let due = match video_slot.as_ref() {
        Some(v) if !v.paused => {
            let now = system::uptime_us();
            if v.info.audio.is_some() && v.clock_origin_us > 0 {
                let target = v
                    .clock_origin_us
                    .saturating_add(u64::from(v.frame_idx) * u64::from(v.info.frame_us));
                now >= target
            } else {
                now.saturating_sub(v.last_frame_us) >= u64::from(v.info.frame_us)
            }
        }
        _ => false,
    };
    if due {
        step_once(vol, video_slot, dev, bus);
    }
}

fn set_paused(video_slot: &mut Option<ActiveVideo>, paused: bool, bus: &mut EventBus) {
    let Some(v) = video_slot.as_mut() else {
        console::info!("vid", "No hay video activo");
        return;
    };
    v.paused = paused;
    if !paused {
        let now = system::uptime_us();
        v.last_frame_us = now;
        v.clock_origin_us = now.saturating_sub(u64::from(v.frame_idx) * u64::from(v.info.frame_us));
    }
    if v.info.audio.is_some() {
        bus.emit(Event::Audio(AudioCommand::VideoPause(paused)));
    }
    console::info!(
        "vid",
        "Video {} (frame {}, {} s)",
        if paused { "en pausa" } else { "reanudado" },
        v.frame_idx,
        v.current_sec(),
    );
}

fn seek_video<D: BlockDevice>(
    vol: &Fat32Volume,
    video_slot: &mut Option<ActiveVideo>,
    dev: &mut D,
    seconds: i32,
    absolute: bool,
    bus: &mut EventBus,
) {
    let Some(v) = video_slot.as_mut() else {
        console::info!("vid", "No hay video activo");
        return;
    };
    let cur_sec = v.current_sec() as i64;
    let target_sec = if absolute {
        i64::from(seconds).max(0) as u64
    } else {
        (cur_sec + i64::from(seconds)).max(0) as u64
    };
    let mut target_frame =
        ((target_sec * 1_000_000) / u64::from(v.info.frame_us.max(1))) as u32;
    if v.info.total_frames > 0 && target_frame >= v.info.total_frames {
        target_frame = v.info.total_frames.saturating_sub(1);
    }

    if v.info.audio.is_some() {
        bus.emit(Event::Audio(AudioCommand::VideoFlush));
    }

    // Si retrocedemos, reabrimos desde el inicio del archivo y saltamos rápido sin decodificar JPEG
    if target_frame < v.frame_idx {
        if let Err(e) = v.reopen(vol, dev) {
            console::warn!("vid", "Error haciendo seek: {:?}", e);
            *video_slot = None;
            return;
        }
    }

    while v.frame_idx < target_frame {
        let mut br = FatByteReader {
            reader: &mut v.reader,
            vol,
            dev,
        };
        match v.demux.skip_next_chunk(&mut br) {
            Ok(SkippedChunk::VideoFrame) => v.frame_idx += 1,
            Ok(SkippedChunk::AudioPcm) => {}
            Ok(SkippedChunk::Eof) | Err(_) => break,
        }
    }

    v.last_frame_us = 0;
    v.clock_origin_us = 0;
    console::info!(
        "vid",
        "Seek -> {} s (frame {})",
        v.current_sec(),
        v.frame_idx
    );
    step_once(vol, video_slot, dev, bus);
}

fn step_once<D: BlockDevice>(
    vol: &Fat32Volume,
    video_slot: &mut Option<ActiveVideo>,
    dev: &mut D,
    bus: &mut EventBus,
) {
    let Some(v) = video_slot.as_mut() else {
        return;
    };
    let Some(frame_buf) = (unsafe { psram::slice_at(VIDEO_FRAME_BUF_OFFSET, VIDEO_FRAME_BUF_MAX) })
    else {
        return;
    };
    let Some(pcm_stage) = (unsafe { psram::slice_at(VIDEO_PCM_STAGE_OFFSET, VIDEO_PCM_STAGE_MAX) })
    else {
        return;
    };

    let step_start_us = system::uptime_us();
    let mut pcm_batch_off: Option<usize> = None;
    let mut pcm_batch_len: usize = 0;
    let mut dropped_in_step: u8 = 0;

    loop {
        let frame_us = u64::from(v.info.frame_us);
        // Si venimos atrasados >1 frame respecto al reloj de audio, saltear el payload JPEG
        // directo en SD (sin leerlo a PSRAM) manteniendo intactos todos los chunks de audio.
        let skip_video = v.info.audio.is_some()
            && v.clock_origin_us > 0
            && dropped_in_step < 4
            && system::uptime_us()
                > v.clock_origin_us
                    .saturating_add(u64::from(v.frame_idx + 1).saturating_mul(frame_us))
                    .saturating_add(frame_us);

        let t_sd = system::uptime_ms();
        let chunk = {
            let mut br = FatByteReader {
                reader: &mut v.reader,
                vol,
                dev,
            };
            v.demux.next_chunk(
                &mut br,
                frame_buf,
                pcm_stage,
                &mut v.pcm_stage_pos,
                skip_video,
            )
        };
        let sd_dt = system::uptime_ms().saturating_sub(t_sd);

        match chunk {
            Ok(AviChunk::AudioPcm { offset: off, len }) => {
                if len > 0 {
                    match pcm_batch_off {
                        Some(batch_off) if off == batch_off + pcm_batch_len => {
                            pcm_batch_len += len;
                        }
                        Some(batch_off) => {
                            if pcm_batch_len > 0 {
                                bus.emit(Event::Audio(AudioCommand::VideoPcm {
                                    offset: (VIDEO_PCM_STAGE_OFFSET + batch_off) as u32,
                                    len: pcm_batch_len as u32,
                                }));
                            }
                            pcm_batch_off = Some(off);
                            pcm_batch_len = len;
                        }
                        None => {
                            pcm_batch_off = Some(off);
                            pcm_batch_len = len;
                        }
                    }
                }
            }
            Ok(AviChunk::VideoFrame { len }) => {
                if let Some(off) = pcm_batch_off.take() {
                    if pcm_batch_len > 0 {
                        bus.emit(Event::Audio(AudioCommand::VideoPcm {
                            offset: (VIDEO_PCM_STAGE_OFFSET + off) as u32,
                            len: pcm_batch_len as u32,
                        }));
                    }
                    pcm_batch_len = 0;
                }
                v.frame_idx += 1;
                if v.clock_origin_us == 0 {
                    v.clock_origin_us = step_start_us
                        .saturating_sub(u64::from(v.frame_idx - 1).saturating_mul(frame_us));
                }
                v.last_frame_us = if v.last_frame_us == 0
                    || step_start_us.saturating_sub(v.last_frame_us) > frame_us.saturating_mul(2)
                {
                    step_start_us
                } else {
                    v.last_frame_us.saturating_add(frame_us)
                };
                v.sd_ms_total += sd_dt;

                if skip_video {
                    v.dropped_frames += 1;
                    dropped_in_step += 1;
                    continue;
                }

                if len > 0 {
                    let slot = v.rgb_slot;
                    let slot_bit = 1u8 << (slot & 1);
                    let out_dirty = (v.rgb_slot_hw_clean & slot_bit) == 0;
                    v.rgb_slot ^= 1;
                    let t_dec = system::uptime_ms();
                    match media::decode_jpeg_video(&frame_buf[..len], slot, out_dirty) {
                        Ok((res, rgb_off)) => {
                            if res.used_hw {
                                v.rgb_slot_hw_clean |= slot_bit;
                            } else {
                                v.rgb_slot_hw_clean &= !slot_bit;
                            }
                            v.dec_ms_total += system::uptime_ms().saturating_sub(t_dec);
                            v.last_codec = res.info.format;
                            v.decoded_frames += 1;
                            bus.emit(Event::Display(DisplayCommand::ShowVideoFrame {
                                width: res.info.width,
                                height: res.info.height,
                                rgb_offset: rgb_off as u32,
                                used_hw: res.used_hw,
                                is_rgb565: res.is_rgb565,
                            }));
                        }
                        Err(e) => {
                            console::warn!(
                                "vid",
                                "Frame {} omitido ({:?})",
                                v.frame_idx,
                                e
                            );
                        }
                    }
                }
                return;
            }
            Ok(AviChunk::Eof) => {
                if v.looping {
                    if v.info.audio.is_some() {
                        bus.emit(Event::Audio(AudioCommand::VideoFlush));
                    }
                    if let Err(e) = v.reopen(vol, dev) {
                        console::warn!("vid", "Error reiniciando loop: {:?}", e);
                        break;
                    }
                    continue;
                }
                break;
            }
            Err(e) => {
                console::warn!("vid", "Error en stream de video: {:?}", e);
                break;
            }
        }
    }

    if let Some(finished) = video_slot.take() {
        if finished.info.audio.is_some() {
            bus.emit(Event::Audio(AudioCommand::Stop));
        }
        log_summary("finalizado", &finished);
    }
}

fn log_summary(reason: &str, v: &ActiveVideo) {
    let elapsed_ms = system::uptime_ms().saturating_sub(v.started_ms).max(1);
    let fps_x10 = (u64::from(v.decoded_frames) * 10_000) / elapsed_ms;
    console::info!(
        "vid",
        "Video '{}' {} ({} frames en {} ms, ~{}.{} fps)",
        v.entry.name_str(),
        reason,
        v.decoded_frames,
        elapsed_ms,
        fps_x10 / 10,
        fps_x10 % 10,
    );
}