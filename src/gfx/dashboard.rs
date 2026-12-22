use core::fmt::Write;

use super::{Canvas, Color, Rect, draw_card};
use crate::kernel::DashboardData;

const LOREM_IPSUM: &str = "\
Lorem ipsum dolor sit amet, consectetur adipiscing elit. Sed do eiusmod \
tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, \
quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo \
consequat.\n\n\
Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore \
eu fugiat nulla pariatur. Excepteur sint occaecat cupidatat non proident, \
sunt in culpa qui officia deserunt mollit anim id est laborum. Curabitur \
pretium tincidunt lacus nulla gravida orci a odio.";

struct DashLayout {
    header: Rect,
    card_rtc: Rect,
    card_pwr: Rect,
    card_imu: Rect,
    card_sys: Rect,
    card_notes: Rect,
}

fn compute_layout(root: Rect) -> DashLayout {
    let landscape = root.is_landscape();
    let inner = root.inset(20);
    let header_h = if landscape { 74 } else { 84 };
    let (header, main) = inner.split_top(header_h, 16);

    let (card_rtc, card_pwr, card_imu, card_sys, card_notes) = if landscape {
        let (top_row, bot_row) = main.split_top(280, 16);
        let [rtc, pwr, imu] = top_row.split_h::<3>(16);
        let (sys, notes) = bot_row.split_left(rtc.w, 16);
        (rtc, pwr, imu, sys, notes)
    } else {
        let (row1, rest) = main.split_top(280, 16);
        let (row2, notes) = rest.split_top(280, 16);
        let [rtc, pwr] = row1.split_h::<2>(16);
        let [imu, sys] = row2.split_h::<2>(16);
        (rtc, pwr, imu, sys, notes)
    };

    DashLayout {
        header,
        card_rtc,
        card_pwr,
        card_imu,
        card_sys,
        card_notes,
    }
}

/// Calcula el rectángulo interior de cuerpo de una tarjeta igual que `draw_card(..., 14, ...)`.
fn card_body_rect(rect: Rect) -> Rect {
    let (_, body) = rect.inset(14).split_top(24, 10);
    body
}

/// Renderizado completo (marco, cabeceras, tarjeta estática Lorem Ipsum y cuerpos dinámicos).
pub fn render(c: &mut Canvas<'_>, data: &DashboardData) {
    let root = c.bounds();
    let lay = compute_layout(root);

    c.clear(Color::BG_DARK);
    c.draw_rect(0, 0, root.w, root.h, 3, Color::ORANGE);

    draw_header_full(c, lay.header, root, data.uptime_ms);

    let body_rtc = draw_card(c, lay.card_rtc, 14, "RELOJ RTC", Color::CYAN);
    draw_rtc_body(c, body_rtc, data);

    let body_pwr = draw_card(c, lay.card_pwr, 14, "ENERGIA", Color::GREEN);
    draw_power_body(c, body_pwr, data);

    let body_imu = draw_card(c, lay.card_imu, 14, "IMU 6-DOF", Color::YELLOW);
    draw_imu_body(c, body_imu, data);

    let body_sys = draw_card(c, lay.card_sys, 14, "SISTEMA", Color::ORANGE);
    draw_system_body(c, body_sys, data);

    draw_notes_card(c, lay.card_notes);
}

/// Redibujo parcial (`C3-M10`): actualiza solo el subtítulo de uptime y el interior de las 4
/// tarjetas dinámicas sin limpiar el framebuffer ni repintar bordes/Lorem Ipsum.
pub fn render_dynamic(c: &mut Canvas<'_>, data: &DashboardData) {
    let root = c.bounds();
    let lay = compute_layout(root);

    let pad = if root.is_landscape() { 10 } else { 12 };
    let (_, h_sub) = lay.header.inset(pad).split_top(26, 6);
    c.fill_rect(h_sub.x, h_sub.y, h_sub.w, h_sub.h, Color::PANEL);
    draw_header_subtitle(c, h_sub, root, data.uptime_ms);

    let body_rtc = card_body_rect(lay.card_rtc);
    c.fill_rect(body_rtc.x, body_rtc.y, body_rtc.w, body_rtc.h, Color::PANEL);
    draw_rtc_body(c, body_rtc, data);

    let body_pwr = card_body_rect(lay.card_pwr);
    c.fill_rect(body_pwr.x, body_pwr.y, body_pwr.w, body_pwr.h, Color::PANEL);
    draw_power_body(c, body_pwr, data);

    let body_imu = card_body_rect(lay.card_imu);
    c.fill_rect(body_imu.x, body_imu.y, body_imu.w, body_imu.h, Color::PANEL);
    draw_imu_body(c, body_imu, data);

    let body_sys = card_body_rect(lay.card_sys);
    c.fill_rect(body_sys.x, body_sys.y, body_sys.w, body_sys.h, Color::PANEL);
    draw_system_body(c, body_sys, data);
}

fn draw_header_full(c: &mut Canvas<'_>, rect: Rect, root: Rect, uptime_ms: u32) {
    c.fill_rect(rect.x, rect.y, rect.w, rect.h, Color::PANEL);
    c.draw_rect(rect.x, rect.y, rect.w, rect.h, 2, Color::ORANGE);

    let pad = if root.is_landscape() { 10 } else { 12 };
    let (h_title, h_sub) = rect.inset(pad).split_top(26, 6);
    c.draw_text_in(h_title, "PIZZA-KERNEL DASHBOARD", 3, Color::ORANGE, None);
    draw_header_subtitle(c, h_sub, root, uptime_ms);
}

fn draw_header_subtitle(c: &mut Canvas<'_>, h_sub: Rect, root: Rect, uptime_ms: u32) {
    let orient = c.orientation().as_str();
    let secs = uptime_ms / 1000;
    let (hh, mm, ss) = (secs / 3600, (secs / 60) % 60, secs % 60);
    let mut sub = c.text_in(h_sub, 2, Color::WHITE, None);
    let _ = write!(
        sub,
        "{}x{} | {} | Up {:02}:{:02}:{:02}",
        root.w, root.h, orient, hh, mm, ss,
    );
}

fn draw_rtc_body(c: &mut Canvas<'_>, body: Rect, data: &DashboardData) {
    let Some((dt, valid)) = data.rtc else {
        c.draw_text_in(body, "Esperando RTC...", 2, Color::WHITE, None);
        return;
    };

    let (clock_box, info_box) = body.split_top(36, 12);
    let mut clk = c.text_in(clock_box, 3, Color::WHITE, None);
    let _ = write!(clk, "{:02}:{:02}:{:02}", dt.hour, dt.min, dt.sec);

    let mut tw = c.text_in(info_box, 2, Color::WHITE, None);
    let _ = writeln!(tw, "Fecha: {:04}-{:02}-{:02}", dt.year, dt.month, dt.day);
    let _ = writeln!(tw, "Estado: {}", if valid { "OK" } else { "SIN HORA" });
    let _ = writeln!(tw, "Chip: PCF8563");
    let _ = writeln!(tw, "Bus: I2C1 0x51");
}

fn draw_power_body(c: &mut Canvas<'_>, body: Rect, data: &DashboardData) {
    let Some(p) = data.power else {
        c.draw_text_in(body, "Esperando ADC...", 2, Color::WHITE, None);
        return;
    };

    let (bar_box, info_box) = body.split_top(30, 12);
    draw_battery_bar(c, bar_box, p.bat_pct);

    let mut tw = c.text_in(info_box, 2, Color::WHITE, None);
    let _ = writeln!(tw, "VBUS: {} mV", p.vbus_mv);
    if p.vbat_mv >= 2500 {
        let _ = writeln!(tw, "VBAT: {} mV ({}%)", p.vbat_mv, p.bat_pct);
    } else {
        let _ = writeln!(tw, "VBAT: {} mV (N/A)", p.vbat_mv);
    }
    let _ = writeln!(
        tw,
        "USB: {} | {}",
        if p.usb_ok { "OK" } else { "NO" },
        if p.charging { "CHG" } else { "IDLE" },
    );
    let _ = writeln!(tw, "Chip: BQ25616+ADC");
}

fn draw_battery_bar(c: &mut Canvas<'_>, rect: Rect, pct: u8) {
    let pct = pct.min(100) as i32;
    let fill_color = if pct >= 50 {
        Color::GREEN
    } else if pct >= 20 {
        Color::YELLOW
    } else {
        Color::RED
    };

    c.fill_rect(rect.x, rect.y, rect.w, rect.h, Color::BG_DARK);
    c.draw_rect(rect.x, rect.y, rect.w, rect.h, 2, Color::BORDER);

    let inner = rect.inset(4);
    let fill_w = (inner.w * pct) / 100;
    if fill_w > 0 {
        c.fill_rect(inner.x, inner.y, fill_w, inner.h, fill_color);
    }
}

fn draw_imu_body(c: &mut Canvas<'_>, body: Rect, data: &DashboardData) {
    let Some(imu) = data.imu else {
        c.draw_text_in(body, "Esperando IMU...", 2, Color::WHITE, None);
        return;
    };

    let t_int = imu.temp_dc / 10;
    let t_frac = (imu.temp_dc % 10).abs();

    let mut tw = c.text_in(body, 2, Color::WHITE, None);
    let _ = writeln!(tw, "Eje G: {}", imu.gravity_axis());
    let _ = writeln!(tw, "Ax:{:+5} Ay:{:+5}", imu.accel_mg[0], imu.accel_mg[1]);
    let _ = writeln!(tw, "Az:{:+5} mg", imu.accel_mg[2]);
    let _ = writeln!(tw, "Gx:{:+6} mdps", imu.gyro_mdps[0]);
    let _ = writeln!(tw, "Gy:{:+6} mdps", imu.gyro_mdps[1]);
    let _ = writeln!(tw, "Gz:{:+6} mdps", imu.gyro_mdps[2]);
    let _ = writeln!(tw, "Temp: {}.{} C", t_int, t_frac);
}

fn draw_system_body(c: &mut Canvas<'_>, body: Rect, data: &DashboardData) {
    let free = data.heap_total.saturating_sub(data.heap_used);

    let mut tw = c.text_in(body, 2, Color::WHITE, None);
    let _ = writeln!(tw, "Heap: {}/{} B", data.heap_used, data.heap_total);
    let _ = writeln!(tw, "Libre: {} B", free);
    let _ = writeln!(tw, "Ticks: {} (1 Hz)", data.tick);
    let _ = writeln!(tw, "PSRAM: 32 MiB OK");
    let _ = writeln!(tw, "Cmd: dash off | rot");
}

fn draw_notes_card(c: &mut Canvas<'_>, rect: Rect) {
    let body = draw_card(c, rect, 14, "LOREM IPSUM (WRAP TEST)", Color::BLUE);
    c.draw_text_in(body, LOREM_IPSUM, 2, Color::WHITE, None);
}