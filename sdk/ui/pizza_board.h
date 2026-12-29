/*
 * pizza_board.h — Constantes de placa, pantalla, fuente y runtime de pizza-kernel
 *                 (Seeed Studio reTerminal D1001 / ESP32-P4 v1.3, Fase 35).
 *
 * Extrae todas las medidas e invariantes fijas del hardware/kernel en un único
 * módulo reutilizable para evitar números mágicos repetidos en aplicaciones `/bin`.
 * Header-only, freestanding C99/C11/C++17, cero heap, cero libc.
 */

#ifndef PIZZA_UI_BOARD_H
#define PIZZA_UI_BOARD_H

#include "../pizza_contracts.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * 1. Panel físico MIPI-DSI RGB565 (JD9365 10.1" reTerminal D1001)
 * ============================================================================ */

#define PIZZA_PANEL_PHYS_W         800
#define PIZZA_PANEL_PHYS_H         1280
#define PIZZA_PANEL_BPP            2u
#define PIZZA_PANEL_STRIDE_BYTES   ((uint32_t)PIZZA_PANEL_PHYS_W * PIZZA_PANEL_BPP)
#define PIZZA_PANEL_FB_BYTES       ((uint32_t)PIZZA_PANEL_PHYS_W * (uint32_t)PIZZA_PANEL_PHYS_H * PIZZA_PANEL_BPP)

/* ============================================================================
 * 2. Fuente bitmap integrada del kernel (8x8 monoespaciada + Latin-1)
 * ============================================================================ */

#define PIZZA_FONT_BASE_W          8
#define PIZZA_FONT_BASE_H          8

static inline int32_t pizza_font_height(int32_t scale) {
    return PIZZA_FONT_BASE_H * ((scale > 0) ? scale : 1);
}

static inline int32_t pizza_font_width_chars(size_t char_count, int32_t scale) {
    int32_t sc = (scale > 0) ? scale : 1;
    return (int32_t)char_count * PIZZA_FONT_BASE_W * sc;
}

/* Cantidad máxima de caracteres ASCII/UTF-8 (1 glifo por codepoint) que caben en `avail_w`. */
static inline size_t pizza_font_max_chars(int32_t avail_w, int32_t scale) {
    int32_t cell_w = PIZZA_FONT_BASE_W * ((scale > 0) ? scale : 1);
    if (avail_w <= 0 || cell_w <= 0) return 0u;
    return (size_t)(avail_w / cell_w);
}

/* Cuenta glifos UTF-8 visibles (cada secuencia multibyte cuenta como 1 glifo en font.rs). */
static inline size_t pizza_utf8_glyph_count(const char *s) {
    size_t n = 0u;
    if (!s) return 0u;
    while (*s != '\0') {
        uint8_t b = (uint8_t)(*s++);
        if ((b & 0xC0u) != 0x80u) {
            ++n;
        }
    }
    return n;
}

/* Ancho en píxeles de una cadena UTF-8 con la fuente 8x8 del kernel. */
static inline int32_t pizza_ui_text_width(const char *s, int32_t scale) {
    return pizza_font_width_chars(pizza_utf8_glyph_count(s), scale);
}

/* Elige automáticamente la mayor escala entera en [min_scale..max_scale] que cabe en (avail_w, avail_h). */
static inline int32_t pizza_font_fit_scale(int32_t avail_w, int32_t avail_h,
                                           size_t glyph_count,
                                           int32_t min_scale, int32_t max_scale) {
    int32_t sc;
    if (min_scale < 1) min_scale = 1;
    if (max_scale < min_scale) max_scale = min_scale;
    if (avail_w <= 0 || avail_h <= 0) return min_scale;
    if (glyph_count == 0u) glyph_count = 1u;
    for (sc = max_scale; sc >= min_scale; --sc) {
        int32_t w = (int32_t)glyph_count * PIZZA_FONT_BASE_W * sc;
        int32_t h = PIZZA_FONT_BASE_H * sc;
        if (w <= avail_w && h <= avail_h) {
            return sc;
        }
    }
    return min_scale;
}

/* ============================================================================
 * 3. Dimensiones lógicas según orientación y superficie activa
 * ============================================================================ */

static inline int32_t pizza_board_is_landscape(uint8_t orient) {
    return (orient == PIZZA_ORIENT_90 || orient == PIZZA_ORIENT_270) ? 1 : 0;
}

static inline int32_t pizza_board_logical_w(uint8_t orient) {
    return pizza_board_is_landscape(orient) ? PIZZA_PANEL_PHYS_H : PIZZA_PANEL_PHYS_W;
}

static inline int32_t pizza_board_logical_h(uint8_t orient) {
    return pizza_board_is_landscape(orient) ? PIZZA_PANEL_PHYS_W : PIZZA_PANEL_PHYS_H;
}

/* Lee el ancho/alto lógico real de una PizzaAppSurface (evita acoplarse a 800x1280). */
static inline int32_t pizza_board_surface_w(const PizzaAppSurface *surf) {
    if (!surf) return PIZZA_PANEL_PHYS_W;
    if (surf->width > 0u && surf->height > 0u) {
        return pizza_board_is_landscape(surf->orientation)
            ? (int32_t)((surf->width >= surf->height) ? surf->width : surf->height)
            : (int32_t)((surf->width <= surf->height) ? surf->width : surf->height);
    }
    return pizza_board_logical_w(surf->orientation);
}

static inline int32_t pizza_board_surface_h(const PizzaAppSurface *surf) {
    if (!surf) return PIZZA_PANEL_PHYS_H;
    if (surf->width > 0u && surf->height > 0u) {
        return pizza_board_is_landscape(surf->orientation)
            ? (int32_t)((surf->width <= surf->height) ? surf->width : surf->height)
            : (int32_t)((surf->width >= surf->height) ? surf->width : surf->height);
    }
    return pizza_board_logical_h(surf->orientation);
}

/* ============================================================================
 * 4. Invariantes del entorno de ejecución `/bin` (U-mode + PMP + Watchdog)
 * ============================================================================ */

#define PIZZA_APP_CODE_BASE           0x48400000u
#define PIZZA_APP_CODE_MAX            (2u * 1024u * 1024u)
#define PIZZA_APP_HEAP_BASE           0x48600000u
#define PIZZA_APP_HEAP_MAX            (2u * 1024u * 1024u)
#define PIZZA_APP_STACK_BYTES         (24u * 1024u)
#define PIZZA_APP_STACK_GUARD_BYTES   256u
#define PIZZA_CORE1_STACK_BYTES       (8u * 1024u)
#define PIZZA_CORE1_STACK_GUARD_BYTES 256u

#define PIZZA_WDT_SOFT_MS             4500u  /* Preempción cooperativa/PMP-NX del kernel */
#define PIZZA_WDT_HARD_MS             8000u  /* Hardware MWDT0 */
#define PIZZA_FRAME_60FPS_MS          16u
#define PIZZA_FRAME_30FPS_MS          33u
#define PIZZA_FRAME_20FPS_MS          50u

/* ============================================================================
 * 5. Métricas ergonómicas recomendadas (panel táctil capacitivo GSL3670 10.1")
 * ============================================================================ */

#define PIZZA_TOUCH_MIN_TARGET_PX     56
#define PIZZA_TOUCH_DRAG_THRESH_PX    14
#define PIZZA_TOUCH_CANCEL_SLOP_PX    14
#define PIZZA_TOUCH_LONG_PRESS_MS     550u
#define PIZZA_TOUCH_REPEAT_DELAY_MS   420u
#define PIZZA_TOUCH_REPEAT_RATE_MS    75u

#define PIZZA_PAD_NONE                0
#define PIZZA_PAD_XS                  4
#define PIZZA_PAD_SM                  8
#define PIZZA_PAD_MD                  14
#define PIZZA_PAD_LG                  20
#define PIZZA_PAD_XL                  28

#define PIZZA_GAP_NONE                0
#define PIZZA_GAP_SM                  8
#define PIZZA_GAP_MD                  12
#define PIZZA_GAP_LG                  18

#define PIZZA_RADIUS_NONE             0
#define PIZZA_RADIUS_SM               6
#define PIZZA_RADIUS_MD               12
#define PIZZA_RADIUS_LG               18

#define PIZZA_HEADER_H_DEFAULT        74
#define PIZZA_FOOTER_H_DEFAULT        86
#define PIZZA_LIST_ROW_H_DEFAULT      66
#define PIZZA_SCROLLBAR_W_DEFAULT     8

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_UI_BOARD_H */
