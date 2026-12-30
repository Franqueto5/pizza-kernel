//! Campo de texto (`TextInput<CAP>`) y Teclado Táctil profesional (`Keyboard`)
//! (espejo 1-a-1 de `sdk/ui/pizza_keyboard.h`).
//!
//! Soluciona todos los problemas del teclado básico de consola:
//! - Cero zonas muertas: hit-test continuo con fallback a la tecla más cercana en gaps.
//! - Redibujado parcial ultrarrápido de 1–2 teclas (`dirty_key_a`/`dirty_key_b`) + preview.
//! - Slide-to-correct en `TOUCH_MOVE` y confirmación recién en `TOUCH_UP`.
//! - Auto-repetición de `DEL` con borrado UTF-8 multibyte seguro (`ñ`/`Ñ`/tildes).
//! - Shift de 3 estados (`Off -> Once -> Caps`) + long-press `Shift -> Caps`.
//! - 3 layouts: `Alpha` (QWERTY español con `ñ`), `Symbols` técnicos y `Numpad` 4×4 gigante.
//! - Barra de previsualización integrada con cursor, scroll de cola UTF-8, `len/max`,
//!   máscara `*` en modo password, `CLR`, `ESC` (revierte) y soporte de teclado físico COM4.

use crate::fb::{self, StrBuf};
use crate::ffi::{
    INPUT_KEY_BYTE, INPUT_TOUCH_DOWN, INPUT_TOUCH_MOVE, INPUT_TOUCH_UP, InputEvent,
};

use super::board::{
    TOUCH_CANCEL_SLOP_PX, TOUCH_LONG_PRESS_MS, TOUCH_REPEAT_DELAY_MS, TOUCH_REPEAT_RATE_MS,
    font_fit_scale, font_max_chars, utf8_glyph_count,
};
use super::layout::{Align, Grid, Insets, Rect};
use super::signal::{SignalKind, SignalQueue};
use super::theme::Role;
use super::widgets::{DrawCtx, copy_utf8_bytes};

// ============================================================================
// 1. TextInput<const CAP: usize> — Campo editable sin heap ni lifetimes
// ============================================================================

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KbdLayout {
    Alpha = 0,
    Symbols = 1,
    Numpad = 2,
}

pub const INPUT_FLAG_NONE: u8 = 0;
pub const INPUT_FLAG_PASSWORD: u8 = 1 << 0;
pub const INPUT_FLAG_READONLY: u8 = 1 << 1;
pub const INPUT_FLAG_NUM_ONLY: u8 = 1 << 2;

#[derive(Clone, Copy, Debug)]
pub struct TextInput<const CAP: usize> {
    pub id: i32,
    pub rect: Rect,
    pub padding: Insets,
    pub label: &'static str,
    pub placeholder: &'static str,
    buf: [u8; CAP],
    len: usize,
    pub kbd_mode: KbdLayout,
    pub flags: u8,
    pub focused: bool,
    pressed: bool,
    active_fid: u8,
    pub dirty: bool,
    pub radius: i32,
}

impl<const CAP: usize> TextInput<CAP> {
    pub const fn new(
        id: i32,
        rect: Rect,
        label: &'static str,
        placeholder: &'static str,
        preferred_layout: KbdLayout,
    ) -> Self {
        Self {
            id,
            rect,
            padding: Insets::xy(12, 6),
            label,
            placeholder,
            buf: [0; CAP],
            len: 0,
            kbd_mode: preferred_layout,
            flags: INPUT_FLAG_NONE,
            focused: false,
            pressed: false,
            active_fid: 0,
            dirty: true,
            radius: -1,
        }
    }

    pub const fn capacity(&self) -> usize {
        CAP
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    pub fn set_text(&mut self, text: &str) {
        self.len = copy_utf8_bytes(&mut self.buf, text);
        self.dirty = true;
    }

    pub fn set_focused(&mut self, focused: bool) {
        if self.focused != focused {
            self.focused = focused;
            self.dirty = true;
        }
    }

    pub fn place(&mut self, g: &Grid, col: u8, row: u8, col_span: u8, row_span: u8) {
        self.rect = g.span(col, row, col_span, row_span);
        self.dirty = true;
    }

    pub fn handle_touch(&mut self, ev: &InputEvent, sig_q: &mut SignalQueue) -> bool {
        if (self.flags & INPUT_FLAG_READONLY) != 0 {
            return false;
        }
        let fid = (ev.flags & 0xFF) as u8;
        match ev.kind {
            INPUT_TOUCH_DOWN => {
                if !self.pressed && self.rect.contains(ev.x, ev.y) {
                    self.pressed = true;
                    self.active_fid = fid;
                    self.dirty = true;
                    return true;
                }
            }
            INPUT_TOUCH_MOVE => {
                if self.pressed && fid == self.active_fid {
                    if !self.rect.contains_slop(ev.x, ev.y, TOUCH_CANCEL_SLOP_PX) {
                        self.pressed = false;
                        self.dirty = true;
                    }
                    return true;
                }
            }
            INPUT_TOUCH_UP => {
                if self.pressed && fid == self.active_fid {
                    let inside = self.rect.contains_slop(ev.x, ev.y, TOUCH_CANCEL_SLOP_PX);
                    self.pressed = false;
                    if inside {
                        self.focused = true;
                        sig_q.emit_values(SignalKind::InputFocus, self.id, self.kbd_mode as i32, 0);
                    }
                    self.dirty = true;
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    pub fn draw(&mut self, ctx: &mut DrawCtx<'_>, force: bool) {
        if !force && !self.dirty {
            return;
        }
        if !self.rect.is_valid() {
            self.dirty = false;
            return;
        }

        let theme = *ctx.theme;
        let r = if self.radius >= 0 { self.radius } else { theme.radius };
        let bg = if self.pressed { theme.surface_pressed } else { theme.surface };
        let bd = if self.focused { theme.border_focus } else { theme.border };

        fb::fill_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, bg);
        fb::draw_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, bd);
        if self.focused {
            let b2 = self.rect.inset(Insets::all(1));
            if b2.is_valid() {
                fb::draw_round_rect(ctx.surf, b2.x, b2.y, b2.w, b2.h, (r - 1).max(0), bd);
            }
        }

        let inner = self.rect.inset(self.padding);
        let field_r = if !self.label.is_empty() && inner.h >= 46 {
            let (lbl_r, rest) = inner.split_top(18, 4);
            ctx.draw_text_in_rect(
                lbl_r,
                Insets::NONE,
                self.label,
                theme.scale_small,
                Align::Start,
                Align::Center,
                theme.text_muted,
                bg,
            );
            rest
        } else {
            inner
        };

        let mut masked = StrBuf::<96>::new();
        let (show_txt, fg) = if self.len > 0 {
            if (self.flags & INPUT_FLAG_PASSWORD) != 0 {
                let g_cnt = utf8_glyph_count(self.text()).min(95);
                for _ in 0..g_cnt {
                    let _ = masked.push_char('*');
                }
                (masked.as_str(), theme.text)
            } else {
                (self.text(), theme.text)
            }
        } else {
            (self.placeholder, theme.text_muted)
        };

        ctx.draw_text_in_rect(
            field_r,
            Insets::NONE,
            show_txt,
            theme.scale_body,
            Align::Start,
            Align::Center,
            fg,
            bg,
        );

        ctx.mark_dirty(self.rect);
        self.dirty = false;
    }
}

// ============================================================================
// 2. Keyboard — Teclado táctil de 3 layouts con redibujo parcial por tecla
// ============================================================================

pub const KBD_EDIT_CAP: usize = 128;
pub const KBD_MAX_KEYS: usize = 48;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftMode {
    Off = 0,
    Once = 1,
    Caps = 2,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyKind {
    Char = 0,
    NTilde = 1,
    Shift = 2,
    Backspace = 3,
    Layout = 4,
    Numpad = 5,
    Space = 6,
    Clear = 7,
    Enter = 8,
}

#[derive(Clone, Copy, Debug)]
struct KbdKey {
    rect: Rect,
    kind: KeyKind,
    ch: u8,
    label: [u8; 8],
    label_len: u8,
    role: Role,
}

impl KbdKey {
    const EMPTY: Self = Self {
        rect: Rect::EMPTY,
        kind: KeyKind::Char,
        ch: 0,
        label: [0; 8],
        label_len: 0,
        role: Role::Surface,
    };

    fn label_str(&self) -> &str {
        core::str::from_utf8(&self.label[..self.label_len as usize]).unwrap_or("")
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Keyboard {
    pub id: i32,
    pub rect: Rect,
    preview_rect: Rect,
    keys_rect: Rect,
    btn_clr_rect: Rect,
    btn_cancel_rect: Rect,
    keys: [KbdKey; KBD_MAX_KEYS],
    key_count: usize,

    pub layout: KbdLayout,
    pub shift_mode: ShiftMode,
    pub lock_numpad: bool,
    pub password_mode: bool,
    pub visible: bool,

    pub target_id: i32,
    pub title: &'static str,
    edit_buf: [u8; KBD_EDIT_CAP],
    edit_len: usize,
    edit_max: usize,

    pressed_idx: i16, // -1 = ninguno, -2 = CLR, -3 = ESC
    touch_active: bool,
    active_fid: u8,
    down_ms: u32,
    last_rep_ms: u32,

    full_dirty: bool,
    preview_dirty: bool,
    dirty_key_a: i16,
    dirty_key_b: i16,
}

impl Keyboard {
    pub const fn new(id: i32, rect: Rect) -> Self {
        Self {
            id,
            rect,
            preview_rect: Rect::EMPTY,
            keys_rect: Rect::EMPTY,
            btn_clr_rect: Rect::EMPTY,
            btn_cancel_rect: Rect::EMPTY,
            keys: [KbdKey::EMPTY; KBD_MAX_KEYS],
            key_count: 0,
            layout: KbdLayout::Alpha,
            shift_mode: ShiftMode::Off,
            lock_numpad: false,
            password_mode: false,
            visible: false,
            target_id: 0,
            title: "",
            edit_buf: [0; KBD_EDIT_CAP],
            edit_len: 0,
            edit_max: KBD_EDIT_CAP - 1,
            pressed_idx: -1,
            touch_active: false,
            active_fid: 0,
            down_ms: 0,
            last_rep_ms: 0,
            full_dirty: true,
            preview_dirty: true,
            dirty_key_a: -1,
            dirty_key_b: -1,
        }
    }

    /// Rectángulo recomendado en la zona inferior del viewport (Portrait ~43%, Landscape ~58%).
    pub const fn default_rect(viewport: Rect) -> Rect {
        let mut h = if viewport.h > viewport.w {
            (viewport.h * 43) / 100
        } else {
            (viewport.h * 58) / 100
        };
        if h < 340 {
            h = 340;
        }
        if h > viewport.h {
            h = viewport.h;
        }
        Rect::new(viewport.x, viewport.y + viewport.h - h, viewport.w, h)
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.edit_buf[..self.edit_len]).unwrap_or("")
    }

    pub const fn len(&self) -> usize {
        self.edit_len
    }

    pub const fn is_empty(&self) -> bool {
        self.edit_len == 0
    }

    pub fn set_rect(&mut self, rect: Rect) {
        self.rect = rect;
        self.build_keys();
        self.full_dirty = true;
    }

    /// Abre el teclado acoplado a un `TextInput<CAP>` (copia su contenido al buffer de edición).
    pub fn open_for<const CAP: usize>(&mut self, input: &mut TextInput<CAP>) {
        self.target_id = input.id;
        self.title = if !input.label.is_empty() {
            input.label
        } else {
            input.placeholder
        };
        self.lock_numpad = (input.flags & INPUT_FLAG_NUM_ONLY) != 0;
        self.password_mode = (input.flags & INPUT_FLAG_PASSWORD) != 0;
        self.layout = if self.lock_numpad {
            KbdLayout::Numpad
        } else {
            input.kbd_mode
        };
        self.shift_mode = ShiftMode::Off;
        self.edit_max = CAP.min(KBD_EDIT_CAP - 1).max(1);
        self.edit_len = copy_utf8_bytes(&mut self.edit_buf[..self.edit_max], input.text());
        self.visible = true;
        self.pressed_idx = -1;
        self.touch_active = false;
        self.active_fid = 0;
        input.set_focused(true);
        self.build_keys();
        self.full_dirty = true;
        self.preview_dirty = true;
    }

    /// Aplica el texto confirmado al `TextInput` correspondiente y quita su foco.
    pub fn apply_to<const CAP: usize>(&self, input: &mut TextInput<CAP>) -> bool {
        if input.id == self.target_id {
            input.set_text(self.text());
            input.set_focused(false);
            true
        } else {
            false
        }
    }

    /// Quita el foco del `TextInput` correspondiente sin modificar su contenido (al cancelar).
    pub fn unfocus<const CAP: usize>(&self, input: &mut TextInput<CAP>) {
        if input.id == self.target_id {
            input.set_focused(false);
        }
    }

    pub fn close(&mut self) {
        self.visible = false;
        self.pressed_idx = -1;
        self.touch_active = false;
        self.active_fid = 0;
    }

    fn push_ascii(&mut self, b: u8) -> bool {
        if self.edit_len >= self.edit_max || self.edit_len >= KBD_EDIT_CAP {
            return false;
        }
        self.edit_buf[self.edit_len] = b;
        self.edit_len += 1;
        true
    }

    fn push_utf8(&mut self, s: &str) -> bool {
        let bytes = s.as_bytes();
        if bytes.is_empty() || self.edit_len + bytes.len() > self.edit_max {
            return false;
        }
        self.edit_buf[self.edit_len..self.edit_len + bytes.len()].copy_from_slice(bytes);
        self.edit_len += bytes.len();
        true
    }

    fn pop_utf8(&mut self) -> bool {
        if self.edit_len == 0 {
            return false;
        }
        while self.edit_len > 0 {
            self.edit_len -= 1;
            if (self.edit_buf[self.edit_len] & 0xC0) != 0x80 {
                break;
            }
        }
        true
    }

    fn add_key(&mut self, rect: Rect, kind: KeyKind, ch: u8, lbl: &str, role: Role) {
        if self.key_count >= KBD_MAX_KEYS {
            return;
        }
        let mut key = KbdKey {
            rect,
            kind,
            ch,
            label: [0; 8],
            label_len: 0,
            role,
        };
        key.label_len = copy_utf8_bytes(&mut key.label, lbl) as u8;
        self.keys[self.key_count] = key;
        self.key_count += 1;
    }

    fn apply_shift_ascii(&self, ch: u8) -> u8 {
        if self.shift_mode != ShiftMode::Off && ch.is_ascii_lowercase() {
            ch - (b'a' - b'A')
        } else {
            ch
        }
    }

    fn build_keys(&mut self) {
        if !self.rect.is_valid() {
            self.key_count = 0;
            return;
        }
        self.key_count = 0;
        let inner = self.rect.inset(Insets::all(10));
        let (top_bar, keys_rect) = inner.split_top(54, 8);
        self.keys_rect = keys_rect;

        let (prev_r, btn_pair) = top_bar.split_right(152, 8);
        let (clr_r, can_r) = btn_pair.split_left(72, 8);
        self.preview_rect = prev_r;
        self.btn_clr_rect = clr_r;
        self.btn_cancel_rect = can_r;

        if self.layout == KbdLayout::Numpad {
            const NUM_LBLS: [&str; 16] = [
                "7", "8", "9", "DEL", "4", "5", "6", "-", "1", "2", "3", ".", "ABC", "0", ":", "OK",
            ];
            let g = Grid::uniform(self.keys_rect, 4, 4, Insets::NONE, 8, 8);
            for r in 0..4u8 {
                for c in 0..4u8 {
                    let idx = (r * 4 + c) as usize;
                    let cr = g.cell(c, r);
                    match idx {
                        3 => self.add_key(cr, KeyKind::Backspace, 0, "DEL", Role::Danger),
                        12 => {
                            if self.lock_numpad {
                                self.add_key(cr, KeyKind::Clear, 0, "CLR", Role::Secondary);
                            } else {
                                self.add_key(cr, KeyKind::Numpad, 0, "ABC", Role::Info);
                            }
                        }
                        15 => self.add_key(cr, KeyKind::Enter, 0, "OK", Role::Success),
                        _ => {
                            let l = NUM_LBLS[idx];
                            self.add_key(cr, KeyKind::Char, l.as_bytes()[0], l, Role::Surface);
                        }
                    }
                }
            }
            return;
        }

        const ROW0: [u8; 10] = *b"1234567890";
        const ROW1_ALPHA: [u8; 10] = *b"qwertyuiop";
        const ROW2_ALPHA: [u8; 9] = *b"asdfghjkl";
        const ROW3_ALPHA: [u8; 7] = *b"zxcvbnm";

        const ROW1_SYM: [u8; 10] = *b"!@#$%^&*()";
        const ROW2_SYM: [u8; 10] = *b"-_=+[]{}/\\";
        const ROW3_SYM: [u8; 7] = *b":;'\"?<>";

        const W_ROW3: [i32; 9] = [16, 10, 10, 10, 10, 10, 10, 10, 16];
        const W_ROW4: [i32; 6] = [16, 12, 10, 34, 10, 18];

        let gap = 6;
        let rows_g = Grid::uniform(self.keys_rect, 1, 5, Insets::NONE, 0, gap);
        let is_sym = self.layout == KbdLayout::Symbols;

        // Fila 0: 1..0
        let g0 = Grid::uniform(rows_g.cell(0, 0), 10, 1, Insets::NONE, gap, 0);
        for (c, &ch) in ROW0.iter().enumerate() {
            let lb = [ch];
            let s = core::str::from_utf8(&lb).unwrap_or("");
            self.add_key(g0.cell(c as u8, 0), KeyKind::Char, ch, s, Role::Surface);
        }

        // Fila 1
        let g1 = Grid::uniform(rows_g.cell(0, 1), 10, 1, Insets::NONE, gap, 0);
        for c in 0..10usize {
            let raw = if is_sym {
                ROW1_SYM[c]
            } else {
                self.apply_shift_ascii(ROW1_ALPHA[c])
            };
            let lb = [raw];
            let s = core::str::from_utf8(&lb).unwrap_or("");
            self.add_key(g1.cell(c as u8, 0), KeyKind::Char, raw, s, Role::Surface);
        }

        // Fila 2
        let g2 = Grid::uniform(rows_g.cell(0, 2), 10, 1, Insets::NONE, gap, 0);
        if is_sym {
            for (c, &raw) in ROW2_SYM.iter().enumerate() {
                let lb = [raw];
                let s = core::str::from_utf8(&lb).unwrap_or("");
                self.add_key(g2.cell(c as u8, 0), KeyKind::Char, raw, s, Role::Surface);
            }
        } else {
            for (c, &raw) in ROW2_ALPHA.iter().enumerate() {
                let ch = self.apply_shift_ascii(raw);
                let lb = [ch];
                let s = core::str::from_utf8(&lb).unwrap_or("");
                self.add_key(g2.cell(c as u8, 0), KeyKind::Char, ch, s, Role::Surface);
            }
            let nt_lbl = if self.shift_mode != ShiftMode::Off { "Ñ" } else { "ñ" };
            self.add_key(g2.cell(9, 0), KeyKind::NTilde, 0, nt_lbl, Role::Surface);
        }

        // Fila 3: [Shift/~] + 7 teclas + [DEL]
        let g3 = Grid::weighted(rows_g.cell(0, 3), Some(&W_ROW3), 9, None, 1, Insets::NONE, gap, 0);
        if is_sym {
            self.add_key(g3.cell(0, 0), KeyKind::Char, b'~', "~", Role::Secondary);
        } else {
            let (sl, sr) = match self.shift_mode {
                ShiftMode::Caps => ("CAPS", Role::Warning),
                ShiftMode::Once => ("SHF", Role::Primary),
                ShiftMode::Off => ("^", Role::Secondary),
            };
            self.add_key(g3.cell(0, 0), KeyKind::Shift, 0, sl, sr);
        }
        for c in 0..7usize {
            let ch = if is_sym {
                ROW3_SYM[c]
            } else {
                self.apply_shift_ascii(ROW3_ALPHA[c])
            };
            let lb = [ch];
            let s = core::str::from_utf8(&lb).unwrap_or("");
            self.add_key(g3.cell((c + 1) as u8, 0), KeyKind::Char, ch, s, Role::Surface);
        }
        self.add_key(g3.cell(8, 0), KeyKind::Backspace, 0, "DEL", Role::Danger);

        // Fila 4: [?#!/ABC] [123] [,/|] [ESPACIO] [.] [OK]
        let g4 = Grid::weighted(rows_g.cell(0, 4), Some(&W_ROW4), 6, None, 1, Insets::NONE, gap, 0);
        self.add_key(g4.cell(0, 0), KeyKind::Layout, 0, if is_sym { "ABC" } else { "?#!" }, Role::Info);
        self.add_key(g4.cell(1, 0), KeyKind::Numpad, 0, "123", Role::Secondary);
        let (c2_ch, c2_lb) = if is_sym { (b'|', "|") } else { (b',', ",") };
        self.add_key(g4.cell(2, 0), KeyKind::Char, c2_ch, c2_lb, Role::Surface);
        self.add_key(g4.cell(3, 0), KeyKind::Space, b' ', "ESPACIO", Role::Surface);
        self.add_key(g4.cell(4, 0), KeyKind::Char, b'.', ".", Role::Surface);
        self.add_key(g4.cell(5, 0), KeyKind::Enter, 0, "OK", Role::Success);
    }

    /// Hit-test sin zonas muertas: si el toque cae en un gap, selecciona la tecla más cercana.
    fn hit_test(&self, tx: i32, ty: i32) -> i16 {
        if !self.visible {
            return -1;
        }
        if self.btn_clr_rect.contains_slop(tx, ty, 4) {
            return -2;
        }
        if self.btn_cancel_rect.contains_slop(tx, ty, 4) {
            return -3;
        }
        if !self.keys_rect.contains(tx, ty) {
            return -1;
        }

        for (i, k) in self.keys[..self.key_count].iter().enumerate() {
            if k.rect.contains(tx, ty) {
                return i as i16;
            }
        }

        let mut best_idx: i16 = -1;
        let mut best_d2: i32 = i32::MAX;
        for (i, k) in self.keys[..self.key_count].iter().enumerate() {
            let r = k.rect;
            let cx = tx.clamp(r.x, r.x + r.w - 1);
            let cy = ty.clamp(r.y, r.y + r.h - 1);
            let dx = tx - cx;
            let dy = ty - cy;
            let d2 = dx * dx + dy * dy;
            if d2 < best_d2 {
                best_d2 = d2;
                best_idx = i as i16;
            }
        }
        best_idx
    }

    fn commit_key(&mut self, idx: i16, sig_q: &mut SignalQueue) {
        if idx == -2 {
            if self.edit_len > 0 {
                self.edit_len = 0;
                self.preview_dirty = true;
            }
            return;
        }
        if idx == -3 {
            let tid = self.target_id;
            self.close();
            sig_q.emit_values(SignalKind::KbdCancel, tid, 0, 0);
            return;
        }
        if idx < 0 || (idx as usize) >= self.key_count {
            return;
        }

        let kk = self.keys[idx as usize];
        match kk.kind {
            KeyKind::Char | KeyKind::Space => {
                if self.push_ascii(kk.ch) {
                    self.preview_dirty = true;
                    sig_q.emit_values(
                        SignalKind::KbdKey,
                        self.target_id,
                        kk.ch as i32,
                        self.edit_len as i32,
                    );
                    if self.shift_mode == ShiftMode::Once && self.layout == KbdLayout::Alpha {
                        self.shift_mode = ShiftMode::Off;
                        self.build_keys();
                        self.full_dirty = true;
                    }
                }
            }
            KeyKind::NTilde => {
                let nt = if self.shift_mode != ShiftMode::Off { "Ñ" } else { "ñ" };
                if self.push_utf8(nt) {
                    self.preview_dirty = true;
                    if self.shift_mode == ShiftMode::Once {
                        self.shift_mode = ShiftMode::Off;
                        self.build_keys();
                        self.full_dirty = true;
                    }
                }
            }
            KeyKind::Backspace => {
                if self.pop_utf8() {
                    self.preview_dirty = true;
                }
            }
            KeyKind::Shift => {
                self.shift_mode = match self.shift_mode {
                    ShiftMode::Off => ShiftMode::Once,
                    ShiftMode::Once => ShiftMode::Caps,
                    ShiftMode::Caps => ShiftMode::Off,
                };
                self.build_keys();
                self.full_dirty = true;
            }
            KeyKind::Layout => {
                self.layout = if self.layout == KbdLayout::Symbols {
                    KbdLayout::Alpha
                } else {
                    KbdLayout::Symbols
                };
                self.shift_mode = ShiftMode::Off;
                self.build_keys();
                self.full_dirty = true;
            }
            KeyKind::Numpad => {
                self.layout = if self.layout == KbdLayout::Numpad {
                    KbdLayout::Alpha
                } else {
                    KbdLayout::Numpad
                };
                self.shift_mode = ShiftMode::Off;
                self.build_keys();
                self.full_dirty = true;
            }
            KeyKind::Clear => {
                if self.edit_len > 0 {
                    self.edit_len = 0;
                    self.preview_dirty = true;
                }
            }
            KeyKind::Enter => {
                let tid = self.target_id;
                let len = self.edit_len as i32;
                self.close();
                sig_q.emit_values(SignalKind::KbdSubmit, tid, len, 0);
            }
        }
    }

    /// Procesa toques (slide-to-correct + release-to-commit) y teclado físico COM4.
    pub fn handle_input(
        &mut self,
        ev: &InputEvent,
        now_ms: u32,
        sig_q: &mut SignalQueue,
    ) -> bool {
        if !self.visible {
            return false;
        }
        match ev.kind {
            INPUT_KEY_BYTE => {
                let b = (ev.key & 0xFF) as u8;
                if b == 27 {
                    self.commit_key(-3, sig_q);
                    return true;
                }
                if b == b'\r' || b == b'\n' {
                    let tid = self.target_id;
                    let len = self.edit_len as i32;
                    self.close();
                    sig_q.emit_values(SignalKind::KbdSubmit, tid, len, 0);
                    return true;
                }
                if b == 0x08 || b == 0x7F {
                    if self.pop_utf8() {
                        self.preview_dirty = true;
                    }
                    return true;
                }
                if (0x20..=0x7E).contains(&b) {
                    if self.push_ascii(b) {
                        self.preview_dirty = true;
                    }
                    return true;
                }
                false
            }
            INPUT_TOUCH_DOWN => {
                let fid = (ev.flags & 0xFF) as u8;
                if self.rect.contains(ev.x, ev.y) {
                    // Key rollover: si cae un 2.º dedo sobre otra tecla, commitea la tecla 1
                    // de inmediato y transfiere el foco al nuevo dedo.
                    if self.touch_active && fid != self.active_fid && self.pressed_idx != -1 {
                        let prev_hit = self.pressed_idx;
                        let is_del_repeated = prev_hit >= 0
                            && (prev_hit as usize) < self.key_count
                            && self.keys[prev_hit as usize].kind == KeyKind::Backspace
                            && now_ms.wrapping_sub(self.down_ms) >= TOUCH_REPEAT_DELAY_MS;
                        self.dirty_key_a = prev_hit;
                        self.pressed_idx = -1;
                        if !is_del_repeated {
                            self.commit_key(prev_hit, sig_q);
                        }
                        if !self.visible {
                            return true;
                        }
                    }
                    let hit = self.hit_test(ev.x, ev.y);
                    self.touch_active = true;
                    self.active_fid = fid;
                    self.down_ms = now_ms;
                    self.last_rep_ms = now_ms;
                    if hit != self.pressed_idx {
                        if self.dirty_key_a == -1 {
                            self.dirty_key_a = self.pressed_idx;
                        }
                        self.dirty_key_b = hit;
                        self.pressed_idx = hit;
                    }
                }
                true
            }
            INPUT_TOUCH_MOVE => {
                let fid = (ev.flags & 0xFF) as u8;
                if self.touch_active && fid == self.active_fid {
                    let hit = self.hit_test(ev.x, ev.y);
                    if hit != self.pressed_idx {
                        self.dirty_key_a = self.pressed_idx;
                        self.dirty_key_b = hit;
                        self.pressed_idx = hit;
                        self.down_ms = now_ms;
                        self.last_rep_ms = now_ms;
                    }
                    return true;
                }
                true
            }
            INPUT_TOUCH_UP => {
                let fid = (ev.flags & 0xFF) as u8;
                if self.touch_active && fid == self.active_fid {
                    let hit = self.pressed_idx;
                    self.touch_active = false;
                    self.dirty_key_a = self.pressed_idx;
                    self.dirty_key_b = -1;
                    self.pressed_idx = -1;
                    if hit != -1 {
                        let is_del_repeated = hit >= 0
                            && (hit as usize) < self.key_count
                            && self.keys[hit as usize].kind == KeyKind::Backspace
                            && now_ms.wrapping_sub(self.down_ms) >= TOUCH_REPEAT_DELAY_MS;
                        if !is_del_repeated {
                            self.commit_key(hit, sig_q);
                        }
                    }
                    return true;
                }
                true
            }
            _ => false,
        }
    }

    /// Auto-repeat de `DEL` y long-press `Shift -> CAPS`. Llamar en cada iteración del loop.
    pub fn tick(&mut self, now_ms: u32) {
        if !self.visible || !self.touch_active || self.pressed_idx < 0 {
            return;
        }
        let idx = self.pressed_idx as usize;
        if idx >= self.key_count {
            return;
        }
        match self.keys[idx].kind {
            KeyKind::Backspace => {
                if now_ms.wrapping_sub(self.down_ms) >= TOUCH_REPEAT_DELAY_MS
                    && now_ms.wrapping_sub(self.last_rep_ms) >= TOUCH_REPEAT_RATE_MS
                {
                    self.last_rep_ms = now_ms;
                    if self.pop_utf8() {
                        self.preview_dirty = true;
                    }
                }
            }
            KeyKind::Shift => {
                if self.shift_mode != ShiftMode::Caps
                    && now_ms.wrapping_sub(self.down_ms) >= TOUCH_LONG_PRESS_MS
                {
                    self.shift_mode = ShiftMode::Caps;
                    self.pressed_idx = -1;
                    self.touch_active = false;
                    self.build_keys();
                    self.full_dirty = true;
                }
            }
            _ => {}
        }
    }

    fn draw_single_key(&self, ctx: &mut DrawCtx<'_>, idx: i16) {
        let (kr, lbl, role, pressed) = if idx == -2 {
            (self.btn_clr_rect, "CLR", Role::Secondary, self.pressed_idx == -2)
        } else if idx == -3 {
            (self.btn_cancel_rect, "ESC", Role::Danger, self.pressed_idx == -3)
        } else if idx >= 0 && (idx as usize) < self.key_count {
            let k = &self.keys[idx as usize];
            (k.rect, k.label_str(), k.role, self.pressed_idx == idx)
        } else {
            return;
        };
        if !kr.is_valid() {
            return;
        }

        let theme = *ctx.theme;
        let mut col = theme.resolve_role(role, pressed, pressed, false);
        if pressed {
            col.bg = theme.primary;
            col.fg = theme.text_on_accent;
            col.border = theme.border_focus;
        }

        fb::fill_round_rect(ctx.surf, kr.x, kr.y, kr.w, kr.h, 8, col.bg);
        fb::draw_round_rect(ctx.surf, kr.x, kr.y, kr.w, kr.h, 8, col.border);
        if !lbl.is_empty() {
            let g_cnt = utf8_glyph_count(lbl);
            let max_sc = if g_cnt <= 1 { 3 } else { 2 };
            let sc = font_fit_scale(kr.w - 8, kr.h - 8, g_cnt, 1, max_sc);
            ctx.draw_text_in_rect(
                kr,
                Insets::xy(4, 2),
                lbl,
                sc,
                Align::Center,
                Align::Center,
                col.fg,
                col.bg,
            );
        }
        ctx.mark_dirty(kr);
    }

    fn draw_preview(&self, ctx: &mut DrawCtx<'_>) {
        if !self.preview_rect.is_valid() {
            return;
        }
        let theme = *ctx.theme;
        fb::fill_round_rect(
            ctx.surf,
            self.preview_rect.x,
            self.preview_rect.y,
            self.preview_rect.w,
            self.preview_rect.h,
            8,
            theme.bg,
        );
        fb::draw_round_rect(
            ctx.surf,
            self.preview_rect.x,
            self.preview_rect.y,
            self.preview_rect.w,
            self.preview_rect.h,
            8,
            theme.border_focus,
        );

        let inner = self.preview_rect.inset(Insets::xy(10, 4));
        let (left_r, cnt_r) = inner.split_right(78, 6);

        let cur_text = self.text();
        let tot_g = utf8_glyph_count(cur_text);
        let mut cnt_str = StrBuf::<16>::new();
        cnt_str.push_u32(tot_g as u32);
        let _ = cnt_str.push_char('/');
        cnt_str.push_u32(self.edit_max as u32);
        ctx.draw_text_in_rect(
            cnt_r,
            Insets::NONE,
            cnt_str.as_str(),
            theme.scale_small,
            Align::End,
            Align::Center,
            theme.text_muted,
            theme.bg,
        );

        let mut disp = StrBuf::<96>::new();
        if self.password_mode {
            for _ in 0..tot_g.min(94) {
                let _ = disp.push_char('*');
            }
        } else {
            let max_g = font_max_chars(left_r.w, theme.scale_body);
            if max_g > 2 && tot_g + 1 > max_g {
                let skip = (tot_g + 1) - max_g;
                for ch in cur_text.chars().skip(skip) {
                    let _ = disp.push_char(ch);
                }
            } else {
                disp.push_str(cur_text);
            }
        }
        let _ = disp.push_char('_');
        ctx.draw_text_in_rect(
            left_r,
            Insets::NONE,
            disp.as_str(),
            theme.scale_body,
            Align::Start,
            Align::Center,
            theme.text,
            theme.bg,
        );
        ctx.mark_dirty(self.preview_rect);
    }

    pub fn draw(&mut self, ctx: &mut DrawCtx<'_>, force: bool) {
        if !self.visible || !self.rect.is_valid() {
            return;
        }
        let theme = *ctx.theme;
        if force || self.full_dirty {
            fb::fill_round_rect(
                ctx.surf,
                self.rect.x,
                self.rect.y,
                self.rect.w,
                self.rect.h,
                theme.radius,
                theme.modal_bg,
            );
            fb::draw_round_rect(
                ctx.surf,
                self.rect.x,
                self.rect.y,
                self.rect.w,
                self.rect.h,
                theme.radius,
                theme.border_focus,
            );
            self.draw_preview(ctx);
            self.draw_single_key(ctx, -2);
            self.draw_single_key(ctx, -3);
            for i in 0..self.key_count {
                self.draw_single_key(ctx, i as i16);
            }
            ctx.mark_dirty(self.rect);
            self.full_dirty = false;
            self.preview_dirty = false;
            self.dirty_key_a = -1;
            self.dirty_key_b = -1;
            return;
        }

        if self.preview_dirty {
            self.draw_preview(ctx);
            self.preview_dirty = false;
        }
        if self.dirty_key_a != -1 {
            self.draw_single_key(ctx, self.dirty_key_a);
            self.dirty_key_a = -1;
        }
        if self.dirty_key_b != -1 {
            self.draw_single_key(ctx, self.dirty_key_b);
            self.dirty_key_b = -1;
        }
    }
}
