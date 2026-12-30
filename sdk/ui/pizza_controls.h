/*
 * pizza_controls.h — Controles HMI táctiles adaptables a grillas (Fase 36).
 *
 * Incluye:
 *   1. `PizzaUiSlider`    — Slider horizontal o vertical con captura táctil de arrastre,
 *                           step configurable, decimales en punto fijo y señales en vivo/commit.
 *   2. `PizzaUiSwitch`    — Interruptor pill ON/OFF con etiqueta y estado visual claro.
 *   3. `PizzaUiStepper`   — Selector numérico de precisión (`[-] valor [+]`) con auto-repeat.
 *   4. `PizzaUiSegmented` — Barra de pestañas / selector de modo (2..8 opciones en una celda).
 *
 * Header-only, freestanding C99/C11/C++17, cero heap, cero libc, cero floats.
 */

#ifndef PIZZA_UI_CONTROLS_H
#define PIZZA_UI_CONTROLS_H

#include "pizza_widgets.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Helper interno: formatea un valor entero (o punto fijo) + unidad opcional en `out`. */
static inline void pizza_ctrl_fmt_value(char *out, size_t cap,
                                        int32_t value,
                                        uint32_t fixed_scale,
                                        uint8_t fixed_decimals,
                                        const char *unit) {
    PizzaStrBuf sb;
    pizza_sb_init(&sb, out, cap);
    if (fixed_scale > 1u && fixed_decimals > 0u) {
        pizza_sb_fixed(&sb, value, fixed_scale, fixed_decimals);
    } else {
        pizza_sb_i32(&sb, value);
    }
    if (unit && unit[0] != '\0') {
        pizza_sb_char(&sb, ' ');
        pizza_sb_str(&sb, unit);
    }
}

/* ============================================================================
 * 1. PizzaUiSlider — Slider táctil Horizontal / Vertical con captura de dedo
 * ============================================================================ */

typedef struct {
    int32_t     id;
    PizzaRect   rect;
    PizzaInsets padding;
    const char *label;
    const char *unit;           /* Opcional: "%", "°C", "Hz", "ms" */
    int32_t     min_val;
    int32_t     max_val;
    int32_t     value;
    int32_t     step;           /* >= 1 (snapping limpio) */
    uint32_t    fixed_scale;    /* 0/1 = entero; ej. 10 + decimals=1 -> "23.5" */
    uint8_t     fixed_decimals;
    uint8_t     role;           /* PizzaUiRole */
    uint8_t     vertical;       /* 0 = horizontal, 1 = vertical (arriba=max, abajo=min) */
    uint8_t     show_value;     /* 1 = muestra valor formateado */
    uint8_t     show_ticks;     /* 1 = dibuja marcas discretas */
    uint8_t     disabled;
    uint8_t     dragging;
    uint8_t     active_fid;
    uint8_t     dirty;
    int32_t     radius;         /* < 0 usa theme->radius */
    int32_t     track_thick;    /* default: 12 px */
    int32_t     knob_radius;    /* default: 16 px */
} PizzaUiSlider;

static inline int32_t pizza_slider_clamp_snap(const PizzaUiSlider *s, int32_t v) {
    int32_t st;
    if (!s) return v;
    if (v <= s->min_val) return s->min_val;
    if (v >= s->max_val) return s->max_val;
    st = (s->step > 1) ? s->step : 1;
    if (st > 1) {
        int32_t off = v - s->min_val;
        int32_t snapped = ((off + st / 2) / st) * st;
        v = s->min_val + snapped;
        if (v > s->max_val) v = s->max_val;
        if (v < s->min_val) v = s->min_val;
    }
    return v;
}

static inline void pizza_slider_init(PizzaUiSlider *s,
                                     int32_t id,
                                     PizzaRect rect,
                                     const char *label,
                                     int32_t min_val,
                                     int32_t max_val,
                                     int32_t initial_val,
                                     PizzaUiRole role) {
    if (!s) return;
    if (max_val < min_val) {
        int32_t tmp = min_val; min_val = max_val; max_val = tmp;
    }
    s->id = id;
    s->rect = rect;
    s->padding = pizza_insets_xy(14, 10);
    s->label = label;
    s->unit = (const char *)0;
    s->min_val = min_val;
    s->max_val = max_val;
    s->step = 1;
    s->value = initial_val;
    s->fixed_scale = 0u;
    s->fixed_decimals = 0u;
    s->role = (uint8_t)role;
    s->vertical = 0u;
    s->show_value = 1u;
    s->show_ticks = 0u;
    s->disabled = 0u;
    s->dragging = 0u;
    s->active_fid = 0u;
    s->dirty = 1u;
    s->radius = -1;
    s->track_thick = 12;
    s->knob_radius = 16;
    s->value = pizza_slider_clamp_snap(s, initial_val);
}

static inline void pizza_slider_place(PizzaUiSlider *s,
                                      const PizzaGrid *g,
                                      uint8_t col, uint8_t row,
                                      uint8_t col_span, uint8_t row_span) {
    if (!s || !g) return;
    s->rect = pizza_grid_span(g, col, row, col_span, row_span);
    s->dirty = 1u;
}

static inline void pizza_slider_set_value(PizzaUiSlider *s, int32_t v) {
    int32_t nv;
    if (!s) return;
    nv = pizza_slider_clamp_snap(s, v);
    if (nv != s->value) {
        s->value = nv;
        s->dirty = 1u;
    }
}

/* Calcula geometría interna del track (cabecera arriba + track debajo o vertical centrado). */
static inline void pizza_slider_layout(const PizzaUiSlider *s,
                                       PizzaRect *out_hdr,
                                       PizzaRect *out_track_area,
                                       int32_t *out_knob_r) {
    PizzaRect inner = pizza_rect_inset(s->rect, s->padding);
    int32_t kr = (s->knob_radius >= 8) ? s->knob_radius : 14;
    if (s->vertical) {
        PizzaRect hdr = pizza_rect_empty(), tr = inner, bot = pizza_rect_empty();
        if (s->label && s->label[0] != '\0' && inner.h >= 84) {
            pizza_rect_split_top(inner, 22, 6, &hdr, &tr);
        }
        if (s->show_value && tr.h >= 64) {
            pizza_rect_split_bottom(tr, 22, 6, &tr, &bot);
        }
        if (kr > (tr.w / 2) - 2) kr = (tr.w / 2) - 2;
        if (kr < 8) kr = 8;
        if (out_hdr) *out_hdr = hdr;
        if (out_track_area) *out_track_area = tr;
        if (out_knob_r) *out_knob_r = kr;
        (void)bot;
    } else {
        PizzaRect hdr = pizza_rect_empty(), tr = inner;
        int has_hdr = ((s->label && s->label[0] != '\0') || s->show_value) ? 1 : 0;
        if (has_hdr && inner.h >= 54) {
            pizza_rect_split_top(inner, 22, 6, &hdr, &tr);
        }
        if (kr > (tr.h / 2) - 1) kr = (tr.h / 2) - 1;
        if (kr < 8) kr = 8;
        if (out_hdr) *out_hdr = hdr;
        if (out_track_area) *out_track_area = tr;
        if (out_knob_r) *out_knob_r = kr;
    }
}

static inline int32_t pizza_slider_value_from_point(const PizzaUiSlider *s, int32_t px, int32_t py) {
    PizzaRect hdr, tr;
    int32_t kr = 14, span, pos;
    uint32_t range;
    if (!s || s->max_val <= s->min_val) return s ? s->min_val : 0;
    pizza_slider_layout(s, &hdr, &tr, &kr);
    range = (uint32_t)(s->max_val - s->min_val);

    if (s->vertical) {
        int32_t y_top = tr.y + kr;
        int32_t y_bot = tr.y + tr.h - 1 - kr;
        span = y_bot - y_top;
        if (span <= 0) return s->min_val;
        pos = y_bot - py; /* arriba = max, abajo = min */
    } else {
        int32_t x_left  = tr.x + kr;
        int32_t x_right = tr.x + tr.w - 1 - kr;
        span = x_right - x_left;
        if (span <= 0) return s->min_val;
        pos = px - x_left;
    }
    if (pos < 0) pos = 0;
    if (pos > span) pos = span;
    {
        /* Escalado seguro 32-bit con redondeo al más cercano */
        uint32_t num = (uint32_t)pos * range + (uint32_t)(span / 2);
        int32_t raw = s->min_val + (int32_t)(num / (uint32_t)span);
        return pizza_slider_clamp_snap(s, raw);
    }
}

/* Maneja toque con captura de arrastre. Retorna 1 si consumió el evento. */
static inline int pizza_slider_handle_touch(PizzaUiSlider *s,
                                            const PizzaInputEvent *ev,
                                            PizzaUiSignalQueue *sig_q) {
    uint8_t fid;
    if (!s || !ev || s->disabled) return 0;
    fid = (uint8_t)(ev->flags & 0xFFu);

    if (ev->kind == PIZZA_INPUT_TOUCH_DOWN) {
        if (!s->dragging && pizza_rect_contains(s->rect, ev->x, ev->y)) {
            int32_t nv = pizza_slider_value_from_point(s, ev->x, ev->y);
            s->dragging = 1u;
            s->active_fid = fid;
            s->dirty = 1u;
            if (nv != s->value) {
                s->value = nv;
                if (sig_q) {
                    pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_VALUE_CHANGED,
                                   s->id, s->value, 1, (void *)s);
                }
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_MOVE) {
        if (s->dragging && fid == s->active_fid) {
            int32_t nv = pizza_slider_value_from_point(s, ev->x, ev->y);
            if (nv != s->value) {
                s->value = nv;
                s->dirty = 1u;
                if (sig_q) {
                    pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_VALUE_CHANGED,
                                   s->id, s->value, 1, (void *)s);
                }
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_UP) {
        if (s->dragging && fid == s->active_fid) {
            int32_t nv = pizza_slider_value_from_point(s, ev->x, ev->y);
            s->dragging = 0u;
            s->value = nv;
            s->dirty = 1u;
            if (sig_q) {
                pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_VALUE_COMMIT,
                               s->id, s->value, 0, (void *)s);
            }
            return 1;
        }
    }
    return 0;
}

static inline void pizza_slider_draw(const PizzaAppCtx *ctx,
                                     const PizzaTheme *theme,
                                     PizzaDirtyRect *dirty,
                                     PizzaUiSlider *s,
                                     int force) {
    PizzaRect hdr, tr, inner;
    int32_t kr = 14, r, thk;
    uint16_t acc_bg, acc_fg, acc_bd, card_bd;
    uint32_t range, norm;
    char vbuf[28];

    if (!ctx || !theme || !s) return;
    if (!force && !s->dirty) return;
    if (!pizza_rect_valid(s->rect)) {
        s->dirty = 0u;
        return;
    }

    pizza_theme_resolve_role(theme, (PizzaUiRole)s->role, s->dragging, 0, s->disabled,
                             &acc_bg, &acc_fg, &acc_bd);
    (void)acc_fg;
    r = (s->radius >= 0) ? s->radius : theme->radius;
    card_bd = s->dragging ? theme->border_focus : theme->border;

    pizza_fb_fill_round_rect(&ctx->surf, s->rect.x, s->rect.y, s->rect.w, s->rect.h, r, theme->surface);
    pizza_fb_draw_round_rect(&ctx->surf, s->rect.x, s->rect.y, s->rect.w, s->rect.h, r, card_bd);

    inner = pizza_rect_inset(s->rect, s->padding);
    pizza_slider_layout(s, &hdr, &tr, &kr);
    pizza_ctrl_fmt_value(vbuf, sizeof(vbuf), s->value, s->fixed_scale, s->fixed_decimals, s->unit);

    range = (s->max_val > s->min_val) ? (uint32_t)(s->max_val - s->min_val) : 1u;
    norm = (s->value > s->min_val) ? (uint32_t)(s->value - s->min_val) : 0u;
    if (norm > range) norm = range;
    thk = (s->track_thick >= 6) ? s->track_thick : 10;

    if (s->vertical) {
        int32_t cx = tr.x + tr.w / 2;
        int32_t y_top = tr.y + kr;
        int32_t y_bot = tr.y + tr.h - 1 - kr;
        int32_t span = (y_bot > y_top) ? (y_bot - y_top) : 1;
        int32_t ky = y_bot - (int32_t)(((uint32_t)span * norm) / range);

        if (pizza_rect_valid(hdr) && s->label && s->label[0] != '\0') {
            pizza_ui_draw_text_in_rect(ctx, hdr, pizza_insets_none(), s->label, theme->scale_small,
                                       PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER, theme->text, theme->surface);
        }
        /* Track vertical */
        pizza_fb_fill_round_rect(&ctx->surf, cx - thk / 2, y_top, thk, span + 1, thk / 2, theme->surface_alt);
        if (y_bot > ky) {
            pizza_fb_fill_round_rect(&ctx->surf, cx - thk / 2, ky, thk, (y_bot - ky) + 1, thk / 2, acc_bg);
        }
        /* Knob */
        if (s->dragging) {
            pizza_fb_fill_circle(&ctx->surf, cx, ky, kr + 3, pizza_color_blend(acc_bg, theme->surface, 140u));
        }
        pizza_fb_fill_circle(&ctx->surf, cx, ky, kr, s->disabled ? theme->text_muted : PIZZA_COL_WHITE);
        pizza_fb_draw_circle(&ctx->surf, cx, ky, kr, s->dragging ? theme->border_focus : acc_bd);
        pizza_fb_fill_circle(&ctx->surf, cx, ky, (kr > 6) ? (kr - 6) : 3, acc_bg);

        if (s->show_value && inner.h >= 64) {
            PizzaRect bot = pizza_rect(inner.x, inner.y + inner.h - 22, inner.w, 22);
            pizza_ui_draw_text_in_rect(ctx, bot, pizza_insets_none(), vbuf, theme->scale_small,
                                       PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER, acc_bg, theme->surface);
        }
    } else {
        int32_t cy = tr.y + tr.h / 2;
        int32_t x_left  = tr.x + kr;
        int32_t x_right = tr.x + tr.w - 1 - kr;
        int32_t span = (x_right > x_left) ? (x_right - x_left) : 1;
        int32_t kx = x_left + (int32_t)(((uint32_t)span * norm) / range);

        if (pizza_rect_valid(hdr)) {
            if (s->label && s->label[0] != '\0') {
                pizza_ui_draw_text_in_rect(ctx, hdr, pizza_insets_none(), s->label, theme->scale_small,
                                           PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER, theme->text, theme->surface);
            }
            if (s->show_value) {
                pizza_ui_draw_text_in_rect(ctx, hdr, pizza_insets_none(), vbuf, theme->scale_small,
                                           PIZZA_ALIGN_END, PIZZA_ALIGN_CENTER, acc_bg, theme->surface);
            }
        }

        /* Marcas de ticks opcionales */
        if (s->show_ticks && s->step > 0 && range / (uint32_t)s->step <= 20u) {
            uint32_t steps = range / (uint32_t)s->step;
            uint32_t ti;
            for (ti = 0u; ti <= steps; ++ti) {
                int32_t tx = x_left + (int32_t)(((uint32_t)span * ti) / (steps ? steps : 1u));
                pizza_fb_fill_rect(&ctx->surf, tx, cy + thk / 2 + 3, 2, 5, theme->border);
            }
        }

        /* Track horizontal */
        pizza_fb_fill_round_rect(&ctx->surf, x_left, cy - thk / 2, span + 1, thk, thk / 2, theme->surface_alt);
        if (kx > x_left) {
            pizza_fb_fill_round_rect(&ctx->surf, x_left, cy - thk / 2, (kx - x_left) + 1, thk, thk / 2, acc_bg);
        }
        /* Knob */
        if (s->dragging) {
            pizza_fb_fill_circle(&ctx->surf, kx, cy, kr + 3, pizza_color_blend(acc_bg, theme->surface, 140u));
        }
        pizza_fb_fill_circle(&ctx->surf, kx, cy, kr, s->disabled ? theme->text_muted : PIZZA_COL_WHITE);
        pizza_fb_draw_circle(&ctx->surf, kx, cy, kr, s->dragging ? theme->border_focus : acc_bd);
        pizza_fb_fill_circle(&ctx->surf, kx, cy, (kr > 6) ? (kr - 6) : 3, acc_bg);
    }

    pizza_dirty_add_rect(dirty, s->rect);
    s->dirty = 0u;
}

/* ============================================================================
 * 2. PizzaUiSwitch — Interruptor pill ON/OFF adaptable a celda
 * ============================================================================ */

typedef struct {
    int32_t     id;
    PizzaRect   rect;
    PizzaInsets padding;
    const char *label;
    uint8_t     role;
    uint8_t     checked;
    uint8_t     pressed;
    uint8_t     active_fid;
    uint8_t     disabled;
    uint8_t     dirty;
    int32_t     radius;
} PizzaUiSwitch;

static inline void pizza_switch_init(PizzaUiSwitch *sw,
                                     int32_t id,
                                     PizzaRect rect,
                                     const char *label,
                                     int initial_checked,
                                     PizzaUiRole role) {
    if (!sw) return;
    sw->id = id;
    sw->rect = rect;
    sw->padding = pizza_insets_xy(14, 8);
    sw->label = label;
    sw->role = (uint8_t)role;
    sw->checked = initial_checked ? 1u : 0u;
    sw->pressed = 0u;
    sw->active_fid = 0u;
    sw->disabled = 0u;
    sw->dirty = 1u;
    sw->radius = -1;
}

static inline void pizza_switch_place(PizzaUiSwitch *sw,
                                      const PizzaGrid *g,
                                      uint8_t col, uint8_t row,
                                      uint8_t col_span, uint8_t row_span) {
    if (!sw || !g) return;
    sw->rect = pizza_grid_span(g, col, row, col_span, row_span);
    sw->dirty = 1u;
}

static inline int pizza_switch_handle_touch(PizzaUiSwitch *sw,
                                            const PizzaInputEvent *ev,
                                            PizzaUiSignalQueue *sig_q) {
    uint8_t fid;
    if (!sw || !ev || sw->disabled) return 0;
    fid = (uint8_t)(ev->flags & 0xFFu);
    if (ev->kind == PIZZA_INPUT_TOUCH_DOWN) {
        if (!sw->pressed && pizza_rect_contains(sw->rect, ev->x, ev->y)) {
            sw->pressed = 1u;
            sw->active_fid = fid;
            sw->dirty = 1u;
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_MOVE) {
        if (sw->pressed && fid == sw->active_fid) {
            if (!pizza_rect_contains_slop(sw->rect, ev->x, ev->y, PIZZA_TOUCH_CANCEL_SLOP_PX)) {
                sw->pressed = 0u;
                sw->dirty = 1u;
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_UP) {
        if (sw->pressed && fid == sw->active_fid) {
            int inside = pizza_rect_contains_slop(sw->rect, ev->x, ev->y, PIZZA_TOUCH_CANCEL_SLOP_PX);
            sw->pressed = 0u;
            if (inside) {
                sw->checked = sw->checked ? 0u : 1u;
                if (sig_q) {
                    pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_SWITCH_CHANGED,
                                   sw->id, (int32_t)sw->checked, 0, (void *)sw);
                }
            }
            sw->dirty = 1u;
            return 1;
        }
    }
    return 0;
}

static inline void pizza_switch_draw(const PizzaAppCtx *ctx,
                                     const PizzaTheme *theme,
                                     PizzaDirtyRect *dirty,
                                     PizzaUiSwitch *sw,
                                     int force) {
    PizzaRect inner, lbl_r, pill_host, pill_r;
    uint16_t card_bg, pill_bg, fg_tmp, bd_tmp;
    int32_t r, pw, ph, kr, kx, ky;

    if (!ctx || !theme || !sw) return;
    if (!force && !sw->dirty) return;
    if (!pizza_rect_valid(sw->rect)) {
        sw->dirty = 0u;
        return;
    }

    r = (sw->radius >= 0) ? sw->radius : theme->radius;
    card_bg = sw->pressed ? theme->surface_pressed : theme->surface;
    pizza_fb_fill_round_rect(&ctx->surf, sw->rect.x, sw->rect.y, sw->rect.w, sw->rect.h, r, card_bg);
    pizza_fb_draw_round_rect(&ctx->surf, sw->rect.x, sw->rect.y, sw->rect.w, sw->rect.h, r,
                             sw->pressed ? theme->border_focus : theme->border);

    inner = pizza_rect_inset(sw->rect, sw->padding);
    pw = 68;
    ph = 34;
    if (ph > inner.h) ph = inner.h;
    if (pw > inner.w / 2) pw = inner.w / 2;
    pizza_rect_split_right(inner, pw, 10, &lbl_r, &pill_host);
    pill_r = pizza_rect_align(pill_host, pw, ph, PIZZA_ALIGN_END, PIZZA_ALIGN_CENTER);

    if (sw->label && sw->label[0] != '\0') {
        pizza_ui_draw_text_in_rect(ctx, lbl_r, pizza_insets_none(), sw->label, theme->scale_body,
                                   PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER,
                                   sw->disabled ? theme->text_muted : theme->text, card_bg);
    }

    if (sw->checked) {
        pizza_theme_resolve_role(theme, (PizzaUiRole)sw->role, 0, 0, sw->disabled,
                                 &pill_bg, &fg_tmp, &bd_tmp);
    } else {
        pill_bg = theme->surface_alt;
        bd_tmp = theme->border;
    }
    (void)fg_tmp;

    pizza_fb_fill_round_rect(&ctx->surf, pill_r.x, pill_r.y, pill_r.w, pill_r.h, pill_r.h / 2, pill_bg);
    pizza_fb_draw_round_rect(&ctx->surf, pill_r.x, pill_r.y, pill_r.w, pill_r.h, pill_r.h / 2, bd_tmp);

    kr = (pill_r.h / 2) - 4;
    if (kr < 4) kr = 4;
    ky = pill_r.y + pill_r.h / 2;
    kx = sw->checked ? (pill_r.x + pill_r.w - 1 - pill_r.h / 2) : (pill_r.x + pill_r.h / 2);
    pizza_fb_fill_circle(&ctx->surf, kx, ky, kr, PIZZA_COL_WHITE);

    pizza_dirty_add_rect(dirty, sw->rect);
    sw->dirty = 0u;
}

/* ============================================================================
 * 3. PizzaUiStepper — Spinbox táctil `[-] valor [+]` con auto-repeat
 * ============================================================================ */

typedef struct {
    int32_t     id;
    PizzaRect   rect;
    PizzaInsets padding;
    const char *label;
    const char *unit;
    int32_t     min_val;
    int32_t     max_val;
    int32_t     value;
    int32_t     step;
    uint32_t    fixed_scale;
    uint8_t     fixed_decimals;
    uint8_t     role;
    uint8_t     disabled;
    int8_t      held_dir;      /* -1 = [-], 0 = ninguno, +1 = [+] */
    uint8_t     active_fid;
    uint32_t    hold_start_ms;
    uint32_t    last_rep_ms;
    uint8_t     dirty;
    int32_t     radius;
} PizzaUiStepper;

static inline void pizza_stepper_init(PizzaUiStepper *st,
                                      int32_t id,
                                      PizzaRect rect,
                                      const char *label,
                                      int32_t min_val,
                                      int32_t max_val,
                                      int32_t initial_val,
                                      int32_t step,
                                      PizzaUiRole role) {
    if (!st) return;
    if (max_val < min_val) { int32_t t = min_val; min_val = max_val; max_val = t; }
    st->id = id;
    st->rect = rect;
    st->padding = pizza_insets_all(6);
    st->label = label;
    st->unit = (const char *)0;
    st->min_val = min_val;
    st->max_val = max_val;
    st->step = (step > 0) ? step : 1;
    st->value = (initial_val < min_val) ? min_val : ((initial_val > max_val) ? max_val : initial_val);
    st->fixed_scale = 0u;
    st->fixed_decimals = 0u;
    st->role = (uint8_t)role;
    st->disabled = 0u;
    st->held_dir = 0;
    st->active_fid = 0u;
    st->hold_start_ms = 0u;
    st->last_rep_ms = 0u;
    st->dirty = 1u;
    st->radius = -1;
}

static inline void pizza_stepper_place(PizzaUiStepper *st,
                                       const PizzaGrid *g,
                                       uint8_t col, uint8_t row,
                                       uint8_t col_span, uint8_t row_span) {
    if (!st || !g) return;
    st->rect = pizza_grid_span(g, col, row, col_span, row_span);
    st->dirty = 1u;
}

static inline void pizza_stepper_zones(const PizzaUiStepper *st,
                                       PizzaRect *out_minus,
                                       PizzaRect *out_center,
                                       PizzaRect *out_plus) {
    PizzaRect inner = pizza_rect_inset(st->rect, st->padding);
    int32_t bw = inner.h;
    PizzaRect rest;
    if (bw < 48) bw = 48;
    if (bw > inner.w / 3) bw = inner.w / 3;
    pizza_rect_split_left(inner, bw, 6, out_minus, &rest);
    pizza_rect_split_right(rest, bw, 6, out_center, out_plus);
}

static inline void pizza_stepper_apply_delta(PizzaUiStepper *st, int32_t delta, PizzaUiSignalQueue *sig_q) {
    int32_t nv = st->value + delta;
    if (nv < st->min_val) nv = st->min_val;
    if (nv > st->max_val) nv = st->max_val;
    if (nv != st->value) {
        st->value = nv;
        st->dirty = 1u;
        if (sig_q) {
            pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_VALUE_CHANGED, st->id, st->value, delta, (void *)st);
        }
    }
}

static inline int pizza_stepper_handle_touch(PizzaUiStepper *st,
                                             const PizzaInputEvent *ev,
                                             uint32_t now_ms,
                                             PizzaUiSignalQueue *sig_q) {
    PizzaRect rm, rc, rp;
    uint8_t fid;
    if (!st || !ev || st->disabled) return 0;
    fid = (uint8_t)(ev->flags & 0xFFu);
    pizza_stepper_zones(st, &rm, &rc, &rp);
    (void)rc;

    if (ev->kind == PIZZA_INPUT_TOUCH_DOWN) {
        if (st->held_dir == 0 && pizza_rect_contains(rm, ev->x, ev->y)) {
            st->held_dir = -1;
            st->active_fid = fid;
            st->hold_start_ms = now_ms;
            st->last_rep_ms = now_ms;
            st->dirty = 1u;
            pizza_stepper_apply_delta(st, -st->step, sig_q);
            return 1;
        }
        if (st->held_dir == 0 && pizza_rect_contains(rp, ev->x, ev->y)) {
            st->held_dir = +1;
            st->active_fid = fid;
            st->hold_start_ms = now_ms;
            st->last_rep_ms = now_ms;
            st->dirty = 1u;
            pizza_stepper_apply_delta(st, +st->step, sig_q);
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_MOVE) {
        if (st->held_dir != 0 && fid == st->active_fid) {
            PizzaRect target = (st->held_dir < 0) ? rm : rp;
            if (!pizza_rect_contains_slop(target, ev->x, ev->y, PIZZA_TOUCH_CANCEL_SLOP_PX)) {
                st->held_dir = 0;
                st->dirty = 1u;
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_UP) {
        if (st->held_dir != 0 && fid == st->active_fid) {
            st->held_dir = 0;
            st->dirty = 1u;
            if (sig_q) {
                pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_VALUE_COMMIT, st->id, st->value, 0, (void *)st);
            }
            return 1;
        }
    }
    return 0;
}

/* Llamar en cada iteración del bucle para auto-repeat al mantener pulsado [-] o [+]. */
static inline void pizza_stepper_tick(PizzaUiStepper *st, uint32_t now_ms, PizzaUiSignalQueue *sig_q) {
    if (!st || st->disabled || st->held_dir == 0) return;
    if ((uint32_t)(now_ms - st->hold_start_ms) >= PIZZA_TOUCH_REPEAT_DELAY_MS &&
        (uint32_t)(now_ms - st->last_rep_ms) >= PIZZA_TOUCH_REPEAT_RATE_MS) {
        st->last_rep_ms = now_ms;
        pizza_stepper_apply_delta(st, (st->held_dir < 0) ? -st->step : +st->step, sig_q);
    }
}

static inline void pizza_stepper_draw(const PizzaAppCtx *ctx,
                                      const PizzaTheme *theme,
                                      PizzaDirtyRect *dirty,
                                      PizzaUiStepper *st,
                                      int force) {
    PizzaRect rm, rc, rp;
    uint16_t m_bg, m_fg, m_bd, p_bg, p_fg, p_bd;
    int32_t r, br;
    char vbuf[28];

    if (!ctx || !theme || !st) return;
    if (!force && !st->dirty) return;
    if (!pizza_rect_valid(st->rect)) {
        st->dirty = 0u;
        return;
    }

    r = (st->radius >= 0) ? st->radius : theme->radius;
    br = (r > 3) ? (r - 3) : r;
    pizza_fb_fill_round_rect(&ctx->surf, st->rect.x, st->rect.y, st->rect.w, st->rect.h, r, theme->surface);
    pizza_fb_draw_round_rect(&ctx->surf, st->rect.x, st->rect.y, st->rect.w, st->rect.h, r, theme->border);

    pizza_stepper_zones(st, &rm, &rc, &rp);
    pizza_theme_resolve_role(theme, PIZZA_ROLE_SECONDARY, st->held_dir < 0, 0,
                             st->disabled || (st->value <= st->min_val), &m_bg, &m_fg, &m_bd);
    pizza_theme_resolve_role(theme, (PizzaUiRole)st->role, st->held_dir > 0, 0,
                             st->disabled || (st->value >= st->max_val), &p_bg, &p_fg, &p_bd);

    pizza_fb_fill_round_rect(&ctx->surf, rm.x, rm.y, rm.w, rm.h, br, m_bg);
    pizza_fb_draw_round_rect(&ctx->surf, rm.x, rm.y, rm.w, rm.h, br, m_bd);
    pizza_ui_draw_text_in_rect(ctx, rm, pizza_insets_none(), "-", theme->scale_title,
                               PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER, m_fg, m_bg);

    pizza_fb_fill_round_rect(&ctx->surf, rp.x, rp.y, rp.w, rp.h, br, p_bg);
    pizza_fb_draw_round_rect(&ctx->surf, rp.x, rp.y, rp.w, rp.h, br, p_bd);
    pizza_ui_draw_text_in_rect(ctx, rp, pizza_insets_none(), "+", theme->scale_title,
                               PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER, p_fg, p_bg);

    pizza_ctrl_fmt_value(vbuf, sizeof(vbuf), st->value, st->fixed_scale, st->fixed_decimals, st->unit);
    if (st->label && st->label[0] != '\0' && rc.h >= 44) {
        PizzaRect top_r, bot_r;
        pizza_rect_split_top(rc, rc.h * 42 / 100, 0, &top_r, &bot_r);
        pizza_ui_draw_text_in_rect(ctx, top_r, pizza_insets_none(), st->label, theme->scale_small,
                                   PIZZA_ALIGN_CENTER, PIZZA_ALIGN_END, theme->text_muted, theme->surface);
        pizza_ui_draw_text_in_rect(ctx, bot_r, pizza_insets_none(), vbuf, theme->scale_body,
                                   PIZZA_ALIGN_CENTER, PIZZA_ALIGN_START, theme->text, theme->surface);
    } else {
        pizza_ui_draw_text_in_rect(ctx, rc, pizza_insets_none(), vbuf, theme->scale_body,
                                   PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER, theme->text, theme->surface);
    }

    pizza_dirty_add_rect(dirty, st->rect);
    st->dirty = 0u;
}

/* ============================================================================
 * 4. PizzaUiSegmented — Barra de pestañas / selector de modo (2..8 segmentos)
 * ============================================================================ */

#define PIZZA_SEG_MAX_ITEMS 8u

typedef struct {
    int32_t     id;
    PizzaRect   rect;
    PizzaInsets padding;
    const char *labels[PIZZA_SEG_MAX_ITEMS];
    uint8_t     count;
    uint8_t     selected;
    int8_t      pressed;   /* -1 si ninguno */
    uint8_t     active_fid;
    uint8_t     role;
    uint8_t     dirty;
    int32_t     radius;
} PizzaUiSegmented;

static inline void pizza_seg_init(PizzaUiSegmented *seg,
                                  int32_t id,
                                  PizzaRect rect,
                                  const char *const *labels,
                                  uint8_t count,
                                  uint8_t initial_selected,
                                  PizzaUiRole role) {
    uint8_t i;
    if (!seg) return;
    if (count > (uint8_t)PIZZA_SEG_MAX_ITEMS) count = (uint8_t)PIZZA_SEG_MAX_ITEMS;
    seg->id = id;
    seg->rect = rect;
    seg->padding = pizza_insets_all(4);
    seg->count = count;
    seg->selected = (count > 0u && initial_selected < count) ? initial_selected : 0u;
    seg->pressed = -1;
    seg->active_fid = 0u;
    seg->role = (uint8_t)role;
    seg->dirty = 1u;
    seg->radius = -1;
    for (i = 0u; i < (uint8_t)PIZZA_SEG_MAX_ITEMS; ++i) {
        seg->labels[i] = (labels && i < count) ? labels[i] : (const char *)0;
    }
}

static inline void pizza_seg_place(PizzaUiSegmented *seg,
                                   const PizzaGrid *g,
                                   uint8_t col, uint8_t row,
                                   uint8_t col_span, uint8_t row_span) {
    if (!seg || !g) return;
    seg->rect = pizza_grid_span(g, col, row, col_span, row_span);
    seg->dirty = 1u;
}

static inline PizzaGrid pizza_seg_grid(const PizzaUiSegmented *seg) {
    return pizza_grid_uniform(seg->rect, (seg->count > 0u) ? seg->count : 1u, 1u,
                              seg->padding, 4, 0);
}

static inline int pizza_seg_handle_touch(PizzaUiSegmented *seg,
                                         const PizzaInputEvent *ev,
                                         PizzaUiSignalQueue *sig_q) {
    PizzaGrid g;
    uint8_t i, fid;
    if (!seg || !ev || seg->count == 0u) return 0;
    fid = (uint8_t)(ev->flags & 0xFFu);
    g = pizza_seg_grid(seg);

    if (ev->kind == PIZZA_INPUT_TOUCH_DOWN) {
        if (seg->pressed < 0 && pizza_rect_contains(seg->rect, ev->x, ev->y)) {
            for (i = 0u; i < seg->count; ++i) {
                if (pizza_rect_contains_slop(pizza_grid_cell(&g, i, 0u), ev->x, ev->y, 2)) {
                    seg->pressed = (int8_t)i;
                    seg->active_fid = fid;
                    seg->dirty = 1u;
                    return 1;
                }
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_MOVE) {
        if (seg->pressed >= 0 && fid == seg->active_fid) {
            if (!pizza_rect_contains_slop(seg->rect, ev->x, ev->y, PIZZA_TOUCH_CANCEL_SLOP_PX)) {
                seg->pressed = -1;
                seg->dirty = 1u;
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_UP) {
        if (seg->pressed >= 0 && fid == seg->active_fid) {
            uint8_t idx = (uint8_t)seg->pressed;
            seg->pressed = -1;
            if (pizza_rect_contains_slop(pizza_grid_cell(&g, idx, 0u), ev->x, ev->y, PIZZA_TOUCH_CANCEL_SLOP_PX) &&
                idx != seg->selected) {
                seg->selected = idx;
                if (sig_q) {
                    pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_TAB_CHANGED,
                                   seg->id, (int32_t)idx, 0, (void *)seg);
                }
            }
            seg->dirty = 1u;
            return 1;
        }
    }
    return 0;
}

static inline void pizza_seg_draw(const PizzaAppCtx *ctx,
                                  const PizzaTheme *theme,
                                  PizzaDirtyRect *dirty,
                                  PizzaUiSegmented *seg,
                                  int force) {
    PizzaGrid g;
    int32_t r, ir;
    uint8_t i;
    if (!ctx || !theme || !seg || seg->count == 0u) return;
    if (!force && !seg->dirty) return;
    if (!pizza_rect_valid(seg->rect)) {
        seg->dirty = 0u;
        return;
    }

    r = (seg->radius >= 0) ? seg->radius : theme->radius;
    ir = (r > 3) ? (r - 3) : r;
    pizza_fb_fill_round_rect(&ctx->surf, seg->rect.x, seg->rect.y, seg->rect.w, seg->rect.h, r, theme->surface_alt);
    pizza_fb_draw_round_rect(&ctx->surf, seg->rect.x, seg->rect.y, seg->rect.w, seg->rect.h, r, theme->border);

    g = pizza_seg_grid(seg);
    for (i = 0u; i < seg->count; ++i) {
        PizzaRect c = pizza_grid_cell(&g, i, 0u);
        uint16_t bg, fg, bd;
        int is_sel = (i == seg->selected) ? 1 : 0;
        int is_prs = ((int8_t)i == seg->pressed) ? 1 : 0;
        if (is_sel) {
            pizza_theme_resolve_role(theme, (PizzaUiRole)seg->role, is_prs, 1, 0, &bg, &fg, &bd);
        } else {
            bg = is_prs ? theme->surface_pressed : theme->surface_alt;
            fg = is_prs ? theme->text : theme->text_muted;
            bd = bg;
        }
        pizza_fb_fill_round_rect(&ctx->surf, c.x, c.y, c.w, c.h, ir, bg);
        if (is_sel) {
            pizza_fb_draw_round_rect(&ctx->surf, c.x, c.y, c.w, c.h, ir, bd);
        }
        if (seg->labels[i] && seg->labels[i][0] != '\0') {
            int32_t sc = pizza_font_fit_scale(c.w - 8, c.h - 6,
                                              pizza_utf8_glyph_count(seg->labels[i]),
                                              1, theme->scale_body);
            pizza_ui_draw_text_in_rect(ctx, c, pizza_insets_xy(4, 2), seg->labels[i], sc,
                                       PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER, fg, bg);
        }
    }

    pizza_dirty_add_rect(dirty, seg->rect);
    seg->dirty = 0u;
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_UI_CONTROLS_H */
