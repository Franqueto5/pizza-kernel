/*
 * pizza_game_surface.h — Superficies offscreen RGB565 y 8-bit paleteadas, sprites,
 *                        tilemaps y primitivas 2.5D/3D (columnas, spans, triángulos).
 *
 * Pensado para renderizar frames compactos (ej. 320x200 = 128 KiB RGB565 o 64 KiB idx8)
 * y presentarlos escalados por hardware PPA SRM vía `IFACE_DISPLAY` v3.
 */
#ifndef PIZZA_GAME_SURFACE_H
#define PIZZA_GAME_SURFACE_H

#include <stdint.h>
#include <stddef.h>
#include "pizza_game_math.h"

#ifdef __cplusplus
extern "C" {
#endif

#define PIZZA_FLIP_NONE     0u
#define PIZZA_FLIP_H        1u
#define PIZZA_FLIP_V        2u
#define PIZZA_SPR_ALPHA50   4u
#define PIZZA_COLORKEY_NONE 0x10000u

typedef struct {
    uint16_t *pixels;
    uint16_t  w;
    uint16_t  h;
    uint16_t  stride;
} PizzaGameSurface;

typedef struct {
    uint16_t entries[256];
} PizzaPalette256;

typedef struct {
    const uint16_t *pixels;
    uint16_t        w;
    uint16_t        h;
    uint16_t        stride;
    uint32_t        colorkey; /* 0..0xFFFF o PIZZA_COLORKEY_NONE */
} PizzaSprite;

typedef struct {
    const uint8_t  *tiles;      /* índice de tile (0 = vacío si colorkey o >=1 según juego) */
    uint16_t        map_w;
    uint16_t        map_h;
    const uint16_t *atlas;      /* atlas RGB565 de tiles */
    uint16_t        atlas_stride;
    uint16_t        atlas_cols;
    uint16_t        tile_w;
    uint16_t        tile_h;
    uint32_t        colorkey;
} PizzaTilemap;

static inline uint16_t pizza_gs_rgb565(uint8_t r, uint8_t g, uint8_t b) {
    return (uint16_t)((((uint16_t)r & 0xF8u) << 8) |
                      (((uint16_t)g & 0xFCu) << 3) |
                      ((uint16_t)b >> 3));
}

/* Mezcla 50/50 RGB565 sin multiplicaciones ni divisiones. */
static inline uint16_t pizza_rgb565_blend50(uint16_t a, uint16_t b) {
    return (uint16_t)((((uint32_t)(a & 0xF7DEu) + (uint32_t)(b & 0xF7DEu)) >> 1));
}

/* Atenúa un color RGB565 por un nivel de luz `shade` en 0..31 (31 = sin cambio, 0 = negro). */
static inline uint16_t pizza_rgb565_shade(uint16_t c, uint32_t shade) {
    if (shade >= 31u) return c;
    if (shade == 0u) return 0u;
    uint32_t r = ((uint32_t)(c >> 11) * shade) >> 5;
    uint32_t g = (((uint32_t)(c >> 5) & 0x3Fu) * shade) >> 5;
    uint32_t b = ((uint32_t)(c & 0x1Fu) * shade) >> 5;
    return (uint16_t)((r << 11) | (g << 5) | b);
}

static inline PizzaGameSurface pizza_gs_make(uint16_t *pixels, uint16_t w, uint16_t h, uint16_t stride) {
    PizzaGameSurface s;
    s.pixels = pixels;
    s.w = w;
    s.h = h;
    s.stride = (stride >= w) ? stride : w;
    return s;
}

static inline void pizza_gs_clear(PizzaGameSurface *s, uint16_t color) {
    if (!s || !s->pixels) return;
    if (s->stride == s->w) {
        size_t total = (size_t)s->w * (size_t)s->h;
        for (size_t i = 0; i < total; i++) s->pixels[i] = color;
    } else {
        for (uint16_t y = 0; y < s->h; y++) {
            uint16_t *row = s->pixels + (size_t)y * s->stride;
            for (uint16_t x = 0; x < s->w; x++) row[x] = color;
        }
    }
}

static inline void pizza_gs_put_px(PizzaGameSurface *s, int32_t x, int32_t y, uint16_t color) {
    if (!s || !s->pixels) return;
    if ((uint32_t)x < (uint32_t)s->w && (uint32_t)y < (uint32_t)s->h) {
        s->pixels[(size_t)y * s->stride + (size_t)x] = color;
    }
}

static inline void pizza_gs_fill_rect(PizzaGameSurface *s, int32_t x, int32_t y,
                                      int32_t w, int32_t h, uint16_t color) {
    if (!s || !s->pixels || w <= 0 || h <= 0) return;
    int32_t x0 = (x < 0) ? 0 : x;
    int32_t y0 = (y < 0) ? 0 : y;
    int32_t x1 = (x + w > (int32_t)s->w) ? (int32_t)s->w : (x + w);
    int32_t y1 = (y + h > (int32_t)s->h) ? (int32_t)s->h : (y + h);
    if (x0 >= x1 || y0 >= y1) return;
    for (int32_t py = y0; py < y1; py++) {
        uint16_t *row = s->pixels + (size_t)py * s->stride;
        for (int32_t px = x0; px < x1; px++) row[px] = color;
    }
}

static inline void pizza_gs_fill_rect_alpha50(PizzaGameSurface *s, int32_t x, int32_t y,
                                              int32_t w, int32_t h, uint16_t color) {
    if (!s || !s->pixels || w <= 0 || h <= 0) return;
    int32_t x0 = (x < 0) ? 0 : x;
    int32_t y0 = (y < 0) ? 0 : y;
    int32_t x1 = (x + w > (int32_t)s->w) ? (int32_t)s->w : (x + w);
    int32_t y1 = (y + h > (int32_t)s->h) ? (int32_t)s->h : (y + h);
    if (x0 >= x1 || y0 >= y1) return;
    for (int32_t py = y0; py < y1; py++) {
        uint16_t *row = s->pixels + (size_t)py * s->stride;
        for (int32_t px = x0; px < x1; px++) row[px] = pizza_rgb565_blend50(row[px], color);
    }
}

static inline void pizza_gs_draw_rect(PizzaGameSurface *s, int32_t x, int32_t y,
                                      int32_t w, int32_t h, uint16_t color) {
    if (w <= 0 || h <= 0) return;
    pizza_gs_fill_rect(s, x, y, w, 1, color);
    pizza_gs_fill_rect(s, x, y + h - 1, w, 1, color);
    pizza_gs_fill_rect(s, x, y, 1, h, color);
    pizza_gs_fill_rect(s, x + w - 1, y, 1, h, color);
}

static inline void pizza_gs_draw_line(PizzaGameSurface *s, int32_t x0, int32_t y0,
                                      int32_t x1, int32_t y1, uint16_t color) {
    int32_t dx = (x1 >= x0) ? (x1 - x0) : (x0 - x1);
    int32_t sx = (x0 < x1) ? 1 : -1;
    int32_t dy = -((y1 >= y0) ? (y1 - y0) : (y0 - y1));
    int32_t sy = (y0 < y1) ? 1 : -1;
    int32_t err = dx + dy;
    for (;;) {
        pizza_gs_put_px(s, x0, y0, color);
        if (x0 == x1 && y0 == y1) break;
        int32_t e2 = err * 2;
        if (e2 >= dy) { err += dy; x0 += sx; }
        if (e2 <= dx) { err += dx; y0 += sy; }
    }
}

/* ---- Paleta indexada 8-bit -> RGB565 (Doom / Wolf3D / emuladores) ---- */

static inline void pizza_palette_set_rgb888(PizzaPalette256 *pal, const uint8_t *rgb768) {
    if (!pal || !rgb768) return;
    for (int i = 0; i < 256; i++) {
        pal->entries[i] = pizza_gs_rgb565(rgb768[i * 3], rgb768[i * 3 + 1], rgb768[i * 3 + 2]);
    }
}

/* Carga paleta 256 colores con tinte aditivo/mezcla (ej. flash rojo de daño en Doom). */
static inline void pizza_palette_set_rgb888_tinted(PizzaPalette256 *pal, const uint8_t *rgb768,
                                                   uint8_t tr, uint8_t tg, uint8_t tb, uint8_t alpha) {
    if (!pal || !rgb768) return;
    uint32_t inv = 255u - (uint32_t)alpha;
    for (int i = 0; i < 256; i++) {
        uint8_t r = (uint8_t)((rgb768[i * 3]     * inv + (uint32_t)tr * alpha) / 255u);
        uint8_t g = (uint8_t)((rgb768[i * 3 + 1] * inv + (uint32_t)tg * alpha) / 255u);
        uint8_t b = (uint8_t)((rgb768[i * 3 + 2] * inv + (uint32_t)tb * alpha) / 255u);
        pal->entries[i] = pizza_gs_rgb565(r, g, b);
    }
}

/* Convierte un framebuffer indexado 8-bit a RGB565 desenrollado x4. */
static inline void pizza_gs_blit_indexed8(PizzaGameSurface *dst,
                                          const uint8_t *src, uint16_t src_w, uint16_t src_h,
                                          uint16_t src_stride, const PizzaPalette256 *pal) {
    if (!dst || !dst->pixels || !src || !pal) return;
    uint16_t cw = (src_w < dst->w) ? src_w : dst->w;
    uint16_t ch = (src_h < dst->h) ? src_h : dst->h;
    uint16_t s_str = (src_stride >= src_w) ? src_stride : src_w;
    const uint16_t *lut = pal->entries;
    for (uint16_t y = 0; y < ch; y++) {
        const uint8_t *srow = src + (size_t)y * s_str;
        uint16_t *drow = dst->pixels + (size_t)y * dst->stride;
        uint16_t x = 0;
        for (; x + 4u <= cw; x += 4u) {
            drow[x]      = lut[srow[x]];
            drow[x + 1u] = lut[srow[x + 1u]];
            drow[x + 2u] = lut[srow[x + 2u]];
            drow[x + 3u] = lut[srow[x + 3u]];
        }
        for (; x < cw; x++) {
            drow[x] = lut[srow[x]];
        }
    }
}

/* ---- Sprites 2D y Billboards 2.5D con Z-buffer 1D ---- */

static inline void pizza_gs_blit_sprite(PizzaGameSurface *dst, int32_t dx, int32_t dy,
                                        const PizzaSprite *spr, uint32_t flags) {
    if (!dst || !dst->pixels || !spr || !spr->pixels) return;
    int32_t x0 = (dx < 0) ? 0 : dx;
    int32_t y0 = (dy < 0) ? 0 : dy;
    int32_t x1 = (dx + (int32_t)spr->w > (int32_t)dst->w) ? (int32_t)dst->w : (dx + (int32_t)spr->w);
    int32_t y1 = (dy + (int32_t)spr->h > (int32_t)dst->h) ? (int32_t)dst->h : (dy + (int32_t)spr->h);
    if (x0 >= x1 || y0 >= y1) return;

    int flip_h = (flags & PIZZA_FLIP_H) != 0u;
    int flip_v = (flags & PIZZA_FLIP_V) != 0u;
    int alpha  = (flags & PIZZA_SPR_ALPHA50) != 0u;
    uint32_t ck = spr->colorkey;
    uint16_t s_str = (spr->stride >= spr->w) ? spr->stride : spr->w;

    for (int32_t py = y0; py < y1; py++) {
        int32_t sy = flip_v ? ((int32_t)spr->h - 1 - (py - dy)) : (py - dy);
        const uint16_t *srow = spr->pixels + (size_t)sy * s_str;
        uint16_t *drow = dst->pixels + (size_t)py * dst->stride;
        for (int32_t px = x0; px < x1; px++) {
            int32_t sx = flip_h ? ((int32_t)spr->w - 1 - (px - dx)) : (px - dx);
            uint16_t c = srow[sx];
            if ((uint32_t)c == ck) continue;
            drow[px] = alpha ? pizza_rgb565_blend50(drow[px], c) : c;
        }
    }
}

/* Sprite billboard escalado con test de Z-buffer 1D por columna (estilo Doom/Wolf3D). */
static inline void pizza_gs_blit_sprite_scaled_z(PizzaGameSurface *dst,
                                                 const pizza_fx16_t *zbuf_cols,
                                                 int32_t dx, int32_t dy,
                                                 int32_t dw, int32_t dh,
                                                 const PizzaSprite *spr,
                                                 pizza_fx16_t z_depth,
                                                 uint32_t shade) {
    if (!dst || !dst->pixels || !spr || !spr->pixels || dw <= 0 || dh <= 0) return;
    int32_t x0 = (dx < 0) ? 0 : dx;
    int32_t y0 = (dy < 0) ? 0 : dy;
    int32_t x1 = (dx + dw > (int32_t)dst->w) ? (int32_t)dst->w : (dx + dw);
    int32_t y1 = (dy + dh > (int32_t)dst->h) ? (int32_t)dst->h : (dy + dh);
    if (x0 >= x1 || y0 >= y1) return;

    uint32_t ck = spr->colorkey;
    uint16_t s_str = (spr->stride >= spr->w) ? spr->stride : spr->w;
    for (int32_t px = x0; px < x1; px++) {
        if (zbuf_cols && z_depth >= zbuf_cols[px]) continue;
        uint32_t sx = (uint32_t)(((int32_t)(px - dx) * (int32_t)spr->w) / dw);
        for (int32_t py = y0; py < y1; py++) {
            uint32_t sy = (uint32_t)(((int32_t)(py - dy) * (int32_t)spr->h) / dh);
            uint16_t c = spr->pixels[(size_t)sy * s_str + sx];
            if ((uint32_t)c == ck) continue;
            dst->pixels[(size_t)py * dst->stride + (size_t)px] = pizza_rgb565_shade(c, shade);
        }
    }
}

/* ---- Tilemap 2D con cámara y clipping estricto ---- */

static inline void pizza_gs_draw_tilemap(PizzaGameSurface *dst, const PizzaTilemap *tm,
                                         int32_t cam_x, int32_t cam_y,
                                         int32_t vx, int32_t vy, int32_t vw, int32_t vh) {
    if (!dst || !dst->pixels || !tm || !tm->tiles || !tm->atlas) return;
    if (tm->tile_w == 0 || tm->tile_h == 0 || tm->atlas_cols == 0) return;

    int32_t x0 = (vx < 0) ? 0 : vx;
    int32_t y0 = (vy < 0) ? 0 : vy;
    int32_t x1 = (vx + vw > (int32_t)dst->w) ? (int32_t)dst->w : (vx + vw);
    int32_t y1 = (vy + vh > (int32_t)dst->h) ? (int32_t)dst->h : (vy + vh);
    if (x0 >= x1 || y0 >= y1) return;

    int32_t tw = (int32_t)tm->tile_w;
    int32_t th = (int32_t)tm->tile_h;
    int32_t tx0 = (cam_x + (x0 - vx)) / tw;
    int32_t ty0 = (cam_y + (y0 - vy)) / th;
    int32_t tx1 = (cam_x + (x1 - 1 - vx)) / tw;
    int32_t ty1 = (cam_y + (y1 - 1 - vy)) / th;
    if (tx0 < 0) tx0 = 0;
    if (ty0 < 0) ty0 = 0;
    if (tx1 >= (int32_t)tm->map_w) tx1 = (int32_t)tm->map_w - 1;
    if (ty1 >= (int32_t)tm->map_h) ty1 = (int32_t)tm->map_h - 1;

    for (int32_t ty = ty0; ty <= ty1; ty++) {
        for (int32_t tx = tx0; tx <= tx1; tx++) {
            uint8_t tid = tm->tiles[(size_t)ty * tm->map_w + (size_t)tx];
            int32_t sx_base = (int32_t)(tid % tm->atlas_cols) * tw;
            int32_t sy_base = (int32_t)(tid / tm->atlas_cols) * th;
            int32_t dx = vx + tx * tw - cam_x;
            int32_t dy = vy + ty * th - cam_y;

            int32_t cx0 = (dx < x0) ? x0 : dx;
            int32_t cy0 = (dy < y0) ? y0 : dy;
            int32_t cx1 = (dx + tw > x1) ? x1 : (dx + tw);
            int32_t cy1 = (dy + th > y1) ? y1 : (dy + th);
            for (int32_t py = cy0; py < cy1; py++) {
                const uint16_t *srow = tm->atlas + (size_t)(sy_base + (py - dy)) * tm->atlas_stride + sx_base;
                uint16_t *drow = dst->pixels + (size_t)py * dst->stride;
                for (int32_t px = cx0; px < cx1; px++) {
                    uint16_t c = srow[px - dx];
                    if ((uint32_t)c != tm->colorkey) drow[px] = c;
                }
            }
        }
    }
}

/* ---- Primitivas 2.5D / 3D: columna texturizada, span horizontal y triángulo flat ---- */

static inline void pizza_gs_draw_tex_column(PizzaGameSurface *dst,
                                            int32_t x, int32_t y_top, int32_t y_bot,
                                            const uint16_t *tex, uint16_t tex_w, uint16_t tex_h,
                                            uint16_t u, uint32_t shade) {
    if (!dst || !dst->pixels || !tex || (uint32_t)x >= (uint32_t)dst->w) return;
    int32_t col_h = y_bot - y_top;
    if (col_h <= 0) return;

    int32_t cy0 = (y_top < 0) ? 0 : y_top;
    int32_t cy1 = (y_bot > (int32_t)dst->h) ? (int32_t)dst->h : y_bot;
    if (cy0 >= cy1) return;

    pizza_fx16_t v_step = pizza_fx_div(PIZZA_FX_FROM_INT(tex_h), PIZZA_FX_FROM_INT(col_h));
    pizza_fx16_t v = (cy0 - y_top) * v_step;
    uint16_t uu = (u < tex_w) ? u : (uint16_t)(u % tex_w);
    uint16_t *p = dst->pixels + (size_t)cy0 * dst->stride + (size_t)x;

    for (int32_t y = cy0; y < cy1; y++) {
        uint32_t vv = (uint32_t)(v >> PIZZA_FX_SHIFT);
        if (vv >= (uint32_t)tex_h) vv = (uint32_t)tex_h - 1u;
        *p = pizza_rgb565_shade(tex[vv * (uint32_t)tex_w + uu], shade);
        p += dst->stride;
        v += v_step;
    }
}

/* Span horizontal texturizado con texturas potencia de 2 (piso/techo Doom o Mode 7). */
static inline void pizza_gs_draw_tex_span(PizzaGameSurface *dst,
                                          int32_t y, int32_t x0, int32_t x1,
                                          pizza_fx16_t u, pizza_fx16_t v,
                                          pizza_fx16_t du, pizza_fx16_t dv,
                                          const uint16_t *tex,
                                          uint32_t mask_w, uint32_t mask_h,
                                          uint32_t shift_w, uint32_t shade) {
    if (!dst || !dst->pixels || !tex || (uint32_t)y >= (uint32_t)dst->h) return;
    if (x0 < 0) {
        u += du * (-x0);
        v += dv * (-x0);
        x0 = 0;
    }
    if (x1 > (int32_t)dst->w) x1 = (int32_t)dst->w;
    if (x0 >= x1) return;
    uint16_t *row = dst->pixels + (size_t)y * dst->stride;
    for (int32_t x = x0; x < x1; x++) {
        uint32_t tu = ((uint32_t)(u >> PIZZA_FX_SHIFT)) & mask_w;
        uint32_t tv = ((uint32_t)(v >> PIZZA_FX_SHIFT)) & mask_h;
        row[x] = pizza_rgb565_shade(tex[(tv << shift_w) | tu], shade);
        u += du;
        v += dv;
    }
}

/* Triángulo flat-shaded 2D/3D por scanline con clipping estricto. */
static inline void pizza_gs_fill_triangle(PizzaGameSurface *dst,
                                          int32_t x0, int32_t y0,
                                          int32_t x1, int32_t y1,
                                          int32_t x2, int32_t y2,
                                          uint16_t color) {
    if (!dst || !dst->pixels) return;
    int32_t t;
    if (y0 > y1) { t = y0; y0 = y1; y1 = t; t = x0; x0 = x1; x1 = t; }
    if (y1 > y2) { t = y1; y1 = y2; y2 = t; t = x1; x1 = x2; x2 = t; }
    if (y0 > y1) { t = y0; y0 = y1; y1 = t; t = x0; x0 = x1; x1 = t; }
    if (y0 == y2) return;

    int32_t total_h = y2 - y0;
    for (int32_t y = y0; y <= y2; y++) {
        if (y < 0 || y >= (int32_t)dst->h) continue;
        int second_half = (y > y1) || (y1 == y0);
        int32_t seg_h = second_half ? (y2 - y1) : (y1 - y0);
        if (seg_h == 0) continue;
        int32_t xa = x0 + ((x2 - x0) * (y - y0)) / total_h;
        int32_t xb = second_half
            ? (x1 + ((x2 - x1) * (y - y1)) / seg_h)
            : (x0 + ((x1 - x0) * (y - y0)) / seg_h);
        if (xa > xb) { t = xa; xa = xb; xb = t; }
        if (xa < 0) xa = 0;
        if (xb >= (int32_t)dst->w) xb = (int32_t)dst->w - 1;
        uint16_t *row = dst->pixels + (size_t)y * dst->stride;
        for (int32_t x = xa; x <= xb; x++) row[x] = color;
    }
}

/* ---- Micro-fuente HUD 3x5 embebida (dígitos + mayúsculas A-Z + signos) ---- */

static inline uint16_t pizza_gs_glyph3x5(char ch) {
    if (ch >= 'a' && ch <= 'z') ch = (char)(ch - 'a' + 'A');
    switch (ch) {
        case '0': return 0x7B6Fu; case '1': return 0x2492u; case '2': return 0x73E7u;
        case '3': return 0x72CFu; case '4': return 0x5BC9u; case '5': return 0x79CFu;
        case '6': return 0x79EFu; case '7': return 0x7249u; case '8': return 0x7BEFu;
        case '9': return 0x7BCFu; case 'A': return 0x2BEDu; case 'B': return 0x6BE6u;
        case 'C': return 0x7927u; case 'D': return 0x6B6Eu; case 'E': return 0x79E7u;
        case 'F': return 0x79E4u; case 'G': return 0x796Fu; case 'H': return 0x5BEDu;
        case 'I': return 0x7497u; case 'J': return 0x326Eu; case 'K': return 0x5B6Du;
        case 'L': return 0x4927u; case 'M': return 0x5FEDu; case 'N': return 0x7B6Du;
        case 'O': return 0x7B6Fu; case 'P': return 0x7BE4u; case 'Q': return 0x7B6Bu;
        case 'R': return 0x7BADu; case 'S': return 0x79CFu; case 'T': return 0x7492u;
        case 'U': return 0x5B6Fu; case 'V': return 0x5B6Au; case 'W': return 0x5B7Du;
        case 'X': return 0x5AADu; case 'Y': return 0x5AA2u; case 'Z': return 0x72A7u;
        case ':': return 0x0410u; case '-': return 0x01C0u; case '+': return 0x05D0u;
        case '/': return 0x12A4u; case '.': return 0x0002u; case '%': return 0x52A5u;
        case '!': return 0x2482u;
        default:  return 0u;
    }
}

static inline void pizza_gs_draw_text(PizzaGameSurface *dst, int32_t x, int32_t y,
                                      const char *s, int32_t scale, uint16_t color) {
    if (!dst || !dst->pixels || !s || scale <= 0) return;
    int32_t cx = x;
    while (*s) {
        if (*s == '\n') {
            cx = x;
            y += 6 * scale;
            s++;
            continue;
        }
        uint16_t bits = pizza_gs_glyph3x5(*s++);
        for (int32_t row = 0; row < 5; row++) {
            for (int32_t col = 0; col < 3; col++) {
                int bit = 14 - (row * 3 + col);
                if ((bits & (1u << bit)) != 0u) {
                    pizza_gs_fill_rect(dst, cx + col * scale, y + row * scale, scale, scale, color);
                }
            }
        }
        cx += 4 * scale;
    }
}

static inline void pizza_gs_draw_int(PizzaGameSurface *dst, int32_t x, int32_t y,
                                     int32_t value, int32_t scale, uint16_t color) {
    char buf[16];
    int pos = 0;
    uint32_t v;
    if (value < 0) {
        buf[pos++] = '-';
        v = (uint32_t)(-(int64_t)value);
    } else {
        v = (uint32_t)value;
    }
    char rev[12];
    int n = 0;
    do {
        rev[n++] = (char)('0' + (v % 10u));
        v /= 10u;
    } while (v != 0u && n < 12);
    while (n > 0) buf[pos++] = rev[--n];
    buf[pos] = '\0';
    pizza_gs_draw_text(dst, x, y, buf, scale, color);
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_GAME_SURFACE_H */
