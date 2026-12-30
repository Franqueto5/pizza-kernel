/*
 * pizza_game_audio.h — Mezclador software de 8 voces PCM + sintetizador retro SFX -> IFACE_AUDIO v2
 *
 * Freestanding C99/C11/C++17, 0 heap, 0 libc:
 * - Soporta samples PCM (u8 sin signo estilo Doom DMX o i16 con signo) con resampleo Q16 y paneo.
 * - Incluye sintetizador procedural de 4 formas de onda (cuadrada, triángulo, sierra, ruido LFSR)
 *   con barrido de frecuencia y envolvente de decaimiento (disparos, puertas, explosiones, pickups).
 */
#ifndef PIZZA_GAME_AUDIO_H
#define PIZZA_GAME_AUDIO_H

#include <stdint.h>
#include <stddef.h>
#include "../pizza_api.h"

#ifdef __cplusplus
extern "C" {
#endif

#define PIZZA_MIXER_VOICES    8
#define PIZZA_MIXER_CHUNK_FR  256  /* 256 frames stereo @ 22050 Hz ≈ 11.6 ms */

#define PIZZA_WAVE_SQUARE     1u
#define PIZZA_WAVE_TRIANGLE   2u
#define PIZZA_WAVE_SAW        3u
#define PIZZA_WAVE_NOISE      4u

typedef struct {
    uint8_t        active;
    uint8_t        kind;       /* 0 = sample i16, 1 = sample u8 (DMX), 2 = synth */
    uint8_t        wave;
    uint8_t        looping;
    uint8_t        vol_l;      /* 0..255 */
    uint8_t        vol_r;      /* 0..255 */
    const uint8_t *data;
    uint32_t       len_frames;
    uint32_t       pos_q16;
    uint32_t       step_q16;
    /* Estado de sintetizador procedural */
    uint32_t       phase;
    uint32_t       phase_inc;
    int32_t        phase_delta; /* sweep por muestra */
    uint32_t       env_q16;     /* 65535 -> 0 */
    uint32_t       env_decay;
    uint32_t       lfsr;
} PizzaMixerVoice;

typedef struct {
    uint32_t        sample_rate;
    uint32_t        target_queued_bytes;
    uint8_t         master_vol; /* 0..255 */
    uint8_t         opened;
    PizzaMixerVoice voices[PIZZA_MIXER_VOICES];
    int16_t         mix_buf[PIZZA_MIXER_CHUNK_FR * 2];
} PizzaAudioMixer;

static inline void pizza_mixer_init(PizzaAudioMixer *m, uint32_t sample_rate) {
    if (!m) return;
    uint8_t *p = (uint8_t *)m;
    for (size_t i = 0; i < sizeof(*m); i++) p[i] = 0;
    m->sample_rate = (sample_rate >= 8000u && sample_rate <= 48000u) ? sample_rate : 22050u;
    /* Apuntar a ~35 ms de cola en el anillo 44.1 kHz stereo del kernel (~6144 B) */
    m->target_queued_bytes = 6144u;
    m->master_vol = 200u;
}

static inline int32_t pizza_mixer_open(PizzaAudioMixer *m, const PizzaAudioApi *aud) {
    if (!m || !aud || aud->version < 2u || !aud->pcm_open) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    int32_t rc = aud->pcm_open(m->sample_rate, 2u, 16u);
    if (rc == PIZZA_OK) m->opened = 1u;
    return rc;
}

static inline void pizza_mixer_close(PizzaAudioMixer *m, const PizzaAudioApi *aud) {
    if (!m) return;
    if (m->opened && aud && aud->version >= 2u && aud->pcm_close) {
        (void)aud->pcm_close();
    }
    m->opened = 0u;
}

static inline int pizza_mixer_alloc_voice(PizzaAudioMixer *m) {
    for (int i = 0; i < PIZZA_MIXER_VOICES; i++) {
        if (!m->voices[i].active) return i;
    }
    /* Robar la voz con menor envolvente / más avanzada */
    return 0;
}

static inline void pizza_mixer_compute_pan(uint8_t vol, int8_t pan, uint8_t *vl, uint8_t *vr) {
    uint32_t l = (uint32_t)vol;
    uint32_t r = (uint32_t)vol;
    if (pan > 0) l = (l * (uint32_t)(127 - pan)) / 127u;
    else if (pan < 0) r = (r * (uint32_t)(127 + pan)) / 127u;
    *vl = (uint8_t)l;
    *vr = (uint8_t)r;
}

/* División 64/32 sin llamar a `__udivdi3` de libgcc (freestanding RV32 `-nostdlib`). */
static inline uint32_t pizza_mixer_udiv_shl(uint32_t num, uint32_t shift, uint32_t den) {
    if (den == 0u) return 0u;
    uint32_t rem = num % den;
    uint32_t q = 0u;
    for (uint32_t i = 0u; i < shift; i++) {
        q <<= 1;
        rem <<= 1;
        if (rem >= den) {
            rem -= den;
            q |= 1u;
        }
    }
    return q;
}

static inline uint32_t pizza_mixer_freq_inc(uint32_t freq_hz, uint32_t sample_rate) {
    if (sample_rate == 0u || freq_hz == 0u) return 0u;
    /* freq_hz < sample_rate/2 -> cabe siempre en u32: (freq_hz << 32) / sample_rate */
    if (freq_hz >= sample_rate) freq_hz = sample_rate - 1u;
    return pizza_mixer_udiv_shl(freq_hz, 32u, sample_rate);
}

/* Reproduce un efecto sintetizado (sin archivos WAV): onda, frecuencia inicial/final y duración en ms. */
static inline int pizza_mixer_play_sfx(PizzaAudioMixer *m, uint8_t wave,
                                       uint32_t freq_start_hz, uint32_t freq_end_hz,
                                       uint32_t duration_ms, uint8_t volume, int8_t pan) {
    if (!m || duration_ms == 0u) return -1;
    int idx = pizza_mixer_alloc_voice(m);
    PizzaMixerVoice *v = &m->voices[idx];
    uint32_t total_samples = (m->sample_rate * duration_ms) / 1000u;
    if (total_samples == 0u) total_samples = 1u;

    uint32_t inc0 = pizza_mixer_freq_inc(freq_start_hz, m->sample_rate);
    uint32_t inc1 = pizza_mixer_freq_inc(freq_end_hz, m->sample_rate);

    v->active = 1u;
    v->kind = 2u;
    v->wave = wave;
    v->looping = 0u;
    pizza_mixer_compute_pan(volume, pan, &v->vol_l, &v->vol_r);
    v->phase = 0u;
    v->phase_inc = inc0;
    v->phase_delta = ((int32_t)(inc1 >> 1) - (int32_t)(inc0 >> 1)) / (int32_t)total_samples;
    v->phase_delta *= 2;
    v->env_q16 = 65535u;
    v->env_decay = (65535u / total_samples) + 1u;
    v->lfsr = 0xACE1u ^ (freq_start_hz * 17u);
    return idx;
}

/* Reproduce un sample PCM u8 sin signo (formato nativo Doom DMX) o i16 con signo. */
static inline int pizza_mixer_play_pcm(PizzaAudioMixer *m, const void *data, uint32_t len_frames,
                                       uint32_t src_rate_hz, uint8_t is_i16, uint8_t looping,
                                       uint8_t volume, int8_t pan) {
    if (!m || !data || len_frames == 0u || src_rate_hz == 0u) return -1;
    int idx = pizza_mixer_alloc_voice(m);
    PizzaMixerVoice *v = &m->voices[idx];
    v->active = 1u;
    v->kind = is_i16 ? 0u : 1u;
    v->looping = looping;
    pizza_mixer_compute_pan(volume, pan, &v->vol_l, &v->vol_r);
    v->data = (const uint8_t *)data;
    v->len_frames = len_frames;
    v->pos_q16 = 0u;
    uint32_t int_part = src_rate_hz / m->sample_rate;
    uint32_t frac_part = pizza_mixer_udiv_shl(src_rate_hz % m->sample_rate, 16u, m->sample_rate);
    v->step_q16 = (int_part << 16) | frac_part;
    return idx;
}

/* Renderiza `frames` estéreo i16 intercalados en `out_lr` (tamaño >= `frames * 2`). */
static inline void pizza_mixer_render(PizzaAudioMixer *m, int16_t *out_lr, size_t frames) {
    if (!m || !out_lr) return;
    for (size_t f = 0; f < frames; f++) {
        int32_t acc_l = 0;
        int32_t acc_r = 0;
        for (int i = 0; i < PIZZA_MIXER_VOICES; i++) {
            PizzaMixerVoice *v = &m->voices[i];
            if (!v->active) continue;
            int32_t sample = 0;
            if (v->kind == 2u) {
                if (v->env_q16 == 0u) {
                    v->active = 0u;
                    continue;
                }
                if (v->wave == PIZZA_WAVE_SQUARE) {
                    sample = (v->phase & 0x80000000u) ? 16000 : -16000;
                } else if (v->wave == PIZZA_WAVE_TRIANGLE) {
                    int32_t p = (int32_t)(v->phase >> 16);
                    sample = (p < 32768) ? (p - 16384) : (49152 - p);
                } else if (v->wave == PIZZA_WAVE_SAW) {
                    sample = (int32_t)(v->phase >> 17) - 16384;
                } else {
                    uint32_t bit = ((v->lfsr >> 0) ^ (v->lfsr >> 2) ^ (v->lfsr >> 3) ^ (v->lfsr >> 5)) & 1u;
                    v->lfsr = (v->lfsr >> 1) | (bit << 15);
                    sample = (int32_t)(v->lfsr & 0x7FFFu) - 16384;
                }
                sample = (sample * (int32_t)(v->env_q16 >> 8)) >> 8;
                v->phase += v->phase_inc;
                v->phase_inc = (uint32_t)((int32_t)v->phase_inc + v->phase_delta);
                v->env_q16 = (v->env_q16 > v->env_decay) ? (v->env_q16 - v->env_decay) : 0u;
            } else {
                uint32_t idx = v->pos_q16 >> 16;
                if (idx >= v->len_frames) {
                    if (v->looping) {
                        v->pos_q16 = 0u;
                        idx = 0u;
                    } else {
                        v->active = 0u;
                        continue;
                    }
                }
                if (v->kind == 0u) {
                    const int16_t *s16 = (const int16_t *)v->data;
                    sample = (int32_t)s16[idx];
                } else {
                    sample = ((int32_t)v->data[idx] - 128) << 8;
                }
                v->pos_q16 += v->step_q16;
            }
            acc_l += (sample * (int32_t)v->vol_l) >> 8;
            acc_r += (sample * (int32_t)v->vol_r) >> 8;
        }
        acc_l = (acc_l * (int32_t)m->master_vol) >> 8;
        acc_r = (acc_r * (int32_t)m->master_vol) >> 8;
        if (acc_l >  32767) acc_l =  32767;
        if (acc_l < -32768) acc_l = -32768;
        if (acc_r >  32767) acc_r =  32767;
        if (acc_r < -32768) acc_r = -32768;
        out_lr[f * 2u]      = (int16_t)acc_l;
        out_lr[f * 2u + 1u] = (int16_t)acc_r;
    }
}

/* Bombea chunks PCM hacia `IFACE_AUDIO` v2 manteniendo la latencia cerca de `target_queued_bytes`. */
static inline void pizza_mixer_pump(PizzaAudioMixer *m, const PizzaAudioApi *aud) {
    if (!m || !m->opened || !aud || aud->version < 2u || !aud->pcm_queued || !aud->pcm_write) return;
    for (int iter = 0; iter < 4; iter++) {
        int32_t q = aud->pcm_queued();
        if (q < 0 || (uint32_t)q >= m->target_queued_bytes) break;
        pizza_mixer_render(m, m->mix_buf, PIZZA_MIXER_CHUNK_FR);
        int32_t w = aud->pcm_write((const uint8_t *)m->mix_buf, sizeof(m->mix_buf));
        if (w <= 0) break;
    }
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_GAME_AUDIO_H */
