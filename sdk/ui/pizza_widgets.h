/*
 * pizza_widgets.h — Widgets táctiles adaptables a grillas y listas reactivas (Fase 35).
 *
 * Incluye:
 *   1. Texto acotado y alineado dentro de celdas (`pizza_ui_draw_text_in_rect`).
 *   2. Primitivas de contenedor: Panel, Header, Label, Badge, Barra de Progreso.
 *   3. Botones táctiles adaptables a grillas (`PizzaUiButton` / `PizzaUiButtonGroup`)
 *      con estado presionado, cancelación al arrastrar fuera, click, long-press y toggle.
 *   4. Listas táctiles scrollables y reactivas (`PizzaUiList` / `PizzaUiListItem`)
 *      con arrastre táctil vs tap, scrollbar proporcional, clipping estricto y respuesta
 *      a botones y señales externas (`PizzaUiSignal`).
 *
 * Header-only, freestanding C99/C11/C++17, cero heap, cero libc.
 */

#ifndef PIZZA_UI_WIDGETS_H
#define PIZZA_UI_WIDGETS_H

#include "pizza_layout.h"
#include "pizza_signal.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * 1. Utilidades de texto acotado UTF-8 y dibujo dentro de celdas
 * ============================================================================ */

static inline void pizza_ui_cstr_copy(char *dst, size_t cap, const char *src) {
    size_t i = 0u;
    if (!dst || cap == 0u) return;
    if (!src) {
        dst[0] = '\0';
        return;
    }
    while (src[i] != '\0' && i + 1u < cap) {
        dst[i] = src[i];
        ++i;
    }
    dst[i] = '\0';
}

/* Copia `src` truncando a como máximo `max_glyphs` glifos UTF-8 (añade ".." si se trunca). */
static inline size_t pizza_ui_fit_utf8(char *dst, size_t dst_cap,
                                       const char *src, size_t max_glyphs) {
    size_t total_glyphs, keep_glyphs, out_pos = 0u, g = 0u, i = 0u;
    int truncated = 0;
    if (!dst || dst_cap == 0u) return 0u;
    dst[0] = '\0';
    if (!src || max_glyphs == 0u) return 0u;

    total_glyphs = pizza_utf8_glyph_count(src);
    if (total_glyphs <= max_glyphs) {
        keep_glyphs = total_glyphs;
    } else {
        truncated = 1;
        keep_glyphs = (max_glyphs >= 4u) ? (max_glyphs - 2u) : max_glyphs;
    }

    while (src[i] != '\0' && g < keep_glyphs) {
        uint8_t b = (uint8_t)src[i];
        size_t seq_len = 1u;
        if ((b & 0xE0u) == 0xC0u) seq_len = 2u;
        else if ((b & 0xF0u) == 0xE0u) seq_len = 3u;
        else if ((b & 0xF8u) == 0xF0u) seq_len = 4u;

        if (out_pos + seq_len + (truncated ? 2u : 0u) + 1u > dst_cap) {
            truncated = 1;
            break;
        }
        {
            size_t k;
            for (k = 0u; k < seq_len && src[i] != '\0'; ++k) {
                dst[out_pos++] = src[i++];
            }
        }
        ++g;
    }

    if (truncated && max_glyphs >= 4u && out_pos + 3u <= dst_cap) {
        dst[out_pos++] = '.';
        dst[out_pos++] = '.';
        g += 2u;
    }
    dst[out_pos] = '\0';
    return g;
}

/* Dibuja texto alineado y estrictamente acotado dentro de `rect` (con padding). */
static inline void pizza_ui_draw_text_in_rect(const PizzaAppCtx *ctx,
                                              PizzaRect rect,
                                              PizzaInsets pad,
                                              const char *text,
                                              int32_t scale,
                                              PizzaAlign h_align,
                                              PizzaAlign v_align,
                                              uint16_t fg565,
                                              uint16_t bg565) {
    PizzaRect inner;
    char fitted[96];
    size_t max_g, glyphs;
    int32_t sc, tw, th;
    PizzaRect box;
    if (!ctx || !text || text[0] == '\0') return;
    inner = pizza_rect_inset(rect, pad);
    if (!pizza_rect_valid(inner)) return;

    sc = (scale > 0) ? scale : 1;
    th = pizza_font_height(sc);
    if (th > inner.h) {
        sc = inner.h / PIZZA_FONT_BASE_H;
        if (sc < 1) return;
        th = pizza_font_height(sc);
    }

    max_g = pizza_font_max_chars(inner.w, sc);
    if (max_g == 0u) return;
    glyphs = pizza_ui_fit_utf8(fitted, sizeof(fitted), text, max_g);
    if (glyphs == 0u) return;

    tw = pizza_font_width_chars(glyphs, sc);
    box = pizza_rect_align(inner, tw, th, h_align, v_align);
    pizza_ctx_draw_text_bg(ctx, box.x, box.y, fitted, sc, fg565, bg565);
}

/* ============================================================================
 * 2. Contenedores y widgets informativos adaptables a grillas
 * ============================================================================ */

static inline void pizza_ui_panel_draw(const PizzaAppCtx *ctx,
                                       const PizzaTheme *theme,
                                       PizzaDirtyRect *dirty,
                                       PizzaRect rect,
                                       PizzaUiRole role,
                                       int32_t radius) {
    uint16_t bg, fg, bd;
    int32_t r;
    if (!ctx || !theme || !pizza_rect_valid(rect)) return;
    pizza_theme_resolve_role(theme, role, 0, 0, 0, &bg, &fg, &bd);
    (void)fg;
    r = (radius >= 0) ? radius : theme->radius;
    pizza_fb_fill_round_rect(&ctx->surf, rect.x, rect.y, rect.w, rect.h, r, bg);
    pizza_fb_draw_round_rect(&ctx->surf, rect.x, rect.y, rect.w, rect.h, r, bd);
    if (dirty) pizza_dirty_add(dirty, rect.x, rect.y, rect.w, rect.h);
}

static inline void pizza_ui_badge_draw(const PizzaAppCtx *ctx,
                                       const PizzaTheme *theme,
                                       PizzaDirtyRect *dirty,
                                       PizzaRect rect,
                                       const char *text,
                                       PizzaUiRole role,
                                       int32_t scale) {
    uint16_t bg, fg, bd;
    int32_t r, sc;
    if (!ctx || !theme || !pizza_rect_valid(rect)) return;
    pizza_theme_resolve_role(theme, role, 0, 0, 0, &bg, &fg, &bd);
    r = rect.h / 2;
    if (r > theme->radius + 6) r = theme->radius + 6;
    pizza_fb_fill_round_rect(&ctx->surf, rect.x, rect.y, rect.w, rect.h, r, bg);
    pizza_fb_draw_round_rect(&ctx->surf, rect.x, rect.y, rect.w, rect.h, r, bd);
    sc = (scale > 0) ? scale : theme->scale_small;
    if (text && text[0] != '\0') {
        pizza_ui_draw_text_in_rect(ctx, rect, pizza_insets_xy(8, 2), text, sc,
                                   PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER, fg, bg);
    }
    if (dirty) pizza_dirty_add(dirty, rect.x, rect.y, rect.w, rect.h);
}

static inline void pizza_ui_header_draw(const PizzaAppCtx *ctx,
                                        const PizzaTheme *theme,
                                        PizzaDirtyRect *dirty,
                                        PizzaRect rect,
                                        const char *title,
                                        const char *right_meta,
                                        const char *badge_text,
                                        PizzaUiRole badge_role) {
    PizzaRect inner, left_r, right_r, badge_r, meta_r;
    if (!ctx || !theme || !pizza_rect_valid(rect)) return;
    pizza_fb_fill_round_rect(&ctx->surf, rect.x, rect.y, rect.w, rect.h, theme->radius, theme->surface);
    pizza_fb_draw_round_rect(&ctx->surf, rect.x, rect.y, rect.w, rect.h, theme->radius, theme->border);
    inner = pizza_rect_inset(rect, pizza_insets_xy(theme->pad_outer, 8));

    if (badge_text && badge_text[0] != '\0') {
        int32_t bw = pizza_font_width_chars(pizza_utf8_glyph_count(badge_text), theme->scale_small) + 28;
        if (bw > inner.w / 3) bw = inner.w / 3;
        pizza_rect_split_right(inner, bw, 10, &left_r, &badge_r);
        badge_r = pizza_rect_align(badge_r, badge_r.w, (inner.h < 40) ? inner.h : 40,
                                   PIZZA_ALIGN_END, PIZZA_ALIGN_CENTER);
        pizza_ui_badge_draw(ctx, theme, (PizzaDirtyRect *)0, badge_r, badge_text, badge_role, theme->scale_small);
    } else {
        left_r = inner;
    }

    if (right_meta && right_meta[0] != '\0') {
        int32_t mw = pizza_font_width_chars(pizza_utf8_glyph_count(right_meta), theme->scale_small) + 12;
        if (mw > left_r.w / 2) mw = left_r.w / 2;
        pizza_rect_split_right(left_r, mw, 10, &right_r, &meta_r);
        pizza_ui_draw_text_in_rect(ctx, meta_r, pizza_insets_none(), right_meta, theme->scale_small,
                                   PIZZA_ALIGN_END, PIZZA_ALIGN_CENTER, theme->text_muted, theme->surface);
        left_r = right_r;
    }

    if (title && title[0] != '\0') {
        int32_t sc = pizza_font_fit_scale(left_r.w, left_r.h, pizza_utf8_glyph_count(title),
                                          theme->scale_body, theme->scale_title);
        pizza_ui_draw_text_in_rect(ctx, left_r, pizza_insets_none(), title, sc,
                                   PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER, theme->text, theme->surface);
    }
    if (dirty) pizza_dirty_add(dirty, rect.x, rect.y, rect.w, rect.h);
}

static inline void pizza_ui_label_draw(const PizzaAppCtx *ctx,
                                       const PizzaTheme *theme,
                                       PizzaDirtyRect *dirty,
                                       PizzaRect rect,
                                       PizzaInsets pad,
                                       const char *text,
                                       int32_t scale,
                                       PizzaAlign h_align,
                                       PizzaAlign v_align,
                                       uint16_t fg565,
                                       uint16_t bg565) {
    if (!ctx || !theme || !pizza_rect_valid(rect)) return;
    pizza_fb_fill_rect(&ctx->surf, rect.x, rect.y, rect.w, rect.h, bg565);
    pizza_ui_draw_text_in_rect(ctx, rect, pad, text, (scale > 0) ? scale : theme->scale_body,
                               h_align, v_align, fg565, bg565);
    if (dirty) pizza_dirty_add(dirty, rect.x, rect.y, rect.w, rect.h);
}

static inline void pizza_ui_progress_draw(const PizzaAppCtx *ctx,
                                          const PizzaTheme *theme,
                                          PizzaDirtyRect *dirty,
                                          PizzaRect rect,
                                          PizzaInsets pad,
                                          const char *label,
                                          int32_t value,
                                          int32_t max_val,
                                          PizzaUiRole role) {
    PizzaRect inner, bar_r, lbl_r;
    uint16_t fill_c, fg_c, bd_c;
    int32_t fill_w, r;
    if (!ctx || !theme || !pizza_rect_valid(rect)) return;
    pizza_fb_fill_round_rect(&ctx->surf, rect.x, rect.y, rect.w, rect.h, theme->radius, theme->surface);
    pizza_fb_draw_round_rect(&ctx->surf, rect.x, rect.y, rect.w, rect.h, theme->radius, theme->border);
    inner = pizza_rect_inset(rect, pad);
    if (!pizza_rect_valid(inner)) {
        if (dirty) pizza_dirty_add(dirty, rect.x, rect.y, rect.w, rect.h);
        return;
    }

    if (label && label[0] != '\0' && inner.h >= 34) {
        int32_t lh = pizza_font_height(theme->scale_small) + 4;
        pizza_rect_split_top(inner, lh, 6, &lbl_r, &bar_r);
        pizza_ui_draw_text_in_rect(ctx, lbl_r, pizza_insets_none(), label, theme->scale_small,
                                   PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER, theme->text, theme->surface);
    } else {
        bar_r = inner;
    }

    if (bar_r.h > 22) {
        bar_r = pizza_rect_align(bar_r, bar_r.w, 18, PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER);
    }
    if (value < 0) value = 0;
    if (max_val <= 0) max_val = 1;
    if (value > max_val) value = max_val;

    pizza_theme_resolve_role(theme, role, 0, 0, 0, &fill_c, &fg_c, &bd_c);
    (void)fg_c;
    r = bar_r.h / 2;
    pizza_fb_fill_round_rect(&ctx->surf, bar_r.x, bar_r.y, bar_r.w, bar_r.h, r, theme->surface_alt);
    fill_w = (int32_t)(((uint32_t)bar_r.w * (uint32_t)value) / (uint32_t)max_val);
    if (fill_w > 0) {
        pizza_fb_fill_round_rect(&ctx->surf, bar_r.x, bar_r.y, fill_w, bar_r.h, r, fill_c);
    }
    pizza_fb_draw_round_rect(&ctx->surf, bar_r.x, bar_r.y, bar_r.w, bar_r.h, r, bd_c);
    if (dirty) pizza_dirty_add(dirty, rect.x, rect.y, rect.w, rect.h);
}

/* ============================================================================
 * 3. Botón Táctil Adaptable a Grillas (`PizzaUiButton` / `PizzaUiButtonGroup`)
 * ============================================================================ */

#define PIZZA_BTN_FLAG_NONE      0u
#define PIZZA_BTN_FLAG_TOGGLE    (1u << 0) /* Invierte `toggled` en cada tap */
#define PIZZA_BTN_FLAG_DISABLED  (1u << 1)
#define PIZZA_BTN_FLAG_HIDDEN    (1u << 2)

typedef struct {
    int32_t     id;
    PizzaRect   rect;
    PizzaInsets padding;
    const char *label;
    const char *subtitle;   /* Opcional: segunda línea pequeña */
    uint8_t     role;       /* PizzaUiRole */
    uint8_t     flags;      /* PIZZA_BTN_FLAG_* */
    uint8_t     pressed;
    uint8_t     active_fid;
    uint8_t     toggled;
    uint8_t     dirty;
    int32_t     radius;     /* < 0 usa theme->radius */
    int32_t     text_scale; /* 0 = auto-fit a la celda */
    uint32_t    down_ms;
} PizzaUiButton;

static inline void pizza_btn_init(PizzaUiButton *b,
                                  int32_t id,
                                  PizzaRect rect,
                                  const char *label,
                                  PizzaUiRole role) {
    if (!b) return;
    b->id = id;
    b->rect = rect;
    b->padding = pizza_insets_xy(10, 6);
    b->label = label;
    b->subtitle = (const char *)0;
    b->role = (uint8_t)role;
    b->flags = PIZZA_BTN_FLAG_NONE;
    b->pressed = 0u;
    b->active_fid = 0u;
    b->toggled = 0u;
    b->dirty = 1u;
    b->radius = -1;
    b->text_scale = 0;
    b->down_ms = 0u;
}

static inline void pizza_btn_place(PizzaUiButton *b,
                                   const PizzaGrid *g,
                                   uint8_t col, uint8_t row,
                                   uint8_t col_span, uint8_t row_span) {
    if (!b || !g) return;
    b->rect = pizza_grid_span(g, col, row, col_span, row_span);
    b->dirty = 1u;
}

static inline void pizza_btn_set_label(PizzaUiButton *b, const char *label) {
    if (!b) return;
    if (b->label != label) {
        b->label = label;
        b->dirty = 1u;
    }
}

static inline void pizza_btn_set_subtitle(PizzaUiButton *b, const char *subtitle) {
    if (!b) return;
    if (b->subtitle != subtitle) {
        b->subtitle = subtitle;
        b->dirty = 1u;
    }
}

static inline void pizza_btn_set_role(PizzaUiButton *b, PizzaUiRole role) {
    if (!b) return;
    if (b->role != (uint8_t)role) {
        b->role = (uint8_t)role;
        b->dirty = 1u;
    }
}

static inline void pizza_btn_set_toggled(PizzaUiButton *b, int on) {
    uint8_t v = on ? 1u : 0u;
    if (!b) return;
    if (b->toggled != v) {
        b->toggled = v;
        b->dirty = 1u;
    }
}

static inline void pizza_btn_set_disabled(PizzaUiButton *b, int disabled) {
    uint8_t next;
    if (!b) return;
    next = disabled ? (uint8_t)(b->flags | PIZZA_BTN_FLAG_DISABLED)
                    : (uint8_t)(b->flags & ~PIZZA_BTN_FLAG_DISABLED);
    if (next != b->flags) {
        b->flags = next;
        if (disabled) b->pressed = 0u;
        b->dirty = 1u;
    }
}

/* Procesa un evento táctil. Retorna 1 si el botón consumió o reaccionó al evento. */
static inline int pizza_btn_handle_touch(PizzaUiButton *b,
                                         const PizzaInputEvent *ev,
                                         uint32_t now_ms,
                                         PizzaUiSignalQueue *sig_q) {
    uint8_t fid;
    if (!b || !ev) return 0;
    if ((b->flags & (PIZZA_BTN_FLAG_DISABLED | PIZZA_BTN_FLAG_HIDDEN)) != 0u) return 0;
    fid = (uint8_t)(ev->flags & 0xFFu);

    if (ev->kind == PIZZA_INPUT_TOUCH_DOWN) {
        if (!b->pressed && pizza_rect_contains(b->rect, ev->x, ev->y)) {
            b->pressed = 1u;
            b->active_fid = fid;
            b->down_ms = now_ms;
            b->dirty = 1u;
            if (sig_q) {
                pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_BUTTON_DOWN, b->id, ev->x, ev->y, (void *)b);
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_MOVE) {
        if (b->pressed && fid == b->active_fid) {
            if (!pizza_rect_contains_slop(b->rect, ev->x, ev->y, PIZZA_TOUCH_CANCEL_SLOP_PX)) {
                b->pressed = 0u;
                b->dirty = 1u;
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_UP) {
        if (b->pressed && fid == b->active_fid) {
            int inside = pizza_rect_contains_slop(b->rect, ev->x, ev->y, PIZZA_TOUCH_CANCEL_SLOP_PX);
            uint32_t held_ms = now_ms - b->down_ms;
            b->pressed = 0u;
            b->dirty = 1u;
            if (inside) {
                if ((b->flags & PIZZA_BTN_FLAG_TOGGLE) != 0u) {
                    b->toggled = b->toggled ? 0u : 1u;
                    if (sig_q) {
                        pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_BUTTON_TOGGLE, b->id,
                                       (int32_t)b->toggled, (int32_t)held_ms, (void *)b);
                    }
                }
                if (sig_q) {
                    if (held_ms >= PIZZA_TOUCH_LONG_PRESS_MS) {
                        pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_BUTTON_LONG, b->id,
                                       (int32_t)b->toggled, (int32_t)held_ms, (void *)b);
                    }
                    pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_BUTTON_CLICK, b->id,
                                   (int32_t)b->toggled, (int32_t)held_ms, (void *)b);
                }
            }
            return 1;
        }
    }
    return 0;
}

static inline void pizza_btn_draw(const PizzaAppCtx *ctx,
                                  const PizzaTheme *theme,
                                  PizzaDirtyRect *dirty,
                                  PizzaUiButton *b,
                                  int force) {
    uint16_t bg, fg, bd;
    int32_t r;
    PizzaRect inner;
    int is_toggle, is_disabled;
    if (!ctx || !theme || !b) return;
    if ((b->flags & PIZZA_BTN_FLAG_HIDDEN) != 0u) return;
    if (!force && !b->dirty) return;
    if (!pizza_rect_valid(b->rect)) {
        b->dirty = 0u;
        return;
    }

    is_toggle = ((b->flags & PIZZA_BTN_FLAG_TOGGLE) != 0u) ? 1 : 0;
    is_disabled = ((b->flags & PIZZA_BTN_FLAG_DISABLED) != 0u) ? 1 : 0;
    {
        /* En modo toggle apagado usa superficie neutra; encendido usa su rol semántico */
        PizzaUiRole eff_role = (is_toggle && !b->toggled)
            ? PIZZA_ROLE_SECONDARY
            : (PizzaUiRole)b->role;
        pizza_theme_resolve_role(theme, eff_role, b->pressed, b->toggled, is_disabled,
                                 &bg, &fg, &bd);
    }

    r = (b->radius >= 0) ? b->radius : theme->radius;
    pizza_fb_fill_round_rect(&ctx->surf, b->rect.x, b->rect.y, b->rect.w, b->rect.h, r, bg);
    pizza_fb_draw_round_rect(&ctx->surf, b->rect.x, b->rect.y, b->rect.w, b->rect.h, r, bd);
    if (b->pressed || (is_toggle && b->toggled)) {
        /* Doble borde interior táctil de confirmación */
        PizzaRect b2 = pizza_rect_inset(b->rect, pizza_insets_all(1));
        if (pizza_rect_valid(b2)) {
            pizza_fb_draw_round_rect(&ctx->surf, b2.x, b2.y, b2.w, b2.h, (r > 1) ? (r - 1) : 0,
                                     b->pressed ? theme->border_focus : bd);
        }
    }

    /* Indicador LED/pill en esquina derecha superior para botones toggle */
    if (is_toggle && b->rect.w >= 36 && b->rect.h >= 28) {
        int32_t cx = b->rect.x + b->rect.w - 14;
        int32_t cy = b->rect.y + 14;
        uint16_t dot_c = b->toggled ? PIZZA_COL_WHITE : theme->text_muted;
        pizza_fb_fill_circle(&ctx->surf, cx, cy, 4, dot_c);
    }

    inner = pizza_rect_inset(b->rect, b->padding);
    if (pizza_rect_valid(inner) && b->label && b->label[0] != '\0') {
        if (b->subtitle && b->subtitle[0] != '\0' && inner.h >= 34) {
            PizzaRect top_r, bot_r;
            int32_t top_h = (inner.h * 58) / 100;
            int32_t sc1, sc2;
            pizza_rect_split_top(inner, top_h, 2, &top_r, &bot_r);
            sc1 = (b->text_scale > 0)
                ? b->text_scale
                : pizza_font_fit_scale(top_r.w, top_r.h, pizza_utf8_glyph_count(b->label), 1, theme->scale_body);
            sc2 = pizza_font_fit_scale(bot_r.w, bot_r.h, pizza_utf8_glyph_count(b->subtitle), 1,
                                       (sc1 > 1) ? (sc1 - 1) : 1);
            pizza_ui_draw_text_in_rect(ctx, top_r, pizza_insets_none(), b->label, sc1,
                                       PIZZA_ALIGN_CENTER, PIZZA_ALIGN_END, fg, bg);
            pizza_ui_draw_text_in_rect(ctx, bot_r, pizza_insets_none(), b->subtitle, sc2,
                                       PIZZA_ALIGN_CENTER, PIZZA_ALIGN_START,
                                       pizza_color_blend(fg, bg, 72u), bg);
        } else {
            int32_t sc = (b->text_scale > 0)
                ? b->text_scale
                : pizza_font_fit_scale(inner.w, inner.h, pizza_utf8_glyph_count(b->label), 1, theme->scale_body);
            pizza_ui_draw_text_in_rect(ctx, inner, pizza_insets_none(), b->label, sc,
                                       PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER, fg, bg);
        }
    }

    if (dirty) pizza_dirty_add(dirty, b->rect.x, b->rect.y, b->rect.w, b->rect.h);
    b->dirty = 0u;
}

static inline int pizza_btn_group_handle_touch(PizzaUiButton *btns, size_t count,
                                               const PizzaInputEvent *ev,
                                               uint32_t now_ms,
                                               PizzaUiSignalQueue *sig_q) {
    size_t i;
    int handled = 0;
    if (!btns || !ev) return 0;
    for (i = 0u; i < count; ++i) {
        if (pizza_btn_handle_touch(&btns[i], ev, now_ms, sig_q)) {
            handled = 1;
        }
    }
    return handled;
}

static inline void pizza_btn_group_draw(const PizzaAppCtx *ctx,
                                        const PizzaTheme *theme,
                                        PizzaDirtyRect *dirty,
                                        PizzaUiButton *btns, size_t count,
                                        int force) {
    size_t i;
    if (!btns) return;
    for (i = 0u; i < count; ++i) {
        pizza_btn_draw(ctx, theme, dirty, &btns[i], force);
    }
}

static inline void pizza_btn_group_mark_dirty(PizzaUiButton *btns, size_t count) {
    size_t i;
    if (!btns) return;
    for (i = 0u; i < count; ++i) btns[i].dirty = 1u;
}

/* ============================================================================
 * 4. Lista Táctil Scrollable y Reactiva (`PizzaUiList` / `PizzaUiListItem`)
 * ============================================================================ */

#define PIZZA_LIST_TITLE_CAP  48u
#define PIZZA_LIST_META_CAP   24u

#define PIZZA_ITEM_FLAG_NONE      0u
#define PIZZA_ITEM_FLAG_DISABLED  (1u << 0)
#define PIZZA_ITEM_FLAG_CHECKED   (1u << 1)
#define PIZZA_ITEM_FLAG_HIGHLIGHT (1u << 2)

typedef struct {
    int32_t id;
    char    title[PIZZA_LIST_TITLE_CAP];
    char    meta[PIZZA_LIST_META_CAP];
    uint8_t badge_role; /* PizzaUiRole para barra lateral y píldora meta */
    uint8_t flags;
    int32_t tag;        /* Dato libre para la aplicación */
} PizzaUiListItem;

typedef struct {
    int32_t          id;
    PizzaRect        rect;
    PizzaInsets      padding;
    PizzaUiListItem *items;
    size_t           cap;
    size_t           count;
    int32_t          row_h;
    int32_t          row_gap;
    int32_t          radius;
    int32_t          text_scale;
    int32_t          selected_idx;
    int32_t          pressed_idx;
    int32_t          scroll_px;
    int32_t          drag_start_y;
    int32_t          drag_start_scroll;
    uint8_t          touch_active;
    uint8_t          active_fid;
    uint8_t          dragging;
    uint8_t          show_scrollbar;
    uint8_t          auto_scroll_bottom;
    uint8_t          dirty;
    const char      *empty_text;
} PizzaUiList;

static inline void pizza_list_init(PizzaUiList *l,
                                   int32_t id,
                                   PizzaRect rect,
                                   PizzaUiListItem *storage,
                                   size_t cap) {
    if (!l) return;
    l->id = id;
    l->rect = rect;
    l->padding = pizza_insets_all(PIZZA_PAD_SM);
    l->items = storage;
    l->cap = storage ? cap : 0u;
    l->count = 0u;
    l->row_h = PIZZA_LIST_ROW_H_DEFAULT;
    l->row_gap = PIZZA_GAP_SM;
    l->radius = -1;
    l->text_scale = 0;
    l->selected_idx = -1;
    l->pressed_idx = -1;
    l->scroll_px = 0;
    l->drag_start_y = 0;
    l->drag_start_scroll = 0;
    l->touch_active = 0u;
    l->active_fid = 0u;
    l->dragging = 0u;
    l->show_scrollbar = 1u;
    l->auto_scroll_bottom = 0u;
    l->dirty = 1u;
    l->empty_text = "Sin elementos";
}

static inline PizzaRect pizza_list_content_rect(const PizzaUiList *l) {
    PizzaRect inner;
    if (!l) return pizza_rect_empty();
    inner = pizza_rect_inset(l->rect, l->padding);
    if (l->show_scrollbar && inner.w > (PIZZA_SCROLLBAR_W_DEFAULT + 12)) {
        inner.w -= (PIZZA_SCROLLBAR_W_DEFAULT + 6);
    }
    return inner;
}

static inline int32_t pizza_list_content_height(const PizzaUiList *l) {
    if (!l || l->count == 0u || l->row_h <= 0) return 0;
    return (int32_t)l->count * l->row_h + (int32_t)(l->count - 1u) * l->row_gap;
}

static inline int32_t pizza_list_max_scroll(const PizzaUiList *l) {
    PizzaRect inner;
    int32_t ch;
    if (!l) return 0;
    inner = pizza_list_content_rect(l);
    ch = pizza_list_content_height(l);
    return (ch > inner.h) ? (ch - inner.h) : 0;
}

static inline void pizza_list_clamp_scroll(PizzaUiList *l) {
    int32_t max_s;
    if (!l) return;
    max_s = pizza_list_max_scroll(l);
    if (l->scroll_px < 0) l->scroll_px = 0;
    if (l->scroll_px > max_s) l->scroll_px = max_s;
}

static inline void pizza_list_set_rect(PizzaUiList *l, PizzaRect rect) {
    if (!l) return;
    l->rect = rect;
    pizza_list_clamp_scroll(l);
    l->dirty = 1u;
}

static inline void pizza_list_place(PizzaUiList *l,
                                    const PizzaGrid *g,
                                    uint8_t col, uint8_t row,
                                    uint8_t col_span, uint8_t row_span) {
    if (!l || !g) return;
    pizza_list_set_rect(l, pizza_grid_span(g, col, row, col_span, row_span));
}

static inline void pizza_list_clear(PizzaUiList *l) {
    if (!l) return;
    l->count = 0u;
    l->selected_idx = -1;
    l->pressed_idx = -1;
    l->scroll_px = 0;
    l->dirty = 1u;
}

static inline void pizza_list_scroll_by(PizzaUiList *l, int32_t delta_px) {
    int32_t prev;
    if (!l) return;
    prev = l->scroll_px;
    l->scroll_px += delta_px;
    pizza_list_clamp_scroll(l);
    if (l->scroll_px != prev) l->dirty = 1u;
}

static inline void pizza_list_scroll_to_bottom(PizzaUiList *l) {
    int32_t target;
    if (!l) return;
    target = pizza_list_max_scroll(l);
    if (l->scroll_px != target) {
        l->scroll_px = target;
        l->dirty = 1u;
    }
}

static inline void pizza_list_ensure_visible(PizzaUiList *l, int32_t idx) {
    PizzaRect inner;
    int32_t step, top_y, bot_y, prev;
    if (!l || idx < 0 || (size_t)idx >= l->count) return;
    inner = pizza_list_content_rect(l);
    step = l->row_h + l->row_gap;
    top_y = idx * step;
    bot_y = top_y + l->row_h;
    prev = l->scroll_px;
    if (top_y < l->scroll_px) {
        l->scroll_px = top_y;
    } else if (bot_y > l->scroll_px + inner.h) {
        l->scroll_px = bot_y - inner.h;
    }
    pizza_list_clamp_scroll(l);
    if (l->scroll_px != prev) l->dirty = 1u;
}

static inline void pizza_list_select(PizzaUiList *l, int32_t idx) {
    if (!l) return;
    if (idx < -1 || (idx >= 0 && (size_t)idx >= l->count)) return;
    if (l->selected_idx != idx) {
        l->selected_idx = idx;
        if (idx >= 0) pizza_list_ensure_visible(l, idx);
        l->dirty = 1u;
    }
}

static inline const PizzaUiListItem *pizza_list_selected(const PizzaUiList *l) {
    if (!l || !l->items || l->selected_idx < 0 || (size_t)l->selected_idx >= l->count) {
        return (const PizzaUiListItem *)0;
    }
    return &l->items[l->selected_idx];
}

/* Inserta al final; retorna índice o -1 si la lista está llena. */
static inline int32_t pizza_list_push(PizzaUiList *l,
                                      int32_t item_id,
                                      const char *title,
                                      const char *meta,
                                      PizzaUiRole badge_role,
                                      int32_t tag) {
    PizzaUiListItem *it;
    int32_t idx;
    if (!l || !l->items || l->count >= l->cap) return -1;
    idx = (int32_t)l->count;
    it = &l->items[l->count++];
    it->id = item_id;
    pizza_ui_cstr_copy(it->title, sizeof(it->title), title);
    pizza_ui_cstr_copy(it->meta, sizeof(it->meta), meta);
    it->badge_role = (uint8_t)badge_role;
    it->flags = PIZZA_ITEM_FLAG_NONE;
    it->tag = tag;
    if (l->auto_scroll_bottom) {
        pizza_list_scroll_to_bottom(l);
    }
    l->dirty = 1u;
    return idx;
}

/* Inserta en modo FIFO circular (si está llena, descarta el ítem 0 y desplaza). */
static inline int32_t pizza_list_push_ring(PizzaUiList *l,
                                           int32_t item_id,
                                           const char *title,
                                           const char *meta,
                                           PizzaUiRole badge_role,
                                           int32_t tag) {
    size_t i;
    if (!l || !l->items || l->cap == 0u) return -1;
    if (l->count >= l->cap) {
        for (i = 1u; i < l->count; ++i) {
            l->items[i - 1u] = l->items[i];
        }
        l->count -= 1u;
        if (l->selected_idx == 0) l->selected_idx = -1;
        else if (l->selected_idx > 0) l->selected_idx -= 1;
    }
    return pizza_list_push(l, item_id, title, meta, badge_role, tag);
}

static inline int pizza_list_update_by_id(PizzaUiList *l,
                                          int32_t item_id,
                                          const char *title,
                                          const char *meta,
                                          PizzaUiRole badge_role) {
    size_t i;
    if (!l || !l->items) return 0;
    for (i = 0u; i < l->count; ++i) {
        if (l->items[i].id == item_id) {
            if (title) pizza_ui_cstr_copy(l->items[i].title, sizeof(l->items[i].title), title);
            if (meta)  pizza_ui_cstr_copy(l->items[i].meta, sizeof(l->items[i].meta), meta);
            l->items[i].badge_role = (uint8_t)badge_role;
            l->dirty = 1u;
            return 1;
        }
    }
    return 0;
}

static inline int pizza_list_remove_at(PizzaUiList *l, size_t idx) {
    size_t i;
    if (!l || !l->items || idx >= l->count) return 0;
    for (i = idx + 1u; i < l->count; ++i) {
        l->items[i - 1u] = l->items[i];
    }
    l->count -= 1u;
    if (l->selected_idx == (int32_t)idx) l->selected_idx = -1;
    else if (l->selected_idx > (int32_t)idx) l->selected_idx -= 1;
    pizza_list_clamp_scroll(l);
    l->dirty = 1u;
    return 1;
}

/* Reacción lista-para-usar ante señales estándar (scroll por botones o alertas externas). */
static inline int pizza_list_on_signal(PizzaUiList *l, const PizzaUiSignal *sig) {
    if (!l || !sig) return 0;
    if (sig->type == (uint16_t)PIZZA_SIG_LIST_SCROLL &&
        (sig->source_id == l->id || sig->source_id == 0)) {
        pizza_list_scroll_by(l, sig->i0);
        return 1;
    }
    if (sig->type == (uint16_t)PIZZA_SIG_ALERT && sig->ptr != (void *)0) {
        const char *msg = (const char *)sig->ptr;
        PizzaUiRole role = (PizzaUiRole)((sig->i0 >= 0 && sig->i0 <= 7) ? sig->i0 : PIZZA_ROLE_WARNING);
        pizza_list_push_ring(l, sig->source_id, msg, "ALERTA", role, sig->i1);
        return 1;
    }
    return 0;
}

static inline int32_t pizza_list_hit_row(const PizzaUiList *l, int32_t tx, int32_t ty) {
    PizzaRect inner;
    int32_t step, rel_y, idx, offset_in_row;
    if (!l || l->count == 0u || l->row_h <= 0) return -1;
    inner = pizza_list_content_rect(l);
    if (!pizza_rect_contains(inner, tx, ty)) return -1;
    step = l->row_h + l->row_gap;
    if (step <= 0) return -1;
    rel_y = (ty - inner.y) + l->scroll_px;
    if (rel_y < 0) return -1;
    idx = rel_y / step;
    offset_in_row = rel_y % step;
    if (idx < 0 || (size_t)idx >= l->count || offset_in_row >= l->row_h) return -1;
    return idx;
}

/* Maneja tap (selección/activación) y arrastre vertical (scroll suave) sin disparos falsos. */
static inline int pizza_list_handle_touch(PizzaUiList *l,
                                          const PizzaInputEvent *ev,
                                          PizzaUiSignalQueue *sig_q) {
    uint8_t fid;
    if (!l || !ev) return 0;
    fid = (uint8_t)(ev->flags & 0xFFu);
    if (ev->kind == PIZZA_INPUT_TOUCH_DOWN) {
        if (!l->touch_active && pizza_rect_contains(l->rect, ev->x, ev->y)) {
            int32_t row = pizza_list_hit_row(l, ev->x, ev->y);
            l->touch_active = 1u;
            l->active_fid = fid;
            l->dragging = 0u;
            l->drag_start_y = ev->y;
            l->drag_start_scroll = l->scroll_px;
            if (row >= 0 && (l->items[row].flags & PIZZA_ITEM_FLAG_DISABLED) == 0u) {
                l->pressed_idx = row;
                l->dirty = 1u;
            } else {
                l->pressed_idx = -1;
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_MOVE) {
        if (l->touch_active && fid == l->active_fid) {
            int32_t dy = ev->y - l->drag_start_y;
            int32_t ady = (dy < 0) ? -dy : dy;
            if (!l->dragging && ady >= PIZZA_TOUCH_DRAG_THRESH_PX) {
                l->dragging = 1u;
                if (l->pressed_idx >= 0) {
                    l->pressed_idx = -1;
                    l->dirty = 1u;
                }
            }
            if (l->dragging) {
                int32_t prev = l->scroll_px;
                l->scroll_px = l->drag_start_scroll - dy;
                pizza_list_clamp_scroll(l);
                if (l->scroll_px != prev) {
                    l->dirty = 1u;
                }
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_UP) {
        if (l->touch_active && fid == l->active_fid) {
            int was_drag = (int)l->dragging;
            int32_t p_idx = l->pressed_idx;
            l->touch_active = 0u;
            l->dragging = 0u;
            l->pressed_idx = -1;
            if (!was_drag && p_idx >= 0 && (size_t)p_idx < l->count) {
                int32_t up_row = pizza_list_hit_row(l, ev->x, ev->y);
                if (up_row == p_idx) {
                    int32_t item_id = l->items[p_idx].id;
                    l->selected_idx = p_idx;
                    if (sig_q) {
                        pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_LIST_SELECT, l->id,
                                       p_idx, item_id, (void *)&l->items[p_idx]);
                        pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_LIST_ACTIVATE, l->id,
                                       p_idx, item_id, (void *)&l->items[p_idx]);
                    }
                }
            }
            l->dirty = 1u;
            return 1;
        }
    }
    return 0;
}

static inline void pizza_list_draw(const PizzaAppCtx *ctx,
                                   const PizzaTheme *theme,
                                   PizzaDirtyRect *dirty,
                                   PizzaUiList *l,
                                   int force) {
    PizzaRect inner;
    PizzaClipRect clip;
    int32_t r, step, sc, max_s;
    size_t i;
    if (!ctx || !theme || !l) return;
    if (!force && !l->dirty) return;
    if (!pizza_rect_valid(l->rect)) {
        l->dirty = 0u;
        return;
    }

    pizza_list_clamp_scroll(l);
    r = (l->radius >= 0) ? l->radius : theme->radius;
    pizza_fb_fill_round_rect(&ctx->surf, l->rect.x, l->rect.y, l->rect.w, l->rect.h, r, theme->surface);
    pizza_fb_draw_round_rect(&ctx->surf, l->rect.x, l->rect.y, l->rect.w, l->rect.h, r, theme->border);

    inner = pizza_list_content_rect(l);
    if (!pizza_rect_valid(inner)) {
        if (dirty) pizza_dirty_add(dirty, l->rect.x, l->rect.y, l->rect.w, l->rect.h);
        l->dirty = 0u;
        return;
    }
    clip = pizza_rect_to_clip(inner);
    sc = (l->text_scale > 0) ? l->text_scale : theme->scale_body;

    if (l->count == 0u) {
        if (l->empty_text && l->empty_text[0] != '\0') {
            pizza_ui_draw_text_in_rect(ctx, inner, pizza_insets_all(8), l->empty_text,
                                       theme->scale_body, PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER,
                                       theme->text_muted, theme->surface);
        }
    } else {
        step = l->row_h + l->row_gap;
        for (i = 0u; i < l->count; ++i) {
            int32_t ry = inner.y + (int32_t)i * step - l->scroll_px;
            int32_t ry1 = ry + l->row_h;
            PizzaRect row_r, vis_r, txt_r;
            uint16_t row_bg, row_bd, acc_bg, acc_fg, acc_bd, title_fg;
            int is_sel = ((int32_t)i == l->selected_idx) ? 1 : 0;
            int is_prs = ((int32_t)i == l->pressed_idx) ? 1 : 0;
            int is_dis = ((l->items[i].flags & PIZZA_ITEM_FLAG_DISABLED) != 0u) ? 1 : 0;
            int fully_inside;

            if (ry1 <= inner.y) continue;
            if (ry >= inner.y + inner.h) break;

            row_r = pizza_rect(inner.x, ry, inner.w, l->row_h);
            vis_r = pizza_rect_intersect(row_r, inner);
            if (!pizza_rect_valid(vis_r)) continue;

            row_bg = is_prs ? theme->surface_pressed
                            : (is_sel ? theme->surface_selected
                                      : ((i & 1u) ? theme->surface_alt : theme->surface));
            row_bd = is_sel ? theme->border_focus : theme->divider;
            title_fg = is_dis ? theme->text_muted : theme->text;

            pizza_theme_resolve_role(theme, (PizzaUiRole)l->items[i].badge_role, 0, 0, is_dis,
                                     &acc_bg, &acc_fg, &acc_bd);
            (void)acc_bd;

            fully_inside = (ry >= inner.y && ry1 <= inner.y + inner.h) ? 1 : 0;
            if (fully_inside) {
                int32_t rr = (r > 6) ? 8 : r;
                pizza_fb_fill_round_rect(&ctx->surf, row_r.x, row_r.y, row_r.w, row_r.h, rr, row_bg);
                pizza_fb_draw_round_rect(&ctx->surf, row_r.x, row_r.y, row_r.w, row_r.h, rr, row_bd);
            } else {
                pizza_fb_fill_rect_clipped(&ctx->surf, &clip, row_r.x, row_r.y, row_r.w, row_r.h, row_bg);
                pizza_fb_fill_rect_clipped(&ctx->surf, &clip, row_r.x, row_r.y, row_r.w, 1, row_bd);
                pizza_fb_fill_rect_clipped(&ctx->surf, &clip, row_r.x, row_r.y + row_r.h - 1, row_r.w, 1, row_bd);
            }

            /* Barra lateral de rol semántico (recortada al contenedor de lista) */
            pizza_fb_fill_rect_clipped(&ctx->surf, &clip,
                                       row_r.x + 4, row_r.y + 8, 6, row_r.h - 16, acc_bg);

            /* Solo dibujar texto si la línea de texto entra íntegra dentro del clip vertical */
            {
                int32_t th = pizza_font_height(sc);
                int32_t ty = row_r.y + (row_r.h - th) / 2;
                if (ty >= inner.y && (ty + th) <= (inner.y + inner.h)) {
                    txt_r = pizza_rect(row_r.x + 18, row_r.y, row_r.w - 24, row_r.h);
                    if (l->items[i].meta[0] != '\0' && txt_r.w >= 140) {
                        int32_t mw = pizza_font_width_chars(
                            pizza_utf8_glyph_count(l->items[i].meta), theme->scale_small) + 22;
                        PizzaRect t_left, t_meta, pill_r;
                        if (mw > (txt_r.w * 42) / 100) mw = (txt_r.w * 42) / 100;
                        pizza_rect_split_right(txt_r, mw, 10, &t_left, &t_meta);
                        if (fully_inside && t_meta.h >= 30) {
                            int32_t ph = pizza_font_height(theme->scale_small) + 12;
                            if (ph > t_meta.h - 8) ph = t_meta.h - 8;
                            pill_r = pizza_rect_align(t_meta, t_meta.w, ph,
                                                      PIZZA_ALIGN_END, PIZZA_ALIGN_CENTER);
                            pizza_fb_fill_round_rect(&ctx->surf, pill_r.x, pill_r.y,
                                                     pill_r.w, pill_r.h, ph / 2, acc_bg);
                            pizza_ui_draw_text_in_rect(ctx, pill_r, pizza_insets_xy(6, 0),
                                                       l->items[i].meta, theme->scale_small,
                                                       PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER,
                                                       acc_fg, acc_bg);
                        } else {
                            pizza_ui_draw_text_in_rect(ctx, t_meta, pizza_insets_none(),
                                                       l->items[i].meta, theme->scale_small,
                                                       PIZZA_ALIGN_END, PIZZA_ALIGN_CENTER,
                                                       theme->text_muted, row_bg);
                        }
                        pizza_ui_draw_text_in_rect(ctx, t_left, pizza_insets_none(),
                                                   l->items[i].title, sc,
                                                   PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER,
                                                   title_fg, row_bg);
                    } else {
                        pizza_ui_draw_text_in_rect(ctx, txt_r, pizza_insets_none(),
                                                   l->items[i].title, sc,
                                                   PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER,
                                                   title_fg, row_bg);
                    }
                }
            }
        }
    }

    /* Scrollbar proporcional cuando hay desplazamiento */
    max_s = pizza_list_max_scroll(l);
    if (l->show_scrollbar && inner.h >= 24) {
        int32_t sb_x = inner.x + inner.w + 4;
        int32_t sb_w = PIZZA_SCROLLBAR_W_DEFAULT;
        if (sb_x + sb_w <= l->rect.x + l->rect.w - 2) {
            pizza_fb_fill_round_rect(&ctx->surf, sb_x, inner.y, sb_w, inner.h, sb_w / 2, theme->surface_alt);
            if (max_s > 0) {
                int32_t ch = pizza_list_content_height(l);
                int32_t thumb_h = (int32_t)(((uint32_t)inner.h * (uint32_t)inner.h) / (uint32_t)ch);
                int32_t travel, thumb_y;
                if (thumb_h < 28) thumb_h = 28;
                if (thumb_h > inner.h) thumb_h = inner.h;
                travel = inner.h - thumb_h;
                thumb_y = inner.y + (int32_t)(((uint32_t)travel * (uint32_t)l->scroll_px) / (uint32_t)max_s);
                pizza_fb_fill_round_rect(&ctx->surf, sb_x, thumb_y, sb_w, thumb_h, sb_w / 2,
                                         l->dragging ? theme->border_focus : theme->primary);
            }
        }
    }

    if (dirty) pizza_dirty_add(dirty, l->rect.x, l->rect.y, l->rect.w, l->rect.h);
    l->dirty = 0u;
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_UI_WIDGETS_H */
