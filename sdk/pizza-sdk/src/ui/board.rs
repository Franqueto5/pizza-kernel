//! Constantes de placa, pantalla, fuente y runtime de `pizza-kernel` (espejo de `sdk/ui/pizza_board.h`).
//!
//! Extrae todas las medidas e invariantes fijas del hardware/kernel (Seeed Studio reTerminal D1001,
//! ESP32-P4 v1.3) para evitar números mágicos repetidos en aplicaciones `/bin`.

use crate::ffi::{AppSurface, ORIENT_90, ORIENT_270};

// 1. Panel físico MIPI-DSI RGB565 (JD9365 10.1" reTerminal D1001)
pub const PANEL_PHYS_W: i32 = 800;
pub const PANEL_PHYS_H: i32 = 1280;
pub const PANEL_BPP: u32 = 2;
pub const PANEL_STRIDE_BYTES: u32 = (PANEL_PHYS_W as u32) * PANEL_BPP;
pub const PANEL_FB_BYTES: u32 = (PANEL_PHYS_W as u32) * (PANEL_PHYS_H as u32) * PANEL_BPP;

// 2. Fuente bitmap integrada del kernel (8x8 monoespaciada + Latin-1)
pub const FONT_BASE_W: i32 = 8;
pub const FONT_BASE_H: i32 = 8;

#[inline]
pub const fn font_height(scale: i32) -> i32 {
    FONT_BASE_H * if scale > 0 { scale } else { 1 }
}

#[inline]
pub const fn font_width_chars(char_count: usize, scale: i32) -> i32 {
    let sc = if scale > 0 { scale } else { 1 };
    (char_count as i32) * FONT_BASE_W * sc
}

/// Cantidad máxima de glifos UTF-8 que caben en `avail_w` píxeles.
#[inline]
pub const fn font_max_chars(avail_w: i32, scale: i32) -> usize {
    let cell_w = FONT_BASE_W * if scale > 0 { scale } else { 1 };
    if avail_w <= 0 || cell_w <= 0 {
        0
    } else {
        (avail_w / cell_w) as usize
    }
}

/// Cuenta glifos UTF-8 visibles (cada codepoint cuenta como 1 glifo en `src/gfx/font.rs`).
#[inline]
pub fn utf8_glyph_count(s: &str) -> usize {
    s.chars().count()
}

/// Ancho en píxeles de una cadena UTF-8 con la fuente 8x8 del kernel.
#[inline]
pub fn text_width(s: &str, scale: i32) -> i32 {
    font_width_chars(utf8_glyph_count(s), scale)
}

/// Elige automáticamente la mayor escala entera en `[min_scale..=max_scale]` que cabe en `(avail_w, avail_h)`.
pub const fn font_fit_scale(
    avail_w: i32,
    avail_h: i32,
    glyph_count: usize,
    mut min_scale: i32,
    mut max_scale: i32,
) -> i32 {
    if min_scale < 1 {
        min_scale = 1;
    }
    if max_scale < min_scale {
        max_scale = min_scale;
    }
    if avail_w <= 0 || avail_h <= 0 {
        return min_scale;
    }
    let g = if glyph_count == 0 { 1 } else { glyph_count };
    let mut sc = max_scale;
    while sc >= min_scale {
        let w = (g as i32) * FONT_BASE_W * sc;
        let h = FONT_BASE_H * sc;
        if w <= avail_w && h <= avail_h {
            return sc;
        }
        sc -= 1;
    }
    min_scale
}

// 3. Dimensiones lógicas según orientación y superficie activa
#[inline]
pub const fn is_landscape(orient: u8) -> bool {
    orient == ORIENT_90 || orient == ORIENT_270
}

#[inline]
pub const fn logical_w(orient: u8) -> i32 {
    if is_landscape(orient) {
        PANEL_PHYS_H
    } else {
        PANEL_PHYS_W
    }
}

#[inline]
pub const fn logical_h(orient: u8) -> i32 {
    if is_landscape(orient) {
        PANEL_PHYS_W
    } else {
        PANEL_PHYS_H
    }
}

/// Ancho lógico real de `AppSurface` (evita acoplarse a 800×1280).
#[inline]
pub const fn surface_w(surf: &AppSurface) -> i32 {
    if surf.width > 0 && surf.height > 0 {
        if is_landscape(surf.orientation) {
            if surf.width >= surf.height {
                surf.width as i32
            } else {
                surf.height as i32
            }
        } else if surf.width <= surf.height {
            surf.width as i32
        } else {
            surf.height as i32
        }
    } else {
        logical_w(surf.orientation)
    }
}

/// Alto lógico real de `AppSurface`.
#[inline]
pub const fn surface_h(surf: &AppSurface) -> i32 {
    if surf.width > 0 && surf.height > 0 {
        if is_landscape(surf.orientation) {
            if surf.width <= surf.height {
                surf.width as i32
            } else {
                surf.height as i32
            }
        } else if surf.width >= surf.height {
            surf.width as i32
        } else {
            surf.height as i32
        }
    } else {
        logical_h(surf.orientation)
    }
}

// 4. Invariantes del entorno de ejecución `/bin` (U-mode + PMP + Watchdog)
pub const APP_CODE_BASE: u32 = 0x4840_0000;
pub const APP_CODE_MAX: u32 = 2 * 1024 * 1024;
pub const APP_HEAP_BASE: u32 = 0x4860_0000;
pub const APP_HEAP_MAX: u32 = 2 * 1024 * 1024;
pub const APP_STACK_BYTES: u32 = 24 * 1024;
pub const APP_STACK_GUARD_BYTES: u32 = 256;
pub const CORE1_STACK_BYTES: u32 = 8 * 1024;
pub const CORE1_STACK_GUARD_BYTES: u32 = 256;

pub const WDT_SOFT_MS: u32 = 4500;
pub const WDT_HARD_MS: u32 = 8000;
pub const FRAME_60FPS_MS: u32 = 16;
pub const FRAME_30FPS_MS: u32 = 33;
pub const FRAME_20FPS_MS: u32 = 50;

// 5. Métricas ergonómicas recomendadas (panel táctil capacitivo GSL3670 10.1")
pub const TOUCH_MIN_TARGET_PX: i32 = 56;
pub const TOUCH_DRAG_THRESH_PX: i32 = 14;
pub const TOUCH_CANCEL_SLOP_PX: i32 = 14;
pub const TOUCH_LONG_PRESS_MS: u32 = 550;
pub const TOUCH_REPEAT_DELAY_MS: u32 = 420;
pub const TOUCH_REPEAT_RATE_MS: u32 = 75;

pub const PAD_NONE: i32 = 0;
pub const PAD_XS: i32 = 4;
pub const PAD_SM: i32 = 8;
pub const PAD_MD: i32 = 14;
pub const PAD_LG: i32 = 20;
pub const PAD_XL: i32 = 28;

pub const GAP_NONE: i32 = 0;
pub const GAP_SM: i32 = 8;
pub const GAP_MD: i32 = 12;
pub const GAP_LG: i32 = 18;

pub const RADIUS_NONE: i32 = 0;
pub const RADIUS_SM: i32 = 6;
pub const RADIUS_MD: i32 = 12;
pub const RADIUS_LG: i32 = 18;

pub const HEADER_H_DEFAULT: i32 = 74;
pub const FOOTER_H_DEFAULT: i32 = 86;
pub const LIST_ROW_H_DEFAULT: i32 = 66;
pub const SCROLLBAR_W_DEFAULT: i32 = 8;
