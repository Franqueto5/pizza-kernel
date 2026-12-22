use core::fmt::Write;

use super::{Canvas, Color, Rect};
use crate::kernel::KbdState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    Char(char),
    Backspace,
    Enter,
    ToggleShift,
    ToggleSymbols,
    ClearLogs,
    Rotate,
    OpenDashboard,
    QuickCmd(&'static str),
}

const QUICK_KEYS: [(&str, KeyAction); 8] = [
    ("HELP", KeyAction::QuickCmd("help")),
    ("MEM", KeyAction::QuickCmd("mem")),
    ("BAT", KeyAction::QuickCmd("power")),
    ("IMU", KeyAction::QuickCmd("imu")),
    ("RTC", KeyAction::QuickCmd("rtc")),
    ("ROT", KeyAction::Rotate),
    ("CLR", KeyAction::ClearLogs),
    ("DASH", KeyAction::OpenDashboard),
];

const ROW0_NUMS: [char; 10] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'];
const ROW1_ALPHA: [char; 10] = ['q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p'];
const ROW2_ALPHA: [char; 10] = ['a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l', 'ñ'];
const ROW3_ALPHA: [char; 7] = ['z', 'x', 'c', 'v', 'b', 'n', 'm'];

const ROW1_SYMS: [char; 10] = ['!', '@', '#', '$', '%', '^', '&', '*', '(', ')'];
const ROW2_SYMS: [char; 10] = ['-', '_', '=', '+', '[', ']', '{', '}', '/', '\\'];
const ROW3_SYMS: [char; 7] = [':', ';', '\'', '"', '?', '|', '~'];

const ROW3_WEIGHTS: [i32; 9] = [15, 10, 10, 10, 10, 10, 10, 10, 15];
const ROW4_WEIGHTS: [i32; 5] = [18, 10, 44, 10, 18];

struct TermLayout {
    header: Rect,
    log_panel: Rect,
    quick_bar: Rect,
    kbd_rows: [Rect; 5],
    key_gap: i32,
}

fn compute_layout(root: Rect) -> TermLayout {
    let landscape = root.is_landscape();
    let inner = root.inset(14);
    let (header, rest) = inner.split_top(if landscape { 44 } else { 52 }, 10);
    let log_h = if landscape { 310 } else { 610 };
    let (log_panel, rest) = rest.split_top(log_h, 10);
    let quick_h = if landscape { 48 } else { 56 };
    let (quick_bar, kbd_area) = rest.split_top(quick_h, 10);
    let key_gap = if landscape { 6 } else { 8 };
    let kbd_rows = kbd_area.split_v::<5>(key_gap);

    TermLayout {
        header,
        log_panel,
        quick_bar,
        kbd_rows,
        key_gap,
    }
}

fn split_weights<const N: usize>(row: Rect, weights: [i32; N], gap: i32) -> [Rect; N] {
    let mut out = [Rect::new(0, 0, 0, 0); N];
    let total_w: i32 = weights.iter().sum();
    let usable = (row.w - gap * (N as i32 - 1)).max(0);
    let mut x = row.x;
    for i in 0..N {
        let w = if i + 1 == N {
            (row.x + row.w - x).max(0)
        } else {
            (usable * weights[i]) / total_w
        };
        out[i] = Rect::new(x, row.y, w, row.h);
        x += w + gap;
    }
    out
}

fn apply_shift(ch: char, kbd: KbdState) -> char {
    if !kbd.shift || kbd.symbols {
        return ch;
    }
    if ch == 'ñ' {
        'Ñ'
    } else {
        ch.to_ascii_uppercase()
    }
}

pub fn hit_test(root: Rect, lx: i32, ly: i32, kbd: KbdState) -> Option<KeyAction> {
    let lay = compute_layout(root);

    let quick_rects = lay.quick_bar.split_h::<8>(lay.key_gap);
    for (rect, &(_, action)) in quick_rects.iter().zip(QUICK_KEYS.iter()) {
        if rect.contains(lx, ly) {
            return Some(action);
        }
    }

    let row1 = if kbd.symbols { &ROW1_SYMS } else { &ROW1_ALPHA };
    let row2 = if kbd.symbols { &ROW2_SYMS } else { &ROW2_ALPHA };
    let row3 = if kbd.symbols { &ROW3_SYMS } else { &ROW3_ALPHA };

    for (row_idx, chars) in [&ROW0_NUMS, row1, row2].iter().enumerate() {
        let keys = lay.kbd_rows[row_idx].split_h::<10>(lay.key_gap);
        for (rect, &ch) in keys.iter().zip(chars.iter()) {
            if rect.contains(lx, ly) {
                return Some(KeyAction::Char(apply_shift(ch, kbd)));
            }
        }
    }

    let r3 = split_weights(lay.kbd_rows[3], ROW3_WEIGHTS, lay.key_gap);
    if r3[0].contains(lx, ly) {
        return Some(KeyAction::ToggleShift);
    }
    for (rect, &ch) in r3[1..8].iter().zip(row3.iter()) {
        if rect.contains(lx, ly) {
            return Some(KeyAction::Char(apply_shift(ch, kbd)));
        }
    }
    if r3[8].contains(lx, ly) {
        return Some(KeyAction::Backspace);
    }

    let r4 = split_weights(lay.kbd_rows[4], ROW4_WEIGHTS, lay.key_gap);
    if r4[0].contains(lx, ly) {
        return Some(KeyAction::ToggleSymbols);
    }
    if r4[1].contains(lx, ly) {
        return Some(KeyAction::Char(','));
    }
    if r4[2].contains(lx, ly) {
        return Some(KeyAction::Char(' '));
    }
    if r4[3].contains(lx, ly) {
        return Some(KeyAction::Char('.'));
    }
    if r4[4].contains(lx, ly) {
        return Some(KeyAction::Enter);
    }

    None
}

/// Renderizado completo de la terminal táctil (cabecera, logs, barra rápida y teclado).
pub fn render(c: &mut Canvas<'_>, input: &str, lines: &[&str], kbd: KbdState) {
    let root = c.bounds();
    let lay = compute_layout(root);

    c.clear(Color::BG_DARK);
    c.draw_rect(0, 0, root.w, root.h, 3, Color::CYAN);

    // 1) Cabecera
    c.fill_rect(lay.header.x, lay.header.y, lay.header.w, lay.header.h, Color::PANEL);
    c.draw_rect(lay.header.x, lay.header.y, lay.header.w, lay.header.h, 2, Color::CYAN);
    let hdr_in = lay.header.inset(if root.is_landscape() { 10 } else { 14 });
    c.draw_text_in(
        hdr_in,
        "PIZZA-KERNEL TERMINAL  [2 esquinas: salir]",
        2,
        Color::CYAN,
        None,
    );

    // 2) Panel de logs + prompt
    draw_log_panel(c, lay.log_panel, input, lines);

    // 3) Barra de comandos rápidos
    let quick_rects = lay.quick_bar.split_h::<8>(lay.key_gap);
    for (rect, &(label, action)) in quick_rects.iter().zip(QUICK_KEYS.iter()) {
        let accent = match action {
            KeyAction::Rotate => Color::YELLOW,
            KeyAction::ClearLogs => Color::RED,
            KeyAction::OpenDashboard => Color::ORANGE,
            _ => Color::CYAN,
        };
        draw_key(c, *rect, label, 2, accent, accent);
    }

    // 4) Teclado táctil
    draw_keyboard(c, &lay, kbd);
}

/// Redibujo parcial (`C3-M10`): repinta únicamente el panel de logs y la línea de prompt,
/// evitando limpiar el framebuffer o redibujar las 45 teclas en cada log/carácter.
pub fn render_log_panel_only(c: &mut Canvas<'_>, input: &str, lines: &[&str]) {
    let lay = compute_layout(c.bounds());
    draw_log_panel(c, lay.log_panel, input, lines);
}

/// Redibujo parcial del teclado táctil (al alternar Shift o `?123/ABC`).
pub fn render_keyboard_only(c: &mut Canvas<'_>, kbd: KbdState) {
    let lay = compute_layout(c.bounds());
    draw_keyboard(c, &lay, kbd);
}

fn draw_keyboard(c: &mut Canvas<'_>, lay: &TermLayout, kbd: KbdState) {
    // Filas 0..2 (10 teclas)
    let row1 = if kbd.symbols { &ROW1_SYMS } else { &ROW1_ALPHA };
    let row2 = if kbd.symbols { &ROW2_SYMS } else { &ROW2_ALPHA };
    let row3 = if kbd.symbols { &ROW3_SYMS } else { &ROW3_ALPHA };

    for (row_idx, chars) in [&ROW0_NUMS, row1, row2].iter().enumerate() {
        let keys = lay.kbd_rows[row_idx].split_h::<10>(lay.key_gap);
        for (rect, &raw_ch) in keys.iter().zip(chars.iter()) {
            let ch = apply_shift(raw_ch, kbd);
            let mut buf = [0u8; 4];
            draw_key(c, *rect, ch.encode_utf8(&mut buf), 3, Color::WHITE, Color::BORDER);
        }
    }

    // Fila 3: [↑] + 7 teclas centradas + [DEL]
    let r3 = split_weights(lay.kbd_rows[3], ROW3_WEIGHTS, lay.key_gap);
    let shift_col = if kbd.shift && !kbd.symbols {
        Color::YELLOW
    } else {
        Color::BORDER
    };
    draw_key(c, r3[0], "↑", 3, shift_col, shift_col);
    for (rect, &raw_ch) in r3[1..8].iter().zip(row3.iter()) {
        let ch = apply_shift(raw_ch, kbd);
        let mut buf = [0u8; 4];
        draw_key(c, *rect, ch.encode_utf8(&mut buf), 3, Color::WHITE, Color::BORDER);
    }
    draw_key(c, r3[8], "DEL", 2, Color::RED, Color::RED);

    // Fila 4: [?123/ABC] [,] [SPACE] [.] [ENTER]
    let r4 = split_weights(lay.kbd_rows[4], ROW4_WEIGHTS, lay.key_gap);
    let sym_label = if kbd.symbols { "ABC" } else { "?123" };
    let sym_col = if kbd.symbols { Color::CYAN } else { Color::YELLOW };
    draw_key(c, r4[0], sym_label, 2, sym_col, sym_col);
    draw_key(c, r4[1], ",", 3, Color::WHITE, Color::BORDER);
    draw_key(c, r4[2], "SPACE", 2, Color::WHITE, Color::BORDER);
    draw_key(c, r4[3], ".", 3, Color::WHITE, Color::BORDER);
    draw_key(c, r4[4], "ENTER", 2, Color::GREEN, Color::GREEN);
}

fn draw_log_panel(c: &mut Canvas<'_>, rect: Rect, input: &str, lines: &[&str]) {
    c.fill_rect(rect.x, rect.y, rect.w, rect.h, Color::BLACK);
    c.draw_rect(rect.x, rect.y, rect.w, rect.h, 2, Color::BORDER);

    let inner = rect.inset(10);
    let prompt_h = 34;
    let log_h = (inner.h - prompt_h - 8).max(0);
    let (log_box, prompt_box) = inner.split_top(log_h, 8);

    let cols = (log_box.w / 16).max(1) as usize;
    let max_rows = (log_box.h / 20).max(1) as usize;
    let mut used_rows = 0usize;
    let mut start = lines.len();
    while start > 0 {
        let line_len = lines[start - 1].len().max(1);
        let rows = (line_len + cols - 1) / cols;
        if used_rows + rows > max_rows && start < lines.len() {
            break;
        }
        used_rows += rows;
        start -= 1;
    }

    let mut tw = c.text_in(log_box, 2, Color::WHITE, None);
    for &line in &lines[start..] {
        let _ = writeln!(tw, "{}", line);
    }

    c.fill_rect(inner.x, prompt_box.y - 5, inner.w, 2, Color::BORDER);
    c.fill_rect(
        prompt_box.x,
        prompt_box.y,
        prompt_box.w,
        prompt_box.h,
        Color::PANEL,
    );
    let mut pw = c.text_in(prompt_box.inset(6), 2, Color::YELLOW, None);
    let _ = write!(pw, "> {}_", input);
}

fn draw_key(c: &mut Canvas<'_>, rect: Rect, label: &str, scale: i32, fg: Color, border: Color) {
    c.fill_rect(rect.x, rect.y, rect.w, rect.h, Color::PANEL);
    c.draw_rect(rect.x, rect.y, rect.w, rect.h, 2, border);

    let chars = label.chars().count() as i32;
    let text_w = chars * 8 * scale;
    let text_h = 8 * scale;
    let tx = rect.x + ((rect.w - text_w) / 2).max(4);
    let ty = rect.y + ((rect.h - text_h) / 2).max(4);
    let box_r = Rect::new(
        tx,
        ty,
        (rect.x + rect.w - tx).max(0),
        (rect.y + rect.h - ty).max(0),
    );
    c.draw_text_in(box_r, label, scale, fg, None);
}