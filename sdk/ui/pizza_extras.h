/*
 * pizza_extras.h — Herramientas visuales avanzadas sin heap para `/bin` (Fase 36).
 *
 * Incluye:
 *   1. `PizzaUiChart`  — Gráfico multi-canal en tiempo real (1..4 series, grilla punteada,
 *                        auto-escala o rango fijo, leyenda y clipping estricto a su celda).
 *   2. `PizzaUiToast`  — Notificación flotante no bloqueante con auto-cierre por TTL.
 *   3. `PizzaUiDialog` — Modal declarativo en Capa Z (título, mensaje, 1 o 2 botones)
 *                        con bloqueo automático de entrada por debajo.
 *
 * Header-only, freestanding C99/C11/C++17, cero heap, cero libc, cero floats.
 */

#ifndef PIZZA_UI_EXTRAS_H
#define PIZZA_UI_EXTRAS_H

#include "pizza_widgets.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * 1. PizzaUiChart — Gráfico de series temporales multi-canal acotado a celda
 * ============================================================================ */

#define PIZZA_CHART_MAX_CHANNELS 4u

typedef struct {
    const char *name;
    int32_t    *samples; /* Ring buffer externo en .bss */
    size_t      cap;
    size_t      head;    /* Próxima posición de escritura */
    size_t      count;   /* Muestras válidas <= cap */
    uint16_t    color565;
    uint8_t     enabled;
    int32_t     last_val;
} PizzaChartChannel;

typedef struct {
    int32_t           id;
    PizzaRect         rect;
    PizzaInsets       padding;
    const char       *title;
    const char       *unit;
    PizzaChartChannel ch[PIZZA_CHART_MAX_CHANNELS];
    uint8_t           ch_count;
    int32_t           y_min;
    int32_t           y_max;
    uint8_t           auto_scale;
    uint8_t           line_thick;  /* 1..3 px */
    uint8_t           show_grid;
    uint8_t           show_legend;
    uint8_t           dirty;
    int32_t           radius;
} PizzaUiChart;

static inline void pizza_chart_init(PizzaUiChart *c,
                                    int32_t id,
                                    PizzaRect rect,
                                    const char *title,
                                    int32_t y_min,
                                    int32_t y_max,
                                    int auto_scale) {
    uint8_t i;
    if (!c) return;
    c->id = id;
    c->rect = rect;
    c->padding = pizza_insets_all(12);
    c->title = title;
    c->unit = (const char *)0;
    c->ch_count = 0u;
    c->y_min = y_min;
    c->y_max = (y_max > y_min) ? y_max : (y_min + 100);
    c->auto_scale = auto_scale ? 1u : 0u;
    c->line_thick = 2u;
    c->show_grid = 1u;
    c->show_legend = 1u;
    c->dirty = 1u;
    c->radius = -1;
    for (i = 0u; i < (uint8_t)PIZZA_CHART_MAX_CHANNELS; ++i) {
        c->ch[i].name = (const char *)0;
        c->ch[i].samples = (int32_t *)0;
        c->ch[i].cap = 0u;
        c->ch[i].head = 0u;
        c->ch[i].count = 0u;
        c->ch[i].color565 = PIZZA_COL_CYAN;
        c->ch[i].enabled = 0u;
        c->ch[i].last_val = 0;
    }
}

static inline void pizza_chart_place(PizzaUiChart *c,
                                     const PizzaGrid *g,
                                     uint8_t col, uint8_t row,
                                     uint8_t col_span, uint8_t row_span) {
    if (!c || !g) return;
    c->rect = pizza_grid_span(g, col, row, col_span, row_span);
    c->dirty = 1u;
}

/* Registra un canal de datos con buffer externo en `.bss`. Retorna índice [0..3] o -1. */
static inline int pizza_chart_add_channel(PizzaUiChart *c,
                                          const char *name,
                                          int32_t *buf,
                                          size_t cap,
                                          uint16_t color565) {
    PizzaChartChannel *ch;
    if (!c || !buf || cap < 2u || c->ch_count >= (uint8_t)PIZZA_CHART_MAX_CHANNELS) return -1;
    ch = &c->ch[c->ch_count++];
    ch->name = name;
    ch->samples = buf;
    ch->cap = cap;
    ch->head = 0u;
    ch->count = 0u;
    ch->color565 = color565;
    ch->enabled = 1u;
    ch->last_val = 0;
    c->dirty = 1u;
    return (int)(c->ch_count - 1u);
}

static inline void pizza_chart_push(PizzaUiChart *c, uint8_t ch_idx, int32_t val) {
    PizzaChartChannel *ch;
    if (!c || ch_idx >= c->ch_count) return;
    ch = &c->ch[ch_idx];
    if (!ch->samples || ch->cap == 0u) return;
    ch->samples[ch->head] = val;
    ch->head = (ch->head + 1u) % ch->cap;
    if (ch->count < ch->cap) ch->count += 1u;
    ch->last_val = val;
    c->dirty = 1u;
}

static inline void pizza_chart_clear(PizzaUiChart *c) {
    uint8_t i;
    if (!c) return;
    for (i = 0u; i < c->ch_count; ++i) {
        c->ch[i].head = 0u;
        c->ch[i].count = 0u;
        c->ch[i].last_val = 0;
    }
    c->dirty = 1u;
}

static inline void pizza_chart_draw(const PizzaAppCtx *ctx,
                                    const PizzaTheme *theme,
                                    PizzaDirtyRect *dirty,
                                    PizzaUiChart *c,
                                    int force) {
    PizzaRect inner, hdr_r, plot_r;
    PizzaClipRect clip;
    int32_t r, ymin, ymax, yspan;
    uint8_t ci;

    if (!ctx || !theme || !c) return;
    if (!force && !c->dirty) return;
    if (!pizza_rect_valid(c->rect)) {
        c->dirty = 0u;
        return;
    }

    r = (c->radius >= 0) ? c->radius : theme->radius;
    pizza_fb_fill_round_rect(&ctx->surf, c->rect.x, c->rect.y, c->rect.w, c->rect.h, r, theme->surface);
    pizza_fb_draw_round_rect(&ctx->surf, c->rect.x, c->rect.y, c->rect.w, c->rect.h, r, theme->border);

    inner = pizza_rect_inset(c->rect, c->padding);
    if (!pizza_rect_valid(inner)) {
        pizza_dirty_add_rect(dirty, c->rect);
        c->dirty = 0u;
        return;
    }

    if ((c->title && c->title[0] != '\0') || c->show_legend) {
        pizza_rect_split_top(inner, 28, 8, &hdr_r, &plot_r);
        if (c->title && c->title[0] != '\0') {
            pizza_ui_draw_text_in_rect(ctx, hdr_r, pizza_insets_none(), c->title, theme->scale_body,
                                       PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER, theme->text, theme->surface);
        }
        if (c->show_legend && c->ch_count > 0u) {
            int32_t lx = hdr_r.x + hdr_r.w;
            int idx;
            for (idx = (int)c->ch_count - 1; idx >= 0; --idx) {
                const PizzaChartChannel *ch = &c->ch[idx];
                char tag[28];
                PizzaStrBuf sb;
                int32_t tw;
                if (!ch->enabled) continue;
                pizza_sb_init(&sb, tag, sizeof(tag));
                if (ch->name) { pizza_sb_str(&sb, ch->name); pizza_sb_char(&sb, ':'); }
                pizza_sb_i32(&sb, ch->last_val);
                tw = pizza_ui_text_width(tag, theme->scale_small) + 14;
                lx -= tw;
                if (lx < hdr_r.x + 120) break;
                pizza_fb_fill_circle(&ctx->surf, lx + 4, hdr_r.y + hdr_r.h / 2, 4, ch->color565);
                pizza_ui_draw_text_in_rect(ctx, pizza_rect(lx + 12, hdr_r.y, tw - 12, hdr_r.h),
                                           pizza_insets_none(), tag, theme->scale_small,
                                           PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER,
                                           ch->color565, theme->surface);
                lx -= 8;
            }
        }
    } else {
        plot_r = inner;
    }

    if (!pizza_rect_valid(plot_r) || plot_r.w < 16 || plot_r.h < 16) {
        pizza_dirty_add_rect(dirty, c->rect);
        c->dirty = 0u;
        return;
    }

    /* Fondo del área de trazado */
    pizza_fb_fill_rect(&ctx->surf, plot_r.x, plot_r.y, plot_r.w, plot_r.h, theme->bg);
    pizza_fb_draw_rect(&ctx->surf, plot_r.x, plot_r.y, plot_r.w, plot_r.h, theme->divider);
    clip = pizza_rect_to_clip(pizza_rect_inset(plot_r, pizza_insets_all(1)));

    /* Calcular rango Y (fijo o auto-escala) */
    ymin = c->y_min;
    ymax = c->y_max;
    if (c->auto_scale) {
        int has_any = 0;
        int32_t lo = 0, hi = 0;
        for (ci = 0u; ci < c->ch_count; ++ci) {
            const PizzaChartChannel *ch = &c->ch[ci];
            size_t j;
            if (!ch->enabled || !ch->samples || ch->count == 0u) continue;
            for (j = 0u; j < ch->count; ++j) {
                size_t pos = (ch->head + ch->cap - ch->count + j) % ch->cap;
                int32_t v = ch->samples[pos];
                if (!has_any) { lo = hi = v; has_any = 1; }
                else {
                    if (v < lo) lo = v;
                    if (v > hi) hi = v;
                }
            }
        }
        if (has_any) {
            int32_t pad = (hi - lo) / 10;
            if (pad < 5) pad = 5;
            ymin = lo - pad;
            ymax = hi + pad;
        }
    }
    if (ymax <= ymin) ymax = ymin + 10;
    yspan = ymax - ymin;

    /* Grilla horizontal punteada (4 divisiones) y línea de cero */
    if (c->show_grid) {
        int gline;
        for (gline = 1; gline <= 3; ++gline) {
            int32_t gy = plot_r.y + (plot_r.h * gline) / 4;
            pizza_fb_draw_hline_dashed(&ctx->surf, plot_r.x + 2, gy, plot_r.w - 4,
                                       5, 5, theme->divider);
        }
        if (ymin < 0 && ymax > 0) {
            int32_t zy = plot_r.y + plot_r.h - 1 -
                         (int32_t)(((uint32_t)(plot_r.h - 2) * (uint32_t)(0 - ymin)) / (uint32_t)yspan);
            pizza_fb_fill_rect_clipped(&ctx->surf, &clip, plot_r.x + 1, zy, plot_r.w - 2, 1, theme->border);
        }
    }

    /* Etiquetas de rango Y en esquina izquierda superior/inferior */
    {
        char lo_s[16], hi_s[16];
        PizzaStrBuf sb;
        pizza_sb_init(&sb, hi_s, sizeof(hi_s)); pizza_sb_i32(&sb, ymax);
        pizza_sb_init(&sb, lo_s, sizeof(lo_s)); pizza_sb_i32(&sb, ymin);
        pizza_ui_draw_text_in_rect(ctx, pizza_rect(plot_r.x + 6, plot_r.y + 4, 84, 16),
                                   pizza_insets_none(), hi_s, 1,
                                   PIZZA_ALIGN_START, PIZZA_ALIGN_START, theme->text_muted, theme->bg);
        pizza_ui_draw_text_in_rect(ctx, pizza_rect(plot_r.x + 6, plot_r.y + plot_r.h - 18, 84, 16),
                                   pizza_insets_none(), lo_s, 1,
                                   PIZZA_ALIGN_START, PIZZA_ALIGN_END, theme->text_muted, theme->bg);
    }

    /* Trazar cada canal activo */
    for (ci = 0u; ci < c->ch_count; ++ci) {
        const PizzaChartChannel *ch = &c->ch[ci];
        size_t j, n;
        int32_t px_prev = 0, py_prev = 0;
        if (!ch->enabled || !ch->samples || ch->count < 2u) continue;
        n = ch->count;
        for (j = 0u; j < n; ++j) {
            size_t pos = (ch->head + ch->cap - n + j) % ch->cap;
            int32_t v = ch->samples[pos];
            int32_t px, py;
            if (v < ymin) v = ymin;
            if (v > ymax) v = ymax;
            px = plot_r.x + 2 + (int32_t)(((uint32_t)(plot_r.w - 4) * (uint32_t)j) / (uint32_t)(n - 1u));
            py = plot_r.y + plot_r.h - 2 -
                 (int32_t)(((uint32_t)(plot_r.h - 4) * (uint32_t)(v - ymin)) / (uint32_t)yspan);
            if (j > 0u) {
                pizza_fb_draw_line_thick_clipped(&ctx->surf, &clip,
                                                 px_prev, py_prev, px, py,
                                                 (c->line_thick > 0u) ? (int32_t)c->line_thick : 2,
                                                 ch->color565);
            }
            px_prev = px;
            py_prev = py;
        }
    }

    pizza_dirty_add_rect(dirty, c->rect);
    c->dirty = 0u;
}

/* ============================================================================
 * 2. PizzaUiToast — Notificación flotante temporal (auto-cierre por TTL)
 * ============================================================================ */

#define PIZZA_TOAST_TEXT_CAP 64u

typedef struct {
    PizzaRect rect;
    char      text[PIZZA_TOAST_TEXT_CAP];
    uint8_t   role;
    uint8_t   visible;
    uint8_t   dirty;
    uint32_t  start_ms;
    uint32_t  ttl_ms;
} PizzaUiToast;

static inline void pizza_toast_init(PizzaUiToast *t) {
    if (!t) return;
    t->rect = pizza_rect_empty();
    t->text[0] = '\0';
    t->role = (uint8_t)PIZZA_ROLE_INFO;
    t->visible = 0u;
    t->dirty = 0u;
    t->start_ms = 0u;
    t->ttl_ms = 2500u;
}

static inline void pizza_toast_show(PizzaUiToast *t,
                                    PizzaRect viewport,
                                    const char *msg,
                                    PizzaUiRole role,
                                    uint32_t now_ms,
                                    uint32_t ttl_ms) {
    int32_t w, h = 54;
    if (!t) return;
    pizza_ui_cstr_copy(t->text, sizeof(t->text), msg ? msg : "");
    t->role = (uint8_t)role;
    t->start_ms = now_ms;
    t->ttl_ms = (ttl_ms > 0u) ? ttl_ms : 2200u;
    w = (viewport.w * 72) / 100;
    if (w < 260) w = viewport.w - 24;
    if (w > 640) w = 640;
    t->rect = pizza_rect_align(pizza_rect_inset(viewport, pizza_insets_trbl(16, 12, 108, 12)),
                               w, h, PIZZA_ALIGN_CENTER, PIZZA_ALIGN_END);
    t->visible = 1u;
    t->dirty = 1u;
}

/* Retorna 1 exactamente cuando el toast expira (señal para repintar lo que había debajo). */
static inline int pizza_toast_tick(PizzaUiToast *t, uint32_t now_ms) {
    if (!t || !t->visible) return 0;
    if ((uint32_t)(now_ms - t->start_ms) >= t->ttl_ms) {
        t->visible = 0u;
        t->dirty = 0u;
        return 1;
    }
    return 0;
}

static inline void pizza_toast_draw(const PizzaAppCtx *ctx,
                                    const PizzaTheme *theme,
                                    PizzaDirtyRect *dirty,
                                    PizzaUiToast *t,
                                    int force) {
    uint16_t bg, fg, bd;
    int32_t r;
    if (!ctx || !theme || !t || !t->visible) return;
    if (!force && !t->dirty) return;
    if (!pizza_rect_valid(t->rect)) return;

    pizza_theme_resolve_role(theme, (PizzaUiRole)t->role, 0, 1, 0, &bg, &fg, &bd);
    r = t->rect.h / 2;
    pizza_fb_fill_round_rect(&ctx->surf, t->rect.x, t->rect.y, t->rect.w, t->rect.h, r, bg);
    pizza_fb_draw_round_rect(&ctx->surf, t->rect.x, t->rect.y, t->rect.w, t->rect.h, r, bd);
    pizza_ui_draw_text_in_rect(ctx, t->rect, pizza_insets_xy(18, 6), t->text, theme->scale_body,
                               PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER, fg, bg);
    pizza_dirty_add_rect(dirty, t->rect);
    t->dirty = 0u;
}

/* ============================================================================
 * 3. PizzaUiDialog — Modal declarativo en Capa Z (0 boilerplate de grillas)
 * ============================================================================ */

#define PIZZA_DIALOG_TITLE_CAP 40u
#define PIZZA_DIALOG_MSG_CAP   96u

typedef struct {
    int32_t       id;
    PizzaRect     rect;
    PizzaGrid     grid;
    PizzaGrid     btns_grid;
    PizzaUiButton btn_ok;
    PizzaUiButton btn_cancel;
    uint8_t       has_cancel;
    uint8_t       visible;
    uint8_t       dirty;
    char          title[PIZZA_DIALOG_TITLE_CAP];
    char          message[PIZZA_DIALOG_MSG_CAP];
    uint8_t       accent_role;
} PizzaUiDialog;

static inline void pizza_dialog_init(PizzaUiDialog *d, int32_t id) {
    if (!d) return;
    d->id = id;
    d->rect = pizza_rect_empty();
    d->has_cancel = 1u;
    d->visible = 0u;
    d->dirty = 0u;
    d->title[0] = '\0';
    d->message[0] = '\0';
    d->accent_role = (uint8_t)PIZZA_ROLE_PRIMARY;
    pizza_btn_init(&d->btn_ok, id * 10 + 1, pizza_rect_empty(), "Confirmar", PIZZA_ROLE_SUCCESS);
    pizza_btn_init(&d->btn_cancel, id * 10 + 2, pizza_rect_empty(), "Cerrar", PIZZA_ROLE_SECONDARY);
}

static inline void pizza_dialog_relayout(PizzaUiDialog *d, PizzaRect viewport) {
    int landscape;
    int32_t w, h;
    PizzaTrack rows[3];
    if (!d) return;
    landscape = (viewport.w > viewport.h) ? 1 : 0;
    w = (viewport.w * (landscape ? 58 : 84)) / 100;
    h = (viewport.h * (landscape ? 46 : 28)) / 100;
    if (h < 240) h = 240;
    if (h > viewport.h - 24) h = viewport.h - 24;
    d->rect = pizza_rect_align(viewport, w, h, PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER);

    rows[0] = pizza_track_px(54);
    rows[1] = pizza_track_fr(1);
    rows[2] = pizza_track_px(72);
    d->grid = pizza_grid_tracks(d->rect, (const PizzaTrack *)0, 1u, rows, 3u,
                                pizza_insets_all(PIZZA_PAD_LG), 12, 12);
    d->btns_grid = pizza_grid_sub_uniform(&d->grid, 0u, 2u, 1u, 1u,
                                          d->has_cancel ? 2u : 1u, 1u,
                                          pizza_insets_none(), 12, 0);
    pizza_btn_place(&d->btn_ok, &d->btns_grid, 0u, 0u, 1u, 1u);
    if (d->has_cancel) {
        pizza_btn_place(&d->btn_cancel, &d->btns_grid, 1u, 0u, 1u, 1u);
    }
    d->dirty = 1u;
}

static inline void pizza_dialog_open(PizzaUiDialog *d,
                                     PizzaRect viewport,
                                     const char *title,
                                     const char *message,
                                     const char *ok_label,
                                     const char *cancel_label,
                                     PizzaUiRole ok_role) {
    if (!d) return;
    pizza_ui_cstr_copy(d->title, sizeof(d->title), title ? title : "Confirmar");
    pizza_ui_cstr_copy(d->message, sizeof(d->message), message ? message : "");
    d->accent_role = (uint8_t)ok_role;
    d->has_cancel = (cancel_label && cancel_label[0] != '\0') ? 1u : 0u;
    pizza_btn_init(&d->btn_ok, d->id * 10 + 1, pizza_rect_empty(),
                   (ok_label && ok_label[0] != '\0') ? ok_label : "OK", ok_role);
    if (d->has_cancel) {
        pizza_btn_init(&d->btn_cancel, d->id * 10 + 2, pizza_rect_empty(),
                       cancel_label, PIZZA_ROLE_SECONDARY);
    }
    d->visible = 1u;
    pizza_dialog_relayout(d, viewport);
}

static inline void pizza_dialog_close(PizzaUiDialog *d) {
    if (!d) return;
    d->visible = 0u;
    d->dirty = 0u;
    d->btn_ok.pressed = 0u;
    d->btn_cancel.pressed = 0u;
}

/* Intercepta TODOS los toques mientras el diálogo está abierto; emite PIZZA_SIG_DIALOG_RESULT. */
static inline int pizza_dialog_handle_touch(PizzaUiDialog *d,
                                            const PizzaInputEvent *ev,
                                            uint32_t now_ms,
                                            PizzaUiSignalQueue *sig_q) {
    PizzaUiSignalQueue local_q;
    PizzaUiSignal s;
    if (!d || !ev || !d->visible) return 0;
    pizza_sig_init(&local_q);
    (void)pizza_btn_handle_touch(&d->btn_ok, ev, now_ms, &local_q);
    if (d->has_cancel) {
        (void)pizza_btn_handle_touch(&d->btn_cancel, ev, now_ms, &local_q);
    }
    while (pizza_sig_pop(&local_q, &s)) {
        if (s.type == (uint16_t)PIZZA_SIG_BUTTON_CLICK) {
            int confirmed = (s.source_id == d->btn_ok.id) ? 1 : 0;
            pizza_dialog_close(d);
            if (sig_q) {
                pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_DIALOG_RESULT,
                               d->id, confirmed, 0, (void *)d);
            }
        }
    }
    return 1; /* Modal bloqueante: consume todo toque mientras está visible */
}

static inline void pizza_dialog_draw(const PizzaAppCtx *ctx,
                                     const PizzaTheme *theme,
                                     PizzaDirtyRect *dirty,
                                     PizzaUiDialog *d,
                                     int force) {
    if (!ctx || !theme || !d || !d->visible) return;
    if (force || d->dirty) {
        int32_t r = theme->radius + 4;
        PizzaRect b2 = pizza_rect_inset(d->rect, pizza_insets_all(1));
        pizza_fb_fill_round_rect(&ctx->surf, d->rect.x, d->rect.y, d->rect.w, d->rect.h,
                                 r, theme->modal_bg);
        pizza_fb_draw_round_rect(&ctx->surf, d->rect.x, d->rect.y, d->rect.w, d->rect.h,
                                 r, theme->border_focus);
        if (pizza_rect_valid(b2)) {
            pizza_fb_draw_round_rect(&ctx->surf, b2.x, b2.y, b2.w, b2.h, r - 1, theme->border_focus);
        }
        pizza_ui_header_draw(ctx, theme, dirty, pizza_grid_cell(&d->grid, 0u, 0u),
                             d->title, "", "MODAL", (PizzaUiRole)d->accent_role);
        pizza_ui_draw_text_in_rect(ctx, pizza_grid_cell(&d->grid, 0u, 1u),
                                   pizza_insets_all(8), d->message, theme->scale_body,
                                   PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER,
                                   theme->text, theme->modal_bg);
        pizza_dirty_add_rect(dirty, d->rect);
        d->dirty = 0u;
        d->btn_ok.dirty = 1u;
        d->btn_cancel.dirty = 1u;
    }
    pizza_btn_draw(ctx, theme, dirty, &d->btn_ok, force);
    if (d->has_cancel) {
        pizza_btn_draw(ctx, theme, dirty, &d->btn_cancel, force);
    }
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_UI_EXTRAS_H */
