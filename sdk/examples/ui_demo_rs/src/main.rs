//! `ui_demo_rs` — Demo completa de 4 pestañas del espejo Rust `pizza_sdk::ui` (Fase 37).
//!
//! Paridad 1-a-1 con `sdk/examples/ui_demo/ui_demo.c` sin coordenadas hardcodeadas ni heap:
//! - Pestaña 1 ("Eventos"): Grilla 3×2 de botones + `List<32>` táctil + Paletas + Padding + `Dialog`.
//! - Pestaña 2 ("Sliders"): Sliders H/V (step + punto fijo °C), `Stepper` (hold-repeat), `Switch` (LED RGB real).
//! - Pestaña 3 ("Teclado"): 3 `TextInput` (Texto QWERTY, Password ***, IP/Puerto Numpad 4×4) + `Keyboard`.
//! - Pestaña 4 ("Grafico"): `Chart<96>` 3 canales (IMU real o sintético) + `Toast` con auto-TTL.
//! - Rotación dinámica 0° <-> 90° recalculando todas las grillas y capas Z.

#![no_std]
#![no_main]

use core::cell::UnsafeCell;

use pizza_sdk::fb::StrBuf;
use pizza_sdk::ffi::{
    INPUT_KEY_BYTE, LED_GREEN, LED_OFF, ORIENT_0, ORIENT_90, TELEM_VALID_IMU, TELEM_VALID_POWER,
    TELEM_VALID_RTC,
};
use pizza_sdk::ui::{
    BTN_FLAG_TOGGLE, Button, COL_AMBER, COL_CYAN, COL_GREEN, Chart, Dialog, GAP_LG, GAP_MD,
    GAP_SM, Grid, INPUT_FLAG_NUM_ONLY, INPUT_FLAG_PASSWORD, Insets, KbdLayout, Keyboard,
    LIST_ROW_H_DEFAULT, LIST_TITLE_CAP, List, PAD_LG, PAD_MD, PAD_SM, PAD_XL, PAD_XS, Rect, Role,
    Segmented, Signal, SignalKind, Slider, Stepper, Switch, THEME_PRESET_COUNT, TextInput, Theme,
    Timer, Toast, Track, UiApp, draw_button_group, handle_button_group, is_landscape,
    mark_button_group_dirty,
};
use pizza_sdk::{App, Args};

pizza_sdk::pizza_entry!(run);
pizza_sdk::default_panic_handler!();

// IDs de widgets
const SEG_TABS: i32 = 10;

const BTN_ADD_EVENT: i32 = 100;
const BTN_ALERT: i32 = 101;
const BTN_AUTO_FEED: i32 = 102;
const BTN_THEME: i32 = 103;
const BTN_PADDING: i32 = 104;
const BTN_MODAL: i32 = 105;
const BTN_LIST_UP: i32 = 110;
const BTN_LIST_DOWN: i32 = 111;
const BTN_LIST_CLR: i32 = 112;
const LIST_EVENTS: i32 = 150;

const SLD_BRIGHT: i32 = 200;
const SLD_TEMP: i32 = 201;
const SLD_LEVEL_V: i32 = 202;
const STP_THRESH: i32 = 210;
const SW_AUTOCAL: i32 = 220;
const SW_LED: i32 = 221;

const INP_SSID: i32 = 300;
const INP_PASS: i32 = 301;
const INP_IP: i32 = 302;
const BTN_INP_SAVE: i32 = 310;
const BTN_INP_MODAL: i32 = 311;
const KBD_MAIN: i32 = 350;

const CHART_MAIN: i32 = 400;
const BTN_CH_PAUSE: i32 = 410;
const BTN_CH_AUTO: i32 = 411;
const BTN_CH_CLR: i32 = 412;
const BTN_CH_TOAST: i32 = 413;

const BTN_ROTATE: i32 = 500;
const BTN_EXIT: i32 = 501;
const DLG_MAIN: i32 = 600;

struct DemoState {
    // Grillas principales
    root_grid: Grid,
    footer_grid: Grid,

    // Tab 0
    t0_body_grid: Grid,
    t0_ctrl_grid: Grid,
    t0_list_panel: Grid,
    t0_list_tools: Grid,
    ctrl_btns: [Button; 6],
    list_btns: [Button; 3],
    event_list: List<32>,

    // Tab 1
    t1_split_grid: Grid,
    t1_left_grid: Grid,
    sld_bright: Slider,
    sld_temp: Slider,
    sld_level_v: Slider,
    stp_thresh: Stepper,
    sw_autocal: Switch,
    sw_led: Switch,

    // Tab 2
    t2_form_grid: Grid,
    t2_actions_grid: Grid,
    inp_ssid: TextInput<48>,
    inp_pass: TextInput<36>,
    inp_ip: TextInput<24>,
    t2_btns: [Button; 2],

    // Tab 3
    t3_grid: Grid,
    t3_btns_grid: Grid,
    chart: Chart<96, 3>,
    t3_btns: [Button; 4],

    // Navegación, Footer y Capas Z globales
    tabs: Segmented,
    footer_btns: [Button; 2],
    dialog: Dialog,
    kbd: Keyboard,
    toast: Toast,

    // Temporizadores y estado
    tmr_telem: Timer,
    tmr_feed: Timer,
    tmr_chart: Timer,

    theme_idx: u32,
    pad_mode: u8,
    auto_feed: bool,
    chart_paused: bool,
    event_seq: u32,
    synth_phase: u32,
    header_meta: StrBuf<32>,
    status_line: StrBuf<64>,
    header_dirty: bool,
    status_dirty: bool,
}

impl DemoState {
    const fn new() -> Self {
        Self {
            root_grid: Grid::EMPTY,
            footer_grid: Grid::EMPTY,

            t0_body_grid: Grid::EMPTY,
            t0_ctrl_grid: Grid::EMPTY,
            t0_list_panel: Grid::EMPTY,
            t0_list_tools: Grid::EMPTY,
            ctrl_btns: [
                Button::new(BTN_ADD_EVENT, Rect::EMPTY, "+ Evento", Role::Primary),
                Button::new(BTN_ALERT, Rect::EMPTY, "Alerta", Role::Warning),
                Button::new(BTN_AUTO_FEED, Rect::EMPTY, "Auto-Feed", Role::Success),
                Button::new(BTN_THEME, Rect::EMPTY, "Paleta", Role::Info),
                Button::new(BTN_PADDING, Rect::EMPTY, "Padding", Role::Secondary),
                Button::new(BTN_MODAL, Rect::EMPTY, "Modal Z", Role::Surface),
            ],
            list_btns: [
                Button::new(BTN_LIST_UP, Rect::EMPTY, "SUBIR", Role::Secondary),
                Button::new(BTN_LIST_DOWN, Rect::EMPTY, "BAJAR", Role::Secondary),
                Button::new(BTN_LIST_CLR, Rect::EMPTY, "LIMPIAR", Role::Danger),
            ],
            event_list: List::new(LIST_EVENTS, Rect::EMPTY),

            t1_split_grid: Grid::EMPTY,
            t1_left_grid: Grid::EMPTY,
            sld_bright: Slider::new(SLD_BRIGHT, Rect::EMPTY, "Brillo LCD", 0, 100, 75, Role::Primary),
            sld_temp: Slider::new(SLD_TEMP, Rect::EMPTY, "Setpoint Temp", 150, 350, 225, Role::Warning),
            sld_level_v: Slider::new(SLD_LEVEL_V, Rect::EMPTY, "Nivel", 0, 100, 60, Role::Success),
            stp_thresh: Stepper::new(STP_THRESH, Rect::EMPTY, "Umbral Alarma", 100, 5000, 1250, 50, Role::Info),
            sw_autocal: Switch::new(SW_AUTOCAL, Rect::EMPTY, "Auto-Calibracion", true, Role::Primary),
            sw_led: Switch::new(SW_LED, Rect::EMPTY, "LED RGB Verde", false, Role::Success),

            t2_form_grid: Grid::EMPTY,
            t2_actions_grid: Grid::EMPTY,
            inp_ssid: TextInput::new(INP_SSID, Rect::EMPTY, "Red Wi-Fi (QWERTY)", "Toca para escribir...", KbdLayout::Alpha),
            inp_pass: TextInput::new(INP_PASS, Rect::EMPTY, "Clave (Password *)", "Ingresa clave...", KbdLayout::Alpha),
            inp_ip: TextInput::new(INP_IP, Rect::EMPTY, "Servidor IP:Puerto (Numpad)", "192.168.1.100", KbdLayout::Numpad),
            t2_btns: [
                Button::new(BTN_INP_SAVE, Rect::EMPTY, "Guardar Config", Role::Success),
                Button::new(BTN_INP_MODAL, Rect::EMPTY, "Ver Resumen", Role::Primary),
            ],

            t3_grid: Grid::EMPTY,
            t3_btns_grid: Grid::EMPTY,
            chart: Chart::new(CHART_MAIN, Rect::EMPTY, "IMU / Senal en vivo (mg)", -1200, 1200, false),
            t3_btns: [
                Button::new(BTN_CH_PAUSE, Rect::EMPTY, "Pausar", Role::Warning),
                Button::new(BTN_CH_AUTO, Rect::EMPTY, "Auto-Y", Role::Info),
                Button::new(BTN_CH_CLR, Rect::EMPTY, "Limpiar", Role::Secondary),
                Button::new(BTN_CH_TOAST, Rect::EMPTY, "Toast", Role::Primary),
            ],

            tabs: Segmented::new(
                SEG_TABS,
                Rect::EMPTY,
                &["Eventos", "Sliders", "Teclado", "Grafico"],
                0,
                Role::Primary,
            ),
            footer_btns: [
                Button::new(BTN_ROTATE, Rect::EMPTY, "Rotar", Role::Info),
                Button::new(BTN_EXIT, Rect::EMPTY, "Salir", Role::Danger),
            ],
            dialog: Dialog::new(DLG_MAIN),
            kbd: Keyboard::new(KBD_MAIN, Rect::EMPTY),
            toast: Toast::new(),

            tmr_telem: Timer::new(1000, true),
            tmr_feed: Timer::new(1500, false),
            tmr_chart: Timer::new(80, true),

            theme_idx: 0,
            pad_mode: 1,
            auto_feed: false,
            chart_paused: false,
            event_seq: 0,
            synth_phase: 0,
            header_meta: StrBuf::new(),
            status_line: StrBuf::new(),
            header_dirty: true,
            status_dirty: true,
        }
    }
}

struct StateCell(UnsafeCell<DemoState>);
unsafe impl Sync for StateCell {}

static STATE: StateCell = StateCell(UnsafeCell::new(DemoState::new()));

fn pad_outer_for_mode(m: u8) -> i32 {
    match m {
        0 => PAD_SM,
        2 => PAD_XL,
        _ => PAD_MD,
    }
}

fn pad_inner_for_mode(m: u8) -> i32 {
    match m {
        0 => PAD_XS,
        2 => PAD_LG,
        _ => PAD_SM,
    }
}

fn gap_for_mode(m: u8) -> i32 {
    match m {
        0 => GAP_SM,
        2 => GAP_LG,
        _ => GAP_MD,
    }
}

fn pad_mode_name(m: u8) -> &'static str {
    match m {
        0 => "Compacto",
        2 => "Amplio",
        _ => "Normal",
    }
}

fn set_status(g: &mut DemoState, msg: &str) {
    g.status_line.set(msg);
    g.status_dirty = true;
}

fn relayout(ui: &mut UiApp, g: &mut DemoState) {
    let pad_o = pad_outer_for_mode(g.pad_mode);
    let pad_i = pad_inner_for_mode(g.pad_mode);
    let gap = gap_for_mode(g.pad_mode);
    let landscape = is_landscape(ui.orient);

    // Capa 0: Header (70) + Tabs (56) + Cuerpo (1fr) + Footer (82)
    let rr = [Track::px(70), Track::px(56), Track::fr(1), Track::px(82)];
    g.root_grid = Grid::tracks(ui.screen, None, 1, Some(&rr), 4, Insets::all(pad_o), gap, gap);

    g.tabs.place(&g.root_grid, 0, 1, 1, 1);

    // Footer: Estado/Progreso (3fr) + Rotar (1fr) + Salir (1fr)
    g.footer_grid = Grid::weighted(
        g.root_grid.cell(0, 3),
        Some(&[3, 1, 1]),
        3,
        None,
        1,
        Insets::NONE,
        gap,
        gap,
    );
    g.footer_btns[0].place(&g.footer_grid, 1, 0, 1, 1);
    g.footer_btns[1].place(&g.footer_grid, 2, 0, 1, 1);

    let body = g.root_grid.cell(0, 2);

    // ---- Tab 0: Controles + Lista táctil ----
    if landscape {
        let bc = [Track::pct(42), Track::fr(1)];
        g.t0_body_grid = Grid::tracks(body, Some(&bc), 2, None, 1, Insets::NONE, gap, gap);
        g.t0_ctrl_grid = g.t0_body_grid.sub_uniform(0, 0, 1, 1, 2, 3, Insets::all(pad_i), gap, gap);
        let lc = [Track::fr(1), Track::px(92)];
        g.t0_list_panel = g.t0_body_grid.sub_tracks(1, 0, 1, 1, Some(&lc), 2, None, 1, Insets::NONE, gap, gap);
    } else {
        let br = [Track::pct(34), Track::fr(1)];
        g.t0_body_grid = Grid::tracks(body, None, 1, Some(&br), 2, Insets::NONE, gap, gap);
        g.t0_ctrl_grid = g.t0_body_grid.sub_uniform(0, 0, 1, 1, 3, 2, Insets::all(pad_i), gap, gap);
        let lc = [Track::fr(1), Track::px(92)];
        g.t0_list_panel = g.t0_body_grid.sub_tracks(0, 1, 1, 1, Some(&lc), 2, None, 1, Insets::NONE, gap, gap);
    }
    g.t0_list_tools = g.t0_list_panel.sub_uniform(1, 0, 1, 1, 1, 3, Insets::NONE, gap, gap);

    for idx in 0..6u8 {
        let c = if landscape { idx % 2 } else { idx % 3 };
        let r = if landscape { idx / 2 } else { idx / 3 };
        g.ctrl_btns[idx as usize].place(&g.t0_ctrl_grid, c, r, 1, 1);
        g.ctrl_btns[idx as usize].padding = Insets::all(pad_i);
    }
    g.ctrl_btns[3].set_subtitle(ui.theme.name);
    g.ctrl_btns[4].set_subtitle(pad_mode_name(g.pad_mode));
    g.event_list.place(&g.t0_list_panel, 0, 0, 1, 1);
    g.event_list.padding = Insets::all(pad_i);
    g.list_btns[0].place(&g.t0_list_tools, 0, 0, 1, 1);
    g.list_btns[1].place(&g.t0_list_tools, 0, 1, 1, 1);
    g.list_btns[2].place(&g.t0_list_tools, 0, 2, 1, 1);

    // ---- Tab 1: Sliders H/V + Stepper + Switches ----
    g.t1_split_grid = Grid::weighted(body, Some(&[4, 1]), 2, None, 1, Insets::NONE, gap, gap);
    g.t1_left_grid = g.t1_split_grid.sub_uniform(0, 0, 1, 1, 1, 5, Insets::NONE, gap, gap);
    g.sld_bright.place(&g.t1_left_grid, 0, 0, 1, 1);
    g.sld_temp.place(&g.t1_left_grid, 0, 1, 1, 1);
    g.stp_thresh.place(&g.t1_left_grid, 0, 2, 1, 1);
    g.sw_autocal.place(&g.t1_left_grid, 0, 3, 1, 1);
    g.sw_led.place(&g.t1_left_grid, 0, 4, 1, 1);
    g.sld_level_v.place(&g.t1_split_grid, 1, 0, 1, 1);

    // ---- Tab 2: Formulario + Teclado Táctil ----
    let fr = [Track::px(76), Track::px(76), Track::px(76), Track::px(72), Track::fr(1)];
    g.t2_form_grid = Grid::tracks(body, None, 1, Some(&fr), 5, Insets::all(pad_i), gap, gap);
    g.inp_ssid.place(&g.t2_form_grid, 0, 0, 1, 1);
    g.inp_pass.place(&g.t2_form_grid, 0, 1, 1, 1);
    g.inp_ip.place(&g.t2_form_grid, 0, 2, 1, 1);
    g.t2_actions_grid = g.t2_form_grid.sub_uniform(0, 3, 1, 1, 2, 1, Insets::NONE, gap, gap);
    g.t2_btns[0].place(&g.t2_actions_grid, 0, 0, 1, 1);
    g.t2_btns[1].place(&g.t2_actions_grid, 1, 0, 1, 1);

    // ---- Tab 3: Gráfico multi-canal en vivo ----
    let cr = [Track::fr(1), Track::px(74)];
    g.t3_grid = Grid::tracks(body, None, 1, Some(&cr), 2, Insets::NONE, gap, gap);
    g.chart.place(&g.t3_grid, 0, 0, 1, 1);
    g.t3_btns_grid = g.t3_grid.sub_uniform(0, 1, 1, 1, 4, 1, Insets::NONE, gap, gap);
    for i in 0..4u8 {
        g.t3_btns[i as usize].place(&g.t3_btns_grid, i, 0, 1, 1);
    }

    // Capas Z globales
    g.dialog.relayout(ui.screen);
    g.kbd.set_rect(Keyboard::default_rect(ui.screen));

    ui.needs_full_redraw = true;
    g.header_dirty = true;
    g.status_dirty = true;
}

fn push_event(g: &mut DemoState, prefix: &str, meta: &str, role: Role) {
    g.event_seq += 1;
    let mut title = StrBuf::<LIST_TITLE_CAP>::new();
    let _ = title.push_char('#');
    title.push_u32(g.event_seq);
    let _ = title.push_char(' ');
    title.push_str(prefix);
    g.event_list.push_ring(g.event_seq as i32, title.as_str(), meta, role, role as i32);
    g.status_dirty = true;
}

fn refresh_telemetry(ui: &UiApp, g: &mut DemoState) {
    g.header_meta.clear();
    if let Some(telem) = ui.telem {
        if let Ok(snap) = telem.snapshot() {
            if (snap.valid_mask & TELEM_VALID_RTC) != 0 {
                g.header_meta.push_u2(snap.rtc_hour as u32);
                let _ = g.header_meta.push_char(':');
                g.header_meta.push_u2(snap.rtc_min as u32);
                let _ = g.header_meta.push_char(':');
                g.header_meta.push_u2(snap.rtc_sec as u32);
            }
            if (snap.valid_mask & TELEM_VALID_POWER) != 0 {
                if !g.header_meta.is_empty() {
                    g.header_meta.push_str(" | ");
                }
                g.header_meta.push_u32(snap.bat_pct as u32);
                let _ = g.header_meta.push_char('%');
            }
        }
    }
    if g.header_meta.is_empty() {
        g.header_meta.push_u32(ui.uptime_ms() / 1000);
        let _ = g.header_meta.push_char('s');
    }
    g.header_dirty = true;
}

fn sample_chart(ui: &UiApp, g: &mut DemoState) {
    if g.chart_paused {
        return;
    }
    let mut got_imu = false;
    if let Some(telem) = ui.telem {
        if let Ok(snap) = telem.snapshot() {
            if (snap.valid_mask & TELEM_VALID_IMU) != 0 {
                g.chart.push(0, snap.accel_mg[0] as i32);
                g.chart.push(1, snap.accel_mg[1] as i32);
                g.chart.push(2, snap.accel_mg[2] as i32);
                got_imu = true;
            }
        }
    }
    if !got_imu {
        let p = g.synth_phase;
        g.synth_phase = g.synth_phase.wrapping_add(1);
        let mut tri0 = ((p.wrapping_mul(17)) % 200) as i32;
        if tri0 > 100 {
            tri0 = 200 - tri0;
        }
        tri0 = (tri0 - 50) * 16;
        let mut tri1 = ((p.wrapping_add(25).wrapping_mul(11)) % 200) as i32;
        if tri1 > 100 {
            tri1 = 200 - tri1;
        }
        tri1 = (tri1 - 50) * 12;
        let lvl = (g.sld_level_v.value - 50) * 18;
        g.chart.push(0, tri0);
        g.chart.push(1, tri1);
        g.chart.push(2, lvl);
    }
}

fn handle_signals(ui: &mut UiApp, g: &mut DemoState, now_ms: u32) {
    while let Some(sig) = ui.pop_signal() {
        if g.event_list.on_signal(&sig) {
            g.status_dirty = true;
        }

        match sig.kind {
            SignalKind::TabChanged if sig.source_id == SEG_TABS => {
                ui.needs_full_redraw = true;
                set_status(g, "Pestana cambiada");
            }
            SignalKind::InputFocus => {
                match sig.source_id {
                    INP_SSID => g.kbd.open_for(&mut g.inp_ssid),
                    INP_PASS => g.kbd.open_for(&mut g.inp_pass),
                    INP_IP => g.kbd.open_for(&mut g.inp_ip),
                    _ => {}
                }
                ui.needs_full_redraw = true;
            }
            SignalKind::KbdSubmit => {
                let _ = g.kbd.apply_to(&mut g.inp_ssid);
                let _ = g.kbd.apply_to(&mut g.inp_pass);
                let _ = g.kbd.apply_to(&mut g.inp_ip);
                let mut msg = StrBuf::<64>::new();
                msg.push_str("Texto confirmado (");
                msg.push_i32(sig.i0);
                msg.push_str(" B)");
                set_status(g, msg.as_str());
                g.toast.show(ui.screen, msg.as_str(), Role::Success, now_ms, 2000);
                ui.needs_full_redraw = true;
            }
            SignalKind::KbdCancel => {
                g.kbd.unfocus(&mut g.inp_ssid);
                g.kbd.unfocus(&mut g.inp_pass);
                g.kbd.unfocus(&mut g.inp_ip);
                set_status(g, "Edicion cancelada (revertido)");
                ui.needs_full_redraw = true;
            }
            SignalKind::DialogResult if sig.source_id == DLG_MAIN => {
                if sig.i0 != 0 {
                    push_event(g, "Confirmado en Modal", "ACK", Role::Success);
                    g.toast.show(ui.screen, "Accion confirmada!", Role::Success, now_ms, 2000);
                } else {
                    set_status(g, "Modal cerrado");
                }
                ui.needs_full_redraw = true;
            }
            SignalKind::ValueChanged | SignalKind::ValueCommit => {
                let mut msg = StrBuf::<64>::new();
                match sig.source_id {
                    SLD_BRIGHT => {
                        msg.push_str("Brillo: ");
                        msg.push_i32(sig.i0);
                        let _ = msg.push_char('%');
                    }
                    SLD_TEMP => {
                        msg.push_str("Setpoint: ");
                        msg.push_fixed(sig.i0, 10, 1);
                        msg.push_str(" C");
                    }
                    SLD_LEVEL_V => {
                        msg.push_str("Nivel V: ");
                        msg.push_i32(sig.i0);
                        let _ = msg.push_char('%');
                    }
                    STP_THRESH => {
                        msg.push_str("Umbral: ");
                        msg.push_i32(sig.i0);
                        msg.push_str(" mV");
                    }
                    _ => {}
                }
                if sig.kind == SignalKind::ValueCommit {
                    msg.push_str(" [OK]");
                }
                set_status(g, msg.as_str());
            }
            SignalKind::SwitchChanged => {
                if sig.source_id == SW_LED {
                    let _ = ui.app.led_set(if sig.i0 != 0 { LED_GREEN } else { LED_OFF });
                    set_status(g, if sig.i0 != 0 { "LED RGB -> VERDE" } else { "LED RGB -> OFF" });
                } else if sig.source_id == SW_AUTOCAL {
                    set_status(g, if sig.i0 != 0 { "Auto-Calibracion ON" } else { "Auto-Calibracion OFF" });
                }
            }
            SignalKind::ListSelect if sig.source_id == LIST_EVENTS => {
                let mut msg = StrBuf::<64>::new();
                msg.push_str("Seleccionado #");
                msg.push_i32(sig.i1);
                set_status(g, msg.as_str());
            }
            SignalKind::ButtonClick => match sig.source_id {
                BTN_ADD_EVENT => {
                    push_event(g, "Evento manual (Rust)", "OK", Role::Primary);
                    set_status(g, "Nuevo evento agregado");
                }
                BTN_ALERT => {
                    let next_id = (g.event_seq + 1) as i32;
                    ui.emit(Signal::with_text(
                        SignalKind::Alert,
                        next_id,
                        Role::Warning as i32,
                        0,
                        "Senal externa: umbral alcanzado",
                    ));
                    g.toast.show(ui.screen, "Alerta enviada a la lista!", Role::Warning, now_ms, 2000);
                }
                BTN_AUTO_FEED => {
                    g.auto_feed = sig.i0 != 0;
                    g.tmr_feed.enabled = g.auto_feed;
                    g.ctrl_btns[2].set_subtitle(if g.auto_feed { "ON (1.5s)" } else { "OFF" });
                    set_status(g, if g.auto_feed { "Auto-Feed activo" } else { "Auto-Feed pausado" });
                }
                BTN_THEME => {
                    g.theme_idx = (g.theme_idx + 1) % THEME_PRESET_COUNT;
                    ui.set_theme(Theme::preset(g.theme_idx));
                    g.ctrl_btns[3].set_subtitle(ui.theme.name);
                    g.toast.show(ui.screen, ui.theme.name, Role::Info, now_ms, 1500);
                }
                BTN_PADDING => {
                    g.pad_mode = (g.pad_mode + 1) % 3;
                    relayout(ui, g);
                    set_status(g, pad_mode_name(g.pad_mode));
                }
                BTN_MODAL => {
                    let mut msg = StrBuf::<64>::new();
                    if let Some(sel) = g.event_list.selected() {
                        msg.push_str(sel.title());
                    } else {
                        msg.push_str("Capa Z modal bloqueante activa (Rust)");
                    }
                    g.dialog.open(
                        ui.screen,
                        "Confirmar accion",
                        msg.as_str(),
                        "Confirmar",
                        "Cerrar",
                        Role::Success,
                    );
                    ui.needs_full_redraw = true;
                }
                BTN_LIST_UP => {
                    ui.emit(Signal::new(
                        SignalKind::ListScroll,
                        LIST_EVENTS,
                        -(LIST_ROW_H_DEFAULT * 2),
                        0,
                    ));
                }
                BTN_LIST_DOWN => {
                    ui.emit(Signal::new(
                        SignalKind::ListScroll,
                        LIST_EVENTS,
                        LIST_ROW_H_DEFAULT * 2,
                        0,
                    ));
                }
                BTN_LIST_CLR => {
                    g.event_list.clear();
                    set_status(g, "Lista vaciada");
                }
                BTN_INP_SAVE => {
                    let mut msg = StrBuf::<64>::new();
                    msg.push_str("Guardado: ");
                    msg.push_str(if g.inp_ssid.is_empty() { "(vacio)" } else { g.inp_ssid.text() });
                    msg.push_str(" @ ");
                    msg.push_str(if g.inp_ip.is_empty() { "-" } else { g.inp_ip.text() });
                    g.toast.show(ui.screen, msg.as_str(), Role::Success, now_ms, 2600);
                    set_status(g, msg.as_str());
                }
                BTN_INP_MODAL => {
                    let msg = if g.inp_ssid.is_empty() {
                        "Sin SSID configurado"
                    } else {
                        g.inp_ssid.text()
                    };
                    g.dialog.open(ui.screen, "Resumen Config", msg, "Aceptar", "Cancelar", Role::Primary);
                    ui.needs_full_redraw = true;
                }
                BTN_CH_PAUSE => {
                    g.chart_paused = sig.i0 != 0;
                    g.t3_btns[0].set_label(if g.chart_paused { "Reanudar" } else { "Pausar" });
                }
                BTN_CH_AUTO => {
                    g.chart.auto_scale = sig.i0 != 0;
                    g.chart.dirty = true;
                }
                BTN_CH_CLR => g.chart.clear(),
                BTN_CH_TOAST => {
                    g.toast.show(ui.screen, "Toast flotante con auto-TTL!", Role::Info, now_ms, 2200);
                }
                BTN_ROTATE => {
                    let next_o = if is_landscape(ui.orient) { ORIENT_0 } else { ORIENT_90 };
                    if ui.set_orientation(next_o).is_ok() {
                        relayout(ui, g);
                    }
                }
                BTN_EXIT => ui.exit_requested = true,
                _ => {}
            },
            _ => {}
        }
    }
}

fn handle_input(ui: &mut UiApp, g: &mut DemoState, now_ms: u32) {
    loop {
        let ev = if g.kbd.visible {
            ui.poll_input_raw()
        } else {
            ui.poll_input()
        };
        let Some(ev) = ev else { break };

        if g.kbd.visible {
            if g.kbd.handle_input(&ev, now_ms, &mut ui.signals) {
                continue;
            }
        }
        if g.dialog.visible {
            if g.dialog.handle_touch(&ev, now_ms, &mut ui.signals) {
                continue;
            }
        }
        if ev.kind == INPUT_KEY_BYTE {
            continue;
        }

        if g.tabs.handle_touch(&ev, &mut ui.signals) {
            continue;
        }
        if handle_button_group(&mut g.footer_btns, &ev, now_ms, &mut ui.signals) {
            continue;
        }

        match g.tabs.selected {
            0 => {
                if handle_button_group(&mut g.ctrl_btns, &ev, now_ms, &mut ui.signals) {
                    continue;
                }
                if handle_button_group(&mut g.list_btns, &ev, now_ms, &mut ui.signals) {
                    continue;
                }
                let _ = g.event_list.handle_touch(&ev, &mut ui.signals);
            }
            1 => {
                if g.sld_bright.handle_touch(&ev, &mut ui.signals) {
                    continue;
                }
                if g.sld_temp.handle_touch(&ev, &mut ui.signals) {
                    continue;
                }
                if g.sld_level_v.handle_touch(&ev, &mut ui.signals) {
                    continue;
                }
                if g.stp_thresh.handle_touch(&ev, now_ms, &mut ui.signals) {
                    continue;
                }
                if g.sw_autocal.handle_touch(&ev, &mut ui.signals) {
                    continue;
                }
                let _ = g.sw_led.handle_touch(&ev, &mut ui.signals);
            }
            2 => {
                if g.inp_ssid.handle_touch(&ev, &mut ui.signals) {
                    continue;
                }
                if g.inp_pass.handle_touch(&ev, &mut ui.signals) {
                    continue;
                }
                if g.inp_ip.handle_touch(&ev, &mut ui.signals) {
                    continue;
                }
                let _ = handle_button_group(&mut g.t2_btns, &ev, now_ms, &mut ui.signals);
            }
            3 => {
                let _ = handle_button_group(&mut g.t3_btns, &ev, now_ms, &mut ui.signals);
            }
            _ => {}
        }
    }
}

fn draw_frame(ui: &mut UiApp, g: &mut DemoState) {
    let full = ui.needs_full_redraw;
    if full {
        ui.clear_bg();
        g.header_dirty = true;
        g.status_dirty = true;
        g.tabs.dirty = true;
        mark_button_group_dirty(&mut g.footer_btns);
        ui.needs_full_redraw = false;
    }

    let mut ctx = ui.draw_ctx();

    if g.header_dirty {
        ctx.draw_header(
            g.root_grid.cell(0, 0),
            "PizzaOS UI SDK (Rust)",
            g.header_meta.as_str(),
            "F37",
            Role::Info,
        );
        g.header_dirty = false;
    }

    g.tabs.draw(&mut ctx, full);

    match g.tabs.selected {
        0 => {
            if full {
                ctx.draw_panel(g.t0_body_grid.cell(0, 0), Role::Surface, -1);
            }
            draw_button_group(&mut ctx, &mut g.ctrl_btns, full);
            g.event_list.draw(&mut ctx, full);
            draw_button_group(&mut ctx, &mut g.list_btns, full);
        }
        1 => {
            g.sld_bright.draw(&mut ctx, full);
            g.sld_temp.draw(&mut ctx, full);
            g.stp_thresh.draw(&mut ctx, full);
            g.sw_autocal.draw(&mut ctx, full);
            g.sw_led.draw(&mut ctx, full);
            g.sld_level_v.draw(&mut ctx, full);
        }
        2 => {
            if full {
                ctx.draw_panel(g.root_grid.cell(0, 2), Role::Surface, -1);
            }
            g.inp_ssid.draw(&mut ctx, full);
            g.inp_pass.draw(&mut ctx, full);
            g.inp_ip.draw(&mut ctx, full);
            draw_button_group(&mut ctx, &mut g.t2_btns, full);
        }
        3 => {
            g.chart.draw(&mut ctx, full);
            draw_button_group(&mut ctx, &mut g.t3_btns, full);
        }
        _ => {}
    }

    if g.status_dirty && !g.kbd.visible {
        let val = match g.tabs.selected {
            1 => g.sld_bright.value,
            _ => g.event_list.len() as i32,
        };
        let max_v = match g.tabs.selected {
            1 => 100,
            _ => g.event_list.capacity() as i32,
        };
        ctx.draw_progress(
            g.footer_grid.cell(0, 0),
            Insets::xy(14, 10),
            g.status_line.as_str(),
            val,
            max_v,
            Role::Primary,
        );
        g.status_dirty = false;
    }
    if !g.kbd.visible {
        draw_button_group(&mut ctx, &mut g.footer_btns, full);
    }

    // Capas Z superiores (orden Z estricto)
    g.dialog.draw(&mut ctx, full);
    g.kbd.draw(&mut ctx, full);
    g.toast.draw(&mut ctx, full);
}

fn run(app: &App, _args: Args<'_>) -> i32 {
    let mut ui = match UiApp::init(*app, ORIENT_0, Theme::midnight()) {
        Ok(u) => u,
        Err(e) => {
            app.warn("ui_demo_rs", "Pantalla no lista (ejecuta 'disp init' antes)");
            return e.0;
        }
    };

    // Estado en `.data`/`.bss` (cargado limpio por el loader ELF, 0 presión sobre APP_STACK)
    let g = unsafe { &mut *STATE.0.get() };

    // Configurar widgets específicos
    g.ctrl_btns[2].flags |= BTN_FLAG_TOGGLE;
    g.ctrl_btns[2].subtitle = "OFF";
    g.ctrl_btns[3].subtitle = ui.theme.name;
    g.ctrl_btns[4].subtitle = pad_mode_name(g.pad_mode);
    g.event_list.auto_scroll_bottom = true;

    g.sld_bright.unit = "%";
    g.sld_bright.step = 5;
    g.sld_bright.show_ticks = true;

    g.sld_temp.unit = "C";
    g.sld_temp.step = 5;
    g.sld_temp.fixed_scale = 10;
    g.sld_temp.fixed_decimals = 1;

    g.sld_level_v.vertical = true;
    g.sld_level_v.unit = "%";

    g.stp_thresh.unit = "mV";

    g.inp_ssid.set_text("PizzaOS_Net");
    g.inp_pass.flags = INPUT_FLAG_PASSWORD;
    g.inp_pass.set_text("123456");
    g.inp_ip.flags = INPUT_FLAG_NUM_ONLY;
    g.inp_ip.set_text("192.168.1.35:80");

    let _ = g.chart.add_channel("X", COL_CYAN);
    let _ = g.chart.add_channel("Y", COL_AMBER);
    let _ = g.chart.add_channel("Z", COL_GREEN);
    g.t3_btns[0].flags |= BTN_FLAG_TOGGLE;
    g.t3_btns[1].flags |= BTN_FLAG_TOGGLE;

    push_event(g, "UI SDK Rust Fase 37 listo", "OK", Role::Success);
    push_event(g, "Grillas + Capas Z + Teclado", "INFO", Role::Info);
    set_status(g, "Toca pestanas, sliders o teclado");

    relayout(&mut ui, g);
    refresh_telemetry(&ui, g);

    let t0 = ui.uptime_ms();
    g.tmr_telem.reset(t0);
    g.tmr_feed.reset(t0);
    g.tmr_chart.reset(t0);

    app.info("ui_demo_rs", "Demo UI Rust 4 pestanas activa (POWER / Salir para cerrar)");

    while !ui.exit_requested {
        let now = ui.uptime_ms();
        handle_input(&mut ui, g, now);
        g.stp_thresh.tick(now, &mut ui.signals);
        g.kbd.tick(now);

        if g.toast.tick(now) {
            ui.needs_full_redraw = true;
        }
        if g.tmr_telem.tick(now) {
            refresh_telemetry(&ui, g);
        }
        if g.tmr_feed.tick(now) {
            push_event(g, "Tick periodico (Timer)", "AUTO", Role::Info);
        }
        if g.tmr_chart.tick(now) {
            sample_chart(&ui, g);
        }

        handle_signals(&mut ui, g, now);
        draw_frame(&mut ui, g);
        let _ = ui.present();
    }

    let _ = app.led_set(LED_OFF);
    0
}
