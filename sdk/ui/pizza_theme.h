/*
 * pizza_theme.h — Paletas de colores RGB565 y roles semánticos para `/bin` (Fase 35).
 *
 * Permite cambiar la estética completa de una aplicación (o de un widget puntual)
 * sin manipular valores RGB565 a mano. Freestanding C99/C11/C++17, cero heap, cero floats.
 */

#ifndef PIZZA_UI_THEME_H
#define PIZZA_UI_THEME_H

#include "pizza_board.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * 1. Macro compile-time RGB565 y utilidades de mezcla entera
 * ============================================================================ */

#define PIZZA_RGB565(r, g, b)                                               \
    ((uint16_t)(((((uint16_t)(r)) & 0xF8u) << 8) |                          \
                ((((uint16_t)(g)) & 0xFCu) << 3) |                          \
                ((((uint16_t)(b)) & 0xFFu) >> 3)))

#define PIZZA_RGB565_R(c) ((uint8_t)((((uint16_t)(c) >> 11) & 0x1Fu) << 3))
#define PIZZA_RGB565_G(c) ((uint8_t)((((uint16_t)(c) >> 5)  & 0x3Fu) << 2))
#define PIZZA_RGB565_B(c) ((uint8_t)(((uint16_t)(c) & 0x1Fu) << 3))

static inline void pizza_rgb565_to_rgb888(uint16_t c, uint8_t *r, uint8_t *g, uint8_t *b) {
    if (r) *r = PIZZA_RGB565_R(c);
    if (g) *g = PIZZA_RGB565_G(c);
    if (b) *b = PIZZA_RGB565_B(c);
}

#define PIZZA_COL_BLACK        PIZZA_RGB565(0, 0, 0)
#define PIZZA_COL_WHITE        PIZZA_RGB565(255, 255, 255)
#define PIZZA_COL_RED          PIZZA_RGB565(235, 68, 76)
#define PIZZA_COL_GREEN        PIZZA_RGB565(48, 209, 118)
#define PIZZA_COL_BLUE         PIZZA_RGB565(56, 146, 255)
#define PIZZA_COL_CYAN         PIZZA_RGB565(34, 211, 238)
#define PIZZA_COL_YELLOW       PIZZA_RGB565(250, 204, 21)
#define PIZZA_COL_AMBER        PIZZA_RGB565(245, 158, 11)
#define PIZZA_COL_MAGENTA      PIZZA_RGB565(236, 72, 153)
#define PIZZA_COL_SLATE        PIZZA_RGB565(100, 116, 139)

/* Mezcla dos colores RGB565 con alpha en [0..255] (0 = c0, 255 = c1). */
static inline uint16_t pizza_color_blend(uint16_t c0, uint16_t c1, uint8_t alpha) {
    uint32_t inv = 255u - (uint32_t)alpha;
    uint32_t r0 = (c0 >> 11) & 0x1Fu;
    uint32_t g0 = (c0 >> 5)  & 0x3Fu;
    uint32_t b0 =  c0        & 0x1Fu;
    uint32_t r1 = (c1 >> 11) & 0x1Fu;
    uint32_t g1 = (c1 >> 5)  & 0x3Fu;
    uint32_t b1 =  c1        & 0x1Fu;
    uint32_t r = (r0 * inv + r1 * (uint32_t)alpha + 127u) / 255u;
    uint32_t g = (g0 * inv + g1 * (uint32_t)alpha + 127u) / 255u;
    uint32_t b = (b0 * inv + b1 * (uint32_t)alpha + 127u) / 255u;
    return (uint16_t)((r << 11) | (g << 5) | b);
}

static inline uint16_t pizza_color_darken(uint16_t c, uint8_t amount_0_255) {
    return pizza_color_blend(c, PIZZA_COL_BLACK, amount_0_255);
}

static inline uint16_t pizza_color_lighten(uint16_t c, uint8_t amount_0_255) {
    return pizza_color_blend(c, PIZZA_COL_WHITE, amount_0_255);
}

/* ============================================================================
 * 2. Roles semánticos y estructura de paleta (`PizzaTheme`)
 * ============================================================================ */

typedef enum {
    PIZZA_ROLE_SURFACE   = 0, /* Panel / contenedor neutro */
    PIZZA_ROLE_PRIMARY   = 1, /* Acción principal / acento */
    PIZZA_ROLE_SECONDARY = 2, /* Acción secundaria */
    PIZZA_ROLE_SUCCESS   = 3, /* OK / activo / confirmación */
    PIZZA_ROLE_WARNING   = 4, /* Advertencia / atención */
    PIZZA_ROLE_DANGER    = 5, /* Alerta crítica / eliminar / salir */
    PIZZA_ROLE_INFO      = 6, /* Informativo / telemetría */
    PIZZA_ROLE_GHOST     = 7  /* Sutil (fondo transparente + borde) */
} PizzaUiRole;

typedef struct {
    const char *name;
    /* Superficies y estructura */
    uint16_t bg;
    uint16_t surface;
    uint16_t surface_alt;
    uint16_t surface_pressed;
    uint16_t surface_selected;
    uint16_t border;
    uint16_t border_focus;
    uint16_t divider;
    /* Texto */
    uint16_t text;
    uint16_t text_muted;
    uint16_t text_on_accent;
    /* Semánticos */
    uint16_t primary;
    uint16_t primary_pressed;
    uint16_t secondary;
    uint16_t secondary_pressed;
    uint16_t success;
    uint16_t warning;
    uint16_t danger;
    uint16_t info;
    uint16_t modal_bg;
    /* Métricas por defecto */
    int32_t  radius;
    int32_t  pad_outer;
    int32_t  pad_inner;
    int32_t  gap;
    int32_t  scale_title;
    int32_t  scale_body;
    int32_t  scale_small;
} PizzaTheme;

/* Paleta 1: Midnight Slate — oscura moderna, ideal para dashboards y control */
static inline PizzaTheme pizza_theme_midnight(void) {
    PizzaTheme t;
    t.name              = "Midnight";
    t.bg                = PIZZA_RGB565(12, 16, 24);
    t.surface           = PIZZA_RGB565(22, 30, 44);
    t.surface_alt       = PIZZA_RGB565(30, 41, 59);
    t.surface_pressed   = PIZZA_RGB565(45, 62, 88);
    t.surface_selected  = PIZZA_RGB565(28, 56, 94);
    t.border            = PIZZA_RGB565(56, 72, 98);
    t.border_focus      = PIZZA_RGB565(56, 189, 248);
    t.divider           = PIZZA_RGB565(38, 50, 70);
    t.text              = PIZZA_RGB565(241, 245, 249);
    t.text_muted        = PIZZA_RGB565(148, 163, 184);
    t.text_on_accent    = PIZZA_RGB565(255, 255, 255);
    t.primary           = PIZZA_RGB565(37, 99, 235);
    t.primary_pressed   = PIZZA_RGB565(29, 78, 216);
    t.secondary         = PIZZA_RGB565(51, 65, 85);
    t.secondary_pressed = PIZZA_RGB565(71, 85, 105);
    t.success           = PIZZA_RGB565(22, 163, 74);
    t.warning           = PIZZA_RGB565(217, 119, 6);
    t.danger            = PIZZA_RGB565(220, 38, 38);
    t.info              = PIZZA_RGB565(8, 145, 178);
    t.modal_bg          = PIZZA_RGB565(18, 26, 40);
    t.radius            = PIZZA_RADIUS_MD;
    t.pad_outer         = PIZZA_PAD_MD;
    t.pad_inner         = PIZZA_PAD_SM;
    t.gap               = PIZZA_GAP_MD;
    t.scale_title       = 3;
    t.scale_body        = 2;
    t.scale_small       = 2;
    return t;
}

/* Paleta 2: Industrial SCADA — grafito + ámbar de alta legibilidad */
static inline PizzaTheme pizza_theme_industrial(void) {
    PizzaTheme t;
    t.name              = "Industrial";
    t.bg                = PIZZA_RGB565(18, 18, 20);
    t.surface           = PIZZA_RGB565(30, 31, 35);
    t.surface_alt       = PIZZA_RGB565(42, 44, 50);
    t.surface_pressed   = PIZZA_RGB565(64, 58, 42);
    t.surface_selected  = PIZZA_RGB565(72, 54, 20);
    t.border            = PIZZA_RGB565(82, 84, 92);
    t.border_focus      = PIZZA_RGB565(245, 158, 11);
    t.divider           = PIZZA_RGB565(52, 54, 60);
    t.text              = PIZZA_RGB565(244, 244, 245);
    t.text_muted        = PIZZA_RGB565(161, 161, 170);
    t.text_on_accent    = PIZZA_RGB565(16, 16, 18);
    t.primary           = PIZZA_RGB565(245, 158, 11);
    t.primary_pressed   = PIZZA_RGB565(217, 119, 6);
    t.secondary         = PIZZA_RGB565(63, 63, 70);
    t.secondary_pressed = PIZZA_RGB565(82, 82, 91);
    t.success           = PIZZA_RGB565(34, 197, 94);
    t.warning           = PIZZA_RGB565(234, 179, 8);
    t.danger            = PIZZA_RGB565(239, 68, 68);
    t.info              = PIZZA_RGB565(56, 189, 248);
    t.modal_bg          = PIZZA_RGB565(24, 24, 28);
    t.radius            = PIZZA_RADIUS_SM;
    t.pad_outer         = PIZZA_PAD_MD;
    t.pad_inner         = PIZZA_PAD_SM;
    t.gap               = PIZZA_GAP_MD;
    t.scale_title       = 3;
    t.scale_body        = 2;
    t.scale_small       = 2;
    return t;
}

/* Paleta 3: Daylight — clara de alto contraste para ambientes luminosos */
static inline PizzaTheme pizza_theme_daylight(void) {
    PizzaTheme t;
    t.name              = "Daylight";
    t.bg                = PIZZA_RGB565(236, 240, 245);
    t.surface           = PIZZA_RGB565(255, 255, 255);
    t.surface_alt       = PIZZA_RGB565(241, 245, 249);
    t.surface_pressed   = PIZZA_RGB565(203, 213, 225);
    t.surface_selected  = PIZZA_RGB565(219, 234, 254);
    t.border            = PIZZA_RGB565(180, 192, 208);
    t.border_focus      = PIZZA_RGB565(37, 99, 235);
    t.divider           = PIZZA_RGB565(218, 226, 236);
    t.text              = PIZZA_RGB565(15, 23, 42);
    t.text_muted        = PIZZA_RGB565(71, 85, 105);
    t.text_on_accent    = PIZZA_RGB565(255, 255, 255);
    t.primary           = PIZZA_RGB565(37, 99, 235);
    t.primary_pressed   = PIZZA_RGB565(29, 78, 216);
    t.secondary         = PIZZA_RGB565(226, 232, 240);
    t.secondary_pressed = PIZZA_RGB565(203, 213, 225);
    t.success           = PIZZA_RGB565(21, 128, 61);
    t.warning           = PIZZA_RGB565(180, 83, 9);
    t.danger            = PIZZA_RGB565(185, 28, 28);
    t.info              = PIZZA_RGB565(2, 132, 199);
    t.modal_bg          = PIZZA_RGB565(248, 250, 252);
    t.radius            = PIZZA_RADIUS_MD;
    t.pad_outer         = PIZZA_PAD_MD;
    t.pad_inner         = PIZZA_PAD_SM;
    t.gap               = PIZZA_GAP_MD;
    t.scale_title       = 3;
    t.scale_body        = 2;
    t.scale_small       = 2;
    return t;
}

/* Paleta 4: Phosphor — terminal técnica verde esmeralda sobre negro */
static inline PizzaTheme pizza_theme_phosphor(void) {
    PizzaTheme t;
    t.name              = "Phosphor";
    t.bg                = PIZZA_RGB565(6, 12, 8);
    t.surface           = PIZZA_RGB565(12, 24, 16);
    t.surface_alt       = PIZZA_RGB565(18, 36, 24);
    t.surface_pressed   = PIZZA_RGB565(28, 66, 40);
    t.surface_selected  = PIZZA_RGB565(20, 62, 36);
    t.border            = PIZZA_RGB565(34, 108, 62);
    t.border_focus      = PIZZA_RGB565(74, 222, 128);
    t.divider           = PIZZA_RGB565(22, 60, 36);
    t.text              = PIZZA_RGB565(187, 247, 208);
    t.text_muted        = PIZZA_RGB565(110, 178, 134);
    t.text_on_accent    = PIZZA_RGB565(6, 16, 10);
    t.primary           = PIZZA_RGB565(34, 197, 94);
    t.primary_pressed   = PIZZA_RGB565(22, 163, 74);
    t.secondary         = PIZZA_RGB565(22, 48, 32);
    t.secondary_pressed = PIZZA_RGB565(32, 72, 48);
    t.success           = PIZZA_RGB565(74, 222, 128);
    t.warning           = PIZZA_RGB565(250, 204, 21);
    t.danger            = PIZZA_RGB565(248, 113, 113);
    t.info              = PIZZA_RGB565(45, 212, 191);
    t.modal_bg          = PIZZA_RGB565(10, 20, 14);
    t.radius            = PIZZA_RADIUS_SM;
    t.pad_outer         = PIZZA_PAD_MD;
    t.pad_inner         = PIZZA_PAD_SM;
    t.gap               = PIZZA_GAP_MD;
    t.scale_title       = 3;
    t.scale_body        = 2;
    t.scale_small       = 2;
    return t;
}

/* Acceso indexado a las 4 paletas integradas (útil para ciclar temas en tiempo real). */
#define PIZZA_THEME_PRESET_COUNT 4u

static inline PizzaTheme pizza_theme_preset(uint32_t idx) {
    switch (idx % PIZZA_THEME_PRESET_COUNT) {
        case 1u:  return pizza_theme_industrial();
        case 2u:  return pizza_theme_daylight();
        case 3u:  return pizza_theme_phosphor();
        default:  return pizza_theme_midnight();
    }
}

/* Resuelve (bg, fg, border) con contraste garantizado según rol y estado interactivo. */
static inline void pizza_theme_resolve_role(const PizzaTheme *t,
                                            PizzaUiRole role,
                                            int pressed,
                                            int selected,
                                            int disabled,
                                            uint16_t *out_bg,
                                            uint16_t *out_fg,
                                            uint16_t *out_border) {
    uint16_t bg, fg, bd;
    if (!t) return;
    switch (role) {
        case PIZZA_ROLE_PRIMARY:
            bg = pressed ? t->primary_pressed : t->primary;
            fg = t->text_on_accent;
            bd = selected ? t->border_focus : pizza_color_lighten(bg, 40u);
            break;
        case PIZZA_ROLE_SECONDARY:
            bg = pressed ? t->secondary_pressed : t->secondary;
            fg = t->text;
            bd = selected ? t->border_focus : t->border;
            break;
        case PIZZA_ROLE_SUCCESS:
            bg = pressed ? pizza_color_darken(t->success, 50u) : t->success;
            fg = t->text_on_accent;
            bd = selected ? t->border_focus : pizza_color_lighten(bg, 36u);
            break;
        case PIZZA_ROLE_WARNING:
            bg = pressed ? pizza_color_darken(t->warning, 50u) : t->warning;
            fg = t->text_on_accent;
            bd = selected ? t->border_focus : pizza_color_lighten(bg, 36u);
            break;
        case PIZZA_ROLE_DANGER:
            bg = pressed ? pizza_color_darken(t->danger, 50u) : t->danger;
            fg = PIZZA_COL_WHITE;
            bd = selected ? t->border_focus : pizza_color_lighten(bg, 36u);
            break;
        case PIZZA_ROLE_INFO:
            bg = pressed ? pizza_color_darken(t->info, 50u) : t->info;
            fg = t->text_on_accent;
            bd = selected ? t->border_focus : pizza_color_lighten(bg, 36u);
            break;
        case PIZZA_ROLE_GHOST:
            bg = pressed ? t->surface_pressed : (selected ? t->surface_selected : t->bg);
            fg = t->text;
            bd = selected ? t->border_focus : t->border;
            break;
        case PIZZA_ROLE_SURFACE:
        default:
            bg = pressed ? t->surface_pressed : (selected ? t->surface_selected : t->surface);
            fg = t->text;
            bd = selected ? t->border_focus : t->border;
            break;
    }

    if (disabled) {
        bg = pizza_color_blend(bg, t->bg, 140u);
        fg = t->text_muted;
        bd = t->divider;
    }
    if (out_bg)     *out_bg     = bg;
    if (out_fg)     *out_fg     = fg;
    if (out_border) *out_border = bd;
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_UI_THEME_H */
