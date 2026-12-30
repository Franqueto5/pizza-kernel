//! SDK modular de juegos freestanding para binarios `/bin` en Rust (`#![no_std]`, 0 heap).
//!
//! Espejo 1-a-1 de `sdk/pizza_game.h` (`sdk/game/`):
//! - `math`: punto fijo Q16.16 sin división 64-bit, LUT `sin`/`cos` (1024 pasos), `isqrt`, `Rng`.
//! - `surface`: superficies RGB565, paletas 8-bit (`Palette256`), sprites, tilemaps, 2.5D/3D y HUD.
//! - `pad`: `VirtualPad` multitouch (3 dedos por `finger_id`) + teclado serial WASD + overlay.
//! - `audio`: `AudioMixer` de 8 voces (PCM u8 DMX / i16 + synth retro 4 ondas) -> `IFACE_AUDIO` v2.
//! - `loop_ctl`: `GameLoop` de paso fijo (`35 Hz` Doom / `60 Hz`) y telemetría de FPS.

pub mod audio;
pub mod loop_ctl;
pub mod math;
pub mod pad;
pub mod surface;

pub use audio::{AudioMixer, MIXER_CHUNK_FRAMES, MIXER_VOICES, Wave};
pub use loop_ctl::{GameLoop, TIC_60HZ_US, TIC_DOOM_US};
pub use math::{ANG_90, ANG_180, ANG_270, ANG_360, ANG_MASK, FX_HALF, FX_ONE, FX_SHIFT, Fx16, Rng};
pub use pad::{
    BTN_DOWN, BTN_FIRE, BTN_LEFT, BTN_MENU, BTN_RIGHT, BTN_STRAFE_L, BTN_STRAFE_R, BTN_UP,
    BTN_USE, BTN_WEAPON, VirtualPad,
};
pub use surface::{
    COLORKEY_NONE, FLIP_H, FLIP_NONE, FLIP_V, GameSurface, Palette256, SPR_ALPHA50, Sprite,
    Tilemap, rgb565, rgb565_blend50, rgb565_shade,
};
