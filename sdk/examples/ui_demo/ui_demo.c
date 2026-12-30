/*
 * ui_demo.c — Demo completa de 4 pestañas del SDK modular `pizza_ui.h` (Fase 36).
 *
 * Ejercita sin una sola coordenada en píxeles hardcodeada:
 *   - Pestaña 1 ("Eventos"): Grilla 3x2 de botones + Lista táctil scrollable + Paletas + Padding + PizzaUiDialog.
 *   - Pestaña 2 ("Sliders"): Sliders H/V (step + punto fijo °C), PizzaUiStepper (hold-repeat), PizzaUiSwitch (LED real).
 *   - Pestaña 3 ("Teclado"): 3 PizzaUiTextInput (Texto QWERTY, Password ***, IP/Puerto Numpad 4x4) + PizzaUiKeyboard.
 *   - Pestaña 4 ("Grafico"): PizzaUiChart multi-canal (IMU real o señal sintética) + PizzaUiToast con auto-TTL.
 *   - Rotación dinámica 0° <-> 90° recalculando todas las grillas y capas Z.
 */

#define PIZZA_PROVIDE_MEMOPS
#include "../../pizza_ui.h"

/* IDs de widgets y capas */
enum {
    SEG_TABS       = 10,

    /* Tab 0: Eventos y Lista */
    BTN_ADD_EVENT  = 100,
    BTN_ALERT      = 101,
    BTN_AUTO_FEED  = 102,
    BTN_THEME      = 103,
    BTN_PADDING    = 104,
    BTN_MODAL      = 105,
    BTN_LIST_UP    = 110,
    BTN_LIST_DOWN  = 111,
    BTN_LIST_CLR   = 112,
    LIST_EVENTS    = 150,

    /* Tab 1: Sliders y Controles HMI */
    SLD_BRIGHT     = 200,
    SLD_TEMP       = 201,
    SLD_LEVEL_V    = 202,
    STP_THRESH     = 210,
    SW_AUTOCAL     = 220,
    SW_LED         = 221,

    /* Tab 2: Teclado y Campos de texto */
    INP_SSID       = 300,
    INP_PASS       = 301,
    INP_IP         = 302,
    BTN_INP_SAVE   = 310,
    BTN_INP_MODAL  = 311,
    KBD_MAIN       = 350,

    /* Tab 3: Gráfico en vivo */
    CHART_MAIN     = 400,
    BTN_CH_PAUSE   = 410,
    BTN_CH_AUTO    = 411,
    BTN_CH_CLR     = 412,
    BTN_CH_TOAST   = 413,

    /* Footer y Modal */
    BTN_ROTATE     = 500,
    BTN_EXIT       = 501,
    DLG_MAIN       = 600
};

#define MAX_EVENTS     32u
#define CHART_SAMPLES  96u

typedef struct {
    PizzaUiApp       app;

    /* Grillas principales */
    PizzaGrid        root_grid;
    PizzaGrid        footer_grid;

    /* Tab 0 */
    PizzaGrid        t0_body_grid;
    PizzaGrid        t0_ctrl_grid;
    PizzaGrid        t0_list_panel;
    PizzaGrid        t0_list_tools;
    PizzaUiButton    ctrl_btns[6];
    PizzaUiButton    list_btns[3];
    PizzaUiList      event_list;
    PizzaUiListItem  event_items[MAX_EVENTS];

    /* Tab 1 */
    PizzaGrid        t1_split_grid;
    PizzaGrid        t1_left_grid;
    PizzaUiSlider    sld_bright;
    PizzaUiSlider    sld_temp;
    PizzaUiSlider    sld_level_v;
    PizzaUiStepper   stp_thresh;
    PizzaUiSwitch    sw_autocal;
    PizzaUiSwitch    sw_led;

    /* Tab 2 */
    PizzaGrid        t2_form_grid;
    PizzaGrid        t2_actions_grid;
    PizzaUiTextInput inp_ssid;
    PizzaUiTextInput inp_pass;
    PizzaUiTextInput inp_ip;
    char             buf_ssid[48];
    char             buf_pass[36];
    char             buf_ip[24];
    PizzaUiButton    t2_btns[2];

    /* Tab 3 */
    PizzaGrid        t3_grid;
    PizzaGrid        t3_btns_grid;
    PizzaUiChart     chart;
    int32_t          ch0_buf[CHART_SAMPLES];
    int32_t          ch1_buf[CHART_SAMPLES];
    int32_t          ch2_buf[CHART_SAMPLES];
    PizzaUiButton    t3_btns[4];

    /* Navegación, Footer y Capas Z globales */
    PizzaUiSegmented tabs;
    PizzaUiButton    footer_btns[2];
    PizzaUiDialog    dialog;
    PizzaUiKeyboard  kbd;
    PizzaUiToast     toast;

    /* Temporizadores y estado */
    PizzaUiTimer     tmr_telem;
    PizzaUiTimer     tmr_feed;
    PizzaUiTimer     tmr_chart;

    uint32_t         theme_idx;
    uint8_t          pad_mode;
    uint8_t          auto_feed;
    uint8_t          chart_paused;
    uint32_t         event_seq;
    uint32_t         synth_phase;
    char             header_meta[32];
    char             status_line[64];
    uint8_t          header_dirty;
    uint8_t          status_dirty;
} DemoState;

static DemoState g;

static int32_t pad_outer_for_mode(uint8_t m) {
    return (m == 0u) ? PIZZA_PAD_SM : ((m == 2u) ? PIZZA_PAD_XL : PIZZA_PAD_MD);
}
static int32_t pad_inner_for_mode(uint8_t m) {
    return (m == 0u) ? PIZZA_PAD_XS : ((m == 2u) ? PIZZA_PAD_LG : PIZZA_PAD_SM);
}
static int32_t gap_for_mode(uint8_t m) {
    return (m == 0u) ? PIZZA_GAP_SM : ((m == 2u) ? PIZZA_GAP_LG : PIZZA_GAP_MD);
}
static const char *pad_mode_name(uint8_t m) {
    return (m == 0u) ? "Compacto" : ((m == 2u) ? "Amplio" : "Normal");
}

static void demo_set_status(const char *msg) {
    pizza_ui_cstr_copy(g.status_line, sizeof(g.status_line), msg);
    g.status_dirty = 1u;
}

static void demo_relayout(void) {
    int32_t pad_o = pad_outer_for_mode(g.pad_mode);
    int32_t pad_i = pad_inner_for_mode(g.pad_mode);
    int32_t gap   = gap_for_mode(g.pad_mode);
    int landscape = pizza_board_is_landscape(g.app.orient);

    /* Capa 0 — Grilla raíz: Header (70) + Tabs (56) + Cuerpo (1fr) + Footer (82) */
    {
        PizzaTrack rr[4];
        rr[0] = pizza_track_px(70);
        rr[1] = pizza_track_px(56);
        rr[2] = pizza_track_fr(1);
        rr[3] = pizza_track_px(82);
        g.root_grid = pizza_grid_tracks(
            g.app.screen, (const PizzaTrack *)0, 1u, rr, 4u,
            pizza_insets_all(pad_o), gap, gap
        );
    }

    pizza_seg_place(&g.tabs, &g.root_grid, 0u, 1u, 1u, 1u);

    /* Footer: Progreso/Estado (3fr) + Rotar (1fr) + Salir (1fr) */
    {
        int32_t fw[3] = { 3, 1, 1 };
        g.footer_grid = pizza_grid_weighted(
            pizza_grid_cell(&g.root_grid, 0u, 3u),
            fw, 3u, (const int32_t *)0, 1u,
            pizza_insets_none(), gap, gap
        );
        pizza_btn_place(&g.footer_btns[0], &g.footer_grid, 1u, 0u, 1u, 1u);
        pizza_btn_place(&g.footer_btns[1], &g.footer_grid, 2u, 0u, 1u, 1u);
    }

    /* ---- Tab 0: Controles + Lista táctil ---- */
    {
        PizzaRect body = pizza_grid_cell(&g.root_grid, 0u, 2u);
        if (landscape) {
            PizzaTrack bc[2];
            bc[0] = pizza_track_pct(42);
            bc[1] = pizza_track_fr(1);
            g.t0_body_grid = pizza_grid_tracks(body, bc, 2u, (const PizzaTrack *)0, 1u,
                                               pizza_insets_none(), gap, gap);
            g.t0_ctrl_grid = pizza_grid_sub_uniform(&g.t0_body_grid, 0u, 0u, 1u, 1u,
                                                    2u, 3u, pizza_insets_all(pad_i), gap, gap);
            {
                PizzaTrack lc[2];
                lc[0] = pizza_track_fr(1);
                lc[1] = pizza_track_px(92);
                g.t0_list_panel = pizza_grid_sub_tracks(&g.t0_body_grid, 1u, 0u, 1u, 1u,
                                                        lc, 2u, (const PizzaTrack *)0, 1u,
                                                        pizza_insets_none(), gap, gap);
            }
        } else {
            PizzaTrack br[2];
            br[0] = pizza_track_pct(34);
            br[1] = pizza_track_fr(1);
            g.t0_body_grid = pizza_grid_tracks(body, (const PizzaTrack *)0, 1u, br, 2u,
                                               pizza_insets_none(), gap, gap);
            g.t0_ctrl_grid = pizza_grid_sub_uniform(&g.t0_body_grid, 0u, 0u, 1u, 1u,
                                                    3u, 2u, pizza_insets_all(pad_i), gap, gap);
            {
                PizzaTrack lc[2];
                lc[0] = pizza_track_fr(1);
                lc[1] = pizza_track_px(92);
                g.t0_list_panel = pizza_grid_sub_tracks(&g.t0_body_grid, 0u, 1u, 1u, 1u,
                                                        lc, 2u, (const PizzaTrack *)0, 1u,
                                                        pizza_insets_none(), gap, gap);
            }
        }
        g.t0_list_tools = pizza_grid_sub_uniform(&g.t0_list_panel, 1u, 0u, 1u, 1u,
                                                 1u, 3u, pizza_insets_none(), gap, gap);
        {
            uint8_t idx;
            for (idx = 0u; idx < 6u; ++idx) {
                uint8_t c = landscape ? (uint8_t)(idx % 2u) : (uint8_t)(idx % 3u);
                uint8_t r = landscape ? (uint8_t)(idx / 2u) : (uint8_t)(idx / 3u);
                pizza_btn_place(&g.ctrl_btns[idx], &g.t0_ctrl_grid, c, r, 1u, 1u);
                g.ctrl_btns[idx].padding = pizza_insets_all(pad_i);
            }
        }
        pizza_btn_set_subtitle(&g.ctrl_btns[3], g.app.theme.name);
        pizza_btn_set_subtitle(&g.ctrl_btns[4], pad_mode_name(g.pad_mode));
        pizza_list_place(&g.event_list, &g.t0_list_panel, 0u, 0u, 1u, 1u);
        g.event_list.padding = pizza_insets_all(pad_i);
        pizza_btn_place(&g.list_btns[0], &g.t0_list_tools, 0u, 0u, 1u, 1u);
        pizza_btn_place(&g.list_btns[1], &g.t0_list_tools, 0u, 1u, 1u, 1u);
        pizza_btn_place(&g.list_btns[2], &g.t0_list_tools, 0u, 2u, 1u, 1u);
    }

    /* ---- Tab 1: Sliders H/V + Stepper + Switches ---- */
    {
        PizzaRect body = pizza_grid_cell(&g.root_grid, 0u, 2u);
        int32_t sw[2] = { 4, 1 };
        g.t1_split_grid = pizza_grid_weighted(body, sw, 2u, (const int32_t *)0, 1u,
                                              pizza_insets_none(), gap, gap);
        g.t1_left_grid = pizza_grid_sub_uniform(&g.t1_split_grid, 0u, 0u, 1u, 1u,
                                                1u, 5u, pizza_insets_none(), gap, gap);
        pizza_slider_place(&g.sld_bright,  &g.t1_left_grid, 0u, 0u, 1u, 1u);
        pizza_slider_place(&g.sld_temp,    &g.t1_left_grid, 0u, 1u, 1u, 1u);
        pizza_stepper_place(&g.stp_thresh, &g.t1_left_grid, 0u, 2u, 1u, 1u);
        pizza_switch_place(&g.sw_autocal,  &g.t1_left_grid, 0u, 3u, 1u, 1u);
        pizza_switch_place(&g.sw_led,      &g.t1_left_grid, 0u, 4u, 1u, 1u);
        pizza_slider_place(&g.sld_level_v, &g.t1_split_grid, 1u, 0u, 1u, 1u);
    }

    /* ---- Tab 2: Formulario + Teclado Táctil ---- */
    {
        PizzaRect body = pizza_grid_cell(&g.root_grid, 0u, 2u);
        PizzaTrack fr[5];
        fr[0] = pizza_track_px(76);
        fr[1] = pizza_track_px(76);
        fr[2] = pizza_track_px(76);
        fr[3] = pizza_track_px(72);
        fr[4] = pizza_track_fr(1); /* Espacio libre inferior para vista cómoda con teclado */
        g.t2_form_grid = pizza_grid_tracks(body, (const PizzaTrack *)0, 1u, fr, 5u,
                                           pizza_insets_all(pad_i), gap, gap);
        pizza_input_place(&g.inp_ssid, &g.t2_form_grid, 0u, 0u, 1u, 1u);
        pizza_input_place(&g.inp_pass, &g.t2_form_grid, 0u, 1u, 1u, 1u);
        pizza_input_place(&g.inp_ip,   &g.t2_form_grid, 0u, 2u, 1u, 1u);
        g.t2_actions_grid = pizza_grid_sub_uniform(&g.t2_form_grid, 0u, 3u, 1u, 1u,
                                                   2u, 1u, pizza_insets_none(), gap, gap);
        pizza_btn_place(&g.t2_btns[0], &g.t2_actions_grid, 0u, 0u, 1u, 1u);
        pizza_btn_place(&g.t2_btns[1], &g.t2_actions_grid, 1u, 0u, 1u, 1u);
    }

    /* ---- Tab 3: Gráfico multi-canal en vivo ---- */
    {
        PizzaRect body = pizza_grid_cell(&g.root_grid, 0u, 2u);
        PizzaTrack cr[2];
        cr[0] = pizza_track_fr(1);
        cr[1] = pizza_track_px(74);
        g.t3_grid = pizza_grid_tracks(body, (const PizzaTrack *)0, 1u, cr, 2u,
                                      pizza_insets_none(), gap, gap);
        pizza_chart_place(&g.chart, &g.t3_grid, 0u, 0u, 1u, 1u);
        g.t3_btns_grid = pizza_grid_sub_uniform(&g.t3_grid, 0u, 1u, 1u, 1u,
                                                4u, 1u, pizza_insets_none(), gap, gap);
        pizza_btn_place(&g.t3_btns[0], &g.t3_btns_grid, 0u, 0u, 1u, 1u);
        pizza_btn_place(&g.t3_btns[1], &g.t3_btns_grid, 1u, 0u, 1u, 1u);
        pizza_btn_place(&g.t3_btns[2], &g.t3_btns_grid, 2u, 0u, 1u, 1u);
        pizza_btn_place(&g.t3_btns[3], &g.t3_btns_grid, 3u, 0u, 1u, 1u);
    }

    /* Capas Z globales: Diálogo modal y Teclado táctil */
    pizza_dialog_relayout(&g.dialog, g.app.screen);
    pizza_kbd_set_rect(&g.kbd, pizza_kbd_default_rect(g.app.screen));

    g.app.needs_full_redraw = 1u;
    g.header_dirty = 1u;
    g.status_dirty = 1u;
}

static void demo_push_event(const char *prefix, const char *meta, PizzaUiRole role) {
    char title[PIZZA_LIST_TITLE_CAP];
    PizzaStrBuf sb;
    g.event_seq += 1u;
    pizza_sb_init(&sb, title, sizeof(title));
    pizza_sb_char(&sb, '#');
    pizza_sb_u32(&sb, g.event_seq);
    pizza_sb_char(&sb, ' ');
    pizza_sb_str(&sb, prefix);
    pizza_list_push_ring(&g.event_list, (int32_t)g.event_seq, title, meta, role, (int32_t)role);
    g.status_dirty = 1u;
}

static void demo_refresh_telemetry(void) {
    PizzaTelemetrySnapshot snap;
    PizzaStrBuf sb;
    pizza_sb_init(&sb, g.header_meta, sizeof(g.header_meta));
    if (g.app.ctx.telem && g.app.ctx.telem->snapshot &&
        g.app.ctx.telem->snapshot(&snap) == PIZZA_OK) {
        if ((snap.valid_mask & PIZZA_TELEM_RTC) != 0u) {
            pizza_sb_u2(&sb, snap.rtc_hour);
            pizza_sb_char(&sb, ':');
            pizza_sb_u2(&sb, snap.rtc_min);
            pizza_sb_char(&sb, ':');
            pizza_sb_u2(&sb, snap.rtc_sec);
        }
        if ((snap.valid_mask & PIZZA_TELEM_POWER) != 0u) {
            if (sb.len > 0u) pizza_sb_str(&sb, " | ");
            pizza_sb_u32(&sb, (uint32_t)snap.bat_pct);
            pizza_sb_char(&sb, '%');
        }
    }
    if (sb.len == 0u) {
        pizza_sb_u32(&sb, pizza_ui_app_uptime_ms(&g.app) / 1000u);
        pizza_sb_char(&sb, 's');
    }
    g.header_dirty = 1u;
}

static void demo_sample_chart(void) {
    PizzaTelemetrySnapshot snap;
    int got_imu = 0;
    if (g.chart_paused) return;
    if (g.app.ctx.telem && g.app.ctx.telem->snapshot &&
        g.app.ctx.telem->snapshot(&snap) == PIZZA_OK &&
        (snap.valid_mask & PIZZA_TELEM_IMU) != 0u) {
        pizza_chart_push(&g.chart, 0u, (int32_t)snap.accel_mg[0]);
        pizza_chart_push(&g.chart, 1u, (int32_t)snap.accel_mg[1]);
        pizza_chart_push(&g.chart, 2u, (int32_t)snap.accel_mg[2]);
        got_imu = 1;
    }
    if (!got_imu) {
        /* Señales triangulares/cuadradas deterministas sin floats para probar el gráfico */
        uint32_t p = g.synth_phase++;
        int32_t tri0 = (int32_t)((p * 17u) % 200u);
        if (tri0 > 100) tri0 = 200 - tri0;
        tri0 = (tri0 - 50) * 16;
        int32_t tri1 = (int32_t)(((p + 25u) * 11u) % 200u);
        if (tri1 > 100) tri1 = 200 - tri1;
        tri1 = (tri1 - 50) * 12;
        int32_t lvl  = (g.sld_level_v.value - 50) * 18;
        pizza_chart_push(&g.chart, 0u, tri0);
        pizza_chart_push(&g.chart, 1u, tri1);
        pizza_chart_push(&g.chart, 2u, lvl);
    }
}

static void demo_handle_signals(uint32_t now_ms) {
    PizzaUiSignal sig;
    while (pizza_ui_app_pop_signal(&g.app, &sig)) {
        if (pizza_list_on_signal(&g.event_list, &sig)) {
            g.status_dirty = 1u;
        }

        if (sig.type == (uint16_t)PIZZA_SIG_TAB_CHANGED && sig.source_id == SEG_TABS) {
            g.app.needs_full_redraw = 1u;
            demo_set_status("Pestana cambiada");
            continue;
        }

        if (sig.type == (uint16_t)PIZZA_SIG_INPUT_FOCUS && sig.ptr != (void *)0) {
            pizza_kbd_open_for_input(&g.kbd, (PizzaUiTextInput *)sig.ptr);
            g.app.needs_full_redraw = 1u;
            continue;
        }

        if (sig.type == (uint16_t)PIZZA_SIG_KBD_SUBMIT) {
            char msg[64];
            PizzaStrBuf sb;
            pizza_sb_init(&sb, msg, sizeof(msg));
            pizza_sb_str(&sb, "Texto confirmado (");
            pizza_sb_i32(&sb, sig.i0);
            pizza_sb_str(&sb, " B)");
            demo_set_status(msg);
            pizza_toast_show(&g.toast, g.app.screen, msg, PIZZA_ROLE_SUCCESS, now_ms, 2000u);
            g.app.needs_full_redraw = 1u;
            continue;
        }

        if (sig.type == (uint16_t)PIZZA_SIG_KBD_CANCEL) {
            demo_set_status("Edicion cancelada (revertido)");
            g.app.needs_full_redraw = 1u;
            continue;
        }

        if (sig.type == (uint16_t)PIZZA_SIG_DIALOG_RESULT && sig.source_id == DLG_MAIN) {
            if (sig.i0 != 0) {
                demo_push_event("Confirmado en Modal", "ACK", PIZZA_ROLE_SUCCESS);
                pizza_toast_show(&g.toast, g.app.screen, "Accion confirmada!", PIZZA_ROLE_SUCCESS, now_ms, 2000u);
            } else {
                demo_set_status("Modal cerrado");
            }
            g.app.needs_full_redraw = 1u;
            continue;
        }

        if (sig.type == (uint16_t)PIZZA_SIG_VALUE_CHANGED || sig.type == (uint16_t)PIZZA_SIG_VALUE_COMMIT) {
            char msg[64];
            PizzaStrBuf sb;
            pizza_sb_init(&sb, msg, sizeof(msg));
            if (sig.source_id == SLD_BRIGHT) {
                pizza_sb_str(&sb, "Brillo: ");
                pizza_sb_i32(&sb, sig.i0);
                pizza_sb_char(&sb, '%');
            } else if (sig.source_id == SLD_TEMP) {
                pizza_sb_str(&sb, "Setpoint: ");
                pizza_sb_fixed(&sb, sig.i0, 10u, 1u);
                pizza_sb_str(&sb, " C");
            } else if (sig.source_id == SLD_LEVEL_V) {
                pizza_sb_str(&sb, "Nivel V: ");
                pizza_sb_i32(&sb, sig.i0);
                pizza_sb_char(&sb, '%');
            } else if (sig.source_id == STP_THRESH) {
                pizza_sb_str(&sb, "Umbral: ");
                pizza_sb_i32(&sb, sig.i0);
                pizza_sb_str(&sb, " mV");
            }
            if (sig.type == (uint16_t)PIZZA_SIG_VALUE_COMMIT) {
                pizza_sb_str(&sb, " [OK]");
            }
            demo_set_status(msg);
            continue;
        }

        if (sig.type == (uint16_t)PIZZA_SIG_SWITCH_CHANGED) {
            if (sig.source_id == SW_LED && g.app.ctx.api && g.app.ctx.api->led_set) {
                g.app.ctx.api->led_set(sig.i0 ? PIZZA_LED_GREEN : PIZZA_LED_OFF);
                demo_set_status(sig.i0 ? "LED RGB -> VERDE" : "LED RGB -> OFF");
            } else if (sig.source_id == SW_AUTOCAL) {
                demo_set_status(sig.i0 ? "Auto-Calibracion ON" : "Auto-Calibracion OFF");
            }
            continue;
        }

        if (sig.type == (uint16_t)PIZZA_SIG_BUTTON_CLICK) {
            switch (sig.source_id) {
                case BTN_ADD_EVENT:
                    demo_push_event("Evento manual (boton)", "OK", PIZZA_ROLE_PRIMARY);
                    demo_set_status("Nuevo evento agregado");
                    break;
                case BTN_ALERT:
                    pizza_ui_app_emit(&g.app, (uint16_t)PIZZA_SIG_ALERT,
                                      (int32_t)(g.event_seq + 1u),
                                      (int32_t)PIZZA_ROLE_WARNING, 0,
                                      (void *)"Senal externa: umbral alcanzado");
                    pizza_toast_show(&g.toast, g.app.screen, "Alerta enviada a la lista!", PIZZA_ROLE_WARNING, now_ms, 2000u);
                    break;
                case BTN_AUTO_FEED:
                    g.auto_feed = (sig.i0 != 0) ? 1u : 0u;
                    g.tmr_feed.enabled = g.auto_feed;
                    pizza_btn_set_subtitle(&g.ctrl_btns[2], g.auto_feed ? "ON (1.5s)" : "OFF");
                    demo_set_status(g.auto_feed ? "Auto-Feed activo" : "Auto-Feed pausado");
                    break;
                case BTN_THEME:
                    g.theme_idx = (g.theme_idx + 1u) % PIZZA_THEME_PRESET_COUNT;
                    pizza_ui_app_set_theme(&g.app, pizza_theme_preset(g.theme_idx));
                    pizza_btn_set_subtitle(&g.ctrl_btns[3], g.app.theme.name);
                    pizza_toast_show(&g.toast, g.app.screen, g.app.theme.name, PIZZA_ROLE_INFO, now_ms, 1500u);
                    break;
                case BTN_PADDING:
                    g.pad_mode = (uint8_t)((g.pad_mode + 1u) % 3u);
                    demo_relayout();
                    demo_set_status(pad_mode_name(g.pad_mode));
                    break;
                case BTN_MODAL:
                    {
                        const PizzaUiListItem *sel = pizza_list_selected(&g.event_list);
                        pizza_dialog_open(&g.dialog, g.app.screen,
                                          "Confirmar accion",
                                          sel ? sel->title : "Capa Z modal bloqueante activa",
                                          "Confirmar", "Cerrar", PIZZA_ROLE_SUCCESS);
                        g.app.needs_full_redraw = 1u;
                    }
                    break;
                case BTN_LIST_UP:
                    pizza_ui_app_emit(&g.app, (uint16_t)PIZZA_SIG_LIST_SCROLL,
                                      LIST_EVENTS, -(PIZZA_LIST_ROW_H_DEFAULT * 2), 0, (void *)0);
                    break;
                case BTN_LIST_DOWN:
                    pizza_ui_app_emit(&g.app, (uint16_t)PIZZA_SIG_LIST_SCROLL,
                                      LIST_EVENTS, +(PIZZA_LIST_ROW_H_DEFAULT * 2), 0, (void *)0);
                    break;
                case BTN_LIST_CLR:
                    pizza_list_clear(&g.event_list);
                    demo_set_status("Lista vaciada");
                    break;
                case BTN_INP_SAVE:
                    {
                        char msg[64];
                        PizzaStrBuf sb;
                        pizza_sb_init(&sb, msg, sizeof(msg));
                        pizza_sb_str(&sb, "Guardado: ");
                        pizza_sb_str(&sb, g.buf_ssid[0] ? g.buf_ssid : "(vacio)");
                        pizza_sb_str(&sb, " @ ");
                        pizza_sb_str(&sb, g.buf_ip[0] ? g.buf_ip : "-");
                        pizza_toast_show(&g.toast, g.app.screen, msg, PIZZA_ROLE_SUCCESS, now_ms, 2600u);
                        demo_set_status(msg);
                    }
                    break;
                case BTN_INP_MODAL:
                    pizza_dialog_open(&g.dialog, g.app.screen, "Resumen Config",
                                      g.buf_ssid[0] ? g.buf_ssid : "Sin SSID configurado",
                                      "Aceptar", "Cancelar", PIZZA_ROLE_PRIMARY);
                    g.app.needs_full_redraw = 1u;
                    break;
                case BTN_CH_PAUSE:
                    g.chart_paused = (sig.i0 != 0) ? 1u : 0u;
                    pizza_btn_set_label(&g.t3_btns[0], g.chart_paused ? "Reanudar" : "Pausar");
                    break;
                case BTN_CH_AUTO:
                    g.chart.auto_scale = (sig.i0 != 0) ? 1u : 0u;
                    g.chart.dirty = 1u;
                    break;
                case BTN_CH_CLR:
                    pizza_chart_clear(&g.chart);
                    break;
                case BTN_CH_TOAST:
                    pizza_toast_show(&g.toast, g.app.screen, "Toast flotante con auto-TTL!", PIZZA_ROLE_INFO, now_ms, 2200u);
                    break;
                case BTN_ROTATE:
                    {
                        uint8_t next_o = pizza_board_is_landscape(g.app.orient)
                            ? PIZZA_ORIENT_0 : PIZZA_ORIENT_90;
                        if (pizza_ui_app_set_orientation(&g.app, next_o) == PIZZA_OK) {
                            demo_relayout();
                        }
                    }
                    break;
                case BTN_EXIT:
                    g.app.exit_requested = 1u;
                    break;
                default:
                    break;
            }
        } else if (sig.type == (uint16_t)PIZZA_SIG_LIST_ACTIVATE && sig.ptr != (void *)0) {
            const PizzaUiListItem *it = (const PizzaUiListItem *)sig.ptr;
            demo_set_status(it->title);
        }
    }
}

static void demo_draw(void) {
    int full = (int)g.app.needs_full_redraw;
    uint8_t tab = g.tabs.selected;
    int overlay_active = (g.dialog.visible || g.kbd.visible || g.toast.visible) ? 1 : 0;

    if (full) {
        pizza_ui_app_clear_bg(&g.app);
        if (tab == 0u) {
            pizza_ui_panel_draw(&g.app.ctx, &g.app.theme, &g.app.dirty,
                                g.t0_ctrl_grid.bounds, PIZZA_ROLE_SURFACE, g.app.theme.radius);
        }
        g.header_dirty = 1u;
        g.status_dirty = 1u;
        g.tabs.dirty = 1u;
        pizza_btn_group_mark_dirty(g.footer_btns, 2u);
        g.app.needs_full_redraw = 0u;
    }

    /* Si un widget en Capa 0 repinta un área que realmente solapa un overlay, repintar ese overlay.
     * (Evita redibujar las 48 teclas del teclado cada 1 s cuando solo cambia el reloj del header.) */
    if (overlay_active) {
        PizzaRect hdr_r = pizza_grid_cell(&g.root_grid, 0u, 0u);
        PizzaRect st_r  = pizza_grid_cell(&g.footer_grid, 0u, 0u);
        int hit_dlg = 0, hit_kbd = 0, hit_tst = 0;
        if (g.header_dirty) {
            if (g.dialog.visible && pizza_rect_valid(pizza_rect_intersect(hdr_r, g.dialog.rect))) hit_dlg = 1;
            if (g.kbd.visible    && pizza_rect_valid(pizza_rect_intersect(hdr_r, g.kbd.rect)))    hit_kbd = 1;
            if (g.toast.visible  && pizza_rect_valid(pizza_rect_intersect(hdr_r, g.toast.rect)))  hit_tst = 1;
        }
        if (g.status_dirty) {
            if (g.dialog.visible && pizza_rect_valid(pizza_rect_intersect(st_r, g.dialog.rect))) hit_dlg = 1;
            if (g.kbd.visible    && pizza_rect_valid(pizza_rect_intersect(st_r, g.kbd.rect)))    hit_kbd = 1;
            if (g.toast.visible  && pizza_rect_valid(pizza_rect_intersect(st_r, g.toast.rect)))  hit_tst = 1;
        }
        if (tab == 0u && g.event_list.dirty) {
            if (g.dialog.visible && pizza_rect_valid(pizza_rect_intersect(g.event_list.rect, g.dialog.rect))) hit_dlg = 1;
            if (g.kbd.visible    && pizza_rect_valid(pizza_rect_intersect(g.event_list.rect, g.kbd.rect)))    hit_kbd = 1;
            if (g.toast.visible  && pizza_rect_valid(pizza_rect_intersect(g.event_list.rect, g.toast.rect)))  hit_tst = 1;
        }
        if (tab == 3u && g.chart.dirty) {
            if (g.dialog.visible && pizza_rect_valid(pizza_rect_intersect(g.chart.rect, g.dialog.rect))) hit_dlg = 1;
            if (g.kbd.visible    && pizza_rect_valid(pizza_rect_intersect(g.chart.rect, g.kbd.rect)))    hit_kbd = 1;
            if (g.toast.visible  && pizza_rect_valid(pizza_rect_intersect(g.chart.rect, g.toast.rect)))  hit_tst = 1;
        }
        if (hit_dlg) g.dialog.dirty = 1u;
        if (hit_kbd) g.kbd.full_dirty = 1u;
        if (hit_tst) g.toast.dirty = 1u;
    }

    /* Header + Tabs + Footer */
    if (g.header_dirty) {
        pizza_ui_header_draw(&g.app.ctx, &g.app.theme, &g.app.dirty,
                             pizza_grid_cell(&g.root_grid, 0u, 0u),
                             "PIZZA UI SDK",
                             g.header_meta,
                             g.app.theme.name,
                             PIZZA_ROLE_PRIMARY);
        g.header_dirty = 0u;
    }
    pizza_seg_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.tabs, full);
    pizza_btn_group_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, g.footer_btns, 2u, full);

    if (g.status_dirty) {
        int32_t prog_v = (tab == 0u) ? (int32_t)g.event_list.count : g.sld_bright.value;
        int32_t prog_m = (tab == 0u) ? (int32_t)MAX_EVENTS : 100;
        pizza_ui_progress_draw(&g.app.ctx, &g.app.theme, &g.app.dirty,
                               pizza_grid_cell(&g.footer_grid, 0u, 0u),
                               pizza_insets_xy(12, 8),
                               g.status_line, prog_v, prog_m, PIZZA_ROLE_INFO);
        g.status_dirty = 0u;
    }

    /* Contenido de la pestaña activa */
    if (tab == 0u) {
        pizza_btn_group_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, g.ctrl_btns, 6u, full);
        pizza_list_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.event_list, full);
        pizza_btn_group_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, g.list_btns, 3u, full);
    } else if (tab == 1u) {
        pizza_slider_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.sld_bright, full);
        pizza_slider_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.sld_temp, full);
        pizza_stepper_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.stp_thresh, full);
        pizza_switch_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.sw_autocal, full);
        pizza_switch_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.sw_led, full);
        pizza_slider_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.sld_level_v, full);
    } else if (tab == 2u) {
        pizza_input_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.inp_ssid, full);
        pizza_input_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.inp_pass, full);
        pizza_input_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.inp_ip, full);
        pizza_btn_group_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, g.t2_btns, 2u, full);
    } else {
        pizza_chart_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.chart, full);
        pizza_btn_group_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, g.t3_btns, 4u, full);
    }

    /* Capas Z superiores (orden estricto: Dialog -> Keyboard -> Toast) */
    pizza_dialog_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.dialog, full);
    pizza_kbd_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.kbd, full);
    pizza_toast_draw(&g.app.ctx, &g.app.theme, &g.app.dirty, &g.toast, full);
}

__attribute__((section(".text.pizza_main")))
int32_t pizza_main(const PizzaApi *api, int32_t argc, const char *const *argv) {
    static const char *const tab_labels[4] = { "Eventos", "Sliders", "Teclado", "Grafico" };
    int32_t rc;
    (void)argc;
    (void)argv;

    g.theme_idx = 0u;
    g.pad_mode = 1u;
    g.auto_feed = 0u;
    g.chart_paused = 0u;
    g.event_seq = 0u;
    g.synth_phase = 0u;
    g.header_meta[0] = '\0';
    demo_set_status("SDK v36: pestanas, sliders, teclado y grafico");

    rc = pizza_ui_app_init(&g.app, api, PIZZA_NEED_TELEMETRY, PIZZA_ORIENT_0,
                           pizza_theme_preset(g.theme_idx));
    if (rc != PIZZA_OK) return rc;

    /* Tabs y Footer */
    pizza_seg_init(&g.tabs, SEG_TABS, pizza_rect_empty(), tab_labels, 4u, 0u, PIZZA_ROLE_PRIMARY);
    pizza_btn_init(&g.footer_btns[0], BTN_ROTATE, pizza_rect_empty(), "Rotar", PIZZA_ROLE_SECONDARY);
    pizza_btn_init(&g.footer_btns[1], BTN_EXIT,   pizza_rect_empty(), "Salir", PIZZA_ROLE_DANGER);

    /* Tab 0 */
    pizza_btn_init(&g.ctrl_btns[0], BTN_ADD_EVENT, pizza_rect_empty(), "+ Evento",    PIZZA_ROLE_PRIMARY);
    pizza_btn_init(&g.ctrl_btns[1], BTN_ALERT,     pizza_rect_empty(), "Alerta",      PIZZA_ROLE_WARNING);
    pizza_btn_init(&g.ctrl_btns[2], BTN_AUTO_FEED, pizza_rect_empty(), "Auto-Feed",   PIZZA_ROLE_SUCCESS);
    g.ctrl_btns[2].flags = PIZZA_BTN_FLAG_TOGGLE;
    pizza_btn_set_subtitle(&g.ctrl_btns[2], "OFF");
    pizza_btn_init(&g.ctrl_btns[3], BTN_THEME,     pizza_rect_empty(), "Paleta",      PIZZA_ROLE_INFO);
    pizza_btn_init(&g.ctrl_btns[4], BTN_PADDING,   pizza_rect_empty(), "Padding",     PIZZA_ROLE_SECONDARY);
    pizza_btn_init(&g.ctrl_btns[5], BTN_MODAL,     pizza_rect_empty(), "Abrir Modal", PIZZA_ROLE_PRIMARY);
    pizza_btn_init(&g.list_btns[0], BTN_LIST_UP,   pizza_rect_empty(), "Subir",       PIZZA_ROLE_SECONDARY);
    pizza_btn_init(&g.list_btns[1], BTN_LIST_DOWN, pizza_rect_empty(), "Bajar",       PIZZA_ROLE_SECONDARY);
    pizza_btn_init(&g.list_btns[2], BTN_LIST_CLR,  pizza_rect_empty(), "Limpiar",     PIZZA_ROLE_GHOST);
    pizza_list_init(&g.event_list, LIST_EVENTS, pizza_rect_empty(), g.event_items, MAX_EVENTS);
    g.event_list.auto_scroll_bottom = 1u;

    /* Tab 1: Sliders H/V, Stepper y Switches */
    pizza_slider_init(&g.sld_bright, SLD_BRIGHT, pizza_rect_empty(), "Brillo Pantalla", 0, 100, 75, PIZZA_ROLE_PRIMARY);
    g.sld_bright.unit = "%";
    g.sld_bright.step = 5;
    g.sld_bright.show_ticks = 1u;

    pizza_slider_init(&g.sld_temp, SLD_TEMP, pizza_rect_empty(), "Setpoint Temp", 150, 350, 225, PIZZA_ROLE_WARNING);
    g.sld_temp.step = 5;
    g.sld_temp.fixed_scale = 10u;
    g.sld_temp.fixed_decimals = 1u;
    g.sld_temp.unit = "C";

    pizza_slider_init(&g.sld_level_v, SLD_LEVEL_V, pizza_rect_empty(), "Nivel", 0, 100, 60, PIZZA_ROLE_SUCCESS);
    g.sld_level_v.vertical = 1u;
    g.sld_level_v.unit = "%";

    pizza_stepper_init(&g.stp_thresh, STP_THRESH, pizza_rect_empty(), "Umbral Alarma", 0, 2000, 450, 25, PIZZA_ROLE_INFO);
    g.stp_thresh.unit = "mV";

    pizza_switch_init(&g.sw_autocal, SW_AUTOCAL, pizza_rect_empty(), "Auto-Calibracion", 1, PIZZA_ROLE_SUCCESS);
    pizza_switch_init(&g.sw_led,     SW_LED,     pizza_rect_empty(), "LED RGB Verde",    0, PIZZA_ROLE_PRIMARY);

    /* Tab 2: Campos de texto + Teclado táctil */
    pizza_ui_cstr_copy(g.buf_ssid, sizeof(g.buf_ssid), "PizzaNet_Lab");
    g.buf_pass[0] = '\0';
    pizza_ui_cstr_copy(g.buf_ip, sizeof(g.buf_ip), "192.168.1.35:80");
    pizza_input_init(&g.inp_ssid, INP_SSID, pizza_rect_empty(), "Red / Etiqueta (QWERTY)", "Toca para editar...",
                     g.buf_ssid, sizeof(g.buf_ssid), PIZZA_KBD_ALPHA);
    pizza_input_init(&g.inp_pass, INP_PASS, pizza_rect_empty(), "Password (enmascarado ***)", "Toca para ingresar clave...",
                     g.buf_pass, sizeof(g.buf_pass), PIZZA_KBD_ALPHA);
    g.inp_pass.flags = PIZZA_INPUT_FLAG_PASSWORD;
    pizza_input_init(&g.inp_ip, INP_IP, pizza_rect_empty(), "IP / Puerto (Numpad 4x4)", "192.168.x.x:80",
                     g.buf_ip, sizeof(g.buf_ip), PIZZA_KBD_NUMPAD);
    pizza_btn_init(&g.t2_btns[0], BTN_INP_SAVE,  pizza_rect_empty(), "Guardar (Toast)", PIZZA_ROLE_SUCCESS);
    pizza_btn_init(&g.t2_btns[1], BTN_INP_MODAL, pizza_rect_empty(), "Ver Resumen",     PIZZA_ROLE_INFO);

    /* Tab 3: Gráfico multi-canal */
    pizza_chart_init(&g.chart, CHART_MAIN, pizza_rect_empty(), "Monitor en vivo (IMU / Senal)", -1200, 1200, 1);
    pizza_chart_add_channel(&g.chart, "CH1", g.ch0_buf, CHART_SAMPLES, PIZZA_COL_CYAN);
    pizza_chart_add_channel(&g.chart, "CH2", g.ch1_buf, CHART_SAMPLES, PIZZA_COL_AMBER);
    pizza_chart_add_channel(&g.chart, "CH3", g.ch2_buf, CHART_SAMPLES, PIZZA_COL_GREEN);
    pizza_btn_init(&g.t3_btns[0], BTN_CH_PAUSE, pizza_rect_empty(), "Pausar",      PIZZA_ROLE_WARNING);
    g.t3_btns[0].flags = PIZZA_BTN_FLAG_TOGGLE;
    pizza_btn_init(&g.t3_btns[1], BTN_CH_AUTO,  pizza_rect_empty(), "Auto-Escala", PIZZA_ROLE_INFO);
    g.t3_btns[1].flags = PIZZA_BTN_FLAG_TOGGLE;
    g.t3_btns[1].toggled = 1u;
    pizza_btn_init(&g.t3_btns[2], BTN_CH_CLR,   pizza_rect_empty(), "Limpiar",     PIZZA_ROLE_SECONDARY);
    pizza_btn_init(&g.t3_btns[3], BTN_CH_TOAST, pizza_rect_empty(), "Toast",       PIZZA_ROLE_PRIMARY);

    /* Capas Z globales y timers */
    pizza_dialog_init(&g.dialog, DLG_MAIN);
    pizza_kbd_init(&g.kbd, KBD_MAIN, pizza_kbd_default_rect(g.app.screen));
    pizza_toast_init(&g.toast);

    pizza_timer_init(&g.tmr_telem, 1000u, 1);
    pizza_timer_init(&g.tmr_feed,  1500u, 0);
    pizza_timer_init(&g.tmr_chart, 120u,  1);

    demo_push_event("U-mode + PMP dual-core activo", "OK",     PIZZA_ROLE_SUCCESS);
    demo_push_event("Sliders H/V y Stepper listos",  "HMI",    PIZZA_ROLE_INFO);
    demo_push_event("Teclado QWERTY/SYM/Numpad",     "KBD",    PIZZA_ROLE_PRIMARY);
    demo_push_event("Arrastra para probar scroll",   "TOUCH",  PIZZA_ROLE_WARNING);
    demo_push_event("Cambia de pestana arriba",      "TABS",   PIZZA_ROLE_INFO);
    demo_push_event("Rota 0/90 sin tocar pixeles",   "GRID",   PIZZA_ROLE_SECONDARY);

    demo_refresh_telemetry();
    demo_relayout();
    pizza_log(api, PIZZA_LOG_INFO, "ui_demo", "Demo SDK UI v36 iniciada (4 pestanas + sliders + teclado + grafico)");

    while (!g.app.exit_requested) {
        PizzaInputEvent ev;
        uint32_t now = pizza_ui_app_uptime_ms(&g.app);

        while (pizza_ui_app_poll_input(&g.app, &ev)) {
            /* Enrutado estricto de arriba hacia abajo por Capas Z:
             * 1) Teclado táctil (si está abierto)
             * 2) Diálogo modal (si está abierto)
             * 3) Capa base (Tabs, Footer y widgets de la pestaña activa) */
            if (g.kbd.visible) {
                (void)pizza_kbd_handle_input(&g.kbd, &ev, now, &g.app.signals);
            } else if (g.dialog.visible) {
                (void)pizza_dialog_handle_touch(&g.dialog, &ev, now, &g.app.signals);
            } else if (ev.kind == PIZZA_INPUT_TOUCH_DOWN ||
                       ev.kind == PIZZA_INPUT_TOUCH_MOVE ||
                       ev.kind == PIZZA_INPUT_TOUCH_UP) {
                uint8_t tab = g.tabs.selected;
                int captured = 0;
                /* Respetar captura de arrastre activo antes de despachar a vecinos */
                if (tab == 1u) {
                    if (g.sld_bright.dragging)       captured = pizza_slider_handle_touch(&g.sld_bright, &ev, &g.app.signals);
                    else if (g.sld_temp.dragging)    captured = pizza_slider_handle_touch(&g.sld_temp, &ev, &g.app.signals);
                    else if (g.sld_level_v.dragging) captured = pizza_slider_handle_touch(&g.sld_level_v, &ev, &g.app.signals);
                } else if (tab == 0u && g.event_list.touch_active) {
                    captured = pizza_list_handle_touch(&g.event_list, &ev, &g.app.signals);
                }

                if (!captured) {
                    (void)pizza_seg_handle_touch(&g.tabs, &ev, &g.app.signals);
                    (void)pizza_btn_group_handle_touch(g.footer_btns, 2u, &ev, now, &g.app.signals);
                    if (tab == 0u) {
                        (void)pizza_btn_group_handle_touch(g.ctrl_btns, 6u, &ev, now, &g.app.signals);
                        (void)pizza_btn_group_handle_touch(g.list_btns, 3u, &ev, now, &g.app.signals);
                        (void)pizza_list_handle_touch(&g.event_list, &ev, &g.app.signals);
                    } else if (tab == 1u) {
                        (void)pizza_slider_handle_touch(&g.sld_bright, &ev, &g.app.signals);
                        (void)pizza_slider_handle_touch(&g.sld_temp, &ev, &g.app.signals);
                        (void)pizza_slider_handle_touch(&g.sld_level_v, &ev, &g.app.signals);
                        (void)pizza_stepper_handle_touch(&g.stp_thresh, &ev, now, &g.app.signals);
                        (void)pizza_switch_handle_touch(&g.sw_autocal, &ev, &g.app.signals);
                        (void)pizza_switch_handle_touch(&g.sw_led, &ev, &g.app.signals);
                    } else if (tab == 2u) {
                        (void)pizza_input_handle_touch(&g.inp_ssid, &ev, &g.app.signals);
                        (void)pizza_input_handle_touch(&g.inp_pass, &ev, &g.app.signals);
                        (void)pizza_input_handle_touch(&g.inp_ip, &ev, &g.app.signals);
                        (void)pizza_btn_group_handle_touch(g.t2_btns, 2u, &ev, now, &g.app.signals);
                    } else {
                        (void)pizza_btn_group_handle_touch(g.t3_btns, 4u, &ev, now, &g.app.signals);
                    }
                }
            }
        }

        /* Ticks de auto-repeat, timers y expiración de Toast */
        pizza_kbd_tick(&g.kbd, now, &g.app.signals);
        pizza_stepper_tick(&g.stp_thresh, now, &g.app.signals);
        if (pizza_toast_tick(&g.toast, now)) {
            g.app.needs_full_redraw = 1u;
        }
        if (pizza_timer_tick(&g.tmr_telem, now)) {
            demo_refresh_telemetry();
        }
        if (pizza_timer_tick(&g.tmr_feed, now)) {
            demo_push_event("Senal periodica de telemetria", "AUTO", PIZZA_ROLE_INFO);
        }
        if (g.tabs.selected == 3u && pizza_timer_tick(&g.tmr_chart, now)) {
            demo_sample_chart();
        }

        demo_handle_signals(now);
        demo_draw();
        (void)pizza_ui_app_present(&g.app);
    }

    if (g.app.ctx.api && g.app.ctx.api->led_set) {
        g.app.ctx.api->led_set(PIZZA_LED_OFF);
    }
    pizza_ui_app_shutdown(&g.app);
    return PIZZA_OK;
}
