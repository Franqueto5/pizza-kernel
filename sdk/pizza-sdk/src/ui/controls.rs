//! Controles HMI táctiles adaptables a grillas (espejo de `sdk/ui/pizza_controls.h`).
//!
//! Incluye:
//! - `Slider`: horizontal o vertical con captura táctil, snap de paso, punto fijo y señales live + commit.
//! - `Switch`: interruptor pill ON/OFF.
//! - `Stepper`: spinbox táctil `[-] valor [+]` con auto-repetición al mantener.
//! - `Segmented`: barra de pestañas / selector exclusivo (2..=8 opciones).

use crate::fb::{self, StrBuf};
use crate::ffi::{INPUT_TOUCH_DOWN, INPUT_TOUCH_MOVE, INPUT_TOUCH_UP, InputEvent};

use super::board::{
    TOUCH_CANCEL_SLOP_PX, TOUCH_REPEAT_DELAY_MS, TOUCH_REPEAT_RATE_MS, font_fit_scale,
    utf8_glyph_count,
};
use super::layout::{Align, Grid, Insets, Rect};
use super::signal::{SignalKind, SignalQueue};
use super::theme::{COL_WHITE, Role, color_blend};
use super::widgets::DrawCtx;

fn fmt_ctrl_value(
    out: &mut StrBuf<32>,
    value: i32,
    fixed_scale: u32,
    fixed_decimals: u8,
    unit: &str,
) {
    out.clear();
    if fixed_scale > 1 && fixed_decimals > 0 {
        out.push_fixed(value, fixed_scale, fixed_decimals);
    } else {
        out.push_i32(value);
    }
    if !unit.is_empty() {
        let _ = out.push_char(' ');
        out.push_str(unit);
    }
}

// ============================================================================
// 1. Slider — Horizontal / Vertical con captura de arrastre
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct Slider {
    pub id: i32,
    pub rect: Rect,
    pub padding: Insets,
    pub label: &'static str,
    pub unit: &'static str,
    pub min_val: i32,
    pub max_val: i32,
    pub value: i32,
    pub step: i32,
    pub fixed_scale: u32,
    pub fixed_decimals: u8,
    pub role: Role,
    pub vertical: bool,
    pub show_value: bool,
    pub show_ticks: bool,
    pub disabled: bool,
    pub dragging: bool,
    active_fid: u8,
    pub dirty: bool,
    pub radius: i32,
    pub track_thick: i32,
    pub knob_radius: i32,
}

impl Slider {
    pub const fn new(
        id: i32,
        rect: Rect,
        label: &'static str,
        min_val: i32,
        max_val: i32,
        initial_val: i32,
        role: Role,
    ) -> Self {
        let (lo, hi) = if max_val < min_val {
            (max_val, min_val)
        } else {
            (min_val, max_val)
        };
        let v = if initial_val < lo {
            lo
        } else if initial_val > hi {
            hi
        } else {
            initial_val
        };
        Self {
            id,
            rect,
            padding: Insets::xy(14, 10),
            label,
            unit: "",
            min_val: lo,
            max_val: hi,
            value: v,
            step: 1,
            fixed_scale: 0,
            fixed_decimals: 0,
            role,
            vertical: false,
            show_value: true,
            show_ticks: false,
            disabled: false,
            dragging: false,
            active_fid: 0,
            dirty: true,
            radius: -1,
            track_thick: 12,
            knob_radius: 16,
        }
    }

    pub const fn clamp_snap(&self, mut v: i32) -> i32 {
        if v <= self.min_val {
            return self.min_val;
        }
        if v >= self.max_val {
            return self.max_val;
        }
        let st = if self.step > 1 { self.step } else { 1 };
        if st > 1 {
            let off = v - self.min_val;
            let snapped = ((off + st / 2) / st) * st;
            v = self.min_val + snapped;
            if v > self.max_val {
                v = self.max_val;
            }
            if v < self.min_val {
                v = self.min_val;
            }
        }
        v
    }

    pub fn place(&mut self, g: &Grid, col: u8, row: u8, col_span: u8, row_span: u8) {
        self.rect = g.span(col, row, col_span, row_span);
        self.dirty = true;
    }

    pub fn set_value(&mut self, v: i32) {
        let nv = self.clamp_snap(v);
        if nv != self.value {
            self.value = nv;
            self.dirty = true;
        }
    }

    fn layout_parts(&self) -> (Rect, Rect, i32) {
        let inner = self.rect.inset(self.padding);
        let mut kr = self.knob_radius.max(8);
        if self.vertical {
            let mut hdr = Rect::EMPTY;
            let mut tr = inner;
            if !self.label.is_empty() && inner.h >= 84 {
                let (h, rest) = inner.split_top(22, 6);
                hdr = h;
                tr = rest;
            }
            if self.show_value && tr.h >= 64 {
                let (rest, _) = tr.split_bottom(22, 6);
                tr = rest;
            }
            kr = kr.min((tr.w / 2) - 2).max(8);
            (hdr, tr, kr)
        } else {
            let mut hdr = Rect::EMPTY;
            let mut tr = inner;
            let has_hdr = !self.label.is_empty() || self.show_value;
            if has_hdr && inner.h >= 54 {
                let (h, rest) = inner.split_top(22, 6);
                hdr = h;
                tr = rest;
            }
            kr = kr.min((tr.h / 2) - 1).max(8);
            (hdr, tr, kr)
        }
    }

    fn value_from_point(&self, px: i32, py: i32) -> i32 {
        if self.max_val <= self.min_val {
            return self.min_val;
        }
        let (_, tr, kr) = self.layout_parts();
        let range = (self.max_val - self.min_val) as u32;
        let (span, mut pos) = if self.vertical {
            let y_top = tr.y + kr;
            let y_bot = tr.y + tr.h - 1 - kr;
            (y_bot - y_top, y_bot - py)
        } else {
            let x_left = tr.x + kr;
            let x_right = tr.x + tr.w - 1 - kr;
            (x_right - x_left, px - x_left)
        };
        if span <= 0 {
            return self.min_val;
        }
        pos = pos.clamp(0, span);
        let num = (pos as u32) * range + ((span / 2) as u32);
        let raw = self.min_val + (num / (span as u32)) as i32;
        self.clamp_snap(raw)
    }

    pub fn handle_touch(&mut self, ev: &InputEvent, sig_q: &mut SignalQueue) -> bool {
        if self.disabled {
            return false;
        }
        let fid = (ev.flags & 0xFF) as u8;
        match ev.kind {
            INPUT_TOUCH_DOWN => {
                if !self.dragging && self.rect.contains(ev.x, ev.y) {
                    let nv = self.value_from_point(ev.x, ev.y);
                    self.dragging = true;
                    self.active_fid = fid;
                    self.dirty = true;
                    if nv != self.value {
                        self.value = nv;
                        sig_q.emit_values(SignalKind::ValueChanged, self.id, self.value, 1);
                    }
                    return true;
                }
            }
            INPUT_TOUCH_MOVE => {
                if self.dragging && fid == self.active_fid {
                    let nv = self.value_from_point(ev.x, ev.y);
                    if nv != self.value {
                        self.value = nv;
                        self.dirty = true;
                        sig_q.emit_values(SignalKind::ValueChanged, self.id, self.value, 1);
                    }
                    return true;
                }
            }
            INPUT_TOUCH_UP => {
                if self.dragging && fid == self.active_fid {
                    let nv = self.value_from_point(ev.x, ev.y);
                    self.dragging = false;
                    self.value = nv;
                    self.dirty = true;
                    sig_q.emit_values(SignalKind::ValueCommit, self.id, self.value, 0);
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
        let acc = theme.resolve_role(self.role, self.dragging, false, self.disabled);
        let r = if self.radius >= 0 { self.radius } else { theme.radius };
        let card_bd = if self.dragging { theme.border_focus } else { theme.border };

        fb::fill_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.surface);
        fb::draw_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, card_bd);

        let inner = self.rect.inset(self.padding);
        let (hdr, tr, kr) = self.layout_parts();
        let mut vbuf = StrBuf::<32>::new();
        fmt_ctrl_value(&mut vbuf, self.value, self.fixed_scale, self.fixed_decimals, self.unit);

        let range = if self.max_val > self.min_val {
            (self.max_val - self.min_val) as u32
        } else {
            1
        };
        let norm = if self.value > self.min_val {
            ((self.value - self.min_val) as u32).min(range)
        } else {
            0
        };
        let thk = self.track_thick.max(6);

        if self.vertical {
            let cx = tr.x + tr.w / 2;
            let y_top = tr.y + kr;
            let y_bot = tr.y + tr.h - 1 - kr;
            let span = (y_bot - y_top).max(1);
            let ky = y_bot - (((span as u32) * norm) / range) as i32;

            if hdr.is_valid() && !self.label.is_empty() {
                ctx.draw_text_in_rect(
                    hdr,
                    Insets::NONE,
                    self.label,
                    theme.scale_small,
                    Align::Center,
                    Align::Center,
                    theme.text,
                    theme.surface,
                );
            }
            fb::fill_round_rect(ctx.surf, cx - thk / 2, y_top, thk, span + 1, thk / 2, theme.surface_alt);
            if y_bot > ky {
                fb::fill_round_rect(ctx.surf, cx - thk / 2, ky, thk, (y_bot - ky) + 1, thk / 2, acc.bg);
            }
            if self.dragging {
                fb::fill_circle(ctx.surf, cx, ky, kr + 3, color_blend(acc.bg, theme.surface, 140));
            }
            fb::fill_circle(ctx.surf, cx, ky, kr, if self.disabled { theme.text_muted } else { COL_WHITE });
            fb::draw_circle(ctx.surf, cx, ky, kr, if self.dragging { theme.border_focus } else { acc.border });
            fb::fill_circle(ctx.surf, cx, ky, if kr > 6 { kr - 6 } else { 3 }, acc.bg);

            if self.show_value && inner.h >= 64 {
                let bot = Rect::new(inner.x, inner.y + inner.h - 22, inner.w, 22);
                ctx.draw_text_in_rect(
                    bot,
                    Insets::NONE,
                    vbuf.as_str(),
                    theme.scale_small,
                    Align::Center,
                    Align::Center,
                    acc.bg,
                    theme.surface,
                );
            }
        } else {
            let cy = tr.y + tr.h / 2;
            let x_left = tr.x + kr;
            let x_right = tr.x + tr.w - 1 - kr;
            let span = (x_right - x_left).max(1);
            let kx = x_left + (((span as u32) * norm) / range) as i32;

            if hdr.is_valid() {
                if !self.label.is_empty() {
                    ctx.draw_text_in_rect(
                        hdr,
                        Insets::NONE,
                        self.label,
                        theme.scale_small,
                        Align::Start,
                        Align::Center,
                        theme.text,
                        theme.surface,
                    );
                }
                if self.show_value {
                    ctx.draw_text_in_rect(
                        hdr,
                        Insets::NONE,
                        vbuf.as_str(),
                        theme.scale_small,
                        Align::End,
                        Align::Center,
                        acc.bg,
                        theme.surface,
                    );
                }
            }

            if self.show_ticks && self.step > 0 && range / (self.step as u32) <= 20 {
                let steps = (range / (self.step as u32)).max(1);
                for ti in 0..=steps {
                    let tx = x_left + (((span as u32) * ti) / steps) as i32;
                    fb::fill_rect(ctx.surf, tx, cy + thk / 2 + 3, 2, 5, theme.border);
                }
            }

            fb::fill_round_rect(ctx.surf, x_left, cy - thk / 2, span + 1, thk, thk / 2, theme.surface_alt);
            if kx > x_left {
                fb::fill_round_rect(ctx.surf, x_left, cy - thk / 2, (kx - x_left) + 1, thk, thk / 2, acc.bg);
            }
            if self.dragging {
                fb::fill_circle(ctx.surf, kx, cy, kr + 3, color_blend(acc.bg, theme.surface, 140));
            }
            fb::fill_circle(ctx.surf, kx, cy, kr, if self.disabled { theme.text_muted } else { COL_WHITE });
            fb::draw_circle(ctx.surf, kx, cy, kr, if self.dragging { theme.border_focus } else { acc.border });
            fb::fill_circle(ctx.surf, kx, cy, if kr > 6 { kr - 6 } else { 3 }, acc.bg);
        }

        ctx.mark_dirty(self.rect);
        self.dirty = false;
    }
}

// ============================================================================
// 2. Switch — Interruptor pill ON/OFF
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct Switch {
    pub id: i32,
    pub rect: Rect,
    pub padding: Insets,
    pub label: &'static str,
    pub role: Role,
    pub checked: bool,
    pub pressed: bool,
    active_fid: u8,
    pub disabled: bool,
    pub dirty: bool,
    pub radius: i32,
}

impl Switch {
    pub const fn new(
        id: i32,
        rect: Rect,
        label: &'static str,
        initial_checked: bool,
        role: Role,
    ) -> Self {
        Self {
            id,
            rect,
            padding: Insets::xy(14, 8),
            label,
            role,
            checked: initial_checked,
            pressed: false,
            active_fid: 0,
            disabled: false,
            dirty: true,
            radius: -1,
        }
    }

    pub fn place(&mut self, g: &Grid, col: u8, row: u8, col_span: u8, row_span: u8) {
        self.rect = g.span(col, row, col_span, row_span);
        self.dirty = true;
    }

    pub fn handle_touch(&mut self, ev: &InputEvent, sig_q: &mut SignalQueue) -> bool {
        if self.disabled {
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
                        self.checked = !self.checked;
                        sig_q.emit_values(
                            SignalKind::SwitchChanged,
                            self.id,
                            i32::from(self.checked),
                            0,
                        );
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
        let card_bg = if self.pressed { theme.surface_pressed } else { theme.surface };
        fb::fill_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, card_bg);
        fb::draw_round_rect(
            ctx.surf,
            self.rect.x,
            self.rect.y,
            self.rect.w,
            self.rect.h,
            r,
            if self.pressed { theme.border_focus } else { theme.border },
        );

        let inner = self.rect.inset(self.padding);
        let ph = 34.min(inner.h);
        let pw = 68.min(inner.w / 2);
        let (lbl_r, pill_host) = inner.split_right(pw, 10);
        let pill_r = pill_host.align(pw, ph, Align::End, Align::Center);

        if !self.label.is_empty() {
            ctx.draw_text_in_rect(
                lbl_r,
                Insets::NONE,
                self.label,
                theme.scale_body,
                Align::Start,
                Align::Center,
                if self.disabled { theme.text_muted } else { theme.text },
                card_bg,
            );
        }

        let (pill_bg, pill_bd) = if self.checked {
            let c = theme.resolve_role(self.role, false, false, self.disabled);
            (c.bg, c.border)
        } else {
            (theme.surface_alt, theme.border)
        };

        fb::fill_round_rect(ctx.surf, pill_r.x, pill_r.y, pill_r.w, pill_r.h, pill_r.h / 2, pill_bg);
        fb::draw_round_rect(ctx.surf, pill_r.x, pill_r.y, pill_r.w, pill_r.h, pill_r.h / 2, pill_bd);

        let kr = ((pill_r.h / 2) - 4).max(4);
        let ky = pill_r.y + pill_r.h / 2;
        let kx = if self.checked {
            pill_r.x + pill_r.w - 1 - pill_r.h / 2
        } else {
            pill_r.x + pill_r.h / 2
        };
        fb::fill_circle(ctx.surf, kx, ky, kr, COL_WHITE);

        ctx.mark_dirty(self.rect);
        self.dirty = false;
    }
}

// ============================================================================
// 3. Stepper — Spinbox táctil `[-] valor [+]` con auto-repeat
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct Stepper {
    pub id: i32,
    pub rect: Rect,
    pub padding: Insets,
    pub label: &'static str,
    pub unit: &'static str,
    pub min_val: i32,
    pub max_val: i32,
    pub value: i32,
    pub step: i32,
    pub fixed_scale: u32,
    pub fixed_decimals: u8,
    pub role: Role,
    pub disabled: bool,
    held_dir: i8,
    active_fid: u8,
    hold_start_ms: u32,
    last_rep_ms: u32,
    pub dirty: bool,
    pub radius: i32,
}

impl Stepper {
    pub const fn new(
        id: i32,
        rect: Rect,
        label: &'static str,
        min_val: i32,
        max_val: i32,
        initial_val: i32,
        step: i32,
        role: Role,
    ) -> Self {
        let (lo, hi) = if max_val < min_val {
            (max_val, min_val)
        } else {
            (min_val, max_val)
        };
        let v = if initial_val < lo {
            lo
        } else if initial_val > hi {
            hi
        } else {
            initial_val
        };
        Self {
            id,
            rect,
            padding: Insets::all(6),
            label,
            unit: "",
            min_val: lo,
            max_val: hi,
            value: v,
            step: if step > 0 { step } else { 1 },
            fixed_scale: 0,
            fixed_decimals: 0,
            role,
            disabled: false,
            held_dir: 0,
            active_fid: 0,
            hold_start_ms: 0,
            last_rep_ms: 0,
            dirty: true,
            radius: -1,
        }
    }

    pub fn place(&mut self, g: &Grid, col: u8, row: u8, col_span: u8, row_span: u8) {
        self.rect = g.span(col, row, col_span, row_span);
        self.dirty = true;
    }

    fn zones(&self) -> (Rect, Rect, Rect) {
        let inner = self.rect.inset(self.padding);
        let bw = inner.h.max(48).min(inner.w / 3);
        let (rm, rest) = inner.split_left(bw, 6);
        let (rc, rp) = rest.split_right(bw, 6);
        (rm, rc, rp)
    }

    fn apply_delta(&mut self, delta: i32, sig_q: &mut SignalQueue) {
        let nv = (self.value + delta).clamp(self.min_val, self.max_val);
        if nv != self.value {
            self.value = nv;
            self.dirty = true;
            sig_q.emit_values(SignalKind::ValueChanged, self.id, self.value, delta);
        }
    }

    pub fn handle_touch(
        &mut self,
        ev: &InputEvent,
        now_ms: u32,
        sig_q: &mut SignalQueue,
    ) -> bool {
        if self.disabled {
            return false;
        }
        let fid = (ev.flags & 0xFF) as u8;
        let (rm, _, rp) = self.zones();
        match ev.kind {
            INPUT_TOUCH_DOWN => {
                if self.held_dir == 0 && rm.contains(ev.x, ev.y) {
                    self.held_dir = -1;
                    self.active_fid = fid;
                    self.hold_start_ms = now_ms;
                    self.last_rep_ms = now_ms;
                    self.dirty = true;
                    let step = self.step;
                    self.apply_delta(-step, sig_q);
                    return true;
                }
                if self.held_dir == 0 && rp.contains(ev.x, ev.y) {
                    self.held_dir = 1;
                    self.active_fid = fid;
                    self.hold_start_ms = now_ms;
                    self.last_rep_ms = now_ms;
                    self.dirty = true;
                    let step = self.step;
                    self.apply_delta(step, sig_q);
                    return true;
                }
            }
            INPUT_TOUCH_MOVE => {
                if self.held_dir != 0 && fid == self.active_fid {
                    let target = if self.held_dir < 0 { rm } else { rp };
                    if !target.contains_slop(ev.x, ev.y, TOUCH_CANCEL_SLOP_PX) {
                        self.held_dir = 0;
                        self.dirty = true;
                    }
                    return true;
                }
            }
            INPUT_TOUCH_UP => {
                if self.held_dir != 0 && fid == self.active_fid {
                    self.held_dir = 0;
                    self.dirty = true;
                    sig_q.emit_values(SignalKind::ValueCommit, self.id, self.value, 0);
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    pub fn tick(&mut self, now_ms: u32, sig_q: &mut SignalQueue) {
        if self.disabled || self.held_dir == 0 {
            return;
        }
        if now_ms.wrapping_sub(self.hold_start_ms) >= TOUCH_REPEAT_DELAY_MS
            && now_ms.wrapping_sub(self.last_rep_ms) >= TOUCH_REPEAT_RATE_MS
        {
            self.last_rep_ms = now_ms;
            let delta = if self.held_dir < 0 { -self.step } else { self.step };
            self.apply_delta(delta, sig_q);
        }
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
        let br = if r > 3 { r - 3 } else { r };
        fb::fill_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.surface);
        fb::draw_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.border);

        let (rm, rc, rp) = self.zones();
        let mc = theme.resolve_role(
            Role::Secondary,
            self.held_dir < 0,
            false,
            self.disabled || self.value <= self.min_val,
        );
        let pc = theme.resolve_role(
            self.role,
            self.held_dir > 0,
            false,
            self.disabled || self.value >= self.max_val,
        );

        fb::fill_round_rect(ctx.surf, rm.x, rm.y, rm.w, rm.h, br, mc.bg);
        fb::draw_round_rect(ctx.surf, rm.x, rm.y, rm.w, rm.h, br, mc.border);
        ctx.draw_text_in_rect(rm, Insets::NONE, "-", theme.scale_title, Align::Center, Align::Center, mc.fg, mc.bg);

        fb::fill_round_rect(ctx.surf, rp.x, rp.y, rp.w, rp.h, br, pc.bg);
        fb::draw_round_rect(ctx.surf, rp.x, rp.y, rp.w, rp.h, br, pc.border);
        ctx.draw_text_in_rect(rp, Insets::NONE, "+", theme.scale_title, Align::Center, Align::Center, pc.fg, pc.bg);

        let mut vbuf = StrBuf::<32>::new();
        fmt_ctrl_value(&mut vbuf, self.value, self.fixed_scale, self.fixed_decimals, self.unit);
        if !self.label.is_empty() && rc.h >= 44 {
            let (top_r, bot_r) = rc.split_top(rc.h * 42 / 100, 0);
            ctx.draw_text_in_rect(
                top_r,
                Insets::NONE,
                self.label,
                theme.scale_small,
                Align::Center,
                Align::End,
                theme.text_muted,
                theme.surface,
            );
            ctx.draw_text_in_rect(
                bot_r,
                Insets::NONE,
                vbuf.as_str(),
                theme.scale_body,
                Align::Center,
                Align::Start,
                theme.text,
                theme.surface,
            );
        } else {
            ctx.draw_text_in_rect(
                rc,
                Insets::NONE,
                vbuf.as_str(),
                theme.scale_body,
                Align::Center,
                Align::Center,
                theme.text,
                theme.surface,
            );
        }

        ctx.mark_dirty(self.rect);
        self.dirty = false;
    }
}

// ============================================================================
// 4. Segmented — Barra de pestañas / selector de modo (2..=8 segmentos)
// ============================================================================

pub const SEG_MAX_ITEMS: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct Segmented {
    pub id: i32,
    pub rect: Rect,
    pub padding: Insets,
    pub labels: [&'static str; SEG_MAX_ITEMS],
    pub count: u8,
    pub selected: u8,
    pressed: i8,
    active_fid: u8,
    pub role: Role,
    pub dirty: bool,
    pub radius: i32,
}

impl Segmented {
    pub const fn new(
        id: i32,
        rect: Rect,
        labels: &[&'static str],
        initial_selected: u8,
        role: Role,
    ) -> Self {
        let count = if labels.len() > SEG_MAX_ITEMS {
            SEG_MAX_ITEMS
        } else {
            labels.len()
        };
        let mut arr = [""; SEG_MAX_ITEMS];
        let mut i = 0;
        while i < count {
            arr[i] = labels[i];
            i += 1;
        }
        let sel = if count > 0 && (initial_selected as usize) < count {
            initial_selected
        } else {
            0
        };
        Self {
            id,
            rect,
            padding: Insets::all(4),
            labels: arr,
            count: count as u8,
            selected: sel,
            pressed: -1,
            active_fid: 0,
            role,
            dirty: true,
            radius: -1,
        }
    }

    pub fn place(&mut self, g: &Grid, col: u8, row: u8, col_span: u8, row_span: u8) {
        self.rect = g.span(col, row, col_span, row_span);
        self.dirty = true;
    }

    fn grid(&self) -> Grid {
        Grid::uniform(self.rect, self.count.max(1), 1, self.padding, 4, 0)
    }

    pub fn handle_touch(&mut self, ev: &InputEvent, sig_q: &mut SignalQueue) -> bool {
        if self.count == 0 {
            return false;
        }
        let fid = (ev.flags & 0xFF) as u8;
        let g = self.grid();
        match ev.kind {
            INPUT_TOUCH_DOWN => {
                if self.pressed < 0 && self.rect.contains(ev.x, ev.y) {
                    for i in 0..self.count {
                        if g.cell(i, 0).contains_slop(ev.x, ev.y, 2) {
                            self.pressed = i as i8;
                            self.active_fid = fid;
                            self.dirty = true;
                            return true;
                        }
                    }
                    return true;
                }
            }
            INPUT_TOUCH_MOVE => {
                if self.pressed >= 0 && fid == self.active_fid {
                    if !self.rect.contains_slop(ev.x, ev.y, TOUCH_CANCEL_SLOP_PX) {
                        self.pressed = -1;
                        self.dirty = true;
                    }
                    return true;
                }
            }
            INPUT_TOUCH_UP => {
                if self.pressed >= 0 && fid == self.active_fid {
                    let idx = self.pressed as u8;
                    self.pressed = -1;
                    if g.cell(idx, 0).contains_slop(ev.x, ev.y, TOUCH_CANCEL_SLOP_PX)
                        && idx != self.selected
                    {
                        self.selected = idx;
                        sig_q.emit_values(SignalKind::TabChanged, self.id, idx as i32, 0);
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
        if self.count == 0 {
            return;
        }
        if !force && !self.dirty {
            return;
        }
        if !self.rect.is_valid() {
            self.dirty = false;
            return;
        }

        let theme = *ctx.theme;
        let r = if self.radius >= 0 { self.radius } else { theme.radius };
        let ir = if r > 3 { r - 3 } else { r };
        fb::fill_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.surface_alt);
        fb::draw_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.border);

        let g = self.grid();
        for i in 0..self.count {
            let c = g.cell(i, 0);
            let is_sel = i == self.selected;
            let is_prs = (i as i8) == self.pressed;
            let (bg, fg, bd) = if is_sel {
                let col = theme.resolve_role(self.role, is_prs, true, false);
                (col.bg, col.fg, col.border)
            } else {
                let b = if is_prs { theme.surface_pressed } else { theme.surface_alt };
                let f = if is_prs { theme.text } else { theme.text_muted };
                (b, f, b)
            };
            fb::fill_round_rect(ctx.surf, c.x, c.y, c.w, c.h, ir, bg);
            if is_sel {
                fb::draw_round_rect(ctx.surf, c.x, c.y, c.w, c.h, ir, bd);
            }
            let lbl = self.labels[i as usize];
            if !lbl.is_empty() {
                let sc = font_fit_scale(c.w - 8, c.h - 6, utf8_glyph_count(lbl), 1, theme.scale_body);
                ctx.draw_text_in_rect(
                    c,
                    Insets::xy(4, 2),
                    lbl,
                    sc,
                    Align::Center,
                    Align::Center,
                    fg,
                    bg,
                );
            }
        }

        ctx.mark_dirty(self.rect);
        self.dirty = false;
    }
}
