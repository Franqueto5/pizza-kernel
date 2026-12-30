/*
 * raycast_demo — Demo jugable 2.5D estilo Wolf3D/Doom para pizza-kernel (Fase 38)
 *
 * Ejercita de punta a punta el nuevo SDK modular de juegos + ABI v3/v2:
 * - Render offscreen 320x200 RGB565 (128 KiB en .bss) + DDA raycaster Q16.16.
 * - 4 texturas 32x32 procedurales (ladrillo, piedra, panel tech, puerta abrible con USE).
 * - Billboards con Z-buffer 1D ordenados con `pizza_qsort` (`pizza_libc_shim.h`) y heap `PizzaHeap`.
 * - Escalado 4x hardware PPA SRM directo a 1280x800 (`disp->present_scaled_rgb565`).
 * - Gamepad virtual multitouch 3 dedos (`PizzaVirtualPad`) + teclado serial COM4 (`WASD`, `Space`, `E`, `X`).
 * - Mezclador software de 8 voces + synth SFX (`PizzaAudioMixer` -> `IFACE_AUDIO` v2 PCM).
 */

#define PIZZA_PROVIDE_MEMOPS
#include "../../pizza_game.h"
#include "../../pizza_libc_shim.h"

#define TAG "raycast"
#define FB_W 320
#define FB_H 200
#define TEX_SZ 32
#define MAP_W 12
#define MAP_H 12
#define MAX_THINGS 8

static uint16_t      g_fb[FB_W * FB_H];
static pizza_fx16_t  g_zbuf[FB_W];
static uint16_t      g_tex[4][TEX_SZ * TEX_SZ];
static uint16_t      g_spr_orb[16 * 16];
static uint16_t      g_spr_imp[16 * 16];
static PizzaVirtualPad g_pad;
static PizzaAudioMixer g_mixer;
static PizzaGameLoop   g_loop;
static PizzaHeap       g_heap;

/* Mapa 12x12: 0=vacío, 1=ladrillo, 2=piedra, 3=tech, 4=puerta abrible */
static uint8_t g_map[MAP_H][MAP_W] = {
    {1,1,1,1,1,1,1,1,1,1,1,1},
    {1,0,0,0,0,2,0,0,0,0,0,1},
    {1,0,3,3,0,4,0,3,0,3,0,1},
    {1,0,3,0,0,2,0,0,0,0,0,1},
    {1,0,0,0,0,2,2,4,2,2,0,1},
    {1,2,4,2,0,0,0,0,0,0,0,1},
    {1,0,0,0,0,3,0,0,3,0,0,1},
    {1,0,1,0,0,0,0,0,0,0,0,1},
    {1,0,1,0,0,3,0,0,3,0,0,1},
    {1,0,0,0,0,0,0,0,0,0,0,1},
    {1,0,0,2,0,0,0,0,2,0,0,1},
    {1,1,1,1,1,1,1,1,1,1,1,1},
};

typedef struct {
    pizza_fx16_t x, y;
    uint8_t      kind; /* 0 = orb energía, 1 = dron blanco */
    uint8_t      alive;
    int32_t      dist2;
} Thing;

static Thing *g_things;

static int cmp_things_far_first(const void *a, const void *b) {
    const Thing *ta = (const Thing *)a;
    const Thing *tb = (const Thing *)b;
    if (ta->dist2 < tb->dist2) return 1;
    if (ta->dist2 > tb->dist2) return -1;
    return 0;
}

static void build_textures(void) {
    uint16_t ck = pizza_gs_rgb565(255, 0, 255);
    for (int y = 0; y < TEX_SZ; y++) {
        for (int x = 0; x < TEX_SZ; x++) {
            /* 0: Ladrillo rojo */
            int mortar = (y % 8 == 0) || (((x + ((y / 8) & 1) * 8) % 16) == 0);
            uint8_t shade = (uint8_t)(((x * 7 ^ y * 13) & 31));
            g_tex[0][y * TEX_SZ + x] = mortar
                ? pizza_gs_rgb565(70, 62, 58)
                : pizza_gs_rgb565((uint8_t)(165 + shade), (uint8_t)(54 + shade / 2), 42);

            /* 1: Piedra industrial gris */
            int seam = (x == 0 || y == 0 || x == 31 || y == 31 || (y == 16 && (x & 3) != 0));
            uint8_t st = (uint8_t)(90 + (((x * 11 + y * 17) ^ (x * y)) & 47));
            g_tex[1][y * TEX_SZ + x] = seam
                ? pizza_gs_rgb565(55, 60, 68)
                : pizza_gs_rgb565(st, (uint8_t)(st + 6), (uint8_t)(st + 14));

            /* 2: Panel tech cian */
            int panel = (x >= 4 && x < 28 && y >= 4 && y < 28);
            int stripe = (y == 15 || y == 16) && (x >= 6 && x < 26);
            g_tex[2][y * TEX_SZ + x] = stripe
                ? pizza_gs_rgb565(40, 235, 255)
                : (panel ? pizza_gs_rgb565(36, 72, 96) : pizza_gs_rgb565(24, 38, 52));

            /* 3: Puerta dorada con franjas de peligro */
            int hazard = (((x + y) / 4) & 1) && (y < 5 || y >= 27);
            int mid = (x == 15 || x == 16);
            g_tex[3][y * TEX_SZ + x] = hazard
                ? pizza_gs_rgb565(240, 195, 20)
                : (mid ? pizza_gs_rgb565(30, 30, 36) : pizza_gs_rgb565(165, 132, 48));
        }
    }

    /* Sprites 16x16 con colorkey magenta */
    for (int y = 0; y < 16; y++) {
        for (int x = 0; x < 16; x++) {
            int dx = x - 8;
            int dy = y - 8;
            int d2 = dx * dx + dy * dy;
            /* Orb cian */
            if (d2 <= 36) {
                g_spr_orb[y * 16 + x] = (d2 <= 10)
                    ? pizza_gs_rgb565(235, 255, 255)
                    : pizza_gs_rgb565(40, 220, 255);
            } else {
                g_spr_orb[y * 16 + x] = ck;
            }
            /* Dron enemigo rojo con ojo amarillo */
            if (d2 <= 49) {
                int eye = (dy >= -3 && dy <= 0 && dx >= -3 && dx <= 3);
                g_spr_imp[y * 16 + x] = eye
                    ? pizza_gs_rgb565(255, 235, 50)
                    : ((d2 > 34) ? pizza_gs_rgb565(110, 24, 24) : pizza_gs_rgb565(225, 48, 38));
            } else {
                g_spr_imp[y * 16 + x] = ck;
            }
        }
    }
}

static int cell_solid(int mx, int my) {
    if (mx < 0 || my < 0 || mx >= MAP_W || my >= MAP_H) return 1;
    return g_map[my][mx] != 0;
}

static void render_scene(PizzaGameSurface *gs,
                         pizza_fx16_t px, pizza_fx16_t py, int32_t pang,
                         int32_t recoil, int32_t muzzle,
                         int32_t score, int32_t alive_left, uint32_t fps) {
    /* 1. Techo y piso con degradado de profundidad */
    for (int y = 0; y < FB_H / 2; y++) {
        uint8_t c = (uint8_t)(20 + ((FB_H / 2 - y) * 32) / (FB_H / 2));
        uint16_t col = pizza_gs_rgb565(c, (uint8_t)(c + 4), (uint8_t)(c + 16));
        uint16_t *row = gs->pixels + (size_t)y * gs->stride;
        for (int x = 0; x < FB_W; x++) row[x] = col;
    }
    for (int y = FB_H / 2; y < FB_H; y++) {
        uint8_t f = (uint8_t)(24 + ((y - FB_H / 2) * 58) / (FB_H / 2));
        uint16_t col = pizza_gs_rgb565(f, (uint8_t)(f - 4), (uint8_t)(f - 10));
        uint16_t *row = gs->pixels + (size_t)y * gs->stride;
        for (int x = 0; x < FB_W; x++) row[x] = col;
    }

    pizza_fx16_t dir_x = pizza_fx_cos(pang);
    pizza_fx16_t dir_y = pizza_fx_sin(pang);
    /* Plano de cámara perpendicular (FOV ~66°) */
    pizza_fx16_t plane_x = pizza_fx_mul(-dir_y, 43254); /* 0.66 en Q16 */
    pizza_fx16_t plane_y = pizza_fx_mul( dir_x, 43254);

    /* 2. DDA raycasting por columna */
    for (int x = 0; x < FB_W; x++) {
        /* cam_x en [-1.0 .. +1.0] Q16 */
        pizza_fx16_t cam_x = ((2 * x - FB_W) * PIZZA_FX_ONE) / FB_W;
        pizza_fx16_t ray_dx = dir_x + pizza_fx_mul(plane_x, cam_x);
        pizza_fx16_t ray_dy = dir_y + pizza_fx_mul(plane_y, cam_x);

        int map_x = PIZZA_FX_TO_INT(px);
        int map_y = PIZZA_FX_TO_INT(py);

        pizza_fx16_t delta_x = (ray_dx == 0) ? 0x3FFFFFFF : pizza_fx_abs(pizza_fx_div(PIZZA_FX_ONE, ray_dx));
        pizza_fx16_t delta_y = (ray_dy == 0) ? 0x3FFFFFFF : pizza_fx_abs(pizza_fx_div(PIZZA_FX_ONE, ray_dy));

        int step_x, step_y;
        pizza_fx16_t side_x, side_y;
        if (ray_dx < 0) {
            step_x = -1;
            side_x = pizza_fx_mul(px - PIZZA_FX_FROM_INT(map_x), delta_x);
        } else {
            step_x = 1;
            side_x = pizza_fx_mul(PIZZA_FX_FROM_INT(map_x + 1) - px, delta_x);
        }
        if (ray_dy < 0) {
            step_y = -1;
            side_y = pizza_fx_mul(py - PIZZA_FX_FROM_INT(map_y), delta_y);
        } else {
            step_y = 1;
            side_y = pizza_fx_mul(PIZZA_FX_FROM_INT(map_y + 1) - py, delta_y);
        }

        int hit = 0, side = 0;
        for (int iter = 0; iter < 32; iter++) {
            if (side_x < side_y) {
                side_x += delta_x;
                map_x += step_x;
                side = 0;
            } else {
                side_y += delta_y;
                map_y += step_y;
                side = 1;
            }
            if (map_x < 0 || map_y < 0 || map_x >= MAP_W || map_y >= MAP_H) {
                hit = 1;
                break;
            }
            if (g_map[map_y][map_x] > 0) {
                hit = g_map[map_y][map_x];
                break;
            }
        }

        pizza_fx16_t perp = (side == 0) ? (side_x - delta_x) : (side_y - delta_y);
        if (perp < 4096) perp = 4096;
        g_zbuf[x] = perp;

        int32_t line_h = PIZZA_FX_TO_INT(pizza_fx_div(PIZZA_FX_FROM_INT(FB_H), perp));
        if (line_h > FB_H * 6) line_h = FB_H * 6;
        int32_t y_top = (FB_H - line_h) / 2;
        int32_t y_bot = y_top + line_h;

        pizza_fx16_t wall_x = (side == 0)
            ? (py + pizza_fx_mul(perp, ray_dy))
            : (px + pizza_fx_mul(perp, ray_dx));
        uint16_t tex_u = (uint16_t)(((uint32_t)(wall_x & 0xFFFF) * TEX_SZ) >> 16);
        int tex_idx = (hit >= 1 && hit <= 4) ? (hit - 1) : 0;

        /* Atenuación por distancia + contraste lateral */
        int32_t dist_int = perp >> 14; /* cuartos de celda */
        int32_t shade = 31 - dist_int;
        if (side == 1) shade = (shade * 3) / 4;
        if (shade < 5) shade = 5;
        if (shade > 31) shade = 31;

        pizza_gs_draw_tex_column(gs, x, y_top, y_bot, g_tex[tex_idx], TEX_SZ, TEX_SZ, tex_u, (uint32_t)shade);
    }

    /* 3. Ordenar y dibujar sprites billboards con Z-buffer 1D */
    if (g_things) {
        for (int i = 0; i < MAX_THINGS; i++) {
            int32_t dx = (g_things[i].x - px) >> 8;
            int32_t dy = (g_things[i].y - py) >> 8;
            g_things[i].dist2 = dx * dx + dy * dy;
        }
        pizza_qsort(g_things, MAX_THINGS, sizeof(Thing), cmp_things_far_first);

        pizza_fx16_t det = pizza_fx_mul(plane_x, dir_y) - pizza_fx_mul(dir_x, plane_y);
        pizza_fx16_t inv_det = (det == 0) ? PIZZA_FX_ONE : pizza_fx_div(PIZZA_FX_ONE, det);
        uint32_t ck = (uint32_t)pizza_gs_rgb565(255, 0, 255);

        for (int i = 0; i < MAX_THINGS; i++) {
            if (!g_things[i].alive) continue;
            pizza_fx16_t sx = g_things[i].x - px;
            pizza_fx16_t sy = g_things[i].y - py;
            pizza_fx16_t tx = pizza_fx_mul(inv_det, pizza_fx_mul(dir_y, sx) - pizza_fx_mul(dir_x, sy));
            pizza_fx16_t ty = pizza_fx_mul(inv_det, pizza_fx_mul(-plane_y, sx) + pizza_fx_mul(plane_x, sy));
            if (ty <= 8192) continue;

            int32_t scr_x = (FB_W / 2) + PIZZA_FX_TO_INT(pizza_fx_mul(PIZZA_FX_FROM_INT(FB_W / 2), pizza_fx_div(tx, ty)));
            int32_t spr_h = PIZZA_FX_TO_INT(pizza_fx_div(PIZZA_FX_FROM_INT(FB_H), ty));
            if (spr_h <= 2 || spr_h > FB_H * 2) continue;

            int32_t shade = 31 - (ty >> 14);
            if (shade < 7) shade = 7;
            if (shade > 31) shade = 31;

            PizzaSprite sp;
            sp.pixels = (g_things[i].kind == 0) ? g_spr_orb : g_spr_imp;
            sp.w = 16; sp.h = 16; sp.stride = 16; sp.colorkey = ck;
            pizza_gs_blit_sprite_scaled_z(gs, g_zbuf, scr_x - spr_h / 2, (FB_H - spr_h) / 2,
                                          spr_h, spr_h, &sp, ty, (uint32_t)shade);
        }
    }

    /* 4. Arma en primera persona + fogonazo + mira */
    int32_t wx = FB_W / 2 - 14;
    int32_t wy = FB_H - 38 + recoil;
    if (muzzle > 0) {
        pizza_gs_fill_triangle(gs, FB_W / 2 - 16, wy + 2, FB_W / 2 + 16, wy + 2, FB_W / 2, wy - 20,
                               pizza_gs_rgb565(255, 220, 80));
    }
    pizza_gs_fill_rect(gs, wx + 6, wy - 6, 16, 16, pizza_gs_rgb565(80, 92, 110));
    pizza_gs_fill_rect(gs, wx, wy + 6, 28, 34, pizza_gs_rgb565(56, 64, 78));
    pizza_gs_fill_rect(gs, wx + 10, wy + 2, 8, 8, pizza_gs_rgb565(40, 220, 255));
    /* Mira central */
    pizza_gs_fill_rect(gs, FB_W / 2 - 4, FB_H / 2, 9, 1, 0xFFFFu);
    pizza_gs_fill_rect(gs, FB_W / 2, FB_H / 2 - 4, 1, 9, 0xFFFFu);

    /* 5. Minimapa + HUD compacto */
    for (int my = 0; my < MAP_H; my++) {
        for (int mx = 0; mx < MAP_W; mx++) {
            uint8_t c = g_map[my][mx];
            uint16_t col = (c == 0) ? pizza_gs_rgb565(18, 22, 30)
                         : ((c == 4) ? pizza_gs_rgb565(240, 200, 30) : pizza_gs_rgb565(120, 140, 165));
            pizza_gs_fill_rect(gs, 4 + mx * 3, 4 + my * 3, 3, 3, col);
        }
    }
    pizza_gs_fill_rect(gs, 4 + PIZZA_FX_TO_INT(px) * 3, 4 + PIZZA_FX_TO_INT(py) * 3, 3, 3,
                       pizza_gs_rgb565(60, 255, 90));

    pizza_gs_fill_rect_alpha50(gs, 44, 4, 210, 14, pizza_gs_rgb565(12, 16, 26));
    pizza_gs_draw_text(gs, 48, 8, "FPS:", 1, pizza_gs_rgb565(160, 200, 255));
    pizza_gs_draw_int(gs, 66, 8, (int32_t)fps, 1, 0xFFFFu);
    pizza_gs_draw_text(gs, 94, 8, "PTS:", 1, pizza_gs_rgb565(255, 210, 70));
    pizza_gs_draw_int(gs, 112, 8, score, 1, 0xFFFFu);
    pizza_gs_draw_text(gs, 152, 8, "OBJ:", 1, pizza_gs_rgb565(255, 110, 90));
    pizza_gs_draw_int(gs, 170, 8, alive_left, 1, 0xFFFFu);

    /* 6. Overlay del VirtualPad multitouch */
    pizza_pad_draw_overlay(gs, &g_pad);
}

__attribute__((section(".text.pizza_main")))
int32_t pizza_main(const PizzaApi *api, int32_t argc, const char *const *argv) {
    (void)argc; (void)argv;
    if (!api || api->magic != PIZZA_ABI_MAGIC) return PIZZA_ERR_INVALID;

    const PizzaDisplayApi *disp = pizza_display_v3(api);
    int has_disp_v3 = (disp != NULL);
    if (!disp) disp = pizza_display_v2(api);
    const PizzaInputApi *inp = pizza_get_input(api);
    const PizzaAudioApi *aud = pizza_audio_v2(api);
    if (!disp || !inp) {
        pizza_log(api, PIZZA_LOG_ERROR, TAG, "Se requiere IFACE_DISPLAY v2+ e IFACE_INPUT");
        return PIZZA_ERR_NOT_READY;
    }

    PizzaAppSurface surf;
    if (disp->acquire(&surf) != PIZZA_OK) {
        pizza_log(api, PIZZA_LOG_WARN, TAG, "Display no inicializado (ejecuta 'disp init')");
        return PIZZA_ERR_NOT_READY;
    }
    (void)disp->set_orientation(PIZZA_ORIENT_90); /* 1280x800 -> 320x200 x4 exacto en PPA */
    (void)disp->surface(&surf);

    /* Reservar heap libre de 64 KiB sobre APP_HEAP para demostrar `PizzaHeap` */
    void *heap_mem = api->alloc(64u * 1024u, 16u);
    if (heap_mem && pizza_heap_init(&g_heap, heap_mem, 64u * 1024u) == 0) {
        g_things = (Thing *)pizza_heap_calloc(&g_heap, MAX_THINGS, sizeof(Thing));
    }
    if (g_things) {
        static const int coords[MAX_THINGS][3] = {
            {3, 2, 0}, {4, 7, 1}, {7, 3, 1}, {9, 2, 0},
            {9, 7, 1}, {6, 9, 0}, {2, 9, 1}, {10, 10, 1},
        };
        for (int i = 0; i < MAX_THINGS; i++) {
            g_things[i].x = PIZZA_FX_FROM_INT(coords[i][0]) + PIZZA_FX_HALF;
            g_things[i].y = PIZZA_FX_FROM_INT(coords[i][1]) + PIZZA_FX_HALF;
            g_things[i].kind = (uint8_t)coords[i][2];
            g_things[i].alive = 1u;
        }
    }

    build_textures();
    pizza_pad_init(&g_pad, 1280, 800);
    pizza_mixer_init(&g_mixer, 22050u);
    if (aud) {
        (void)aud->set_volume(75u);
        (void)pizza_mixer_open(&g_mixer, aud);
        pizza_mixer_play_sfx(&g_mixer, PIZZA_WAVE_TRIANGLE, 260u, 780u, 160u, 180u, 0);
    }

    PizzaGameSurface gs = pizza_gs_make(g_fb, FB_W, FB_H, FB_W);
    pizza_game_loop_init(&g_loop, PIZZA_TIC_DOOM_US, api->uptime_us());

    pizza_fx16_t px = PIZZA_FX_FROM_INT(1) + PIZZA_FX_HALF;
    pizza_fx16_t py = PIZZA_FX_FROM_INT(1) + PIZZA_FX_HALF;
    int32_t pang = 64;
    int32_t recoil = 0;
    int32_t muzzle = 0;
    int32_t fire_cd = 0;
    int32_t score = 0;
    int running = 1;

    pizza_log(api, PIZZA_LOG_INFO, TAG,
                  has_disp_v3 ? "Raycaster 2.5D activo (PPA 4x 320x200->1280x800 + Audio PCM v2 + Multitouch)"
                              : "Raycaster 2.5D activo (fallback DISPLAY v2)");

    while (running) {
        uint32_t now_ms = (uint32_t)api->uptime_ms();
        PizzaInputEvent ev;
        while (inp->poll(&ev) == 1) {
            pizza_pad_feed_event(&g_pad, &ev, now_ms);
        }

        uint32_t steps = pizza_game_loop_begin_frame(&g_loop, api->uptime_us());
        if (steps == 0u) steps = 1u;

        for (uint32_t s = 0; s < steps; s++) {
            pizza_pad_update(&g_pad, now_ms);
            if ((g_pad.just_pressed & PIZZA_BTN_MENU) != 0u) {
                running = 0;
                break;
            }

            /* Giro (stick X o teclas A/D) */
            int32_t turn = 0;
            if (g_pad.stick_held && g_pad.stick_x != 0) turn = (g_pad.stick_x * 16) / 256;
            else if ((g_pad.held & PIZZA_BTN_LEFT) != 0u) turn = -12;
            else if ((g_pad.held & PIZZA_BTN_RIGHT) != 0u) turn = 12;
            pang = (pang + turn) & PIZZA_ANG_MASK;

            /* Avance/retroceso + strafe */
            pizza_fx16_t fwd = 0;
            if (g_pad.stick_held && g_pad.stick_y != 0) fwd = (-g_pad.stick_y * 7200) / 256;
            else if ((g_pad.held & PIZZA_BTN_UP) != 0u) fwd = 6400;
            else if ((g_pad.held & PIZZA_BTN_DOWN) != 0u) fwd = -5200;

            pizza_fx16_t strafe = 0;
            if ((g_pad.held & PIZZA_BTN_STRAFE_L) != 0u) strafe = -5400;
            if ((g_pad.held & PIZZA_BTN_STRAFE_R) != 0u) strafe =  5400;

            pizza_fx16_t cs = pizza_fx_cos(pang);
            pizza_fx16_t sn = pizza_fx_sin(pang);
            pizza_fx16_t vx = pizza_fx_mul(cs, fwd) + pizza_fx_mul(-sn, strafe);
            pizza_fx16_t vy = pizza_fx_mul(sn, fwd) + pizza_fx_mul( cs, strafe);

            pizza_fx16_t margin = 14000;
            pizza_fx16_t nx = px + vx;
            pizza_fx16_t ny = py + vy;
            if (!cell_solid(PIZZA_FX_TO_INT(nx + (vx > 0 ? margin : -margin)), PIZZA_FX_TO_INT(py))) px = nx;
            if (!cell_solid(PIZZA_FX_TO_INT(px), PIZZA_FX_TO_INT(ny + (vy > 0 ? margin : -margin)))) py = ny;

            /* USE: abrir puerta dorada (celda == 4) delante del jugador */
            if ((g_pad.just_pressed & PIZZA_BTN_USE) != 0u) {
                int tx = PIZZA_FX_TO_INT(px + cs);
                int ty = PIZZA_FX_TO_INT(py + sn);
                if (tx >= 0 && ty >= 0 && tx < MAP_W && ty < MAP_H && g_map[ty][tx] == 4) {
                    g_map[ty][tx] = 0;
                    score += 50;
                    pizza_mixer_play_sfx(&g_mixer, PIZZA_WAVE_SAW, 140u, 360u, 220u, 180u, 0);
                }
            }

            /* Recoger orbs de energía al acercarse */
            if (g_things) {
                for (int i = 0; i < MAX_THINGS; i++) {
                    if (!g_things[i].alive || g_things[i].kind != 0) continue;
                    if (pizza_fx_abs(g_things[i].x - px) < 32768 && pizza_fx_abs(g_things[i].y - py) < 32768) {
                        g_things[i].alive = 0u;
                        score += 100;
                        pizza_mixer_play_sfx(&g_mixer, PIZZA_WAVE_TRIANGLE, 520u, 1100u, 140u, 200u, 0);
                    }
                }
            }

            /* FIRE: disparo láser + hitscan contra drones */
            if (fire_cd > 0) fire_cd--;
            if (recoil > 0) recoil -= 2;
            if (muzzle > 0) muzzle--;
            if ((g_pad.held & PIZZA_BTN_FIRE) != 0u && fire_cd == 0) {
                fire_cd = 7;
                recoil = 8;
                muzzle = 2;
                pizza_mixer_play_sfx(&g_mixer, PIZZA_WAVE_SQUARE, 760u, 140u, 110u, 190u, 0);
                if (g_things) {
                    for (int i = 0; i < MAX_THINGS; i++) {
                        if (!g_things[i].alive || g_things[i].kind != 1) continue;
                        pizza_fx16_t dx = g_things[i].x - px;
                        pizza_fx16_t dy = g_things[i].y - py;
                        pizza_fx16_t along = pizza_fx_mul(dx, cs) + pizza_fx_mul(dy, sn);
                        pizza_fx16_t side  = pizza_fx_abs(pizza_fx_mul(dx, -sn) + pizza_fx_mul(dy, cs));
                        if (along > 0 && along < PIZZA_FX_FROM_INT(7) && side < 26000) {
                            g_things[i].alive = 0u;
                            score += 200;
                            pizza_mixer_play_sfx(&g_mixer, PIZZA_WAVE_NOISE, 400u, 90u, 240u, 220u, 0);
                            break;
                        }
                    }
                }
            }
        }

        int32_t alive_left = 0;
        if (g_things) {
            for (int i = 0; i < MAX_THINGS; i++) if (g_things[i].alive) alive_left++;
        }

        render_scene(&gs, px, py, pang, recoil, muzzle, score, alive_left, g_loop.fps);

        if (has_disp_v3) {
            (void)disp->present_scaled_rgb565(g_fb, FB_W, FB_H, FB_W, PIZZA_PRESENT_SCALE_STRETCH);
        } else {
            (void)disp->blit_rgb565(0, 0, FB_W, FB_H, g_fb, FB_W);
            (void)disp->present_rect(0, 0, FB_W, FB_H);
        }

        if (aud) pizza_mixer_pump(&g_mixer, aud);
        api->yield_kernel();
        /* Drenar eventos táctiles llegados durante el present/VSync para mínima latencia */
        while (inp->poll(&ev) == 1) {
            pizza_pad_feed_event(&g_pad, &ev, (uint32_t)api->uptime_ms());
        }
    }

    if (aud) pizza_mixer_close(&g_mixer, aud);
    if (g_things) pizza_heap_free(&g_heap, g_things);
    (void)disp->release();
    return PIZZA_OK;
}
