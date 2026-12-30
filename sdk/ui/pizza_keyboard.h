/*
 * pizza_keyboard.h — Campo de texto (`PizzaUiTextInput`) y Teclado Táctil serio
 *                    (`PizzaUiKeyboard`) para apps `/bin` (Fase 36).
 *
 * Corrige todos los problemas del teclado básico de la consola:
 *   - Cero zonas muertas: hit-test continuo sin huecos entre teclas.
 *   - Feedback instantáneo de 1 sola tecla (`dirty_rect` mínimo) + corrección
 *     deslizando el dedo (`TOUCH_MOVE`) + confirmación recién al soltar (`TOUCH_UP`).
 *   - Auto-repeat real al mantener apretado `DEL` (borrado seguro UTF-8 multibyte).
 *   - Shift inteligente de 3 estados: OFF -> SHIFT (one-shot) -> CAPS (bloqueo).
 *   - 3 layouts: `ALPHA` (QWERTY español con `ñ`), `SYMBOLS` y `NUMPAD` gigante 4x4.
 *   - Barra de previsualización integrada con cursor, modo password (`*`), `CLR`,
 *     `Cancel` (revierte cambios) y `OK` (confirma y emite `PIZZA_SIG_KBD_SUBMIT`).
 *   - Diseñado para montarse en una Capa Z superior (`PizzaLayerStack`).
 *
 * Header-only, freestanding C99/C11/C++17, cero heap, cero libc.
 */

#ifndef PIZZA_UI_KEYBOARD_H
#define PIZZA_UI_KEYBOARD_H

#include "pizza_widgets.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * 1. Utilidades UTF-8 para edición segura (append / pop sin cortar multibyte)
 * ============================================================================ */

static inline int pizza_utf8_push_ascii(char *buf, size_t cap, size_t *io_len, char ch) {
    if (!buf || !io_len || cap == 0u) return 0;
    if (*io_len + 1u >= cap) return 0;
    buf[(*io_len)++] = ch;
    buf[*io_len] = '\0';
    return 1;
}

static inline int pizza_utf8_push_str(char *buf, size_t cap, size_t *io_len, const char *utf8) {
    size_t add;
    if (!buf || !io_len || !utf8 || cap == 0u) return 0;
    add = pizza_strlen(utf8);
    if (add == 0u || *io_len + add >= cap) return 0;
    {
        size_t i;
        for (i = 0u; i < add; ++i) {
            buf[(*io_len)++] = utf8[i];
        }
    }
    buf[*io_len] = '\0';
    return 1;
}

/* Borra el último codepoint UTF-8 completo (evita dejar bytes sueltos de `ñ`/`á`). */
static inline int pizza_utf8_pop_char(char *buf, size_t *io_len) {
    if (!buf || !io_len || *io_len == 0u) return 0;
    while (*io_len > 0u) {
        uint8_t b = (uint8_t)buf[--(*io_len)];
        if ((b & 0xC0u) != 0x80u) {
            break;
        }
    }
    buf[*io_len] = '\0';
    return 1;
}

/* ============================================================================
 * 2. PizzaUiTextInput — Campo de texto adaptable a grillas
 * ============================================================================ */

typedef enum {
    PIZZA_KBD_ALPHA   = 0, /* QWERTY español (fila numérica + letras + ñ) */
    PIZZA_KBD_SYMBOLS = 1, /* Símbolos técnicos (!@#$%... / \ [ ] { } : ;) */
    PIZZA_KBD_NUMPAD  = 2  /* Teclado numérico grande 4x4 (números, -, ., :, IP) */
} PizzaKbdLayout;

#define PIZZA_INPUT_FLAG_NONE      0u
#define PIZZA_INPUT_FLAG_PASSWORD  (1u << 0) /* Enmascara el texto con '*' */
#define PIZZA_INPUT_FLAG_READONLY  (1u << 1)
#define PIZZA_INPUT_FLAG_NUM_ONLY  (1u << 2) /* Bloquea teclado en modo NUMPAD */

typedef struct {
    int32_t     id;
    PizzaRect   rect;
    PizzaInsets padding;
    const char *label;       /* Opcional: etiqueta superior/izquierda */
    const char *placeholder; /* Texto gris cuando está vacío */
    char       *buf;         /* Buffer externo en .bss (terminado en '\0') */
    size_t      cap;         /* Capacidad total incluyendo '\0' */
    size_t      len;
    uint8_t     kbd_mode;    /* PizzaKbdLayout preferido al abrir teclado */
    uint8_t     flags;       /* PIZZA_INPUT_FLAG_* */
    uint8_t     focused;
    uint8_t     pressed;
    uint8_t     active_fid;
    uint8_t     dirty;
    int32_t     radius;
} PizzaUiTextInput;

static inline void pizza_input_init(PizzaUiTextInput *in,
                                    int32_t id,
                                    PizzaRect rect,
                                    const char *label,
                                    const char *placeholder,
                                    char *buf,
                                    size_t cap,
                                    PizzaKbdLayout preferred_layout) {
    if (!in) return;
    in->id = id;
    in->rect = rect;
    in->padding = pizza_insets_xy(12, 6);
    in->label = label;
    in->placeholder = placeholder;
    in->buf = buf;
    in->cap = (buf && cap > 0u) ? cap : 0u;
    in->len = (buf && cap > 0u) ? pizza_strlen(buf) : 0u;
    if (in->cap > 0u && in->len >= in->cap) {
        in->len = in->cap - 1u;
        in->buf[in->len] = '\0';
    }
    in->kbd_mode = (uint8_t)preferred_layout;
    in->flags = PIZZA_INPUT_FLAG_NONE;
    in->focused = 0u;
    in->pressed = 0u;
    in->active_fid = 0u;
    in->dirty = 1u;
    in->radius = -1;
}

static inline void pizza_input_place(PizzaUiTextInput *in,
                                     const PizzaGrid *g,
                                     uint8_t col, uint8_t row,
                                     uint8_t col_span, uint8_t row_span) {
    if (!in || !g) return;
    in->rect = pizza_grid_span(g, col, row, col_span, row_span);
    in->dirty = 1u;
}

static inline void pizza_input_set_text(PizzaUiTextInput *in, const char *text) {
    if (!in || !in->buf || in->cap == 0u) return;
    pizza_ui_cstr_copy(in->buf, in->cap, text ? text : "");
    in->len = pizza_strlen(in->buf);
    in->dirty = 1u;
}

static inline int pizza_input_handle_touch(PizzaUiTextInput *in,
                                           const PizzaInputEvent *ev,
                                           PizzaUiSignalQueue *sig_q) {
    uint8_t fid;
    if (!in || !ev || (in->flags & PIZZA_INPUT_FLAG_READONLY) != 0u) return 0;
    fid = (uint8_t)(ev->flags & 0xFFu);
    if (ev->kind == PIZZA_INPUT_TOUCH_DOWN) {
        if (!in->pressed && pizza_rect_contains(in->rect, ev->x, ev->y)) {
            in->pressed = 1u;
            in->active_fid = fid;
            in->dirty = 1u;
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_MOVE) {
        if (in->pressed && fid == in->active_fid) {
            if (!pizza_rect_contains_slop(in->rect, ev->x, ev->y, PIZZA_TOUCH_CANCEL_SLOP_PX)) {
                in->pressed = 0u;
                in->dirty = 1u;
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_UP) {
        if (in->pressed && fid == in->active_fid) {
            int inside = pizza_rect_contains_slop(in->rect, ev->x, ev->y, PIZZA_TOUCH_CANCEL_SLOP_PX);
            in->pressed = 0u;
            if (inside) {
                in->focused = 1u;
                if (sig_q) {
                    pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_INPUT_FOCUS,
                                   in->id, (int32_t)in->kbd_mode, 0, (void *)in);
                }
            }
            in->dirty = 1u;
            return 1;
        }
    }
    return 0;
}

static inline void pizza_input_draw(const PizzaAppCtx *ctx,
                                    const PizzaTheme *theme,
                                    PizzaDirtyRect *dirty,
                                    PizzaUiTextInput *in,
                                    int force) {
    PizzaRect inner, lbl_r, field_r;
    uint16_t bg, bd, fg;
    int32_t r;
    char masked[96];
    const char *show_txt;

    if (!ctx || !theme || !in) return;
    if (!force && !in->dirty) return;
    if (!pizza_rect_valid(in->rect)) {
        in->dirty = 0u;
        return;
    }

    r = (in->radius >= 0) ? in->radius : theme->radius;
    bg = in->pressed ? theme->surface_pressed : theme->surface;
    bd = in->focused ? theme->border_focus : theme->border;

    pizza_fb_fill_round_rect(&ctx->surf, in->rect.x, in->rect.y, in->rect.w, in->rect.h, r, bg);
    pizza_fb_draw_round_rect(&ctx->surf, in->rect.x, in->rect.y, in->rect.w, in->rect.h, r, bd);
    if (in->focused) {
        PizzaRect b2 = pizza_rect_inset(in->rect, pizza_insets_all(1));
        if (pizza_rect_valid(b2)) {
            pizza_fb_draw_round_rect(&ctx->surf, b2.x, b2.y, b2.w, b2.h, (r > 1) ? (r - 1) : 0, bd);
        }
    }

    inner = pizza_rect_inset(in->rect, in->padding);
    if (in->label && in->label[0] != '\0' && inner.h >= 46) {
        pizza_rect_split_top(inner, 18, 4, &lbl_r, &field_r);
        pizza_ui_draw_text_in_rect(ctx, lbl_r, pizza_insets_none(), in->label, theme->scale_small,
                                   PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER, theme->text_muted, bg);
    } else {
        field_r = inner;
    }

    if (in->buf && in->len > 0u) {
        if ((in->flags & PIZZA_INPUT_FLAG_PASSWORD) != 0u) {
            size_t g_cnt = pizza_utf8_glyph_count(in->buf);
            size_t i;
            if (g_cnt >= sizeof(masked)) g_cnt = sizeof(masked) - 1u;
            for (i = 0u; i < g_cnt; ++i) masked[i] = '*';
            masked[g_cnt] = '\0';
            show_txt = masked;
        } else {
            show_txt = in->buf;
        }
        fg = theme->text;
    } else {
        show_txt = in->placeholder ? in->placeholder : "";
        fg = theme->text_muted;
    }

    pizza_ui_draw_text_in_rect(ctx, field_r, pizza_insets_none(), show_txt, theme->scale_body,
                               PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER, fg, bg);

    pizza_dirty_add_rect(dirty, in->rect);
    in->dirty = 0u;
}

/* ============================================================================
 * 3. PizzaUiKeyboard — Teclado táctil serio (QWERTY / Símbolos / Numpad 4x4)
 * ============================================================================ */

#define PIZZA_KBD_EDIT_CAP  128u
#define PIZZA_KBD_MAX_KEYS  48u

typedef enum {
    PIZZA_SHIFT_OFF   = 0,
    PIZZA_SHIFT_ONCE  = 1, /* One-shot: se desactiva tras escribir 1 letra */
    PIZZA_SHIFT_CAPS  = 2  /* Bloqueo de mayúsculas */
} PizzaShiftMode;

typedef enum {
    PIZZA_KEY_CHAR      = 0,
    PIZZA_KEY_NTILDE    = 1, /* 'ñ' / 'Ñ' UTF-8 */
    PIZZA_KEY_SHIFT     = 2,
    PIZZA_KEY_BACKSPACE = 3,
    PIZZA_KEY_LAYOUT    = 4, /* Alterna ALPHA <-> SYMBOLS o ALPHA <-> NUMPAD */
    PIZZA_KEY_NUMPAD    = 5, /* Salta a/desde NUMPAD */
    PIZZA_KEY_SPACE     = 6,
    PIZZA_KEY_CLEAR     = 7,
    PIZZA_KEY_CANCEL    = 8,
    PIZZA_KEY_ENTER     = 9
} PizzaKeyKind;

typedef struct {
    PizzaRect rect;
    uint8_t   kind;
    char      ch;
    char      label[6];
    uint8_t   role; /* PizzaUiRole */
} PizzaKbdKey;

typedef struct {
    int32_t           id;
    PizzaRect         rect;
    PizzaRect         preview_rect;
    PizzaRect         keys_rect;
    PizzaRect         btn_clr_rect;
    PizzaRect         btn_cancel_rect;
    PizzaKbdKey       keys[PIZZA_KBD_MAX_KEYS];
    uint8_t           key_count;

    uint8_t           layout;       /* PizzaKbdLayout */
    uint8_t           shift_mode;   /* PizzaShiftMode */
    uint8_t           lock_numpad;  /* 1 = solo numérico */
    uint8_t           password_mode;
    uint8_t           visible;

    /* Buffer de edición seguro con soporte Cancel (no corrompe el campo si cancelás) */
    PizzaUiTextInput *target;
    int32_t           target_id;
    const char       *title;
    char              edit_buf[PIZZA_KBD_EDIT_CAP];
    size_t            edit_len;
    size_t            edit_max;

    /* Estado táctil sin zonas muertas + auto-repeat de Backspace */
    int16_t           pressed_idx;      /* -1 = ninguno, -2 = CLR, -3 = CANCEL */
    int16_t           last_drawn_press; /* Para redibujo mínimo de 1 tecla */
    uint8_t           touch_active;
    uint8_t           active_fid;       /* Dedo activo para key-rollover 2 pulgares */
    uint32_t          down_ms;
    uint32_t          last_rep_ms;
    uint32_t          last_shift_ms;

    uint8_t           full_dirty;
    uint8_t           preview_dirty;
    int16_t           dirty_key_a;
    int16_t           dirty_key_b;
} PizzaUiKeyboard;

static inline void pizza_kbd_build_keys(PizzaUiKeyboard *k);

static inline void pizza_kbd_init(PizzaUiKeyboard *k, int32_t id, PizzaRect rect) {
    if (!k) return;
    k->id = id;
    k->rect = rect;
    k->key_count = 0u;
    k->layout = (uint8_t)PIZZA_KBD_ALPHA;
    k->shift_mode = (uint8_t)PIZZA_SHIFT_OFF;
    k->lock_numpad = 0u;
    k->password_mode = 0u;
    k->visible = 0u;
    k->target = (PizzaUiTextInput *)0;
    k->target_id = 0;
    k->title = (const char *)0;
    k->edit_buf[0] = '\0';
    k->edit_len = 0u;
    k->edit_max = PIZZA_KBD_EDIT_CAP - 1u;
    k->pressed_idx = -1;
    k->last_drawn_press = -1;
    k->touch_active = 0u;
    k->active_fid = 0u;
    k->down_ms = 0u;
    k->last_rep_ms = 0u;
    k->last_shift_ms = 0u;
    k->full_dirty = 1u;
    k->preview_dirty = 1u;
    k->dirty_key_a = -1;
    k->dirty_key_b = -1;
    pizza_kbd_build_keys(k);
}

/* Calcula rectángulo recomendado del teclado en la zona inferior del viewport (sin tapar todo). */
static inline PizzaRect pizza_kbd_default_rect(PizzaRect viewport) {
    int32_t h = (viewport.h > viewport.w)
        ? ((viewport.h * 43) / 100)  /* Portrait 800x1280 -> ~550 px */
        : ((viewport.h * 58) / 100); /* Landscape 1280x800 -> ~464 px */
    if (h < 340) h = 340;
    if (h > viewport.h) h = viewport.h;
    return pizza_rect(viewport.x, viewport.y + viewport.h - h, viewport.w, h);
}

static inline void pizza_kbd_set_rect(PizzaUiKeyboard *k, PizzaRect rect) {
    if (!k) return;
    k->rect = rect;
    pizza_kbd_build_keys(k);
    k->full_dirty = 1u;
}

static inline void pizza_kbd_add_key(PizzaUiKeyboard *k,
                                     PizzaRect r,
                                     PizzaKeyKind kind,
                                     char ch,
                                     const char *lbl,
                                     PizzaUiRole role) {
    PizzaKbdKey *kk;
    if (!k || k->key_count >= (uint8_t)PIZZA_KBD_MAX_KEYS) return;
    kk = &k->keys[k->key_count++];
    kk->rect = r;
    kk->kind = (uint8_t)kind;
    kk->ch = ch;
    pizza_ui_cstr_copy(kk->label, sizeof(kk->label), lbl);
    kk->role = (uint8_t)role;
}

static inline char pizza_kbd_apply_shift_ascii(const PizzaUiKeyboard *k, char ch) {
    if (k && k->shift_mode != (uint8_t)PIZZA_SHIFT_OFF && ch >= 'a' && ch <= 'z') {
        return (char)(ch - ('a' - 'A'));
    }
    return ch;
}

static inline void pizza_kbd_build_keys(PizzaUiKeyboard *k) {
    PizzaRect inner, top_bar, top_rest, btn_pair;
    int32_t gap = 6;
    if (!k || !pizza_rect_valid(k->rect)) {
        if (k) k->key_count = 0u;
        return;
    }

    k->key_count = 0u;
    inner = pizza_rect_inset(k->rect, pizza_insets_all(10));
    pizza_rect_split_top(inner, 54, 8, &top_bar, &k->keys_rect);

    /* Barra superior de previsualización + botones [CLR] y [X] */
    pizza_rect_split_right(top_bar, 152, 8, &k->preview_rect, &btn_pair);
    pizza_rect_split_left(btn_pair, 72, 8, &k->btn_clr_rect, &k->btn_cancel_rect);
    (void)top_rest;

    if (k->layout == (uint8_t)PIZZA_KBD_NUMPAD) {
        static const char *const num_lbls[16] = {
            "7", "8", "9", "DEL",
            "4", "5", "6", "-",
            "1", "2", "3", ".",
            "ABC", "0", ":", "OK"
        };
        PizzaGrid g = pizza_grid_uniform(k->keys_rect, 4u, 4u, pizza_insets_none(), 8, 8);
        uint8_t r, c;
        for (r = 0u; r < 4u; ++r) {
            for (c = 0u; c < 4u; ++c) {
                uint8_t idx = (uint8_t)(r * 4u + c);
                PizzaRect cr = pizza_grid_cell(&g, c, r);
                if (idx == 3u) {
                    pizza_kbd_add_key(k, cr, PIZZA_KEY_BACKSPACE, 0, "DEL", PIZZA_ROLE_DANGER);
                } else if (idx == 12u) {
                    if (k->lock_numpad) {
                        pizza_kbd_add_key(k, cr, PIZZA_KEY_CLEAR, 0, "CLR", PIZZA_ROLE_SECONDARY);
                    } else {
                        pizza_kbd_add_key(k, cr, PIZZA_KEY_NUMPAD, 0, "ABC", PIZZA_ROLE_INFO);
                    }
                } else if (idx == 15u) {
                    pizza_kbd_add_key(k, cr, PIZZA_KEY_ENTER, 0, "OK", PIZZA_ROLE_SUCCESS);
                } else {
                    const char *l = num_lbls[idx];
                    pizza_kbd_add_key(k, cr, PIZZA_KEY_CHAR, l[0], l, PIZZA_ROLE_SURFACE);
                }
            }
        }
        return;
    }

    /* Layouts ALPHA (QWERTY español) y SYMBOLS: 5 filas por grilla */
    {
        static const char row0[10]       = { '1','2','3','4','5','6','7','8','9','0' };
        static const char row1_alpha[10] = { 'q','w','e','r','t','y','u','i','o','p' };
        static const char row2_alpha[9]  = { 'a','s','d','f','g','h','j','k','l' };
        static const char row3_alpha[7]  = { 'z','x','c','v','b','n','m' };

        static const char row1_sym[10]   = { '!','@','#','$','%','^','&','*','(',')' };
        static const char row2_sym[10]   = { '-','_','=','+','[',']','{','}','/','\\' };
        static const char row3_sym[7]    = { ':',';','\'','"','?','<','>' };

        static const int32_t w_row3[9]   = { 16, 10, 10, 10, 10, 10, 10, 10, 16 };
        static const int32_t w_row4[6]   = { 16, 12, 10, 34, 10, 18 };

        PizzaGrid rows_g = pizza_grid_uniform(k->keys_rect, 1u, 5u, pizza_insets_none(), 0, gap);
        int is_sym = (k->layout == (uint8_t)PIZZA_KBD_SYMBOLS) ? 1 : 0;
        uint8_t c;

        /* Fila 0: 1..0 */
        {
            PizzaGrid g0 = pizza_grid_uniform(pizza_grid_cell(&rows_g, 0u, 0u), 10u, 1u,
                                              pizza_insets_none(), gap, 0);
            for (c = 0u; c < 10u; ++c) {
                char lb[2]; lb[0] = row0[c]; lb[1] = '\0';
                pizza_kbd_add_key(k, pizza_grid_cell(&g0, c, 0u), PIZZA_KEY_CHAR,
                                  row0[c], lb, PIZZA_ROLE_SURFACE);
            }
        }
        /* Fila 1 */
        {
            PizzaGrid g1 = pizza_grid_uniform(pizza_grid_cell(&rows_g, 0u, 1u), 10u, 1u,
                                              pizza_insets_none(), gap, 0);
            for (c = 0u; c < 10u; ++c) {
                char raw = is_sym ? row1_sym[c] : pizza_kbd_apply_shift_ascii(k, row1_alpha[c]);
                char lb[2]; lb[0] = raw; lb[1] = '\0';
                pizza_kbd_add_key(k, pizza_grid_cell(&g1, c, 0u), PIZZA_KEY_CHAR,
                                  raw, lb, PIZZA_ROLE_SURFACE);
            }
        }
        /* Fila 2 */
        {
            PizzaGrid g2 = pizza_grid_uniform(pizza_grid_cell(&rows_g, 0u, 2u), 10u, 1u,
                                              pizza_insets_none(), gap, 0);
            if (is_sym) {
                for (c = 0u; c < 10u; ++c) {
                    char lb[2]; lb[0] = row2_sym[c]; lb[1] = '\0';
                    pizza_kbd_add_key(k, pizza_grid_cell(&g2, c, 0u), PIZZA_KEY_CHAR,
                                      row2_sym[c], lb, PIZZA_ROLE_SURFACE);
                }
            } else {
                for (c = 0u; c < 9u; ++c) {
                    char ch = pizza_kbd_apply_shift_ascii(k, row2_alpha[c]);
                    char lb[2]; lb[0] = ch; lb[1] = '\0';
                    pizza_kbd_add_key(k, pizza_grid_cell(&g2, c, 0u), PIZZA_KEY_CHAR,
                                      ch, lb, PIZZA_ROLE_SURFACE);
                }
                pizza_kbd_add_key(k, pizza_grid_cell(&g2, 9u, 0u), PIZZA_KEY_NTILDE, 0,
                                  (k->shift_mode != (uint8_t)PIZZA_SHIFT_OFF) ? "\xC3\x91" : "\xC3\xB1",
                                  PIZZA_ROLE_SURFACE);
            }
        }
        /* Fila 3: [Shift/123] + 7 teclas + [DEL] */
        {
            PizzaGrid g3 = pizza_grid_weighted(pizza_grid_cell(&rows_g, 0u, 3u),
                                               w_row3, 9u, (const int32_t *)0, 1u,
                                               pizza_insets_none(), gap, 0);
            if (is_sym) {
                pizza_kbd_add_key(k, pizza_grid_cell(&g3, 0u, 0u), PIZZA_KEY_CHAR,
                                  '~', "~", PIZZA_ROLE_SECONDARY);
            } else {
                const char *sl = (k->shift_mode == (uint8_t)PIZZA_SHIFT_CAPS) ? "CAPS"
                               : ((k->shift_mode == (uint8_t)PIZZA_SHIFT_ONCE) ? "SHF" : "\xE2\x86\x91");
                PizzaUiRole sr = (k->shift_mode == (uint8_t)PIZZA_SHIFT_CAPS) ? PIZZA_ROLE_WARNING
                               : ((k->shift_mode == (uint8_t)PIZZA_SHIFT_ONCE) ? PIZZA_ROLE_PRIMARY
                                                                               : PIZZA_ROLE_SECONDARY);
                pizza_kbd_add_key(k, pizza_grid_cell(&g3, 0u, 0u), PIZZA_KEY_SHIFT, 0, sl, sr);
            }
            for (c = 0u; c < 7u; ++c) {
                char ch = is_sym ? row3_sym[c] : pizza_kbd_apply_shift_ascii(k, row3_alpha[c]);
                char lb[2]; lb[0] = ch; lb[1] = '\0';
                pizza_kbd_add_key(k, pizza_grid_cell(&g3, (uint8_t)(c + 1u), 0u), PIZZA_KEY_CHAR,
                                  ch, lb, PIZZA_ROLE_SURFACE);
            }
            pizza_kbd_add_key(k, pizza_grid_cell(&g3, 8u, 0u), PIZZA_KEY_BACKSPACE, 0,
                              "DEL", PIZZA_ROLE_DANGER);
        }
        /* Fila 4: [?123/ABC] [123] [,] [ESPACIO] [.] [OK] */
        {
            PizzaGrid g4 = pizza_grid_weighted(pizza_grid_cell(&rows_g, 0u, 4u),
                                               w_row4, 6u, (const int32_t *)0, 1u,
                                               pizza_insets_none(), gap, 0);
            pizza_kbd_add_key(k, pizza_grid_cell(&g4, 0u, 0u), PIZZA_KEY_LAYOUT, 0,
                              is_sym ? "ABC" : "?#!", PIZZA_ROLE_INFO);
            pizza_kbd_add_key(k, pizza_grid_cell(&g4, 1u, 0u), PIZZA_KEY_NUMPAD, 0,
                              "123", PIZZA_ROLE_SECONDARY);
            pizza_kbd_add_key(k, pizza_grid_cell(&g4, 2u, 0u), PIZZA_KEY_CHAR,
                              is_sym ? '|' : ',', is_sym ? "|" : ",", PIZZA_ROLE_SURFACE);
            pizza_kbd_add_key(k, pizza_grid_cell(&g4, 3u, 0u), PIZZA_KEY_SPACE,
                              ' ', "ESPACIO", PIZZA_ROLE_SURFACE);
            pizza_kbd_add_key(k, pizza_grid_cell(&g4, 4u, 0u), PIZZA_KEY_CHAR,
                              '.', ".", PIZZA_ROLE_SURFACE);
            pizza_kbd_add_key(k, pizza_grid_cell(&g4, 5u, 0u), PIZZA_KEY_ENTER, 0,
                              "OK", PIZZA_ROLE_SUCCESS);
        }
    }
}

/* Abre el teclado acoplado a un `PizzaUiTextInput` (copia su contenido al buffer de edición). */
static inline void pizza_kbd_open_for_input(PizzaUiKeyboard *k, PizzaUiTextInput *in) {
    if (!k || !in) return;
    k->target = in;
    k->target_id = in->id;
    k->title = in->label ? in->label : in->placeholder;
    k->lock_numpad = ((in->flags & PIZZA_INPUT_FLAG_NUM_ONLY) != 0u) ? 1u : 0u;
    k->password_mode = ((in->flags & PIZZA_INPUT_FLAG_PASSWORD) != 0u) ? 1u : 0u;
    k->layout = k->lock_numpad ? (uint8_t)PIZZA_KBD_NUMPAD : in->kbd_mode;
    k->shift_mode = (uint8_t)PIZZA_SHIFT_OFF;
    k->edit_max = (in->cap > 1u && in->cap - 1u < (PIZZA_KBD_EDIT_CAP - 1u))
        ? (in->cap - 1u) : (PIZZA_KBD_EDIT_CAP - 1u);
    pizza_ui_cstr_copy(k->edit_buf, sizeof(k->edit_buf), in->buf ? in->buf : "");
    k->edit_len = pizza_strlen(k->edit_buf);
    k->visible = 1u;
    k->pressed_idx = -1;
    k->touch_active = 0u;
    k->active_fid = 0u;
    in->focused = 1u;
    in->dirty = 1u;
    pizza_kbd_build_keys(k);
    k->full_dirty = 1u;
    k->preview_dirty = 1u;
}

static inline void pizza_kbd_close(PizzaUiKeyboard *k) {
    if (!k) return;
    if (k->target) {
        k->target->focused = 0u;
        k->target->dirty = 1u;
    }
    k->visible = 0u;
    k->pressed_idx = -1;
    k->touch_active = 0u;
    k->active_fid = 0u;
    k->target = (PizzaUiTextInput *)0;
}

/* Hit-test SIN ZONAS MUERTAS: si cae en un gap dentro de `keys_rect`, elige la tecla más cercana. */
static inline int16_t pizza_kbd_hit_test(const PizzaUiKeyboard *k, int32_t tx, int32_t ty) {
    uint8_t i;
    int16_t best_idx = -1;
    int32_t best_d2 = 0x7FFFFFFF;
    if (!k || !k->visible) return -1;
    if (pizza_rect_contains_slop(k->btn_clr_rect, tx, ty, 4)) return -2;
    if (pizza_rect_contains_slop(k->btn_cancel_rect, tx, ty, 4)) return -3;
    if (!pizza_rect_contains(k->keys_rect, tx, ty)) return -1;

    /* 1) Coincidencia directa */
    for (i = 0u; i < k->key_count; ++i) {
        if (pizza_rect_contains(k->keys[i].rect, tx, ty)) {
            return (int16_t)i;
        }
    }
    /* 2) Si cayó justo en un gap, elegir la tecla cuyo borde está más cerca */
    for (i = 0u; i < k->key_count; ++i) {
        PizzaRect r = k->keys[i].rect;
        int32_t cx = (tx < r.x) ? r.x : ((tx >= r.x + r.w) ? (r.x + r.w - 1) : tx);
        int32_t cy = (ty < r.y) ? r.y : ((ty >= r.y + r.h) ? (r.y + r.h - 1) : ty);
        int32_t dx = tx - cx;
        int32_t dy = ty - cy;
        int32_t d2 = dx * dx + dy * dy;
        if (d2 < best_d2) {
            best_d2 = d2;
            best_idx = (int16_t)i;
        }
    }
    return best_idx;
}

static inline void pizza_kbd_commit_key(PizzaUiKeyboard *k,
                                        int16_t idx,
                                        uint32_t now_ms,
                                        PizzaUiSignalQueue *sig_q) {
    if (!k) return;
    if (idx == -2) { /* CLR */
        if (k->edit_len > 0u) {
            k->edit_buf[0] = '\0';
            k->edit_len = 0u;
            k->preview_dirty = 1u;
        }
        return;
    }
    if (idx == -3) { /* CANCEL */
        int32_t tid = k->target_id;
        pizza_kbd_close(k);
        if (sig_q) {
            pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_KBD_CANCEL, tid, 0, 0, (void *)k);
        }
        return;
    }
    if (idx < 0 || (uint8_t)idx >= k->key_count) return;

    {
        const PizzaKbdKey *kk = &k->keys[idx];
        switch ((PizzaKeyKind)kk->kind) {
            case PIZZA_KEY_CHAR:
            case PIZZA_KEY_SPACE:
                if (pizza_utf8_push_ascii(k->edit_buf, k->edit_max + 1u, &k->edit_len, kk->ch)) {
                    k->preview_dirty = 1u;
                    if (sig_q) {
                        pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_KBD_KEY, k->target_id,
                                       (int32_t)(uint8_t)kk->ch, (int32_t)k->edit_len, (void *)k);
                    }
                    if (k->shift_mode == (uint8_t)PIZZA_SHIFT_ONCE &&
                        k->layout == (uint8_t)PIZZA_KBD_ALPHA) {
                        k->shift_mode = (uint8_t)PIZZA_SHIFT_OFF;
                        pizza_kbd_build_keys(k);
                        k->full_dirty = 1u;
                    }
                }
                break;

            case PIZZA_KEY_NTILDE:
                {
                    const char *nt = (k->shift_mode != (uint8_t)PIZZA_SHIFT_OFF)
                        ? "\xC3\x91" : "\xC3\xB1";
                    if (pizza_utf8_push_str(k->edit_buf, k->edit_max + 1u, &k->edit_len, nt)) {
                        k->preview_dirty = 1u;
                        if (k->shift_mode == (uint8_t)PIZZA_SHIFT_ONCE) {
                            k->shift_mode = (uint8_t)PIZZA_SHIFT_OFF;
                            pizza_kbd_build_keys(k);
                            k->full_dirty = 1u;
                        }
                    }
                }
                break;

            case PIZZA_KEY_BACKSPACE:
                if (pizza_utf8_pop_char(k->edit_buf, &k->edit_len)) {
                    k->preview_dirty = 1u;
                }
                break;

            case PIZZA_KEY_SHIFT:
                if (k->shift_mode == (uint8_t)PIZZA_SHIFT_OFF) {
                    k->shift_mode = (uint8_t)PIZZA_SHIFT_ONCE;
                    k->last_shift_ms = now_ms;
                } else if (k->shift_mode == (uint8_t)PIZZA_SHIFT_ONCE) {
                    /* Segundo toque (o mantenido) activa CAPS LOCK */
                    k->shift_mode = (uint8_t)PIZZA_SHIFT_CAPS;
                } else {
                    k->shift_mode = (uint8_t)PIZZA_SHIFT_OFF;
                }
                pizza_kbd_build_keys(k);
                k->full_dirty = 1u;
                break;

            case PIZZA_KEY_LAYOUT:
                k->layout = (k->layout == (uint8_t)PIZZA_KBD_SYMBOLS)
                    ? (uint8_t)PIZZA_KBD_ALPHA : (uint8_t)PIZZA_KBD_SYMBOLS;
                k->shift_mode = (uint8_t)PIZZA_SHIFT_OFF;
                pizza_kbd_build_keys(k);
                k->full_dirty = 1u;
                break;

            case PIZZA_KEY_NUMPAD:
                k->layout = (k->layout == (uint8_t)PIZZA_KBD_NUMPAD)
                    ? (uint8_t)PIZZA_KBD_ALPHA : (uint8_t)PIZZA_KBD_NUMPAD;
                k->shift_mode = (uint8_t)PIZZA_SHIFT_OFF;
                pizza_kbd_build_keys(k);
                k->full_dirty = 1u;
                break;

            case PIZZA_KEY_CLEAR:
                if (k->edit_len > 0u) {
                    k->edit_buf[0] = '\0';
                    k->edit_len = 0u;
                    k->preview_dirty = 1u;
                }
                break;

            case PIZZA_KEY_ENTER:
                {
                    int32_t tid = k->target_id;
                    PizzaUiTextInput *tgt = k->target;
                    if (tgt) {
                        pizza_input_set_text(tgt, k->edit_buf);
                    }
                    pizza_kbd_close(k);
                    if (sig_q) {
                        pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_KBD_SUBMIT, tid,
                                       (int32_t)k->edit_len, 0,
                                       (void *)(tgt ? tgt->buf : k->edit_buf));
                    }
                }
                break;

            case PIZZA_KEY_CANCEL:
                {
                    int32_t tid = k->target_id;
                    pizza_kbd_close(k);
                    if (sig_q) {
                        pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_KBD_CANCEL, tid, 0, 0, (void *)k);
                    }
                }
                break;
            default:
                break;
        }
    }
}

/* Maneja toques (release-to-commit + slide-to-correct) y también teclas físicas COM4. */
static inline int pizza_kbd_handle_input(PizzaUiKeyboard *k,
                                         const PizzaInputEvent *ev,
                                         uint32_t now_ms,
                                         PizzaUiSignalQueue *sig_q) {
    if (!k || !ev || !k->visible) return 0;

    if (ev->kind == PIZZA_INPUT_KEY_BYTE) {
        uint8_t b = (uint8_t)(ev->key & 0xFFu);
        if (b == 27u) { /* ESC -> Cancel */
            pizza_kbd_commit_key(k, -3, now_ms, sig_q);
            return 1;
        }
        if (b == '\r' || b == '\n') {
            int32_t tid = k->target_id;
            PizzaUiTextInput *tgt = k->target;
            if (tgt) pizza_input_set_text(tgt, k->edit_buf);
            pizza_kbd_close(k);
            if (sig_q) {
                pizza_sig_emit(sig_q, (uint16_t)PIZZA_SIG_KBD_SUBMIT, tid,
                               (int32_t)k->edit_len, 0,
                               (void *)(tgt ? tgt->buf : k->edit_buf));
            }
            return 1;
        }
        if (b == 0x08u || b == 0x7Fu) {
            if (pizza_utf8_pop_char(k->edit_buf, &k->edit_len)) k->preview_dirty = 1u;
            return 1;
        }
        if (b >= 0x20u && b <= 0x7Eu) {
            if (pizza_utf8_push_ascii(k->edit_buf, k->edit_max + 1u, &k->edit_len, (char)b)) {
                k->preview_dirty = 1u;
            }
            return 1;
        }
        return 0;
    }

    if (ev->kind == PIZZA_INPUT_TOUCH_DOWN) {
        uint8_t fid = (uint8_t)(ev->flags & 0xFFu);
        if (pizza_rect_contains(k->rect, ev->x, ev->y)) {
            int16_t hit;
            /* Key rollover: si otro dedo cae sobre una nueva tecla mientras la anterior sigue
             * pulsada, confirmar la tecla anterior de inmediato y transferir el foco al dedo 2. */
            if (k->touch_active && fid != k->active_fid && k->pressed_idx != -1) {
                int16_t prev_hit = k->pressed_idx;
                int is_del_repeated = (prev_hit >= 0 && (uint8_t)prev_hit < k->key_count &&
                                       k->keys[prev_hit].kind == (uint8_t)PIZZA_KEY_BACKSPACE &&
                                       (uint32_t)(now_ms - k->down_ms) >= PIZZA_TOUCH_REPEAT_DELAY_MS)
                                      ? 1 : 0;
                k->dirty_key_a = prev_hit;
                k->pressed_idx = -1;
                if (!is_del_repeated) {
                    pizza_kbd_commit_key(k, prev_hit, now_ms, sig_q);
                }
                if (!k->visible) {
                    return 1;
                }
            }
            hit = pizza_kbd_hit_test(k, ev->x, ev->y);
            k->touch_active = 1u;
            k->active_fid = fid;
            k->down_ms = now_ms;
            k->last_rep_ms = now_ms;
            if (hit != k->pressed_idx) {
                if (k->dirty_key_a == -1) k->dirty_key_a = k->pressed_idx;
                k->dirty_key_b = hit;
                k->pressed_idx = hit;
            }
            return 1;
        }
        /* Tocar fuera del teclado cuando está abierto no atraviesa a la capa inferior */
        return 1;
    } else if (ev->kind == PIZZA_INPUT_TOUCH_MOVE) {
        uint8_t fid = (uint8_t)(ev->flags & 0xFFu);
        if (k->touch_active && fid == k->active_fid) {
            int16_t hit = pizza_kbd_hit_test(k, ev->x, ev->y);
            if (hit != k->pressed_idx) {
                k->dirty_key_a = k->pressed_idx;
                k->dirty_key_b = hit;
                k->pressed_idx = hit;
                k->down_ms = now_ms;
                k->last_rep_ms = now_ms;
            }
            return 1;
        }
    } else if (ev->kind == PIZZA_INPUT_TOUCH_UP) {
        uint8_t fid = (uint8_t)(ev->flags & 0xFFu);
        if (k->touch_active && fid == k->active_fid) {
            int16_t hit = k->pressed_idx;
            k->touch_active = 0u;
            k->dirty_key_a = k->pressed_idx;
            k->dirty_key_b = -1;
            k->pressed_idx = -1;
            if (hit != -1) {
                /* Si DEL ya auto-repitió al mantener pulsado, no borrar una vez extra al soltar */
                int is_del_repeated = (hit >= 0 && (uint8_t)hit < k->key_count &&
                                       k->keys[hit].kind == (uint8_t)PIZZA_KEY_BACKSPACE &&
                                       (uint32_t)(now_ms - k->down_ms) >= PIZZA_TOUCH_REPEAT_DELAY_MS)
                                      ? 1 : 0;
                if (!is_del_repeated) {
                    pizza_kbd_commit_key(k, hit, now_ms, sig_q);
                }
            }
            return 1;
        }
    }
    return 0;
}

/* Auto-repeat fluido para `DEL` (y long-press Shift -> CAPS). Llamar en el loop principal. */
static inline void pizza_kbd_tick(PizzaUiKeyboard *k, uint32_t now_ms, PizzaUiSignalQueue *sig_q) {
    (void)sig_q;
    if (!k || !k->visible || !k->touch_active || k->pressed_idx < 0) return;
    if ((uint8_t)k->pressed_idx >= k->key_count) return;
    {
        uint8_t kind = k->keys[k->pressed_idx].kind;
        if (kind == (uint8_t)PIZZA_KEY_BACKSPACE) {
            if ((uint32_t)(now_ms - k->down_ms) >= PIZZA_TOUCH_REPEAT_DELAY_MS &&
                (uint32_t)(now_ms - k->last_rep_ms) >= PIZZA_TOUCH_REPEAT_RATE_MS) {
                k->last_rep_ms = now_ms;
                if (pizza_utf8_pop_char(k->edit_buf, &k->edit_len)) {
                    k->preview_dirty = 1u;
                }
            }
        } else if (kind == (uint8_t)PIZZA_KEY_SHIFT &&
                   k->shift_mode != (uint8_t)PIZZA_SHIFT_CAPS &&
                   (uint32_t)(now_ms - k->down_ms) >= PIZZA_TOUCH_LONG_PRESS_MS) {
            k->shift_mode = (uint8_t)PIZZA_SHIFT_CAPS;
            k->pressed_idx = -1;
            k->touch_active = 0u;
            pizza_kbd_build_keys(k);
            k->full_dirty = 1u;
        }
    }
}

static inline void pizza_kbd_draw_single_key(const PizzaAppCtx *ctx,
                                             const PizzaTheme *theme,
                                             PizzaDirtyRect *dirty,
                                             const PizzaUiKeyboard *k,
                                             int16_t idx) {
    uint16_t bg, fg, bd;
    int pressed;
    int32_t r = 8;
    PizzaRect kr;
    const char *lbl;
    PizzaUiRole role;

    if (!ctx || !theme || !k) return;
    if (idx == -2) {
        kr = k->btn_clr_rect;
        lbl = "CLR";
        role = PIZZA_ROLE_SECONDARY;
        pressed = (k->pressed_idx == -2) ? 1 : 0;
    } else if (idx == -3) {
        kr = k->btn_cancel_rect;
        lbl = "ESC";
        role = PIZZA_ROLE_DANGER;
        pressed = (k->pressed_idx == -3) ? 1 : 0;
    } else if (idx >= 0 && (uint8_t)idx < k->key_count) {
        kr = k->keys[idx].rect;
        lbl = k->keys[idx].label;
        role = (PizzaUiRole)k->keys[idx].role;
        pressed = (k->pressed_idx == idx) ? 1 : 0;
    } else {
        return;
    }
    if (!pizza_rect_valid(kr)) return;

    pizza_theme_resolve_role(theme, role, pressed, pressed, 0, &bg, &fg, &bd);
    if (pressed) {
        bg = theme->primary;
        fg = theme->text_on_accent;
        bd = theme->border_focus;
    }
    pizza_fb_fill_round_rect(&ctx->surf, kr.x, kr.y, kr.w, kr.h, r, bg);
    pizza_fb_draw_round_rect(&ctx->surf, kr.x, kr.y, kr.w, kr.h, r, bd);
    if (lbl && lbl[0] != '\0') {
        size_t g_cnt = pizza_utf8_glyph_count(lbl);
        int32_t max_sc = (g_cnt <= 1u) ? 3 : 2;
        int32_t sc = pizza_font_fit_scale(kr.w - 8, kr.h - 8, g_cnt, 1, max_sc);
        pizza_ui_draw_text_in_rect(ctx, kr, pizza_insets_xy(4, 2), lbl, sc,
                                   PIZZA_ALIGN_CENTER, PIZZA_ALIGN_CENTER, fg, bg);
    }
    pizza_dirty_add_rect(dirty, kr);
}

static inline void pizza_kbd_draw_preview(const PizzaAppCtx *ctx,
                                          const PizzaTheme *theme,
                                          PizzaDirtyRect *dirty,
                                          const PizzaUiKeyboard *k) {
    char disp[96];
    char cnt_str[16];
    PizzaStrBuf sb;
    PizzaRect inner, left_r, cnt_r;

    if (!ctx || !theme || !k || !pizza_rect_valid(k->preview_rect)) return;
    pizza_fb_fill_round_rect(&ctx->surf, k->preview_rect.x, k->preview_rect.y,
                             k->preview_rect.w, k->preview_rect.h, 8, theme->bg);
    pizza_fb_draw_round_rect(&ctx->surf, k->preview_rect.x, k->preview_rect.y,
                             k->preview_rect.w, k->preview_rect.h, 8, theme->border_focus);

    inner = pizza_rect_inset(k->preview_rect, pizza_insets_xy(10, 4));
    pizza_sb_init(&sb, cnt_str, sizeof(cnt_str));
    pizza_sb_u32(&sb, (uint32_t)pizza_utf8_glyph_count(k->edit_buf));
    pizza_sb_char(&sb, '/');
    pizza_sb_u32(&sb, (uint32_t)k->edit_max);
    pizza_rect_split_right(inner, 78, 6, &left_r, &cnt_r);

    pizza_ui_draw_text_in_rect(ctx, cnt_r, pizza_insets_none(), cnt_str, theme->scale_small,
                               PIZZA_ALIGN_END, PIZZA_ALIGN_CENTER, theme->text_muted, theme->bg);

    pizza_sb_init(&sb, disp, sizeof(disp));
    if (k->password_mode) {
        size_t g_cnt = pizza_utf8_glyph_count(k->edit_buf);
        size_t i;
        for (i = 0u; i < g_cnt; ++i) pizza_sb_char(&sb, '*');
    } else {
        /* Si el texto supera lo visible, mostrar la cola más reciente (cursor siempre visible) */
        size_t max_g = pizza_font_max_chars(left_r.w, theme->scale_body);
        size_t tot_g = pizza_utf8_glyph_count(k->edit_buf);
        if (max_g > 2u && tot_g + 1u > max_g) {
            size_t skip = (tot_g + 1u) - max_g;
            const char *p = k->edit_buf;
            while (*p != '\0' && skip > 0u) {
                ++p;
                while (((uint8_t)*p & 0xC0u) == 0x80u) ++p;
                --skip;
            }
            pizza_sb_str(&sb, p);
        } else {
            pizza_sb_str(&sb, k->edit_buf);
        }
    }
    pizza_sb_char(&sb, '_');
    pizza_ui_draw_text_in_rect(ctx, left_r, pizza_insets_none(), disp, theme->scale_body,
                               PIZZA_ALIGN_START, PIZZA_ALIGN_CENTER, theme->text, theme->bg);
    pizza_dirty_add_rect(dirty, k->preview_rect);
}

static inline void pizza_kbd_draw(const PizzaAppCtx *ctx,
                                  const PizzaTheme *theme,
                                  PizzaDirtyRect *dirty,
                                  PizzaUiKeyboard *k,
                                  int force) {
    uint8_t i;
    if (!ctx || !theme || !k || !k->visible) return;
    if (!pizza_rect_valid(k->rect)) return;

    if (force || k->full_dirty) {
        pizza_fb_fill_round_rect(&ctx->surf, k->rect.x, k->rect.y, k->rect.w, k->rect.h,
                                 theme->radius, theme->modal_bg);
        pizza_fb_draw_round_rect(&ctx->surf, k->rect.x, k->rect.y, k->rect.w, k->rect.h,
                                 theme->radius, theme->border_focus);
        pizza_kbd_draw_preview(ctx, theme, dirty, k);
        pizza_kbd_draw_single_key(ctx, theme, dirty, k, -2);
        pizza_kbd_draw_single_key(ctx, theme, dirty, k, -3);
        for (i = 0u; i < k->key_count; ++i) {
            pizza_kbd_draw_single_key(ctx, theme, dirty, k, (int16_t)i);
        }
        pizza_dirty_add_rect(dirty, k->rect);
        k->full_dirty = 0u;
        k->preview_dirty = 0u;
        k->dirty_key_a = -1;
        k->dirty_key_b = -1;
        return;
    }

    /* Redibujo parcial ultrarrápido: solo barra de preview y las 1-2 teclas que cambiaron */
    if (k->preview_dirty) {
        pizza_kbd_draw_preview(ctx, theme, dirty, k);
        k->preview_dirty = 0u;
    }
    if (k->dirty_key_a != -1) {
        pizza_kbd_draw_single_key(ctx, theme, dirty, k, k->dirty_key_a);
        k->dirty_key_a = -1;
    }
    if (k->dirty_key_b != -1) {
        pizza_kbd_draw_single_key(ctx, theme, dirty, k, k->dirty_key_b);
        k->dirty_key_b = -1;
    }
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_UI_KEYBOARD_H */
