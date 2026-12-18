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

pub fn render(c: &mut Canvas<'_>, data: &DashboardData) {
    let root = c.bounds();
    let landscape = root.is_landscape();

    c.clear(Color::BG_DARK);
    c.draw_rect(0, 0, root.w, root.h, 3, Color::ORANGE);

    let inner = root.inset(20);
    let header_h = if landscape { 74 } else { 84 };
    let (header, main) = inner.split_top(header_h, 16);

    draw_header(c, header, root, data.uptime_ms);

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

    draw_rtc_card(c, card_rtc, data);
    draw_power_card(c, card_pwr, data);
    draw_imu_card(c, card_imu, data);
    draw_system_card(c, card_sys, data);
    draw_notes_card(c, card_notes);
}

fn draw_header(c: &mut Canvas<'_>, rect: Rect, root: Rect, uptime_ms: u32) {
    c.fill_rect(rect.x, rect.y, rect.w, rect.h, Color::PANEL);
    c.draw_rect(rect.x, rect.y, rect.w, rect.h, 2, Color::ORANGE);

    let pad = if root.is_landscape() { 10 } else { 12 };
    let (h_title, h_sub) = rect.inset(pad).split_top(26, 6);
    c.draw_text_in(h_title, "PIZZA-KERNEL DASHBOARD", 3, Color::ORANGE, None);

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

fn draw_rtc_card(c: &mut Canvas<'_>, rect: Rect, data: &DashboardData) {
    let body = draw_card(c, rect, 14, "RELOJ RTC", Color::CYAN);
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

fn draw_power_card(c: &mut Canvas<'_>, rect: Rect, data: &DashboardData) {
    let body = draw_card(c, rect, 14, "ENERGIA", Color::GREEN);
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

fn draw_imu_card(c: &mut Canvas<'_>, rect: Rect, data: &DashboardData) {
    let body = draw_card(c, rect, 14, "IMU 6-DOF", Color::YELLOW);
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

fn draw_system_card(c: &mut Canvas<'_>, rect: Rect, data: &DashboardData) {
    let body = draw_card(c, rect, 14, "SISTEMA", Color::ORANGE);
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