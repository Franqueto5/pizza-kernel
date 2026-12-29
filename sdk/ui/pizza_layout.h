/*
 * pizza_layout.h — Geometría 2D, padding configurable, grillas acotadas anidadas
 *                  y sistema de capas Z para `/bin` (Fase 35).
 *
 * Garantía central ("presupuesto estricto"):
 *   - Toda grilla (`PizzaGrid`) vive dentro de un `PizzaRect` contenedor.
 *   - Ninguna celda, span ni sub-grilla anidada puede superar jamás el espacio
 *     total disponible: si los tracks fijos o gaps superan el contenedor, el solver
 *     los recorta/escala proporcionalmente de forma determinista (32-bit, 0 heap).
 *   - Las capas Z (`PizzaLayerStack`) viven estrictamente recortadas al viewport
 *     de pantalla y rutean el toque de arriba hacia abajo respetando modales.
 */

#ifndef PIZZA_UI_LAYOUT_H
#define PIZZA_UI_LAYOUT_H

#include "pizza_theme.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * 1. Rectángulos (`PizzaRect`) y Padding configurable (`PizzaInsets`)
 * ============================================================================ */

typedef struct {
    int32_t x;
    int32_t y;
    int32_t w;
    int32_t h;
} PizzaRect;

typedef struct {
    int32_t top;
    int32_t right;
    int32_t bottom;
    int32_t left;
} PizzaInsets;

typedef enum {
    PIZZA_ALIGN_START  = 0, /* Izquierda / Arriba */
    PIZZA_ALIGN_CENTER = 1, /* Centro */
    PIZZA_ALIGN_END    = 2  /* Derecha / Abajo */
} PizzaAlign;

static inline PizzaRect pizza_rect(int32_t x, int32_t y, int32_t w, int32_t h) {
    PizzaRect r;
    r.x = x;
    r.y = y;
    r.w = (w > 0) ? w : 0;
    r.h = (h > 0) ? h : 0;
    return r;
}

static inline PizzaRect pizza_rect_empty(void) {
    return pizza_rect(0, 0, 0, 0);
}

static inline int pizza_rect_valid(PizzaRect r) {
    return (r.w > 0 && r.h > 0) ? 1 : 0;
}

static inline int pizza_rect_contains(PizzaRect r, int32_t px, int32_t py) {
    return (r.w > 0 && r.h > 0 &&
            px >= r.x && px < (r.x + r.w) &&
            py >= r.y && py < (r.y + r.h)) ? 1 : 0;
}

static inline int pizza_rect_contains_slop(PizzaRect r, int32_t px, int32_t py, int32_t slop) {
    if (slop < 0) slop = 0;
    return (r.w > 0 && r.h > 0 &&
            px >= (r.x - slop) && px < (r.x + r.w + slop) &&
            py >= (r.y - slop) && py < (r.y + r.h + slop)) ? 1 : 0;
}

static inline PizzaRect pizza_rect_intersect(PizzaRect a, PizzaRect b) {
    int32_t x0 = (a.x > b.x) ? a.x : b.x;
    int32_t y0 = (a.y > b.y) ? a.y : b.y;
    int32_t ax1 = a.x + a.w;
    int32_t ay1 = a.y + a.h;
    int32_t bx1 = b.x + b.w;
    int32_t by1 = b.y + b.h;
    int32_t x1 = (ax1 < bx1) ? ax1 : bx1;
    int32_t y1 = (ay1 < by1) ? ay1 : by1;
    if (x1 <= x0 || y1 <= y0) return pizza_rect_empty();
    return pizza_rect(x0, y0, x1 - x0, y1 - y0);
}

static inline PizzaClipRect pizza_rect_to_clip(PizzaRect r) {
    return pizza_clip_make(r.x, r.y, r.w, r.h);
}

static inline void pizza_dirty_add_rect(PizzaDirtyRect *d, PizzaRect r) {
    if (d && r.w > 0 && r.h > 0) {
        pizza_dirty_add(d, r.x, r.y, r.w, r.h);
    }
}

static inline PizzaRect pizza_rect_expand(PizzaRect r, int32_t m) {
    return pizza_rect(r.x - m, r.y - m, r.w + 2 * m, r.h + 2 * m);
}

static inline PizzaInsets pizza_insets_none(void) {
    PizzaInsets i = { 0, 0, 0, 0 };
    return i;
}

static inline PizzaInsets pizza_insets_all(int32_t p) {
    PizzaInsets i;
    if (p < 0) p = 0;
    i.top = p; i.right = p; i.bottom = p; i.left = p;
    return i;
}

static inline PizzaInsets pizza_insets_xy(int32_t px, int32_t py) {
    PizzaInsets i;
    if (px < 0) px = 0;
    if (py < 0) py = 0;
    i.top = py; i.right = px; i.bottom = py; i.left = px;
    return i;
}

static inline PizzaInsets pizza_insets_trbl(int32_t top, int32_t right,
                                            int32_t bottom, int32_t left) {
    PizzaInsets i;
    i.top    = (top > 0)    ? top    : 0;
    i.right  = (right > 0)  ? right  : 0;
    i.bottom = (bottom > 0) ? bottom : 0;
    i.left   = (left > 0)   ? left   : 0;
    return i;
}

/* Aplica padding interno garantizando que el resultado nunca salga ni sea negativo. */
static inline PizzaRect pizza_rect_inset(PizzaRect r, PizzaInsets ins) {
    int32_t nx, ny, nw, nh;
    if (r.w <= 0 || r.h <= 0) return pizza_rect_empty();
    if (ins.left < 0) ins.left = 0;
    if (ins.right < 0) ins.right = 0;
    if (ins.top < 0) ins.top = 0;
    if (ins.bottom < 0) ins.bottom = 0;
    nw = r.w - ins.left - ins.right;
    nh = r.h - ins.top - ins.bottom;
    if (nw <= 0 || nh <= 0) {
        return pizza_rect(r.x + r.w / 2, r.y + r.h / 2, 0, 0);
    }
    nx = r.x + ins.left;
    ny = r.y + ins.top;
    return pizza_rect(nx, ny, nw, nh);
}

/* Alinea un rectángulo de tamaño (cw, ch) dentro de `outer`, recortado si excede `outer`. */
static inline PizzaRect pizza_rect_align(PizzaRect outer, int32_t cw, int32_t ch,
                                         PizzaAlign h_align, PizzaAlign v_align) {
    int32_t x, y;
    if (outer.w <= 0 || outer.h <= 0) return pizza_rect_empty();
    if (cw < 0) cw = 0;
    if (ch < 0) ch = 0;
    if (cw > outer.w) cw = outer.w;
    if (ch > outer.h) ch = outer.h;

    if (h_align == PIZZA_ALIGN_CENTER)      x = outer.x + (outer.w - cw) / 2;
    else if (h_align == PIZZA_ALIGN_END)    x = outer.x + outer.w - cw;
    else                                    x = outer.x;

    if (v_align == PIZZA_ALIGN_CENTER)      y = outer.y + (outer.h - ch) / 2;
    else if (v_align == PIZZA_ALIGN_END)    y = outer.y + outer.h - ch;
    else                                    y = outer.y;

    return pizza_rect(x, y, cw, ch);
}

/* Particiones rápidas acotadas (nunca exceden `parent`). */
static inline void pizza_rect_split_top(PizzaRect parent, int32_t top_h, int32_t gap,
                                        PizzaRect *out_top, PizzaRect *out_rest) {
    int32_t g, rest_h;
    if (top_h < 0) top_h = 0;
    if (top_h > parent.h) top_h = parent.h;
    g = (gap > 0) ? gap : 0;
    if (top_h + g > parent.h) g = parent.h - top_h;
    rest_h = parent.h - top_h - g;
    if (out_top)  *out_top  = pizza_rect(parent.x, parent.y, parent.w, top_h);
    if (out_rest) *out_rest = pizza_rect(parent.x, parent.y + top_h + g, parent.w, rest_h);
}

static inline void pizza_rect_split_bottom(PizzaRect parent, int32_t bot_h, int32_t gap,
                                           PizzaRect *out_rest, PizzaRect *out_bot) {
    int32_t g, rest_h;
    if (bot_h < 0) bot_h = 0;
    if (bot_h > parent.h) bot_h = parent.h;
    g = (gap > 0) ? gap : 0;
    if (bot_h + g > parent.h) g = parent.h - bot_h;
    rest_h = parent.h - bot_h - g;
    if (out_rest) *out_rest = pizza_rect(parent.x, parent.y, parent.w, rest_h);
    if (out_bot)  *out_bot  = pizza_rect(parent.x, parent.y + rest_h + g, parent.w, bot_h);
}

static inline void pizza_rect_split_left(PizzaRect parent, int32_t left_w, int32_t gap,
                                         PizzaRect *out_left, PizzaRect *out_rest) {
    int32_t g, rest_w;
    if (left_w < 0) left_w = 0;
    if (left_w > parent.w) left_w = parent.w;
    g = (gap > 0) ? gap : 0;
    if (left_w + g > parent.w) g = parent.w - left_w;
    rest_w = parent.w - left_w - g;
    if (out_left) *out_left = pizza_rect(parent.x, parent.y, left_w, parent.h);
    if (out_rest) *out_rest = pizza_rect(parent.x + left_w + g, parent.y, rest_w, parent.h);
}

static inline void pizza_rect_split_right(PizzaRect parent, int32_t right_w, int32_t gap,
                                          PizzaRect *out_rest, PizzaRect *out_right) {
    int32_t g, rest_w;
    if (right_w < 0) right_w = 0;
    if (right_w > parent.w) right_w = parent.w;
    g = (gap > 0) ? gap : 0;
    if (right_w + g > parent.w) g = parent.w - right_w;
    rest_w = parent.w - right_w - g;
    if (out_rest)  *out_rest  = pizza_rect(parent.x, parent.y, rest_w, parent.h);
    if (out_right) *out_right = pizza_rect(parent.x + rest_w + g, parent.y, right_w, parent.h);
}

/* ============================================================================
 * 2. Motor de Grillas Acotadas (`PizzaGrid`) — Uniforme, Ponderada y Mixta
 * ============================================================================ */

#define PIZZA_GRID_MAX_TRACKS 16u

typedef enum {
    PIZZA_TRACK_FR  = 0, /* Peso proporcional sobre el remanente (1fr, 2fr, ...) */
    PIZZA_TRACK_PX  = 1, /* Píxeles fijos (escalados automáticamente si exceden el contenedor) */
    PIZZA_TRACK_PCT = 2  /* Porcentaje 0..100 del espacio útil interior */
} PizzaTrackKind;

typedef struct {
    uint8_t kind;
    int32_t value;
} PizzaTrack;

static inline PizzaTrack pizza_track_fr(int32_t weight) {
    PizzaTrack t;
    t.kind = (uint8_t)PIZZA_TRACK_FR;
    t.value = (weight > 0) ? weight : 1;
    return t;
}

static inline PizzaTrack pizza_track_px(int32_t px) {
    PizzaTrack t;
    t.kind = (uint8_t)PIZZA_TRACK_PX;
    t.value = (px > 0) ? px : 0;
    return t;
}

static inline PizzaTrack pizza_track_pct(int32_t pct) {
    PizzaTrack t;
    t.kind = (uint8_t)PIZZA_TRACK_PCT;
    if (pct < 0) pct = 0;
    if (pct > 100) pct = 100;
    t.value = pct;
    return t;
}

typedef struct {
    PizzaRect   bounds;   /* Contenedor padre inmutable (límite duro) */
    PizzaRect   inner;    /* Área útil tras aplicar padding */
    PizzaInsets padding;
    int32_t     gap_x;
    int32_t     gap_y;
    uint8_t     cols;
    uint8_t     rows;
    int32_t     col_x[PIZZA_GRID_MAX_TRACKS];
    int32_t     col_w[PIZZA_GRID_MAX_TRACKS];
    int32_t     row_y[PIZZA_GRID_MAX_TRACKS];
    int32_t     row_h[PIZZA_GRID_MAX_TRACKS];
} PizzaGrid;

/* Resuelve un eje (X o Y) garantizando matemáticamente que suma(tracks + gaps) <= inner_len. */
static inline void pizza_grid_solve_axis(int32_t origin, int32_t inner_len,
                                         int32_t req_gap,
                                         const PizzaTrack *tracks, uint8_t count,
                                         int32_t *out_pos, int32_t *out_size,
                                         int32_t *out_gap) {
    int32_t req[PIZZA_GRID_MAX_TRACKS];
    int32_t sz[PIZZA_GRID_MAX_TRACKS];
    uint32_t fixed_sum = 0u;
    uint32_t fr_sum = 0u;
    uint32_t actual_fixed = 0u;
    int32_t gap = (req_gap > 0) ? req_gap : 0;
    int32_t gaps_n, total_gaps, usable, rem, cursor, end_limit;
    uint8_t i;

    if (count > (uint8_t)PIZZA_GRID_MAX_TRACKS) count = (uint8_t)PIZZA_GRID_MAX_TRACKS;
    for (i = 0u; i < (uint8_t)PIZZA_GRID_MAX_TRACKS; ++i) {
        out_pos[i] = origin;
        out_size[i] = 0;
        req[i] = 0;
        sz[i] = 0;
    }
    if (count == 0u || inner_len <= 0) {
        if (out_gap) *out_gap = 0;
        return;
    }

    gaps_n = (int32_t)count - 1;
    if (gaps_n > 0) {
        int32_t max_gap = inner_len / gaps_n;
        if (gap > max_gap) gap = max_gap;
        total_gaps = gap * gaps_n;
    } else {
        gap = 0;
        total_gaps = 0;
    }
    if (out_gap) *out_gap = gap;

    usable = inner_len - total_gaps;
    if (usable <= 0) return;

    /* 1) Acumular tracks fijos (PX/PCT) y pesos proporcionales (FR) */
    for (i = 0u; i < count; ++i) {
        uint8_t kind = tracks ? tracks[i].kind : (uint8_t)PIZZA_TRACK_FR;
        int32_t val  = tracks ? tracks[i].value : 1;
        if (kind == (uint8_t)PIZZA_TRACK_PX) {
            int32_t v = (val > 0) ? val : 0;
            if (v > 65535) v = 65535;
            req[i] = v;
            fixed_sum += (uint32_t)v;
        } else if (kind == (uint8_t)PIZZA_TRACK_PCT) {
            int32_t p = (val < 0) ? 0 : ((val > 100) ? 100 : val);
            int32_t v = (int32_t)(((uint32_t)usable * (uint32_t)p) / 100u);
            req[i] = v;
            fixed_sum += (uint32_t)v;
        } else {
            int32_t w = (val > 0) ? val : 1;
            if (w > 4096) w = 4096;
            req[i] = w;
            fr_sum += (uint32_t)w;
        }
    }

    /* 2) Aplicar presupuesto estricto a tracks fijos: nunca superar `usable` */
    if (fixed_sum > (uint32_t)usable && fixed_sum > 0u) {
        for (i = 0u; i < count; ++i) {
            uint8_t kind = tracks ? tracks[i].kind : (uint8_t)PIZZA_TRACK_FR;
            if (kind != (uint8_t)PIZZA_TRACK_FR) {
                uint32_t scaled = ((uint32_t)req[i] * (uint32_t)usable) / fixed_sum;
                sz[i] = (int32_t)scaled;
                actual_fixed += scaled;
            }
        }
    } else {
        for (i = 0u; i < count; ++i) {
            uint8_t kind = tracks ? tracks[i].kind : (uint8_t)PIZZA_TRACK_FR;
            if (kind != (uint8_t)PIZZA_TRACK_FR) {
                sz[i] = req[i];
                actual_fixed += (uint32_t)req[i];
            }
        }
    }

    /* 3) Repartir remanente exacto entre tracks FR (sin perder píxeles por redondeo) */
    rem = usable - (int32_t)actual_fixed;
    if (fr_sum > 0u && rem > 0) {
        int32_t fr_alloc = 0;
        int32_t leftover;
        for (i = 0u; i < count; ++i) {
            uint8_t kind = tracks ? tracks[i].kind : (uint8_t)PIZZA_TRACK_FR;
            if (kind == (uint8_t)PIZZA_TRACK_FR) {
                int32_t part = (int32_t)(((uint32_t)rem * (uint32_t)req[i]) / fr_sum);
                sz[i] = part;
                fr_alloc += part;
            }
        }
        leftover = rem - fr_alloc;
        for (i = 0u; i < count && leftover > 0; ++i) {
            uint8_t kind = tracks ? tracks[i].kind : (uint8_t)PIZZA_TRACK_FR;
            if (kind == (uint8_t)PIZZA_TRACK_FR) {
                sz[i] += 1;
                leftover -= 1;
            }
        }
    }

    /* 4) Calcular posiciones finales recortadas a [origin .. origin + inner_len] */
    cursor = origin;
    end_limit = origin + inner_len;
    for (i = 0u; i < count; ++i) {
        int32_t s = (sz[i] > 0) ? sz[i] : 0;
        if (cursor > end_limit) cursor = end_limit;
        if (cursor + s > end_limit) s = end_limit - cursor;
        out_pos[i] = cursor;
        out_size[i] = s;
        cursor += s + gap;
    }
}

/* Grilla con tracks explícitos (mezcla libre de PX, FR y PCT) estrictamente dentro de `bounds`. */
static inline PizzaGrid pizza_grid_tracks(PizzaRect bounds,
                                          const PizzaTrack *col_tracks, uint8_t cols,
                                          const PizzaTrack *row_tracks, uint8_t rows,
                                          PizzaInsets padding,
                                          int32_t gap_x, int32_t gap_y) {
    PizzaGrid g;
    if (cols == 0u) cols = 1u;
    if (rows == 0u) rows = 1u;
    if (cols > (uint8_t)PIZZA_GRID_MAX_TRACKS) cols = (uint8_t)PIZZA_GRID_MAX_TRACKS;
    if (rows > (uint8_t)PIZZA_GRID_MAX_TRACKS) rows = (uint8_t)PIZZA_GRID_MAX_TRACKS;

    g.bounds = bounds;
    g.padding = padding;
    g.inner = pizza_rect_inset(bounds, padding);
    g.cols = cols;
    g.rows = rows;
    g.gap_x = 0;
    g.gap_y = 0;

    pizza_grid_solve_axis(g.inner.x, g.inner.w, gap_x, col_tracks, cols,
                          g.col_x, g.col_w, &g.gap_x);
    pizza_grid_solve_axis(g.inner.y, g.inner.h, gap_y, row_tracks, rows,
                          g.row_y, g.row_h, &g.gap_y);
    return g;
}

/* Grilla uniforme (todas las columnas y filas del mismo peso `1fr`). */
static inline PizzaGrid pizza_grid_uniform(PizzaRect bounds,
                                           uint8_t cols, uint8_t rows,
                                           PizzaInsets padding,
                                           int32_t gap_x, int32_t gap_y) {
    return pizza_grid_tracks(bounds,
                             (const PizzaTrack *)0, cols,
                             (const PizzaTrack *)0, rows,
                             padding, gap_x, gap_y);
}

/* Grilla ponderada por arreglos de pesos enteros (NULL = uniforme). */
static inline PizzaGrid pizza_grid_weighted(PizzaRect bounds,
                                            const int32_t *col_weights, uint8_t cols,
                                            const int32_t *row_weights, uint8_t rows,
                                            PizzaInsets padding,
                                            int32_t gap_x, int32_t gap_y) {
    PizzaTrack ct[PIZZA_GRID_MAX_TRACKS];
    PizzaTrack rt[PIZZA_GRID_MAX_TRACKS];
    uint8_t i;
    if (cols > (uint8_t)PIZZA_GRID_MAX_TRACKS) cols = (uint8_t)PIZZA_GRID_MAX_TRACKS;
    if (rows > (uint8_t)PIZZA_GRID_MAX_TRACKS) rows = (uint8_t)PIZZA_GRID_MAX_TRACKS;
    for (i = 0u; i < cols; ++i) {
        ct[i] = pizza_track_fr(col_weights ? col_weights[i] : 1);
    }
    for (i = 0u; i < rows; ++i) {
        rt[i] = pizza_track_fr(row_weights ? row_weights[i] : 1);
    }
    return pizza_grid_tracks(bounds,
                             col_weights ? ct : (const PizzaTrack *)0, cols,
                             row_weights ? rt : (const PizzaTrack *)0, rows,
                             padding, gap_x, gap_y);
}

/* Extrae una celda o span (col_span x row_span) estrictamente acotado dentro de `g->bounds`. */
static inline PizzaRect pizza_grid_span(const PizzaGrid *g,
                                        uint8_t col, uint8_t row,
                                        uint8_t col_span, uint8_t row_span) {
    uint8_t c_end, r_end;
    int32_t x0, y0, x1, y1;
    if (!g || g->cols == 0u || g->rows == 0u) return pizza_rect_empty();
    if (col >= g->cols || row >= g->rows) return pizza_rect_empty();
    if (col_span == 0u) col_span = 1u;
    if (row_span == 0u) row_span = 1u;
    c_end = (uint8_t)((col + col_span <= g->cols) ? (col + col_span - 1u) : (g->cols - 1u));
    r_end = (uint8_t)((row + row_span <= g->rows) ? (row + row_span - 1u) : (g->rows - 1u));

    x0 = g->col_x[col];
    y0 = g->row_y[row];
    x1 = g->col_x[c_end] + g->col_w[c_end];
    y1 = g->row_y[r_end] + g->row_h[r_end];
    return pizza_rect_intersect(pizza_rect(x0, y0, x1 - x0, y1 - y0), g->bounds);
}

static inline PizzaRect pizza_grid_cell(const PizzaGrid *g, uint8_t col, uint8_t row) {
    return pizza_grid_span(g, col, row, 1u, 1u);
}

static inline PizzaRect pizza_grid_cell_padded(const PizzaGrid *g,
                                               uint8_t col, uint8_t row,
                                               PizzaInsets pad) {
    return pizza_rect_inset(pizza_grid_cell(g, col, row), pad);
}

static inline PizzaRect pizza_grid_span_padded(const PizzaGrid *g,
                                               uint8_t col, uint8_t row,
                                               uint8_t col_span, uint8_t row_span,
                                               PizzaInsets pad) {
    return pizza_rect_inset(pizza_grid_span(g, col, row, col_span, row_span), pad);
}

/* Sub-grilla uniforme de otro tamaño montada dentro de una celda/span de la grilla padre. */
static inline PizzaGrid pizza_grid_sub_uniform(const PizzaGrid *parent,
                                               uint8_t col, uint8_t row,
                                               uint8_t col_span, uint8_t row_span,
                                               uint8_t sub_cols, uint8_t sub_rows,
                                               PizzaInsets sub_pad,
                                               int32_t sub_gap_x, int32_t sub_gap_y) {
    PizzaRect host = pizza_grid_span(parent, col, row, col_span, row_span);
    return pizza_grid_uniform(host, sub_cols, sub_rows, sub_pad, sub_gap_x, sub_gap_y);
}

/* Sub-grilla mixta (PX/FR/PCT) montada dentro de una celda/span de la grilla padre. */
static inline PizzaGrid pizza_grid_sub_tracks(const PizzaGrid *parent,
                                              uint8_t col, uint8_t row,
                                              uint8_t col_span, uint8_t row_span,
                                              const PizzaTrack *sub_ct, uint8_t sub_cols,
                                              const PizzaTrack *sub_rt, uint8_t sub_rows,
                                              PizzaInsets sub_pad,
                                              int32_t sub_gap_x, int32_t sub_gap_y) {
    PizzaRect host = pizza_grid_span(parent, col, row, col_span, row_span);
    return pizza_grid_tracks(host, sub_ct, sub_cols, sub_rt, sub_rows,
                             sub_pad, sub_gap_x, sub_gap_y);
}

/* ============================================================================
 * 3. Sistema de Capas Z (`PizzaLayerStack`) — Base, Paneles, Modales, Overlays
 * ============================================================================ */

#define PIZZA_UI_MAX_LAYERS 8u

typedef struct {
    int32_t   id;
    PizzaRect bounds;       /* Siempre recortado al viewport total */
    uint8_t   visible;
    uint8_t   blocks_input; /* 1 = modal/overlay: impide que toques lleguen a capas inferiores */
    uint8_t   dirty;
} PizzaUiLayer;

typedef struct {
    PizzaRect    viewport;
    PizzaUiLayer layers[PIZZA_UI_MAX_LAYERS];
    uint8_t      count;
} PizzaLayerStack;

static inline void pizza_layers_init(PizzaLayerStack *st, PizzaRect viewport) {
    uint8_t i;
    if (!st) return;
    st->viewport = viewport;
    st->count = 0u;
    for (i = 0u; i < (uint8_t)PIZZA_UI_MAX_LAYERS; ++i) {
        st->layers[i].id = -1;
        st->layers[i].bounds = pizza_rect_empty();
        st->layers[i].visible = 0u;
        st->layers[i].blocks_input = 0u;
        st->layers[i].dirty = 0u;
    }
}

/* Agrega una capa (orden ascendente: índice mayor se dibuja encima y recibe toques primero). */
static inline int pizza_layers_add(PizzaLayerStack *st,
                                   int32_t id,
                                   PizzaRect bounds,
                                   int visible,
                                   int blocks_input) {
    PizzaUiLayer *l;
    if (!st || st->count >= (uint8_t)PIZZA_UI_MAX_LAYERS) return -1;
    l = &st->layers[st->count++];
    l->id = id;
    l->bounds = pizza_rect_intersect(bounds, st->viewport);
    l->visible = visible ? 1u : 0u;
    l->blocks_input = blocks_input ? 1u : 0u;
    l->dirty = visible ? 1u : 0u;
    return (int)(st->count - 1u);
}

static inline PizzaUiLayer *pizza_layers_find(PizzaLayerStack *st, int32_t id) {
    uint8_t i;
    if (!st) return (PizzaUiLayer *)0;
    for (i = 0u; i < st->count; ++i) {
        if (st->layers[i].id == id) return &st->layers[i];
    }
    return (PizzaUiLayer *)0;
}

static inline const PizzaUiLayer *pizza_layers_find_const(const PizzaLayerStack *st, int32_t id) {
    uint8_t i;
    if (!st) return (const PizzaUiLayer *)0;
    for (i = 0u; i < st->count; ++i) {
        if (st->layers[i].id == id) return &st->layers[i];
    }
    return (const PizzaUiLayer *)0;
}

static inline void pizza_layers_set_bounds(PizzaLayerStack *st, int32_t id, PizzaRect bounds) {
    PizzaUiLayer *l = pizza_layers_find(st, id);
    if (!l) return;
    l->bounds = pizza_rect_intersect(bounds, st->viewport);
    l->dirty = 1u;
}

static inline void pizza_layers_mark_all_dirty(PizzaLayerStack *st) {
    uint8_t i;
    if (!st) return;
    for (i = 0u; i < st->count; ++i) {
        if (st->layers[i].visible) st->layers[i].dirty = 1u;
    }
}

static inline void pizza_layers_set_visible(PizzaLayerStack *st, int32_t id, int visible) {
    PizzaUiLayer *l = pizza_layers_find(st, id);
    uint8_t v = visible ? 1u : 0u;
    if (!l || l->visible == v) return;
    l->visible = v;
    /* Al mostrar u ocultar una capa superior, las capas visibles deben repintar la zona afectada */
    pizza_layers_mark_all_dirty(st);
}

static inline int pizza_layers_is_visible(const PizzaLayerStack *st, int32_t id) {
    const PizzaUiLayer *l = pizza_layers_find_const(st, id);
    return (l && l->visible) ? 1 : 0;
}

/* Marca sucias todas las capas visibles por encima de `below_id` (preserva orden Z al repintar abajo). */
static inline void pizza_layers_invalidate_above(PizzaLayerStack *st, int32_t below_id) {
    uint8_t i;
    int found = 0;
    if (!st) return;
    for (i = 0u; i < st->count; ++i) {
        if (found && st->layers[i].visible) {
            st->layers[i].dirty = 1u;
        }
        if (st->layers[i].id == below_id) {
            found = 1;
        }
    }
}

/* Retorna el ID de la capa superior activa que captura (tx, ty), o -1 si ninguna. */
static inline int32_t pizza_layers_top_hit(const PizzaLayerStack *st, int32_t tx, int32_t ty) {
    int i;
    if (!st || st->count == 0u) return -1;
    for (i = (int)st->count - 1; i >= 0; --i) {
        const PizzaUiLayer *l = &st->layers[i];
        if (!l->visible) continue;
        if (pizza_rect_contains(l->bounds, tx, ty)) {
            return l->id;
        }
        if (l->blocks_input) {
            /* Capa modal bloquea cualquier interacción con capas por debajo */
            return l->id;
        }
    }
    return -1;
}

/* Retorna 1 si la capa `id` está visible y autorizada a recibir el evento en (tx, ty). */
static inline int pizza_layers_can_receive_input(const PizzaLayerStack *st,
                                                 int32_t id,
                                                 int32_t tx, int32_t ty) {
    return (pizza_layers_top_hit(st, tx, ty) == id) ? 1 : 0;
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_UI_LAYOUT_H */
