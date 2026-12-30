/*
 * pizza_game_pad.h — Gamepad virtual multitouch (hasta 3 dedos GSL3670) + WASD serial + IMU
 *
 * Resuelve la entrada de juegos en la Seeed Studio reTerminal D1001 sin botones físicos:
 * - Rastrea cada dedo de forma independiente por `ev.flags` (`finger_id`).
 * - Mitad izquierda: stick analógico virtual (-256..+256) con zona muerta + bits digitales D-Pad.
 * - Mitad derecha: botones táctiles configurables (`FIRE`, `USE`, `STRAFE_L`, `STRAFE_R`, `MENU`).
 * - Teclado por COM4 (`WASD`, `QE`, espacio, `E`, `ESC`) con auto-soltado por timeout.
 */
#ifndef PIZZA_GAME_PAD_H
#define PIZZA_GAME_PAD_H

#include <stdint.h>
#include "../pizza_api.h"
#include "pizza_game_surface.h"

#ifdef __cplusplus
extern "C" {
#endif

#define PIZZA_BTN_UP       (1u << 0)
#define PIZZA_BTN_DOWN     (1u << 1)
#define PIZZA_BTN_LEFT     (1u << 2)
#define PIZZA_BTN_RIGHT    (1u << 3)
#define PIZZA_BTN_FIRE     (1u << 4)
#define PIZZA_BTN_USE      (1u << 5)
#define PIZZA_BTN_STRAFE_L (1u << 6)
#define PIZZA_BTN_STRAFE_R (1u << 7)
#define PIZZA_BTN_WEAPON   (1u << 8)
#define PIZZA_BTN_MENU     (1u << 9)

#define PIZZA_PAD_MAX_FINGERS 5
#define PIZZA_PAD_MAX_BTNS    6

typedef struct {
    int32_t  cx, cy, radius;
    uint32_t bit;
    const char *label;
} PizzaPadButton;

typedef struct {
    uint8_t active;
    uint8_t finger_id;
    int8_t  role; /* -1 = stick, 0..N-1 = índice de botón */
    int32_t x, y;
} PizzaPadFinger;

typedef struct {
    int32_t        screen_w;
    int32_t        screen_h;
    int32_t        stick_cx;
    int32_t        stick_cy;
    int32_t        stick_radius;
    int32_t        stick_deadzone;
    int32_t        stick_x; /* -256..+256 */
    int32_t        stick_y; /* -256..+256 */
    uint8_t        stick_held;

    PizzaPadButton buttons[PIZZA_PAD_MAX_BTNS];
    uint8_t        btn_count;
    PizzaPadFinger fingers[PIZZA_PAD_MAX_FINGERS];

    uint32_t       touch_bits;
    uint32_t       key_bits;
    uint32_t       key_expire_ms[10];

    uint32_t       held;
    uint32_t       prev_held;
    uint32_t       just_pressed;
    uint32_t       just_released;
} PizzaVirtualPad;

/* Inicializa el layout ergonómico del gamepad según resolución lógica (`1280x800` o `800x1280`). */
static inline void pizza_pad_init(PizzaVirtualPad *pad, int32_t screen_w, int32_t screen_h) {
    if (!pad) return;
    uint8_t *p = (uint8_t *)pad;
    for (size_t i = 0; i < sizeof(*pad); i++) p[i] = 0;

    pad->screen_w = (screen_w > 0) ? screen_w : 1280;
    pad->screen_h = (screen_h > 0) ? screen_h : 800;

    int32_t min_dim = (pad->screen_w < pad->screen_h) ? pad->screen_w : pad->screen_h;
    int32_t r_stick = min_dim / 6;
    if (r_stick < 72) r_stick = 72;
    if (r_stick > 135) r_stick = 135;
    int32_t r_btn = (r_stick * 55) / 100;

    pad->stick_cx = r_stick + 36;
    pad->stick_cy = pad->screen_h - r_stick - 36;
    pad->stick_radius = r_stick;
    pad->stick_deadzone = r_stick / 5;

    /* Botones lado derecho: FIRE (grande), USE, STRAFE_L, STRAFE_R, MENU (arriba derecha) */
    int32_t rx = pad->screen_w - r_btn - 36;
    int32_t by = pad->screen_h - r_btn - 36;
    pad->btn_count = 5;

    pad->buttons[0].cx = rx;
    pad->buttons[0].cy = by;
    pad->buttons[0].radius = r_btn + 10;
    pad->buttons[0].bit = PIZZA_BTN_FIRE;
    pad->buttons[0].label = "FIRE";

    pad->buttons[1].cx = rx - r_btn * 2 - 22;
    pad->buttons[1].cy = by - 10;
    pad->buttons[1].radius = r_btn;
    pad->buttons[1].bit = PIZZA_BTN_USE;
    pad->buttons[1].label = "USE";

    pad->buttons[2].cx = rx - r_btn * 2 - 22;
    pad->buttons[2].cy = by - r_btn * 2 - 34;
    pad->buttons[2].radius = (r_btn * 85) / 100;
    pad->buttons[2].bit = PIZZA_BTN_STRAFE_L;
    pad->buttons[2].label = "SL";

    pad->buttons[3].cx = rx;
    pad->buttons[3].cy = by - r_btn * 2 - 34;
    pad->buttons[3].radius = (r_btn * 85) / 100;
    pad->buttons[3].bit = PIZZA_BTN_STRAFE_R;
    pad->buttons[3].label = "SR";

    pad->buttons[4].cx = pad->screen_w - 58;
    pad->buttons[4].cy = 44;
    pad->buttons[4].radius = 40;
    pad->buttons[4].bit = PIZZA_BTN_MENU;
    pad->buttons[4].label = "EXIT";
}

static inline void pizza_pad_recompute_touch(PizzaVirtualPad *pad) {
    uint32_t bits = 0u;
    pad->stick_x = 0;
    pad->stick_y = 0;
    pad->stick_held = 0;

    for (int i = 0; i < PIZZA_PAD_MAX_FINGERS; i++) {
        if (!pad->fingers[i].active) continue;
        int8_t role = pad->fingers[i].role;
        if (role == -1) {
            int32_t dx = pad->fingers[i].x - pad->stick_cx;
            int32_t dy = pad->fingers[i].y - pad->stick_cy;
            int32_t r = (pad->stick_radius > 0) ? pad->stick_radius : 100;
            int32_t sx = (dx * 256) / r;
            int32_t sy = (dy * 256) / r;
            if (sx < -256) sx = -256;
            if (sx >  256) sx =  256;
            if (sy < -256) sy = -256;
            if (sy >  256) sy =  256;
            int32_t dz = (pad->stick_deadzone * 256) / r;
            pad->stick_x = (sx > dz || sx < -dz) ? sx : 0;
            pad->stick_y = (sy > dz || sy < -dz) ? sy : 0;
            pad->stick_held = 1;
            if (pad->stick_y < -80) bits |= PIZZA_BTN_UP;
            if (pad->stick_y >  80) bits |= PIZZA_BTN_DOWN;
            if (pad->stick_x < -80) bits |= PIZZA_BTN_LEFT;
            if (pad->stick_x >  80) bits |= PIZZA_BTN_RIGHT;
        } else if (role >= 0 && role < (int8_t)pad->btn_count) {
            bits |= pad->buttons[role].bit;
        }
    }
    pad->touch_bits = bits;
}

static inline int8_t pizza_pad_hit_role(const PizzaVirtualPad *pad, int32_t x, int32_t y) {
    /* 1) Botones primero (incluye EXIT arriba a la derecha) */
    for (uint8_t i = 0; i < pad->btn_count; i++) {
        int32_t dx = x - pad->buttons[i].cx;
        int32_t dy = y - pad->buttons[i].cy;
        int32_t r = pad->buttons[i].radius + 14;
        if (dx * dx + dy * dy <= r * r) {
            return (int8_t)i;
        }
    }
    /* 2) Zona de stick en la mitad izquierda inferior */
    if (x < pad->screen_w / 2 && y > pad->screen_h / 4) {
        return -1;
    }
    return -2;
}

/* Alimenta un `PizzaInputEvent` al gamepad (touch multitouch real, teclas seriales o POWER). */
static inline void pizza_pad_feed_event(PizzaVirtualPad *pad, const PizzaInputEvent *ev, uint32_t now_ms) {
    if (!pad || !ev) return;

    if (ev->kind == PIZZA_INPUT_TOUCH_DOWN) {
        uint8_t fid = (uint8_t)(ev->flags & 0xFFu);
        int slot = -1;
        for (int i = 0; i < PIZZA_PAD_MAX_FINGERS; i++) {
            if (pad->fingers[i].active && pad->fingers[i].finger_id == fid) {
                slot = i;
                break;
            }
        }
        int8_t role = pizza_pad_hit_role(pad, ev->x, ev->y);
        if (role == -1) {
            /* Garantizar un único dueño del stick simultáneamente */
            for (int i = 0; i < PIZZA_PAD_MAX_FINGERS; i++) {
                if (pad->fingers[i].active && pad->fingers[i].role == -1 && i != slot) {
                    role = -2;
                    break;
                }
            }
        }
        if (role != -2) {
            if (slot < 0) {
                for (int i = 0; i < PIZZA_PAD_MAX_FINGERS; i++) {
                    if (!pad->fingers[i].active) {
                        slot = i;
                        break;
                    }
                }
            }
            if (slot >= 0) {
                pad->fingers[slot].active = 1;
                pad->fingers[slot].finger_id = fid;
                pad->fingers[slot].role = role;
                pad->fingers[slot].x = ev->x;
                pad->fingers[slot].y = ev->y;
            }
        } else if (slot >= 0) {
            pad->fingers[slot].active = 0;
        }
        pizza_pad_recompute_touch(pad);
    } else if (ev->kind == PIZZA_INPUT_TOUCH_MOVE) {
        /* Nunca adquirir roles nuevos en MOVE: solo actualizar el dedo ya dueño del control */
        uint8_t fid = (uint8_t)(ev->flags & 0xFFu);
        for (int i = 0; i < PIZZA_PAD_MAX_FINGERS; i++) {
            if (pad->fingers[i].active && pad->fingers[i].finger_id == fid) {
                int8_t role = pad->fingers[i].role;
                if (role == -1) {
                    /* Guardia por zona: si el dedo del stick cruza a la zona de botones derecha, soltar */
                    if (ev->x > (pad->screen_w * 60) / 100) {
                        pad->fingers[i].active = 0;
                    } else {
                        pad->fingers[i].x = ev->x;
                        pad->fingers[i].y = ev->y;
                    }
                } else if (role >= 0 && role < (int8_t)pad->btn_count) {
                    int32_t dx = ev->x - pad->buttons[role].cx;
                    int32_t dy = ev->y - pad->buttons[role].cy;
                    int32_t r = pad->buttons[role].radius + 56;
                    if (dx * dx + dy * dy > r * r) {
                        pad->fingers[i].active = 0;
                    } else {
                        pad->fingers[i].x = ev->x;
                        pad->fingers[i].y = ev->y;
                    }
                }
                break;
            }
        }
        pizza_pad_recompute_touch(pad);
    } else if (ev->kind == PIZZA_INPUT_TOUCH_UP) {
        uint8_t fid = (uint8_t)(ev->flags & 0xFFu);
        for (int i = 0; i < PIZZA_PAD_MAX_FINGERS; i++) {
            if (pad->fingers[i].active && pad->fingers[i].finger_id == fid) {
                pad->fingers[i].active = 0;
            }
        }
        pizza_pad_recompute_touch(pad);
    } else if (ev->kind == PIZZA_INPUT_KEY_BYTE) {
        uint32_t bit_idx = 99u;
        uint8_t ch = (uint8_t)(ev->key & 0xFFu);
        switch (ch) {
            case 'w': case 'W': bit_idx = 0u; break;
            case 's': case 'S': bit_idx = 1u; break;
            case 'a': case 'A': bit_idx = 2u; break;
            case 'd': case 'D': bit_idx = 3u; break;
            case ' ': case 'f': case 'F': bit_idx = 4u; break;
            case 'e': case 'E': case '\r': case '\n': bit_idx = 5u; break;
            case 'q': case 'Q': bit_idx = 6u; break;
            case 'c': case 'C': bit_idx = 7u; break;
            case '1': case '2': bit_idx = 8u; break;
            case 27:  case 'x': case 'X': bit_idx = 9u; break;
            default: break;
        }
        if (bit_idx < 10u) {
            pad->key_bits |= (1u << bit_idx);
            pad->key_expire_ms[bit_idx] = now_ms + 180u;
        }
    } else if (ev->kind == PIZZA_INPUT_POWER_BTN) {
        pad->key_bits |= PIZZA_BTN_MENU;
        pad->key_expire_ms[9] = now_ms + 250u;
    }
}

/* Llamar una vez por tick lógico para actualizar flancos `just_pressed`/`just_released` y expirar teclas seriales. */
static inline void pizza_pad_update(PizzaVirtualPad *pad, uint32_t now_ms) {
    if (!pad) return;
    for (uint32_t i = 0; i < 10u; i++) {
        if ((pad->key_bits & (1u << i)) != 0u) {
            if ((int32_t)(now_ms - pad->key_expire_ms[i]) >= 0) {
                pad->key_bits &= ~(1u << i);
            }
        }
    }
    pad->prev_held = pad->held;
    pad->held = pad->touch_bits | pad->key_bits;
    pad->just_pressed = pad->held & ~pad->prev_held;
    pad->just_released = ~pad->held & pad->prev_held;
}

/* Dibuja overlay translúcido del gamepad escalado sobre una `PizzaGameSurface` (ej. 320x200). */
static inline void pizza_pad_draw_overlay(PizzaGameSurface *gs, const PizzaVirtualPad *pad) {
    if (!gs || !gs->pixels || !pad || pad->screen_w <= 0 || pad->screen_h <= 0) return;

    int32_t sx = (pad->stick_cx * (int32_t)gs->w) / pad->screen_w;
    int32_t sy = (pad->stick_cy * (int32_t)gs->h) / pad->screen_h;
    int32_t sr = (pad->stick_radius * (int32_t)gs->w) / pad->screen_w;
    if (sr < 12) sr = 12;

    uint16_t base_col = pizza_gs_rgb565(90, 120, 160);
    uint16_t hi_col   = pizza_gs_rgb565(255, 190, 60);
    pizza_gs_fill_rect_alpha50(gs, sx - sr, sy - sr, sr * 2, sr * 2, base_col);
    pizza_gs_draw_rect(gs, sx - sr, sy - sr, sr * 2, sr * 2, pad->stick_held ? hi_col : base_col);

    int32_t kx = sx + (pad->stick_x * (sr - 5)) / 256;
    int32_t ky = sy + (pad->stick_y * (sr - 5)) / 256;
    pizza_gs_fill_rect(gs, kx - 4, ky - 4, 9, 9, pad->stick_held ? hi_col : 0xFFFFu);

    for (uint8_t i = 0; i < pad->btn_count; i++) {
        int32_t bx = (pad->buttons[i].cx * (int32_t)gs->w) / pad->screen_w;
        int32_t by = (pad->buttons[i].cy * (int32_t)gs->h) / pad->screen_h;
        int32_t br = (pad->buttons[i].radius * (int32_t)gs->w) / pad->screen_w;
        if (br < 8) br = 8;
        int active = (pad->held & pad->buttons[i].bit) != 0u;
        uint16_t c = (pad->buttons[i].bit == PIZZA_BTN_FIRE)
            ? pizza_gs_rgb565(220, 60, 50)
            : (pad->buttons[i].bit == PIZZA_BTN_MENU ? pizza_gs_rgb565(180, 60, 90) : base_col);
        pizza_gs_fill_rect_alpha50(gs, bx - br, by - br, br * 2, br * 2, active ? hi_col : c);
        pizza_gs_draw_rect(gs, bx - br, by - br, br * 2, br * 2, active ? 0xFFFFu : c);
        if (pad->buttons[i].label) {
            pizza_gs_draw_text(gs, bx - br + 3, by - 2, pad->buttons[i].label, 1, 0xFFFFu);
        }
    }
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_GAME_PAD_H */
