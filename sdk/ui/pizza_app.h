/*
 * pizza_app.h — Runtime gráfico sin fricción con hardware para apps `/bin` (Fase 35).
 *
 * Encapsula `PizzaAppCtx`, `PizzaTheme`, `PizzaDirtyRect`, `PizzaLayerStack`,
 * `PizzaUiSignalQueue`, gestión de orientación, entrada táctil/teclado, salida
 * limpia (`POWER`/`q`/`ESC`/`Ctrl+C`) y pacing cooperativo PPA/2D-DMA.
 *
 * Header-only, freestanding C99/C11/C++17, cero heap, cero libc.
 */

#ifndef PIZZA_UI_APP_H
#define PIZZA_UI_APP_H

#include "pizza_widgets.h"
#include "pizza_controls.h"
#include "pizza_keyboard.h"
#include "pizza_extras.h"

#ifdef __cplusplus
extern "C" {
#endif

#define PIZZA_LAYER_BASE_ID 0

typedef struct {
    PizzaAppCtx        ctx;
    PizzaTheme         theme;
    PizzaDirtyRect     dirty;
    PizzaLayerStack    layers;
    PizzaUiSignalQueue signals;
    PizzaRect          screen;
    uint8_t            orient;
    uint8_t            exit_requested;
    uint8_t            needs_full_redraw;
    uint32_t           frame_ms;
    uint32_t           last_present_ms;
} PizzaUiApp;

static inline uint32_t pizza_ui_app_uptime_ms(const PizzaUiApp *app) {
    if (!app || !app->ctx.api || !app->ctx.api->uptime_ms) return 0u;
    return (uint32_t)app->ctx.api->uptime_ms();
}

static inline void pizza_ui_app_shutdown(PizzaUiApp *app) {
    if (!app) return;
    pizza_app_shutdown(&app->ctx);
}

/* Inicializa DISPLAY + INPUT (+ flags extra como PIZZA_NEED_TELEMETRY / FS / NET),
 * fija orientación, calcula viewport real, crea LAYER_BASE=0 y aplica la paleta. */
static inline int32_t pizza_ui_app_init(PizzaUiApp *app,
                                        const PizzaApi *api,
                                        uint32_t extra_need_flags,
                                        uint8_t orient,
                                        PizzaTheme theme) {
    int32_t rc;
    int32_t w, h;
    if (!app) return PIZZA_ERR_INVALID;

    rc = pizza_app_init(&app->ctx, api,
                        extra_need_flags | PIZZA_NEED_DISPLAY | PIZZA_NEED_INPUT);
    if (rc != PIZZA_OK) return rc;

    (void)pizza_ctx_set_orientation(&app->ctx, orient);
    if (app->ctx.disp && app->ctx.disp->surface) {
        (void)app->ctx.disp->surface(&app->ctx.surf);
    }
    app->ctx.surf.orientation = orient;
    app->orient = orient;
    w = pizza_board_surface_w(&app->ctx.surf);
    h = pizza_board_surface_h(&app->ctx.surf);
    app->screen = pizza_rect(0, 0, w, h);

    app->theme = theme;
    pizza_dirty_reset(&app->dirty);
    pizza_layers_init(&app->layers, app->screen);
    pizza_layers_add(&app->layers, PIZZA_LAYER_BASE_ID, app->screen, 1, 0);
    pizza_sig_init(&app->signals);

    app->exit_requested = 0u;
    app->needs_full_redraw = 1u;
    app->frame_ms = PIZZA_FRAME_30FPS_MS;
    app->last_present_ms = pizza_ui_app_uptime_ms(app);
    return PIZZA_OK;
}

/* Cambia la paleta en vivo y solicita repintado completo de todas las capas visibles. */
static inline void pizza_ui_app_set_theme(PizzaUiApp *app, PizzaTheme theme) {
    if (!app) return;
    app->theme = theme;
    app->needs_full_redraw = 1u;
    pizza_layers_mark_all_dirty(&app->layers);
}

/* Cambia la orientación lógica en vivo, actualiza `app->screen` y la capa base. */
static inline int32_t pizza_ui_app_set_orientation(PizzaUiApp *app, uint8_t orient) {
    int32_t rc, w, h;
    if (!app) return PIZZA_ERR_INVALID;
    rc = pizza_ctx_set_orientation(&app->ctx, orient);
    if (rc != PIZZA_OK) return rc;
    if (app->ctx.disp && app->ctx.disp->surface) {
        (void)app->ctx.disp->surface(&app->ctx.surf);
    }
    app->ctx.surf.orientation = orient;
    app->orient = orient;
    w = pizza_board_surface_w(&app->ctx.surf);
    h = pizza_board_surface_h(&app->ctx.surf);
    app->screen = pizza_rect(0, 0, w, h);
    app->layers.viewport = app->screen;
    pizza_layers_set_bounds(&app->layers, PIZZA_LAYER_BASE_ID, app->screen);
    app->needs_full_redraw = 1u;
    pizza_layers_mark_all_dirty(&app->layers);
    return PIZZA_OK;
}

/* Limpia todo el framebuffer con el color de fondo del tema (vía kernel acelerado) y marca dirty. */
static inline void pizza_ui_app_clear_bg(PizzaUiApp *app) {
    uint16_t bg;
    if (!app) return;
    bg = app->theme.bg;
    if (app->ctx.disp && app->ctx.disp->clear) {
        uint8_t r, g, b;
        pizza_rgb565_to_rgb888(bg, &r, &g, &b);
        (void)app->ctx.disp->clear(r, g, b);
    } else {
        pizza_fb_fill_rect(&app->ctx.surf, 0, 0, app->screen.w, app->screen.h, bg);
    }
    pizza_dirty_add(&app->dirty, 0, 0, app->screen.w, app->screen.h);
}

/* Obtiene el siguiente evento de entrada; marca `exit_requested` ante POWER/q/ESC/Ctrl+C. */
static inline int pizza_ui_app_poll_input(PizzaUiApp *app, PizzaInputEvent *out_ev) {
    if (!app || !out_ev || !app->ctx.inp || !app->ctx.inp->poll) return 0;
    if (pizza_ctx_poll_usb_exit(&app->ctx)) {
        app->exit_requested = 1u;
    }
    if (app->ctx.inp->poll(out_ev) == 1) {
        if (pizza_ctx_is_exit_event(out_ev)) {
            app->exit_requested = 1u;
        }
        return 1;
    }
    return 0;
}

static inline int pizza_ui_app_emit(PizzaUiApp *app,
                                    uint16_t type,
                                    int32_t source_id,
                                    int32_t i0,
                                    int32_t i1,
                                    void *ptr) {
    if (!app) return 0;
    return pizza_sig_emit(&app->signals, type, source_id, i0, i1, ptr);
}

static inline int pizza_ui_app_pop_signal(PizzaUiApp *app, PizzaUiSignal *out_sig) {
    if (!app) return 0;
    return pizza_sig_pop(&app->signals, out_sig);
}

/* Presenta únicamente las regiones sucias (PPA/2D-DMA) y realiza pacing reactivo:
 * despierta de inmediato (< 1 ms) si llega entrada táctil o serial pendiente. */
static inline int32_t pizza_ui_app_present(PizzaUiApp *app) {
    int32_t rc = PIZZA_OK;
    uint32_t now, dt;
    if (!app) return PIZZA_ERR_INVALID;
    if (app->dirty.dirty) {
        rc = pizza_dirty_flush(&app->ctx, &app->dirty);
        app->last_present_ms = pizza_ui_app_uptime_ms(app);
    }
    now = pizza_ui_app_uptime_ms(app);
    dt = now - app->last_present_ms;
    if (app->ctx.api && app->ctx.api->yield_kernel && dt < app->frame_ms) {
        uint32_t wait = app->frame_ms - dt;
        uint32_t deadline;
        if (wait > 16u) wait = 16u;
        deadline = now + wait;
        while ((int32_t)(pizza_ui_app_uptime_ms(app) - deadline) < 0) {
            app->ctx.api->yield_kernel();
            if (app->ctx.inp && app->ctx.inp->pending && app->ctx.inp->pending() > 0u) {
                break;
            }
            if (app->ctx.api->sleep_ms) {
                app->ctx.api->sleep_ms(1u);
            }
        }
    } else if (app->ctx.api && app->ctx.api->yield_kernel) {
        app->ctx.api->yield_kernel();
    }
    return rc;
}

#ifdef __cplusplus
} /* extern "C" */

/* Guardia RAII opcional para C++17: libera pantalla y dispositivos al salir de `pizza_main`. */
struct PizzaUiScope {
    PizzaUiApp app;
    int32_t    rc;

    PizzaUiScope(const PizzaApi *api,
                 uint32_t extra_need_flags,
                 uint8_t orient,
                 PizzaTheme theme = pizza_theme_midnight())
        : app{}, rc(PIZZA_ERR_INVALID) {
        rc = pizza_ui_app_init(&app, api, extra_need_flags, orient, theme);
    }
    ~PizzaUiScope() {
        pizza_ui_app_shutdown(&app);
    }
    PizzaUiScope(const PizzaUiScope &) = delete;
    PizzaUiScope &operator=(const PizzaUiScope &) = delete;
    bool ok() const { return rc == PIZZA_OK; }
};
#endif

#endif /* PIZZA_UI_APP_H */
