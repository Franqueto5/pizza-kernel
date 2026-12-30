/*
 * pizza_game_loop.h — Loop de juego de paso fijo (35 Hz Doom / 60 Hz) + telemetría de FPS
 */
#ifndef PIZZA_GAME_LOOP_H
#define PIZZA_GAME_LOOP_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define PIZZA_TIC_DOOM_US 28571u /* 35 Hz exactos (coincide con el panel DSI de ~35 Hz) */
#define PIZZA_TIC_60HZ_US 16667u

typedef struct {
    uint32_t tick_us;
    uint32_t max_steps;
    uint64_t last_us;
    uint64_t accum_us;
    uint64_t fps_window_us;
    uint32_t frames_in_sec;
    uint32_t fps;
    uint32_t frame_us;
    uint32_t tick_count;
} PizzaGameLoop;

static inline void pizza_game_loop_init(PizzaGameLoop *gl, uint32_t tick_us, uint64_t now_us) {
    if (!gl) return;
    gl->tick_us = (tick_us >= 1000u) ? tick_us : PIZZA_TIC_DOOM_US;
    gl->max_steps = 4u;
    gl->last_us = now_us;
    gl->accum_us = 0u;
    gl->fps_window_us = now_us;
    gl->frames_in_sec = 0u;
    gl->fps = 0u;
    gl->frame_us = 0u;
    gl->tick_count = 0u;
}

/* Avanza el acumulador con `now_us` y devuelve cuántos ticks lógicos fijos (`0..=max_steps`) correr. */
static inline uint32_t pizza_game_loop_begin_frame(PizzaGameLoop *gl, uint64_t now_us) {
    if (!gl) return 0u;
    uint64_t dt = (now_us >= gl->last_us) ? (now_us - gl->last_us) : 0u;
    gl->last_us = now_us;
    gl->frame_us = (dt > 0xFFFFFFFFu) ? 0xFFFFFFFFu : (uint32_t)dt;

    /* Clamp anti-spiral-of-death */
    uint64_t max_dt = (uint64_t)gl->tick_us * (uint64_t)gl->max_steps;
    if (dt > max_dt) dt = max_dt;
    gl->accum_us += dt;

    uint32_t steps = 0u;
    while (gl->accum_us >= gl->tick_us && steps < gl->max_steps) {
        gl->accum_us -= gl->tick_us;
        gl->tick_count++;
        steps++;
    }

    gl->frames_in_sec++;
    if (now_us - gl->fps_window_us >= 1000000u) {
        gl->fps = gl->frames_in_sec;
        gl->frames_in_sec = 0u;
        gl->fps_window_us = now_us;
    }
    return steps;
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_GAME_LOOP_H */
