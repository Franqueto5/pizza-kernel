/*
 * pizza_game.h — Paraguas del SDK modular de juegos para binarios `/bin` (Fase 38)
 *
 * Incluye los 5 módulos freestanding (C99/C11/C++17, 0 heap, 0 libc):
 *   1. `game/pizza_game_math.h`    — Q16.16 sin `__divdi3`, LUT sin/cos, isqrt y PRNG.
 *   2. `game/pizza_game_surface.h` — Superficies RGB565 + paleta 8-bit, sprites, tilemaps, 2.5D/3D y HUD.
 *   3. `game/pizza_game_pad.h`     — Gamepad virtual multitouch (3 dedos) + WASD serial + overlay.
 *   4. `game/pizza_game_audio.h`   — Mezclador PCM 8 voces + synth SFX -> IFACE_AUDIO v2.
 *   5. `game/pizza_game_loop.h`    — Paso fijo (35 Hz Doom / 60 Hz) y contador FPS.
 */
#ifndef PIZZA_GAME_H
#define PIZZA_GAME_H

#include "pizza_api.h"
#include "pizza_helpers.h"
#include "game/pizza_game_math.h"
#include "game/pizza_game_surface.h"
#include "game/pizza_game_pad.h"
#include "game/pizza_game_audio.h"
#include "game/pizza_game_loop.h"

#endif /* PIZZA_GAME_H */
