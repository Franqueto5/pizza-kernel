//! Widgets base táctiles adaptables a grillas y listas reactivas (espejo de `sdk/ui/pizza_widgets.h`).
//!
//! Incluye:
//! - `DrawCtx<'a>`: contexto de dibujo unificado (`Display` + `AppSurface` + `Theme` + `&mut DirtyRect`).
//! - Primitivas de contenedor: Panel, Badge, Header, Label, Barra de Progreso y texto acotado UTF-8.
//! - `Button`: botón táctil adaptable a grillas (down, cancel-drag, click, long-press, toggle).
//! - `List<const N: usize>`: lista táctil scrollable sin heap ni lifetimes con clipping estricto y reacción a señales.

use crate::Display;
use crate::fb::{self, DirtyRect, StrBuf};
use crate::ffi::{
    AppSurface, INPUT_TOUCH_DOWN, INPUT_TOUCH_MOVE, INPUT_TOUCH_UP, InputEvent,
};

use super::board::{
    FONT_BASE_H, GAP_SM, LIST_ROW_H_DEFAULT, PAD_SM, SCROLLBAR_W_DEFAULT, TOUCH_CANCEL_SLOP_PX,
    TOUCH_DRAG_THRESH_PX, TOUCH_LONG_PRESS_MS, font_fit_scale, font_height, font_max_chars,
    font_width_chars, utf8_glyph_count,
};
use super::layout::{Align, Grid, Insets, Rect};
use super::signal::{Signal, SignalKind, SignalQueue};
use super::theme::{COL_WHITE, Role, Theme, color_blend, rgb565_to_rgb888};

// ============================================================================
// 1. Utilidades UTF-8 y Contexto de Dibujo (`DrawCtx`)
// ============================================================================

/// Copia `src` en `dst` respetando fronteras UTF-8. Retorna cantidad de bytes escritos.
pub fn copy_utf8_bytes(dst: &mut [u8], src: &str) -> usize {
    let mut len = 0usize;
    for ch in src.chars() {
        let mut tmp = [0u8; 4];
        let enc = ch.encode_utf8(&mut tmp).as_bytes();
        if len + enc.len() > dst.len() {
            break;
        }
        dst[len..len + enc.len()].copy_from_slice(enc);
        len += enc.len();
    }
    len
}

/// Copia `src` truncando como máximo a `max_glyphs` glifos UTF-8 (añade `".."` si se trunca).
/// Retorna cantidad de glifos visibles escritos en `out`.
pub fn fit_utf8<const N: usize>(out: &mut StrBuf<N>, src: &str, max_glyphs: usize) -> usize {
    out.clear();
    if max_glyphs == 0 || src.is_empty() {
        return 0;
    }
    let total = utf8_glyph_count(src);
    let (truncated, keep) = if total <= max_glyphs {
        (false, total)
    } else {
        (true, if max_glyphs >= 4 { max_glyphs - 2 } else { max_glyphs })
    };

    let mut glyphs = 0usize;
    let mut actually_truncated = truncated;
    for ch in src.chars() {
        if glyphs >= keep {
            break;
        }
        let reserve = if truncated { 2 } else { 0 };
        if out.len() + ch.len_utf8() + reserve > N {
            actually_truncated = true;
            break;
        }
        if !out.push_char(ch) {
            actually_truncated = true;
            break;
        }
        glyphs += 1;
    }

    if actually_truncated && max_glyphs >= 4 && out.len() + 2 <= N {
        let _ = out.push_char('.');
        let _ = out.push_char('.');
        glyphs += 2;
    }
    glyphs
}

/// Contexto de dibujo liviano pasado a todos los widgets durante la fase de render.
pub struct DrawCtx<'a> {
    pub disp: &'a Display,
    pub surf: &'a AppSurface,
    pub theme: &'a Theme,
    pub dirty: &'a mut DirtyRect,
}

impl<'a> DrawCtx<'a> {
    #[inline]
    pub fn mark_dirty(&mut self, rect: Rect) {
        rect.add_to_dirty(self.dirty);
    }

    /// Dibuja texto con fondo sólido RGB565 (usa `IFACE_DISPLAY` v2 o fallback v1).
    pub fn draw_text_bg(
        &self,
        x: i32,
        y: i32,
        text: &str,
        scale: i32,
        fg565: u16,
        bg565: u16,
    ) {
        if text.is_empty() {
            return;
        }
        if self.disp.version() >= 2 && self.disp.draw_text_bg(x, y, text, scale, fg565, bg565).is_ok()
        {
            return;
        }
        let w = font_width_chars(utf8_glyph_count(text), scale);
        let h = font_height(scale);
        fb::fill_rect(self.surf, x, y, w, h, bg565);
        let (r, g, b) = rgb565_to_rgb888(fg565);
        let _ = self.disp.draw_text(x, y, text, scale, r, g, b);
    }

    /// Dibuja texto alineado y estrictamente acotado dentro de `rect` (con padding).
    pub fn draw_text_in_rect(
        &self,
        rect: Rect,
        pad: Insets,
        text: &str,
        scale: i32,
        h_align: Align,
        v_align: Align,
        fg565: u16,
        bg565: u16,
    ) {
        if text.is_empty() {
            return;
        }
        let inner = rect.inset(pad);
        if !inner.is_valid() {
            return;
        }

        let mut sc = if scale > 0 { scale } else { 1 };
        let mut th = font_height(sc);
        if th > inner.h {
            sc = inner.h / FONT_BASE_H;
            if sc < 1 {
                return;
            }
            th = font_height(sc);
        }

        let max_g = font_max_chars(inner.w, sc);
        if max_g == 0 {
            return;
        }
        let mut fitted = StrBuf::<96>::new();
        let glyphs = fit_utf8(&mut fitted, text, max_g);
        if glyphs == 0 {
            return;
        }
        let tw = font_width_chars(glyphs, sc);
        let box_r = inner.align(tw, th, h_align, v_align);
        self.draw_text_bg(box_r.x, box_r.y, fitted.as_str(), sc, fg565, bg565);
    }

    pub fn draw_panel(&mut self, rect: Rect, role: Role, radius: i32) {
        if !rect.is_valid() {
            return;
        }
        let col = self.theme.resolve_role(role, false, false, false);
        let r = if radius >= 0 { radius } else { self.theme.radius };
        fb::fill_round_rect(self.surf, rect.x, rect.y, rect.w, rect.h, r, col.bg);
        fb::draw_round_rect(self.surf, rect.x, rect.y, rect.w, rect.h, r, col.border);
        self.mark_dirty(rect);
    }

    pub fn draw_badge(&mut self, rect: Rect, text: &str, role: Role, scale: i32) {
        if !rect.is_valid() {
            return;
        }
        let col = self.theme.resolve_role(role, false, false, false);
        let r = (rect.h / 2).min(self.theme.radius + 6);
        fb::fill_round_rect(self.surf, rect.x, rect.y, rect.w, rect.h, r, col.bg);
        fb::draw_round_rect(self.surf, rect.x, rect.y, rect.w, rect.h, r, col.border);
        let sc = if scale > 0 { scale } else { self.theme.scale_small };
        if !text.is_empty() {
            self.draw_text_in_rect(
                rect,
                Insets::xy(8, 2),
                text,
                sc,
                Align::Center,
                Align::Center,
                col.fg,
                col.bg,
            );
        }
        self.mark_dirty(rect);
    }

    pub fn draw_header(
        &mut self,
        rect: Rect,
        title: &str,
        right_meta: &str,
        badge_text: &str,
        badge_role: Role,
    ) {
        if !rect.is_valid() {
            return;
        }
        let theme = *self.theme;
        fb::fill_round_rect(self.surf, rect.x, rect.y, rect.w, rect.h, theme.radius, theme.surface);
        fb::draw_round_rect(self.surf, rect.x, rect.y, rect.w, rect.h, theme.radius, theme.border);
        let inner = rect.inset(Insets::xy(theme.pad_outer, 8));

        let mut left_r = if !badge_text.is_empty() {
            let bw = (font_width_chars(utf8_glyph_count(badge_text), theme.scale_small) + 28)
                .min(inner.w / 3);
            let (l, b_host) = inner.split_right(bw, 10);
            let badge_r = b_host.align(b_host.w, inner.h.min(40), Align::End, Align::Center);
            self.draw_badge(badge_r, badge_text, badge_role, theme.scale_small);
            l
        } else {
            inner
        };

        if !right_meta.is_empty() {
            let mw = (font_width_chars(utf8_glyph_count(right_meta), theme.scale_small) + 12)
                .min(left_r.w / 2);
            let (l, meta_r) = left_r.split_right(mw, 10);
            self.draw_text_in_rect(
                meta_r,
                Insets::NONE,
                right_meta,
                theme.scale_small,
                Align::End,
                Align::Center,
                theme.text_muted,
                theme.surface,
            );
            left_r = l;
        }

        if !title.is_empty() {
            let sc = font_fit_scale(
                left_r.w,
                left_r.h,
                utf8_glyph_count(title),
                theme.scale_body,
                theme.scale_title,
            );
            self.draw_text_in_rect(
                left_r,
                Insets::NONE,
                title,
                sc,
                Align::Start,
                Align::Center,
                theme.text,
                theme.surface,
            );
        }
        self.mark_dirty(rect);
    }

    pub fn draw_label(
        &mut self,
        rect: Rect,
        pad: Insets,
        text: &str,
        scale: i32,
        h_align: Align,
        v_align: Align,
        fg565: u16,
        bg565: u16,
    ) {
        if !rect.is_valid() {
            return;
        }
        fb::fill_rect(self.surf, rect.x, rect.y, rect.w, rect.h, bg565);
        let sc = if scale > 0 { scale } else { self.theme.scale_body };
        self.draw_text_in_rect(rect, pad, text, sc, h_align, v_align, fg565, bg565);
        self.mark_dirty(rect);
    }

    pub fn draw_progress(
        &mut self,
        rect: Rect,
        pad: Insets,
        label: &str,
        value: i32,
        max_val: i32,
        role: Role,
    ) {
        if !rect.is_valid() {
            return;
        }
        let theme = *self.theme;
        fb::fill_round_rect(self.surf, rect.x, rect.y, rect.w, rect.h, theme.radius, theme.surface);
        fb::draw_round_rect(self.surf, rect.x, rect.y, rect.w, rect.h, theme.radius, theme.border);
        let inner = rect.inset(pad);
        if !inner.is_valid() {
            self.mark_dirty(rect);
            return;
        }

        let mut bar_r = if !label.is_empty() && inner.h >= 34 {
            let lh = font_height(theme.scale_small) + 4;
            let (lbl_r, rest) = inner.split_top(lh, 6);
            self.draw_text_in_rect(
                lbl_r,
                Insets::NONE,
                label,
                theme.scale_small,
                Align::Start,
                Align::Center,
                theme.text,
                theme.surface,
            );
            rest
        } else {
            inner
        };

        if bar_r.h > 22 {
            bar_r = bar_r.align(bar_r.w, 18, Align::Start, Align::Center);
        }
        let max_v = max_val.max(1);
        let val = value.clamp(0, max_v);

        let col = theme.resolve_role(role, false, false, false);
        let r = bar_r.h / 2;
        fb::fill_round_rect(self.surf, bar_r.x, bar_r.y, bar_r.w, bar_r.h, r, theme.surface_alt);
        let fill_w = (((bar_r.w as u32) * (val as u32)) / (max_v as u32)) as i32;
        if fill_w > 0 {
            fb::fill_round_rect(self.surf, bar_r.x, bar_r.y, fill_w, bar_r.h, r, col.bg);
        }
        fb::draw_round_rect(self.surf, bar_r.x, bar_r.y, bar_r.w, bar_r.h, r, col.border);
        self.mark_dirty(rect);
    }
}

// ============================================================================
// 2. Botón Táctil Adaptable a Grillas (`Button`)
// ============================================================================

pub const BTN_FLAG_NONE: u8 = 0;
pub const BTN_FLAG_TOGGLE: u8 = 1 << 0;
pub const BTN_FLAG_DISABLED: u8 = 1 << 1;
pub const BTN_FLAG_HIDDEN: u8 = 1 << 2;

#[derive(Clone, Copy, Debug)]
pub struct Button {
    pub id: i32,
    pub rect: Rect,
    pub padding: Insets,
    pub label: &'static str,
    pub subtitle: &'static str,
    pub role: Role,
    pub flags: u8,
    pub pressed: bool,
    active_fid: u8,
    pub toggled: bool,
    pub dirty: bool,
    pub radius: i32,
    pub text_scale: i32,
    pub down_ms: u32,
}

impl Button {
    pub const fn new(id: i32, rect: Rect, label: &'static str, role: Role) -> Self {
        Self {
            id,
            rect,
            padding: Insets::xy(10, 6),
            label,
            subtitle: "",
            role,
            flags: BTN_FLAG_NONE,
            pressed: false,
            active_fid: 0,
            toggled: false,
            dirty: true,
            radius: -1,
            text_scale: 0,
            down_ms: 0,
        }
    }

    pub const fn empty() -> Self {
        Self::new(0, Rect::EMPTY, "", Role::Surface)
    }

    pub fn place(&mut self, g: &Grid, col: u8, row: u8, col_span: u8, row_span: u8) {
        self.rect = g.span(col, row, col_span, row_span);
        self.dirty = true;
    }

    pub fn set_label(&mut self, label: &'static str) {
        if self.label != label {
            self.label = label;
            self.dirty = true;
        }
    }

    pub fn set_subtitle(&mut self, subtitle: &'static str) {
        if self.subtitle != subtitle {
            self.subtitle = subtitle;
            self.dirty = true;
        }
    }

    pub fn set_role(&mut self, role: Role) {
        if self.role != role {
            self.role = role;
            self.dirty = true;
        }
    }

    pub fn set_toggle_mode(&mut self, toggle: bool) {
        if toggle {
            self.flags |= BTN_FLAG_TOGGLE;
        } else {
            self.flags &= !BTN_FLAG_TOGGLE;
        }
        self.dirty = true;
    }

    pub fn set_toggled(&mut self, on: bool) {
        if self.toggled != on {
            self.toggled = on;
            self.dirty = true;
        }
    }

    pub fn set_disabled(&mut self, disabled: bool) {
        let next = if disabled {
            self.flags | BTN_FLAG_DISABLED
        } else {
            self.flags & !BTN_FLAG_DISABLED
        };
        if next != self.flags {
            self.flags = next;
            if disabled {
                self.pressed = false;
            }
            self.dirty = true;
        }
    }

    pub fn handle_touch(
        &mut self,
        ev: &InputEvent,
        now_ms: u32,
        sig_q: &mut SignalQueue,
    ) -> bool {
        if (self.flags & (BTN_FLAG_DISABLED | BTN_FLAG_HIDDEN)) != 0 {
            return false;
        }
        let fid = (ev.flags & 0xFF) as u8;
        match ev.kind {
            INPUT_TOUCH_DOWN => {
                if !self.pressed && self.rect.contains(ev.x, ev.y) {
                    self.pressed = true;
                    self.active_fid = fid;
                    self.down_ms = now_ms;
                    self.dirty = true;
                    sig_q.emit_values(SignalKind::ButtonDown, self.id, ev.x, ev.y);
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
                    let held_ms = now_ms.wrapping_sub(self.down_ms);
                    self.pressed = false;
                    self.dirty = true;
                    if inside {
                        if (self.flags & BTN_FLAG_TOGGLE) != 0 {
                            self.toggled = !self.toggled;
                            sig_q.emit_values(
                                SignalKind::ButtonToggle,
                                self.id,
                                i32::from(self.toggled),
                                held_ms as i32,
                            );
                        }
                        if held_ms >= TOUCH_LONG_PRESS_MS {
                            sig_q.emit_values(
                                SignalKind::ButtonLong,
                                self.id,
                                i32::from(self.toggled),
                                held_ms as i32,
                            );
                        }
                        sig_q.emit_values(
                            SignalKind::ButtonClick,
                            self.id,
                            i32::from(self.toggled),
                            held_ms as i32,
                        );
                    }
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    pub fn draw(&mut self, ctx: &mut DrawCtx<'_>, force: bool) {
        if (self.flags & BTN_FLAG_HIDDEN) != 0 {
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
        let is_toggle = (self.flags & BTN_FLAG_TOGGLE) != 0;
        let is_disabled = (self.flags & BTN_FLAG_DISABLED) != 0;
        let eff_role = if is_toggle && !self.toggled {
            Role::Secondary
        } else {
            self.role
        };
        let col = theme.resolve_role(eff_role, self.pressed, self.toggled, is_disabled);

        let r = if self.radius >= 0 { self.radius } else { theme.radius };
        fb::fill_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, col.bg);
        fb::draw_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, col.border);
        if self.pressed || (is_toggle && self.toggled) {
            let b2 = self.rect.inset(Insets::all(1));
            if b2.is_valid() {
                let bd2 = if self.pressed { theme.border_focus } else { col.border };
                fb::draw_round_rect(ctx.surf, b2.x, b2.y, b2.w, b2.h, (r - 1).max(0), bd2);
            }
        }

        if is_toggle && self.rect.w >= 36 && self.rect.h >= 28 {
            let cx = self.rect.x + self.rect.w - 14;
            let cy = self.rect.y + 14;
            let dot_c = if self.toggled { COL_WHITE } else { theme.text_muted };
            fb::fill_circle(ctx.surf, cx, cy, 4, dot_c);
        }

        let inner = self.rect.inset(self.padding);
        if inner.is_valid() && !self.label.is_empty() {
            if !self.subtitle.is_empty() && inner.h >= 34 {
                let top_h = (inner.h * 58) / 100;
                let (top_r, bot_r) = inner.split_top(top_h, 2);
                let sc1 = if self.text_scale > 0 {
                    self.text_scale
                } else {
                    font_fit_scale(top_r.w, top_r.h, utf8_glyph_count(self.label), 1, theme.scale_body)
                };
                let sc2 = font_fit_scale(
                    bot_r.w,
                    bot_r.h,
                    utf8_glyph_count(self.subtitle),
                    1,
                    (sc1 - 1).max(1),
                );
                ctx.draw_text_in_rect(
                    top_r,
                    Insets::NONE,
                    self.label,
                    sc1,
                    Align::Center,
                    Align::End,
                    col.fg,
                    col.bg,
                );
                ctx.draw_text_in_rect(
                    bot_r,
                    Insets::NONE,
                    self.subtitle,
                    sc2,
                    Align::Center,
                    Align::Start,
                    color_blend(col.fg, col.bg, 72),
                    col.bg,
                );
            } else {
                let sc = if self.text_scale > 0 {
                    self.text_scale
                } else {
                    font_fit_scale(inner.w, inner.h, utf8_glyph_count(self.label), 1, theme.scale_body)
                };
                ctx.draw_text_in_rect(
                    inner,
                    Insets::NONE,
                    self.label,
                    sc,
                    Align::Center,
                    Align::Center,
                    col.fg,
                    col.bg,
                );
            }
        }

        ctx.mark_dirty(self.rect);
        self.dirty = false;
    }
}

pub fn handle_button_group(
    btns: &mut [Button],
    ev: &InputEvent,
    now_ms: u32,
    sig_q: &mut SignalQueue,
) -> bool {
    let mut handled = false;
    for b in btns {
        if b.handle_touch(ev, now_ms, sig_q) {
            handled = true;
        }
    }
    handled
}

pub fn draw_button_group(ctx: &mut DrawCtx<'_>, btns: &mut [Button], force: bool) {
    for b in btns {
        b.draw(ctx, force);
    }
}

pub fn mark_button_group_dirty(btns: &mut [Button]) {
    for b in btns {
        b.dirty = true;
    }
}

// ============================================================================
// 3. Lista Táctil Scrollable y Reactiva (`List<const N: usize>`)
// ============================================================================

pub const LIST_TITLE_CAP: usize = 48;
pub const LIST_META_CAP: usize = 24;

pub const ITEM_FLAG_NONE: u8 = 0;
pub const ITEM_FLAG_DISABLED: u8 = 1 << 0;
pub const ITEM_FLAG_CHECKED: u8 = 1 << 1;
pub const ITEM_FLAG_HIGHLIGHT: u8 = 1 << 2;

#[derive(Clone, Copy, Debug)]
pub struct ListItem {
    pub id: i32,
    title: [u8; LIST_TITLE_CAP],
    title_len: u8,
    meta: [u8; LIST_META_CAP],
    meta_len: u8,
    pub badge_role: Role,
    pub flags: u8,
    pub tag: i32,
}

impl ListItem {
    pub const EMPTY: Self = Self {
        id: 0,
        title: [0; LIST_TITLE_CAP],
        title_len: 0,
        meta: [0; LIST_META_CAP],
        meta_len: 0,
        badge_role: Role::Surface,
        flags: ITEM_FLAG_NONE,
        tag: 0,
    };

    pub fn title(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len as usize]).unwrap_or("")
    }

    pub fn meta(&self) -> &str {
        core::str::from_utf8(&self.meta[..self.meta_len as usize]).unwrap_or("")
    }

    pub fn set_title(&mut self, s: &str) {
        self.title_len = copy_utf8_bytes(&mut self.title, s) as u8;
    }

    pub fn set_meta(&mut self, s: &str) {
        self.meta_len = copy_utf8_bytes(&mut self.meta, s) as u8;
    }
}

#[derive(Clone, Copy, Debug)]
pub struct List<const N: usize> {
    pub id: i32,
    pub rect: Rect,
    pub padding: Insets,
    items: [ListItem; N],
    count: usize,
    pub row_h: i32,
    pub row_gap: i32,
    pub radius: i32,
    pub text_scale: i32,
    pub selected_idx: i32,
    pressed_idx: i32,
    pub scroll_px: i32,
    drag_start_y: i32,
    drag_start_scroll: i32,
    touch_active: bool,
    active_fid: u8,
    dragging: bool,
    pub show_scrollbar: bool,
    pub auto_scroll_bottom: bool,
    pub dirty: bool,
    pub empty_text: &'static str,
}

impl<const N: usize> List<N> {
    pub const fn new(id: i32, rect: Rect) -> Self {
        Self {
            id,
            rect,
            padding: Insets::all(PAD_SM),
            items: [ListItem::EMPTY; N],
            count: 0,
            row_h: LIST_ROW_H_DEFAULT,
            row_gap: GAP_SM,
            radius: -1,
            text_scale: 0,
            selected_idx: -1,
            pressed_idx: -1,
            scroll_px: 0,
            drag_start_y: 0,
            drag_start_scroll: 0,
            touch_active: false,
            active_fid: 0,
            dragging: false,
            show_scrollbar: true,
            auto_scroll_bottom: false,
            dirty: true,
            empty_text: "Sin elementos",
        }
    }

    pub const fn len(&self) -> usize {
        self.count
    }

    pub const fn capacity(&self) -> usize {
        N
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn items(&self) -> &[ListItem] {
        &self.items[..self.count]
    }

    pub fn content_rect(&self) -> Rect {
        let mut inner = self.rect.inset(self.padding);
        if self.show_scrollbar && inner.w > (SCROLLBAR_W_DEFAULT + 12) {
            inner.w -= SCROLLBAR_W_DEFAULT + 6;
        }
        inner
    }

    pub fn content_height(&self) -> i32 {
        if self.count == 0 || self.row_h <= 0 {
            return 0;
        }
        (self.count as i32) * self.row_h + ((self.count - 1) as i32) * self.row_gap
    }

    pub fn max_scroll(&self) -> i32 {
        let inner = self.content_rect();
        let ch = self.content_height();
        (ch - inner.h).max(0)
    }

    pub fn clamp_scroll(&mut self) {
        let max_s = self.max_scroll();
        self.scroll_px = self.scroll_px.clamp(0, max_s);
    }

    pub fn set_rect(&mut self, rect: Rect) {
        self.rect = rect;
        self.clamp_scroll();
        self.dirty = true;
    }

    pub fn place(&mut self, g: &Grid, col: u8, row: u8, col_span: u8, row_span: u8) {
        self.set_rect(g.span(col, row, col_span, row_span));
    }

    pub fn clear(&mut self) {
        self.count = 0;
        self.selected_idx = -1;
        self.pressed_idx = -1;
        self.scroll_px = 0;
        self.dirty = true;
    }

    pub fn scroll_by(&mut self, delta_px: i32) {
        let prev = self.scroll_px;
        self.scroll_px += delta_px;
        self.clamp_scroll();
        if self.scroll_px != prev {
            self.dirty = true;
        }
    }

    pub fn scroll_to_bottom(&mut self) {
        let target = self.max_scroll();
        if self.scroll_px != target {
            self.scroll_px = target;
            self.dirty = true;
        }
    }

    pub fn ensure_visible(&mut self, idx: i32) {
        if idx < 0 || (idx as usize) >= self.count {
            return;
        }
        let inner = self.content_rect();
        let step = self.row_h + self.row_gap;
        let top_y = idx * step;
        let bot_y = top_y + self.row_h;
        let prev = self.scroll_px;
        if top_y < self.scroll_px {
            self.scroll_px = top_y;
        } else if bot_y > self.scroll_px + inner.h {
            self.scroll_px = bot_y - inner.h;
        }
        self.clamp_scroll();
        if self.scroll_px != prev {
            self.dirty = true;
        }
    }

    pub fn select(&mut self, idx: i32) {
        if idx < -1 || (idx >= 0 && (idx as usize) >= self.count) {
            return;
        }
        if self.selected_idx != idx {
            self.selected_idx = idx;
            if idx >= 0 {
                self.ensure_visible(idx);
            }
            self.dirty = true;
        }
    }

    pub fn selected(&self) -> Option<&ListItem> {
        if self.selected_idx < 0 || (self.selected_idx as usize) >= self.count {
            None
        } else {
            Some(&self.items[self.selected_idx as usize])
        }
    }

    pub fn push(
        &mut self,
        item_id: i32,
        title: &str,
        meta: &str,
        badge_role: Role,
        tag: i32,
    ) -> Option<usize> {
        if self.count >= N {
            return None;
        }
        let idx = self.count;
        self.count += 1;
        let it = &mut self.items[idx];
        it.id = item_id;
        it.set_title(title);
        it.set_meta(meta);
        it.badge_role = badge_role;
        it.flags = ITEM_FLAG_NONE;
        it.tag = tag;
        if self.auto_scroll_bottom {
            self.scroll_to_bottom();
        }
        self.dirty = true;
        Some(idx)
    }

    /// Inserta en modo FIFO circular (si está llena, descarta el ítem 0 y desplaza).
    pub fn push_ring(
        &mut self,
        item_id: i32,
        title: &str,
        meta: &str,
        badge_role: Role,
        tag: i32,
    ) -> Option<usize> {
        if N == 0 {
            return None;
        }
        if self.count >= N {
            for i in 1..self.count {
                self.items[i - 1] = self.items[i];
            }
            self.count -= 1;
            if self.selected_idx == 0 {
                self.selected_idx = -1;
            } else if self.selected_idx > 0 {
                self.selected_idx -= 1;
            }
        }
        self.push(item_id, title, meta, badge_role, tag)
    }

    pub fn update_by_id(
        &mut self,
        item_id: i32,
        title: Option<&str>,
        meta: Option<&str>,
        badge_role: Role,
    ) -> bool {
        for it in &mut self.items[..self.count] {
            if it.id == item_id {
                if let Some(t) = title {
                    it.set_title(t);
                }
                if let Some(m) = meta {
                    it.set_meta(m);
                }
                it.badge_role = badge_role;
                self.dirty = true;
                return true;
            }
        }
        false
    }

    pub fn remove_at(&mut self, idx: usize) -> bool {
        if idx >= self.count {
            return false;
        }
        for i in (idx + 1)..self.count {
            self.items[i - 1] = self.items[i];
        }
        self.count -= 1;
        if self.selected_idx == idx as i32 {
            self.selected_idx = -1;
        } else if self.selected_idx > idx as i32 {
            self.selected_idx -= 1;
        }
        self.clamp_scroll();
        self.dirty = true;
        true
    }

    /// Reacción lista-para-usar ante señales estándar (`ListScroll` o `Alert`).
    pub fn on_signal(&mut self, sig: &Signal) -> bool {
        match sig.kind {
            SignalKind::ListScroll if sig.source_id == self.id || sig.source_id == 0 => {
                self.scroll_by(sig.i0);
                true
            }
            SignalKind::Alert if !sig.text.is_empty() => {
                let role = Role::from_i32(sig.i0);
                self.push_ring(sig.source_id, sig.text, "ALERTA", role, sig.i1);
                true
            }
            _ => false,
        }
    }

    fn hit_row(&self, tx: i32, ty: i32) -> i32 {
        if self.count == 0 || self.row_h <= 0 {
            return -1;
        }
        let inner = self.content_rect();
        if !inner.contains(tx, ty) {
            return -1;
        }
        let step = self.row_h + self.row_gap;
        if step <= 0 {
            return -1;
        }
        let rel_y = (ty - inner.y) + self.scroll_px;
        if rel_y < 0 {
            return -1;
        }
        let idx = rel_y / step;
        let offset_in_row = rel_y % step;
        if idx < 0 || (idx as usize) >= self.count || offset_in_row >= self.row_h {
            -1
        } else {
            idx
        }
    }

    pub fn handle_touch(&mut self, ev: &InputEvent, sig_q: &mut SignalQueue) -> bool {
        let fid = (ev.flags & 0xFF) as u8;
        match ev.kind {
            INPUT_TOUCH_DOWN => {
                if !self.touch_active && self.rect.contains(ev.x, ev.y) {
                    let row = self.hit_row(ev.x, ev.y);
                    self.touch_active = true;
                    self.active_fid = fid;
                    self.dragging = false;
                    self.drag_start_y = ev.y;
                    self.drag_start_scroll = self.scroll_px;
                    if row >= 0 && (self.items[row as usize].flags & ITEM_FLAG_DISABLED) == 0 {
                        self.pressed_idx = row;
                        self.dirty = true;
                    } else {
                        self.pressed_idx = -1;
                    }
                    return true;
                }
            }
            INPUT_TOUCH_MOVE => {
                if self.touch_active && fid == self.active_fid {
                    let dy = ev.y - self.drag_start_y;
                    if !self.dragging && dy.abs() >= TOUCH_DRAG_THRESH_PX {
                        self.dragging = true;
                        if self.pressed_idx >= 0 {
                            self.pressed_idx = -1;
                            self.dirty = true;
                        }
                    }
                    if self.dragging {
                        let prev = self.scroll_px;
                        self.scroll_px = self.drag_start_scroll - dy;
                        self.clamp_scroll();
                        if self.scroll_px != prev {
                            self.dirty = true;
                        }
                    }
                    return true;
                }
            }
            INPUT_TOUCH_UP => {
                if self.touch_active && fid == self.active_fid {
                    let was_drag = self.dragging;
                    let p_idx = self.pressed_idx;
                    self.touch_active = false;
                    self.dragging = false;
                    self.pressed_idx = -1;
                    if !was_drag && p_idx >= 0 && (p_idx as usize) < self.count {
                        let up_row = self.hit_row(ev.x, ev.y);
                        if up_row == p_idx {
                            let item_id = self.items[p_idx as usize].id;
                            self.selected_idx = p_idx;
                            sig_q.emit_values(SignalKind::ListSelect, self.id, p_idx, item_id);
                            sig_q.emit_values(SignalKind::ListActivate, self.id, p_idx, item_id);
                        }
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

        self.clamp_scroll();
        let theme = *ctx.theme;
        let r = if self.radius >= 0 { self.radius } else { theme.radius };
        fb::fill_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.surface);
        fb::draw_round_rect(ctx.surf, self.rect.x, self.rect.y, self.rect.w, self.rect.h, r, theme.border);

        let inner = self.content_rect();
        if !inner.is_valid() {
            ctx.mark_dirty(self.rect);
            self.dirty = false;
            return;
        }
        let clip = inner.to_clip();
        let sc = if self.text_scale > 0 { self.text_scale } else { theme.scale_body };

        if self.count == 0 {
            if !self.empty_text.is_empty() {
                ctx.draw_text_in_rect(
                    inner,
                    Insets::all(8),
                    self.empty_text,
                    theme.scale_body,
                    Align::Center,
                    Align::Center,
                    theme.text_muted,
                    theme.surface,
                );
            }
        } else {
            let step = self.row_h + self.row_gap;
            for i in 0..self.count {
                let ry = inner.y + (i as i32) * step - self.scroll_px;
                let ry1 = ry + self.row_h;
                if ry1 <= inner.y {
                    continue;
                }
                if ry >= inner.y + inner.h {
                    break;
                }

                let row_r = Rect::new(inner.x, ry, inner.w, self.row_h);
                if !row_r.intersect(inner).is_valid() {
                    continue;
                }

                let item = &self.items[i];
                let is_sel = (i as i32) == self.selected_idx;
                let is_prs = (i as i32) == self.pressed_idx;
                let is_dis = (item.flags & ITEM_FLAG_DISABLED) != 0;

                let row_bg = if is_prs {
                    theme.surface_pressed
                } else if is_sel {
                    theme.surface_selected
                } else if (i & 1) != 0 {
                    theme.surface_alt
                } else {
                    theme.surface
                };
                let row_bd = if is_sel { theme.border_focus } else { theme.divider };
                let title_fg = if is_dis { theme.text_muted } else { theme.text };
                let acc = theme.resolve_role(item.badge_role, false, false, is_dis);

                let fully_inside = ry >= inner.y && ry1 <= inner.y + inner.h;
                if fully_inside {
                    let rr = if r > 6 { 8 } else { r };
                    fb::fill_round_rect(ctx.surf, row_r.x, row_r.y, row_r.w, row_r.h, rr, row_bg);
                    fb::draw_round_rect(ctx.surf, row_r.x, row_r.y, row_r.w, row_r.h, rr, row_bd);
                } else {
                    fb::fill_rect_clipped(ctx.surf, &clip, row_r.x, row_r.y, row_r.w, row_r.h, row_bg);
                    fb::fill_rect_clipped(ctx.surf, &clip, row_r.x, row_r.y, row_r.w, 1, row_bd);
                    fb::fill_rect_clipped(
                        ctx.surf,
                        &clip,
                        row_r.x,
                        row_r.y + row_r.h - 1,
                        row_r.w,
                        1,
                        row_bd,
                    );
                }

                fb::fill_rect_clipped(
                    ctx.surf,
                    &clip,
                    row_r.x + 4,
                    row_r.y + 8,
                    6,
                    row_r.h - 16,
                    acc.bg,
                );

                let th = font_height(sc);
                let ty = row_r.y + (row_r.h - th) / 2;
                if ty >= inner.y && (ty + th) <= (inner.y + inner.h) {
                    let txt_r = Rect::new(row_r.x + 18, row_r.y, row_r.w - 24, row_r.h);
                    let meta = item.meta();
                    if !meta.is_empty() && txt_r.w >= 140 {
                        let mw = (font_width_chars(utf8_glyph_count(meta), theme.scale_small) + 22)
                            .min((txt_r.w * 42) / 100);
                        let (t_left, t_meta) = txt_r.split_right(mw, 10);
                        if fully_inside && t_meta.h >= 30 {
                            let ph = (font_height(theme.scale_small) + 12).min(t_meta.h - 8);
                            let pill_r = t_meta.align(t_meta.w, ph, Align::End, Align::Center);
                            fb::fill_round_rect(
                                ctx.surf,
                                pill_r.x,
                                pill_r.y,
                                pill_r.w,
                                pill_r.h,
                                ph / 2,
                                acc.bg,
                            );
                            ctx.draw_text_in_rect(
                                pill_r,
                                Insets::xy(6, 0),
                                meta,
                                theme.scale_small,
                                Align::Center,
                                Align::Center,
                                acc.fg,
                                acc.bg,
                            );
                        } else {
                            ctx.draw_text_in_rect(
                                t_meta,
                                Insets::NONE,
                                meta,
                                theme.scale_small,
                                Align::End,
                                Align::Center,
                                theme.text_muted,
                                row_bg,
                            );
                        }
                        ctx.draw_text_in_rect(
                            t_left,
                            Insets::NONE,
                            item.title(),
                            sc,
                            Align::Start,
                            Align::Center,
                            title_fg,
                            row_bg,
                        );
                    } else {
                        ctx.draw_text_in_rect(
                            txt_r,
                            Insets::NONE,
                            item.title(),
                            sc,
                            Align::Start,
                            Align::Center,
                            title_fg,
                            row_bg,
                        );
                    }
                }
            }
        }

        let max_s = self.max_scroll();
        if self.show_scrollbar && inner.h >= 24 {
            let sb_x = inner.x + inner.w + 4;
            let sb_w = SCROLLBAR_W_DEFAULT;
            if sb_x + sb_w <= self.rect.x + self.rect.w - 2 {
                fb::fill_round_rect(
                    ctx.surf,
                    sb_x,
                    inner.y,
                    sb_w,
                    inner.h,
                    sb_w / 2,
                    theme.surface_alt,
                );
                if max_s > 0 {
                    let ch = self.content_height();
                    let thumb_h = ((((inner.h as u32) * (inner.h as u32)) / (ch as u32)) as i32)
                        .clamp(28, inner.h);
                    let travel = inner.h - thumb_h;
                    let thumb_y = inner.y
                        + ((((travel as u32) * (self.scroll_px as u32)) / (max_s as u32)) as i32);
                    fb::fill_round_rect(
                        ctx.surf,
                        sb_x,
                        thumb_y,
                        sb_w,
                        thumb_h,
                        sb_w / 2,
                        if self.dragging { theme.border_focus } else { theme.primary },
                    );
                }
            }
        }

        ctx.mark_dirty(self.rect);
        self.dirty = false;
    }
}
