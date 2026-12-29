//! Herramientas visuales avanzadas sin heap (espejo 1-a-1 de `sdk/ui/pizza_extras.h`).
//!
//! Incluye:
//! - `Chart<const CAP: usize, const MAX_CH: usize = 4>`: gráfico multi-canal en vivo
//!   (grilla punteada, rango fijo o auto-escala, leyenda y clipping estricto).
//! - `Toast`: notificación flotante no bloqueante con TTL automático.
//! - `Dialog`: diálogo modal declarativo en Capa Z con bloqueo de entrada inferior.

use crate::fb::{self, StrBuf};
use crate::ffi::InputEvent;

use super::board::{PAD_LG, text_width};
use super::layout::{Align, Grid, Insets, Rect, Track};
use super::signal::{SignalKind, SignalQueue};
use super::theme::{COL_CYAN, Role};
use super::widgets::{Button, DrawCtx, copy_utf8_bytes};

// ============================================================================
// 1. Chart<const CAP: usize, const MAX_CH: usize = 4>
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct ChartChannel<const CAP: usize> {
    pub name: &'static str,
    samples: [i32; CAP],
    head: usize,
    count: usize,
    pub color565: u16,
    pub enabled: bool,
    pub last_val: i32,
}

impl<const CAP: usize> ChartChannel<CAP> {
    const EMPTY: Self = Self {
        name: "",
        samples: [0; CAP],
        head: 0,
        count: 0,
        color565: COL_CYAN,
        enabled: false,
        last_val: 0,
    };
}

#[derive(Clone, Copy, Debug)]
pub struct Chart<const CAP: usize, const MAX_CH: usize = 4> {
    pub id: i32,
    pub rect: Rect,
    pub padding: Insets,
    pub title: &'static str,
    pub unit: &'static str,
    pub channels: [ChartChannel<CAP>; MAX_CH],
    ch_count: usize,
    pub y_min: i32,
    pub y_max: i32,
    pub auto_scale: bool,
    pub line_thick: u8,
    pub show_grid: bool,
    pub show_legend: bool,
    pub dirty: bool,
    pub radius: i32,
}

impl<const CAP: usize, const MAX_CH: usize> Chart<CAP, MAX_CH> {
    pub const fn new(
        id: i32,
        rect: Rect,
        title: &'static str,
        y_min: i32,
        y_max: i32,
        auto_scale: bool,
    ) -> Self {
        Self {
            id,
            rect,
            padding: Insets::all(12),
            title,
            unit: "",
            channels: [ChartChannel::EMPTY; MAX_CH],
            ch_count: 0,
            y_min,
            y_max: if y_max > y_min { y_max } else { y_min + 100 },
            auto_scale,
            line_thick: 2,
            show_grid: true,
            show_legend: true,
            dirty: true,
            radius: -1,
        }
    }

    pub fn place(&mut self, g: &Grid, col: u8, row: u8, col_span: u8, row_span: u8) {
        self.rect = g.span(col, row, col_span, row_span);
        self.dirty = true;
    }

    pub fn add_channel(&mut self, name: &'static str, color565: u16) -> Option<usize> {
        if CAP < 2 || self.ch_count >= MAX_CH {
            return None;
        }
        let idx = self.ch_count;
        self.ch_count += 1;
        let ch = &mut self.channels[idx];
        ch.name = name;
        ch.head = 0;
        ch.count = 0;
        ch.color565 = color565;
        ch.enabled = true;
        ch.last_val = 0;
        self.dirty = true;
        Some(idx)
    }

    pub fn push(&mut self, ch_idx: usize, val: i32) {
        if ch_idx >= self.ch_count || CAP == 0 {
            return;
        }
        let ch = &mut self.channels[ch_idx];
        ch.samples[ch.head] = val;
        ch.head = (ch.head + 1) % CAP;
        if ch.count < CAP {
            ch.count += 1;
        }
        ch.last_val = val;
        self.dirty = true;
    }

    pub fn clear(&mut self) {
        for ch in &mut self.channels[..self.ch_count] {
            ch.head = 0;
            ch.count = 0;
            ch.last_val = 0;
        }
        self.dirty = true;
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
        fb::fill_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.surface);
        fb::draw_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.border);

        let inner = self.rect.inset(self.padding);
        if !inner.is_valid() {
            ctx.mark_dirty(self.rect);
            self.dirty = false;
            return;
        }

        let plot_r = if !self.title.is_empty() || self.show_legend {
            let (hdr_r, pr) = inner.split_top(28, 8);
            if !self.title.is_empty() {
                ctx.draw_text_in_rect(
                    hdr_r,
                    Insets::NONE,
                    self.title,
                    theme.scale_body,
                    Align::Start,
                    Align::Center,
                    theme.text,
                    theme.surface,
                );
            }
            if self.show_legend && self.ch_count > 0 {
                let mut lx = hdr_r.x + hdr_r.w;
                for ch in self.channels[..self.ch_count].iter().rev() {
                    if !ch.enabled {
                        continue;
                    }
                    let mut tag = StrBuf::<28>::new();
                    if !ch.name.is_empty() {
                        tag.push_str(ch.name);
                        let _ = tag.push_char(':');
                    }
                    tag.push_i32(ch.last_val);
                    let tw = text_width(tag.as_str(), theme.scale_small) + 14;
                    lx -= tw;
                    if lx < hdr_r.x + 120 {
                        break;
                    }
                    fb::fill_circle(ctx.surf, lx + 4, hdr_r.y + hdr_r.h / 2, 4, ch.color565);
                    ctx.draw_text_in_rect(
                        Rect::new(lx + 12, hdr_r.y, tw - 12, hdr_r.h),
                        Insets::NONE,
                        tag.as_str(),
                        theme.scale_small,
                        Align::Start,
                        Align::Center,
                        ch.color565,
                        theme.surface,
                    );
                    lx -= 8;
                }
            }
            pr
        } else {
            inner
        };

        if !plot_r.is_valid() || plot_r.w < 16 || plot_r.h < 16 {
            ctx.mark_dirty(self.rect);
            self.dirty = false;
            return;
        }

        fb::fill_rect(ctx.surf, plot_r.x, plot_r.y, plot_r.w, plot_r.h, theme.bg);
        fb::draw_rect(ctx.surf, plot_r.x, plot_r.y, plot_r.w, plot_r.h, theme.divider);
        let clip = plot_r.inset(Insets::all(1)).to_clip();

        let (mut ymin, mut ymax) = (self.y_min, self.y_max);
        if self.auto_scale {
            let mut has_any = false;
            let (mut lo, mut hi) = (0i32, 0i32);
            for ch in &self.channels[..self.ch_count] {
                if !ch.enabled || ch.count == 0 {
                    continue;
                }
                for j in 0..ch.count {
                    let pos = (ch.head + CAP - ch.count + j) % CAP;
                    let v = ch.samples[pos];
                    if !has_any {
                        lo = v;
                        hi = v;
                        has_any = true;
                    } else {
                        if v < lo {
                            lo = v;
                        }
                        if v > hi {
                            hi = v;
                        }
                    }
                }
            }
            if has_any {
                let pad = ((hi - lo) / 10).max(5);
                ymin = lo - pad;
                ymax = hi + pad;
            }
        }
        if ymax <= ymin {
            ymax = ymin + 10;
        }
        let yspan = (ymax - ymin) as u32;

        if self.show_grid {
            for gline in 1..=3 {
                let gy = plot_r.y + (plot_r.h * gline) / 4;
                fb::draw_hline_dashed(ctx.surf, plot_r.x + 2, gy, plot_r.w - 4, 5, 5, theme.divider);
            }
            if ymin < 0 && ymax > 0 {
                let zy = plot_r.y + plot_r.h - 1
                    - ((((plot_r.h - 2) as u32) * ((0 - ymin) as u32)) / yspan) as i32;
                fb::fill_rect_clipped(ctx.surf, &clip, plot_r.x + 1, zy, plot_r.w - 2, 1, theme.border);
            }
        }

        let mut hi_s = StrBuf::<16>::new();
        let mut lo_s = StrBuf::<16>::new();
        hi_s.push_i32(ymax);
        lo_s.push_i32(ymin);
        ctx.draw_text_in_rect(
            Rect::new(plot_r.x + 6, plot_r.y + 4, 84, 16),
            Insets::NONE,
            hi_s.as_str(),
            1,
            Align::Start,
            Align::Start,
            theme.text_muted,
            theme.bg,
        );
        ctx.draw_text_in_rect(
            Rect::new(plot_r.x + 6, plot_r.y + plot_r.h - 18, 84, 16),
            Insets::NONE,
            lo_s.as_str(),
            1,
            Align::Start,
            Align::End,
            theme.text_muted,
            theme.bg,
        );

        let thick = if self.line_thick > 0 { self.line_thick as i32 } else { 2 };
        for ch in &self.channels[..self.ch_count] {
            if !ch.enabled || ch.count < 2 {
                continue;
            }
            let n = ch.count;
            let mut px_prev = 0;
            let mut py_prev = 0;
            for j in 0..n {
                let pos = (ch.head + CAP - n + j) % CAP;
                let v = ch.samples[pos].clamp(ymin, ymax);
                let px = plot_r.x + 2
                    + ((((plot_r.w - 4) as u32) * (j as u32)) / ((n - 1) as u32)) as i32;
                let py = plot_r.y + plot_r.h - 2
                    - ((((plot_r.h - 4) as u32) * ((v - ymin) as u32)) / yspan) as i32;
                if j > 0 {
                    fb::draw_line_thick_clipped(
                        ctx.surf,
                        &clip,
                        px_prev,
                        py_prev,
                        px,
                        py,
                        thick,
                        ch.color565,
                    );
                }
                px_prev = px;
                py_prev = py;
            }
        }

        ctx.mark_dirty(self.rect);
        self.dirty = false;
    }
}

// ============================================================================
// 2. Toast — Notificación flotante con auto-cierre por TTL
// ============================================================================

pub const TOAST_TEXT_CAP: usize = 64;

#[derive(Clone, Copy, Debug)]
pub struct Toast {
    pub rect: Rect,
    text: [u8; TOAST_TEXT_CAP],
    text_len: usize,
    pub role: Role,
    pub visible: bool,
    pub dirty: bool,
    start_ms: u32,
    ttl_ms: u32,
}

impl Toast {
    pub const fn new() -> Self {
        Self {
            rect: Rect::EMPTY,
            text: [0; TOAST_TEXT_CAP],
            text_len: 0,
            role: Role::Info,
            visible: false,
            dirty: false,
            start_ms: 0,
            ttl_ms: 2500,
        }
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.text_len]).unwrap_or("")
    }

    pub fn show(&mut self, viewport: Rect, msg: &str, role: Role, now_ms: u32, ttl_ms: u32) {
        self.text_len = copy_utf8_bytes(&mut self.text, msg);
        self.role = role;
        self.start_ms = now_ms;
        self.ttl_ms = if ttl_ms > 0 { ttl_ms } else { 2200 };
        let mut w = (viewport.w * 72) / 100;
        if w < 260 {
            w = viewport.w - 24;
        }
        if w > 640 {
            w = 640;
        }
        self.rect = viewport
            .inset(Insets::trbl(16, 12, 108, 12))
            .align(w, 54, Align::Center, Align::End);
        self.visible = true;
        self.dirty = true;
    }

    /// Retorna `true` exactamente cuando expira (señal para repintar lo que estaba debajo).
    pub fn tick(&mut self, now_ms: u32) -> bool {
        if !self.visible {
            return false;
        }
        if now_ms.wrapping_sub(self.start_ms) >= self.ttl_ms {
            self.visible = false;
            self.dirty = false;
            true
        } else {
            false
        }
    }

    pub fn draw(&mut self, ctx: &mut DrawCtx<'_>, force: bool) {
        if !self.visible || (!force && !self.dirty) || !self.rect.is_valid() {
            return;
        }
        let theme = *ctx.theme;
        let col = theme.resolve_role(self.role, false, true, false);
        let r = self.rect.h / 2;
        fb::fill_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, col.bg);
        fb::draw_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, col.border);
        ctx.draw_text_in_rect(
            self.rect,
            Insets::xy(18, 6),
            self.text(),
            theme.scale_body,
            Align::Center,
            Align::Center,
            col.fg,
            col.bg,
        );
        ctx.mark_dirty(self.rect);
        self.dirty = false;
    }
}

// ============================================================================
// 3. Dialog — Modal declarativo en Capa Z
// ============================================================================

pub const DIALOG_TITLE_CAP: usize = 40;
pub const DIALOG_MSG_CAP: usize = 96;

#[derive(Clone, Copy, Debug)]
pub struct Dialog {
    pub id: i32,
    pub rect: Rect,
    grid: Grid,
    btns_grid: Grid,
    pub btn_ok: Button,
    pub btn_cancel: Button,
    pub has_cancel: bool,
    pub visible: bool,
    pub dirty: bool,
    title: [u8; DIALOG_TITLE_CAP],
    title_len: usize,
    message: [u8; DIALOG_MSG_CAP],
    message_len: usize,
    pub accent_role: Role,
}

impl Dialog {
    pub const fn new(id: i32) -> Self {
        Self {
            id,
            rect: Rect::EMPTY,
            grid: Grid::EMPTY,
            btns_grid: Grid::EMPTY,
            btn_ok: Button::new(id * 10 + 1, Rect::EMPTY, "Confirmar", Role::Success),
            btn_cancel: Button::new(id * 10 + 2, Rect::EMPTY, "Cerrar", Role::Secondary),
            has_cancel: true,
            visible: false,
            dirty: false,
            title: [0; DIALOG_TITLE_CAP],
            title_len: 0,
            message: [0; DIALOG_MSG_CAP],
            message_len: 0,
            accent_role: Role::Primary,
        }
    }

    pub fn title(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }

    pub fn message(&self) -> &str {
        core::str::from_utf8(&self.message[..self.message_len]).unwrap_or("")
    }

    pub fn relayout(&mut self, viewport: Rect) {
        let landscape = viewport.w > viewport.h;
        let w = (viewport.w * if landscape { 58 } else { 84 }) / 100;
        let h = ((viewport.h * if landscape { 46 } else { 28 }) / 100)
            .max(240)
            .min(viewport.h - 24);
        self.rect = viewport.align(w, h, Align::Center, Align::Center);

        let rows = [Track::px(54), Track::fr(1), Track::px(72)];
        self.grid = Grid::tracks(self.rect, None, 1, Some(&rows), 3, Insets::all(PAD_LG), 12, 12);
        self.btns_grid = self.grid.sub_uniform(
            0,
            2,
            1,
            1,
            if self.has_cancel { 2 } else { 1 },
            1,
            Insets::NONE,
            12,
            0,
        );
        self.btn_ok.place(&self.btns_grid, 0, 0, 1, 1);
        if self.has_cancel {
            self.btn_cancel.place(&self.btns_grid, 1, 0, 1, 1);
        }
        self.dirty = true;
    }

    pub fn open(
        &mut self,
        viewport: Rect,
        title: &str,
        message: &str,
        ok_label: &'static str,
        cancel_label: &'static str,
        ok_role: Role,
    ) {
        self.title_len = copy_utf8_bytes(&mut self.title, if title.is_empty() { "Confirmar" } else { title });
        self.message_len = copy_utf8_bytes(&mut self.message, message);
        self.accent_role = ok_role;
        self.has_cancel = !cancel_label.is_empty();
        self.btn_ok = Button::new(
            self.id * 10 + 1,
            Rect::EMPTY,
            if ok_label.is_empty() { "OK" } else { ok_label },
            ok_role,
        );
        if self.has_cancel {
            self.btn_cancel = Button::new(self.id * 10 + 2, Rect::EMPTY, cancel_label, Role::Secondary);
        }
        self.visible = true;
        self.relayout(viewport);
    }

    pub fn close(&mut self) {
        self.visible = false;
        self.dirty = false;
        self.btn_ok.pressed = false;
        self.btn_cancel.pressed = false;
    }

    /// Intercepta todos los toques mientras está abierto y emite `SignalKind::DialogResult`.
    pub fn handle_touch(
        &mut self,
        ev: &InputEvent,
        now_ms: u32,
        sig_q: &mut SignalQueue,
    ) -> bool {
        if !self.visible {
            return false;
        }
        let mut local_q = SignalQueue::new();
        let _ = self.btn_ok.handle_touch(ev, now_ms, &mut local_q);
        if self.has_cancel {
            let _ = self.btn_cancel.handle_touch(ev, now_ms, &mut local_q);
        }
        while let Some(s) = local_q.pop() {
            if s.kind == SignalKind::ButtonClick {
                let confirmed = i32::from(s.source_id == self.btn_ok.id);
                let dlg_id = self.id;
                self.close();
                sig_q.emit_values(SignalKind::DialogResult, dlg_id, confirmed, 0);
            }
        }
        true
    }

    pub fn draw(&mut self, ctx: &mut DrawCtx<'_>, force: bool) {
        if !self.visible {
            return;
        }
        if force || self.dirty {
            let theme = *ctx.theme;
            let r = theme.radius + 4;
            let b2 = self.rect.inset(Insets::all(1));
            fb::fill_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.modal_bg);
            fb::draw_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.border_focus);
            if b2.is_valid() {
                fb::draw_round_rect(ctx.surf, b2.x, b2.y, b2.w, b2.h, r - 1, theme.border_focus);
            }
            ctx.draw_header(self.grid.cell(0, 0), self.title(), "", "MODAL", self.accent_role);
            ctx.draw_text_in_rect(
                self.grid.cell(0, 1),
                Insets::all(8),
                self.message(),
                theme.scale_body,
                Align::Center,
                Align::Center,
                theme.text,
                theme.modal_bg,
            );
            ctx.mark_dirty(self.rect);
            self.dirty = false;
            self.btn_ok.dirty = true;
            self.btn_cancel.dirty = true;
        }
        self.btn_ok.draw(ctx, force);
        if self.has_cancel {
            self.btn_cancel.draw(ctx, force);
        }
    }
}
