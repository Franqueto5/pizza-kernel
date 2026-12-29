//! Geometría 2D, padding configurable, grillas acotadas anidadas y capas Z (espejo de `sdk/ui/pizza_layout.h`).
//!
//! Garantía central ("presupuesto estricto"):
//! - Toda grilla (`Grid`) vive dentro de un `Rect` contenedor.
//! - Ninguna celda, span ni sub-grilla anidada puede superar jamás el espacio total disponible:
//!   si tracks fijos o gaps superan el contenedor, el solver los escala proporcionalmente en 32 bits.
//! - Las capas Z (`LayerStack`) viven estrictamente recortadas al viewport y rutean el toque
//!   de arriba hacia abajo respetando bloqueos modales.

use crate::fb::{ClipRect, DirtyRect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Insets {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
}

impl Rect {
    pub const EMPTY: Self = Self { x: 0, y: 0, w: 0, h: 0 };

    #[inline]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x,
            y,
            w: if w > 0 { w } else { 0 },
            h: if h > 0 { h } else { 0 },
        }
    }

    #[inline]
    pub const fn is_valid(&self) -> bool {
        self.w > 0 && self.h > 0
    }

    #[inline]
    pub const fn contains(&self, px: i32, py: i32) -> bool {
        self.w > 0
            && self.h > 0
            && px >= self.x
            && px < self.x + self.w
            && py >= self.y
            && py < self.y + self.h
    }

    #[inline]
    pub const fn contains_slop(&self, px: i32, py: i32, slop: i32) -> bool {
        let s = if slop > 0 { slop } else { 0 };
        self.w > 0
            && self.h > 0
            && px >= self.x - s
            && px < self.x + self.w + s
            && py >= self.y - s
            && py < self.y + self.h + s
    }

    pub const fn intersect(self, other: Self) -> Self {
        let x0 = if self.x > other.x { self.x } else { other.x };
        let y0 = if self.y > other.y { self.y } else { other.y };
        let ax1 = self.x + self.w;
        let ay1 = self.y + self.h;
        let bx1 = other.x + other.w;
        let by1 = other.y + other.h;
        let x1 = if ax1 < bx1 { ax1 } else { bx1 };
        let y1 = if ay1 < by1 { ay1 } else { by1 };
        if x1 <= x0 || y1 <= y0 {
            Self::EMPTY
        } else {
            Self::new(x0, y0, x1 - x0, y1 - y0)
        }
    }

    #[inline]
    pub const fn to_clip(self) -> ClipRect {
        ClipRect::new(self.x, self.y, self.w, self.h)
    }

    #[inline]
    pub const fn expand(self, m: i32) -> Self {
        Self::new(self.x - m, self.y - m, self.w + 2 * m, self.h + 2 * m)
    }

    #[inline]
    pub fn add_to_dirty(self, dirty: &mut DirtyRect) {
        if self.w > 0 && self.h > 0 {
            dirty.add(self.x, self.y, self.w, self.h);
        }
    }

    /// Aplica padding interno garantizando que el resultado nunca salga ni tenga tamaño negativo.
    pub const fn inset(self, ins: Insets) -> Self {
        if self.w <= 0 || self.h <= 0 {
            return Self::EMPTY;
        }
        let l = if ins.left > 0 { ins.left } else { 0 };
        let r = if ins.right > 0 { ins.right } else { 0 };
        let t = if ins.top > 0 { ins.top } else { 0 };
        let b = if ins.bottom > 0 { ins.bottom } else { 0 };
        let nw = self.w - l - r;
        let nh = self.h - t - b;
        if nw <= 0 || nh <= 0 {
            Self::new(self.x + self.w / 2, self.y + self.h / 2, 0, 0)
        } else {
            Self::new(self.x + l, self.y + t, nw, nh)
        }
    }

    /// Alinea un rectángulo de tamaño `(cw, ch)` dentro de `self`, recortado si excede `self`.
    pub const fn align(self, mut cw: i32, mut ch: i32, h_align: Align, v_align: Align) -> Self {
        if self.w <= 0 || self.h <= 0 {
            return Self::EMPTY;
        }
        if cw < 0 {
            cw = 0;
        }
        if ch < 0 {
            ch = 0;
        }
        if cw > self.w {
            cw = self.w;
        }
        if ch > self.h {
            ch = self.h;
        }
        let x = match h_align {
            Align::Center => self.x + (self.w - cw) / 2,
            Align::End => self.x + self.w - cw,
            Align::Start => self.x,
        };
        let y = match v_align {
            Align::Center => self.y + (self.h - ch) / 2,
            Align::End => self.y + self.h - ch,
            Align::Start => self.y,
        };
        Self::new(x, y, cw, ch)
    }

    pub const fn split_top(self, mut top_h: i32, gap: i32) -> (Self, Self) {
        if top_h < 0 {
            top_h = 0;
        }
        if top_h > self.h {
            top_h = self.h;
        }
        let mut g = if gap > 0 { gap } else { 0 };
        if top_h + g > self.h {
            g = self.h - top_h;
        }
        let rest_h = self.h - top_h - g;
        (
            Self::new(self.x, self.y, self.w, top_h),
            Self::new(self.x, self.y + top_h + g, self.w, rest_h),
        )
    }

    pub const fn split_bottom(self, mut bot_h: i32, gap: i32) -> (Self, Self) {
        if bot_h < 0 {
            bot_h = 0;
        }
        if bot_h > self.h {
            bot_h = self.h;
        }
        let mut g = if gap > 0 { gap } else { 0 };
        if bot_h + g > self.h {
            g = self.h - bot_h;
        }
        let rest_h = self.h - bot_h - g;
        (
            Self::new(self.x, self.y, self.w, rest_h),
            Self::new(self.x, self.y + rest_h + g, self.w, bot_h),
        )
    }

    pub const fn split_left(self, mut left_w: i32, gap: i32) -> (Self, Self) {
        if left_w < 0 {
            left_w = 0;
        }
        if left_w > self.w {
            left_w = self.w;
        }
        let mut g = if gap > 0 { gap } else { 0 };
        if left_w + g > self.w {
            g = self.w - left_w;
        }
        let rest_w = self.w - left_w - g;
        (
            Self::new(self.x, self.y, left_w, self.h),
            Self::new(self.x + left_w + g, self.y, rest_w, self.h),
        )
    }

    pub const fn split_right(self, mut right_w: i32, gap: i32) -> (Self, Self) {
        if right_w < 0 {
            right_w = 0;
        }
        if right_w > self.w {
            right_w = self.w;
        }
        let mut g = if gap > 0 { gap } else { 0 };
        if right_w + g > self.w {
            g = self.w - right_w;
        }
        let rest_w = self.w - right_w - g;
        (
            Self::new(self.x, self.y, rest_w, self.h),
            Self::new(self.x + rest_w + g, self.y, right_w, self.h),
        )
    }
}

impl Insets {
    pub const NONE: Self = Self { top: 0, right: 0, bottom: 0, left: 0 };

    #[inline]
    pub const fn all(p: i32) -> Self {
        let p = if p > 0 { p } else { 0 };
        Self { top: p, right: p, bottom: p, left: p }
    }

    #[inline]
    pub const fn xy(px: i32, py: i32) -> Self {
        let px = if px > 0 { px } else { 0 };
        let py = if py > 0 { py } else { 0 };
        Self { top: py, right: px, bottom: py, left: px }
    }

    #[inline]
    pub const fn trbl(top: i32, right: i32, bottom: i32, left: i32) -> Self {
        Self {
            top: if top > 0 { top } else { 0 },
            right: if right > 0 { right } else { 0 },
            bottom: if bottom > 0 { bottom } else { 0 },
            left: if left > 0 { left } else { 0 },
        }
    }
}

// ============================================================================
// Motor de Grillas Acotadas (`Grid`) — Uniforme, Ponderada y Mixta (PX/FR/PCT)
// ============================================================================

pub const GRID_MAX_TRACKS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Track {
    /// Peso proporcional sobre el espacio remanente (`1fr`, `2fr`, ...).
    Fr(i32),
    /// Píxeles fijos (escalados automáticamente si exceden el contenedor).
    Px(i32),
    /// Porcentaje `0..=100` del espacio útil interior.
    Pct(i32),
}

impl Track {
    #[inline]
    pub const fn fr(weight: i32) -> Self {
        Self::Fr(if weight > 0 { weight } else { 1 })
    }

    #[inline]
    pub const fn px(px: i32) -> Self {
        Self::Px(if px > 0 { px } else { 0 })
    }

    #[inline]
    pub const fn pct(pct: i32) -> Self {
        let p = if pct < 0 {
            0
        } else if pct > 100 {
            100
        } else {
            pct
        };
        Self::Pct(p)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub bounds: Rect,
    pub inner: Rect,
    pub padding: Insets,
    pub gap_x: i32,
    pub gap_y: i32,
    pub cols: u8,
    pub rows: u8,
    pub col_x: [i32; GRID_MAX_TRACKS],
    pub col_w: [i32; GRID_MAX_TRACKS],
    pub row_y: [i32; GRID_MAX_TRACKS],
    pub row_h: [i32; GRID_MAX_TRACKS],
}

fn solve_axis(
    origin: i32,
    inner_len: i32,
    req_gap: i32,
    tracks: Option<&[Track]>,
    count: usize,
    out_pos: &mut [i32; GRID_MAX_TRACKS],
    out_size: &mut [i32; GRID_MAX_TRACKS],
) -> i32 {
    let count = count.min(GRID_MAX_TRACKS);
    let mut req = [0i32; GRID_MAX_TRACKS];
    let mut sz = [0i32; GRID_MAX_TRACKS];
    for i in 0..GRID_MAX_TRACKS {
        out_pos[i] = origin;
        out_size[i] = 0;
    }
    if count == 0 || inner_len <= 0 {
        return 0;
    }

    let mut gap = req_gap.max(0);
    let gaps_n = (count as i32) - 1;
    let total_gaps = if gaps_n > 0 {
        let max_gap = inner_len / gaps_n;
        if gap > max_gap {
            gap = max_gap;
        }
        gap * gaps_n
    } else {
        gap = 0;
        0
    };

    let usable = inner_len - total_gaps;
    if usable <= 0 {
        return gap;
    }

    let mut fixed_sum: u32 = 0;
    let mut fr_sum: u32 = 0;

    let track_at = |idx: usize| -> Track {
        match tracks {
            Some(slice) if idx < slice.len() => slice[idx],
            _ => Track::Fr(1),
        }
    };

    // 1) Acumular tracks fijos (PX/PCT) y proporcionales (FR)
    for (i, r_slot) in req.iter_mut().enumerate().take(count) {
        match track_at(i) {
            Track::Px(val) => {
                let v = val.clamp(0, 65535);
                *r_slot = v;
                fixed_sum += v as u32;
            }
            Track::Pct(val) => {
                let p = val.clamp(0, 100) as u32;
                let v = ((usable as u32) * p / 100) as i32;
                *r_slot = v;
                fixed_sum += v as u32;
            }
            Track::Fr(val) => {
                let w = val.clamp(1, 4096);
                *r_slot = w;
                fr_sum += w as u32;
            }
        }
    }

    // 2) Aplicar presupuesto estricto a tracks fijos: nunca superar `usable`
    let mut actual_fixed: u32 = 0;
    if fixed_sum > usable as u32 && fixed_sum > 0 {
        for i in 0..count {
            if !matches!(track_at(i), Track::Fr(_)) {
                let scaled = ((req[i] as u32) * (usable as u32)) / fixed_sum;
                sz[i] = scaled as i32;
                actual_fixed += scaled;
            }
        }
    } else {
        for i in 0..count {
            if !matches!(track_at(i), Track::Fr(_)) {
                sz[i] = req[i];
                actual_fixed += req[i] as u32;
            }
        }
    }

    // 3) Repartir remanente exacto entre tracks FR (sin perder píxeles por redondeo)
    let rem = usable - (actual_fixed as i32);
    if fr_sum > 0 && rem > 0 {
        let mut fr_alloc: i32 = 0;
        for i in 0..count {
            if matches!(track_at(i), Track::Fr(_)) {
                let part = (((rem as u32) * (req[i] as u32)) / fr_sum) as i32;
                sz[i] = part;
                fr_alloc += part;
            }
        }
        let mut leftover = rem - fr_alloc;
        for i in 0..count {
            if leftover <= 0 {
                break;
            }
            if matches!(track_at(i), Track::Fr(_)) {
                sz[i] += 1;
                leftover -= 1;
            }
        }
    }

    // 4) Posiciones finales estrictamente recortadas a [origin .. origin + inner_len]
    let mut cursor = origin;
    let end_limit = origin + inner_len;
    for i in 0..count {
        let mut s = sz[i].max(0);
        if cursor > end_limit {
            cursor = end_limit;
        }
        if cursor + s > end_limit {
            s = end_limit - cursor;
        }
        out_pos[i] = cursor;
        out_size[i] = s;
        cursor += s + gap;
    }
    gap
}

impl Grid {
    pub const EMPTY: Self = Self {
        bounds: Rect::EMPTY,
        inner: Rect::EMPTY,
        padding: Insets::NONE,
        gap_x: 0,
        gap_y: 0,
        cols: 0,
        rows: 0,
        col_x: [0; GRID_MAX_TRACKS],
        col_w: [0; GRID_MAX_TRACKS],
        row_y: [0; GRID_MAX_TRACKS],
        row_h: [0; GRID_MAX_TRACKS],
    };

    /// Grilla con tracks explícitos (mezcla libre de `Px`, `Fr` y `Pct`) dentro de `bounds`.
    pub fn tracks(
        bounds: Rect,
        col_tracks: Option<&[Track]>,
        cols: u8,
        row_tracks: Option<&[Track]>,
        rows: u8,
        padding: Insets,
        gap_x: i32,
        gap_y: i32,
    ) -> Self {
        let cols = cols.clamp(1, GRID_MAX_TRACKS as u8);
        let rows = rows.clamp(1, GRID_MAX_TRACKS as u8);
        let inner = bounds.inset(padding);
        let mut g = Self {
            bounds,
            inner,
            padding,
            gap_x: 0,
            gap_y: 0,
            cols,
            rows,
            col_x: [0; GRID_MAX_TRACKS],
            col_w: [0; GRID_MAX_TRACKS],
            row_y: [0; GRID_MAX_TRACKS],
            row_h: [0; GRID_MAX_TRACKS],
        };
        g.gap_x = solve_axis(
            g.inner.x,
            g.inner.w,
            gap_x,
            col_tracks,
            cols as usize,
            &mut g.col_x,
            &mut g.col_w,
        );
        g.gap_y = solve_axis(
            g.inner.y,
            g.inner.h,
            gap_y,
            row_tracks,
            rows as usize,
            &mut g.row_y,
            &mut g.row_h,
        );
        g
    }

    /// Grilla uniforme (todas las columnas y filas con peso `1fr`).
    pub fn uniform(
        bounds: Rect,
        cols: u8,
        rows: u8,
        padding: Insets,
        gap_x: i32,
        gap_y: i32,
    ) -> Self {
        Self::tracks(bounds, None, cols, None, rows, padding, gap_x, gap_y)
    }

    /// Grilla ponderada por arreglos de pesos enteros (`None` = uniforme).
    pub fn weighted(
        bounds: Rect,
        col_weights: Option<&[i32]>,
        cols: u8,
        row_weights: Option<&[i32]>,
        rows: u8,
        padding: Insets,
        gap_x: i32,
        gap_y: i32,
    ) -> Self {
        let c = cols.clamp(1, GRID_MAX_TRACKS as u8) as usize;
        let r = rows.clamp(1, GRID_MAX_TRACKS as u8) as usize;
        let mut ct = [Track::Fr(1); GRID_MAX_TRACKS];
        let mut rt = [Track::Fr(1); GRID_MAX_TRACKS];
        if let Some(cw) = col_weights {
            for (i, slot) in ct.iter_mut().enumerate().take(c) {
                *slot = Track::fr(cw.get(i).copied().unwrap_or(1));
            }
        }
        if let Some(rw) = row_weights {
            for (i, slot) in rt.iter_mut().enumerate().take(r) {
                *slot = Track::fr(rw.get(i).copied().unwrap_or(1));
            }
        }
        Self::tracks(
            bounds,
            col_weights.map(|_| &ct[..c]),
            c as u8,
            row_weights.map(|_| &rt[..r]),
            r as u8,
            padding,
            gap_x,
            gap_y,
        )
    }

    /// Extrae una celda o span `(col_span × row_span)` estrictamente acotado a `self.bounds`.
    pub fn span(&self, col: u8, row: u8, col_span: u8, row_span: u8) -> Rect {
        if self.cols == 0 || self.rows == 0 || col >= self.cols || row >= self.rows {
            return Rect::EMPTY;
        }
        let cs = col_span.max(1);
        let rs = row_span.max(1);
        let c_end = if col.saturating_add(cs) <= self.cols {
            (col + cs - 1) as usize
        } else {
            (self.cols - 1) as usize
        };
        let r_end = if row.saturating_add(rs) <= self.rows {
            (row + rs - 1) as usize
        } else {
            (self.rows - 1) as usize
        };
        let x0 = self.col_x[col as usize];
        let y0 = self.row_y[row as usize];
        let x1 = self.col_x[c_end] + self.col_w[c_end];
        let y1 = self.row_y[r_end] + self.row_h[r_end];
        Rect::new(x0, y0, x1 - x0, y1 - y0).intersect(self.bounds)
    }

    #[inline]
    pub fn cell(&self, col: u8, row: u8) -> Rect {
        self.span(col, row, 1, 1)
    }

    #[inline]
    pub fn cell_padded(&self, col: u8, row: u8, pad: Insets) -> Rect {
        self.cell(col, row).inset(pad)
    }

    #[inline]
    pub fn span_padded(&self, col: u8, row: u8, col_span: u8, row_span: u8, pad: Insets) -> Rect {
        self.span(col, row, col_span, row_span).inset(pad)
    }

    /// Sub-grilla uniforme de otro tamaño montada dentro de una celda/span de esta grilla.
    pub fn sub_uniform(
        &self,
        col: u8,
        row: u8,
        col_span: u8,
        row_span: u8,
        sub_cols: u8,
        sub_rows: u8,
        sub_pad: Insets,
        sub_gap_x: i32,
        sub_gap_y: i32,
    ) -> Self {
        let host = self.span(col, row, col_span, row_span);
        Self::uniform(host, sub_cols, sub_rows, sub_pad, sub_gap_x, sub_gap_y)
    }

    /// Sub-grilla mixta (`Px`/`Fr`/`Pct`) montada dentro de una celda/span de esta grilla.
    pub fn sub_tracks(
        &self,
        col: u8,
        row: u8,
        col_span: u8,
        row_span: u8,
        sub_ct: Option<&[Track]>,
        sub_cols: u8,
        sub_rt: Option<&[Track]>,
        sub_rows: u8,
        sub_pad: Insets,
        sub_gap_x: i32,
        sub_gap_y: i32,
    ) -> Self {
        let host = self.span(col, row, col_span, row_span);
        Self::tracks(
            host, sub_ct, sub_cols, sub_rt, sub_rows, sub_pad, sub_gap_x, sub_gap_y,
        )
    }
}

// ============================================================================
// Sistema de Capas Z (`LayerStack`) — Base, Paneles, Modales, Overlays
// ============================================================================

pub const MAX_LAYERS: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct Layer {
    pub id: i32,
    pub bounds: Rect,
    pub visible: bool,
    pub blocks_input: bool,
    pub dirty: bool,
}

impl Layer {
    pub const EMPTY: Self = Self {
        id: -1,
        bounds: Rect::EMPTY,
        visible: false,
        blocks_input: false,
        dirty: false,
    };
}

#[derive(Clone, Copy, Debug)]
pub struct LayerStack {
    pub viewport: Rect,
    pub layers: [Layer; MAX_LAYERS],
    pub count: usize,
}

impl LayerStack {
    pub const fn new(viewport: Rect) -> Self {
        Self {
            viewport,
            layers: [Layer::EMPTY; MAX_LAYERS],
            count: 0,
        }
    }

    pub fn add(&mut self, id: i32, bounds: Rect, visible: bool, blocks_input: bool) -> Option<usize> {
        if self.count >= MAX_LAYERS {
            return None;
        }
        let idx = self.count;
        self.count += 1;
        self.layers[idx] = Layer {
            id,
            bounds: bounds.intersect(self.viewport),
            visible,
            blocks_input,
            dirty: visible,
        };
        Some(idx)
    }

    pub fn find(&self, id: i32) -> Option<&Layer> {
        self.layers[..self.count].iter().find(|l| l.id == id)
    }

    pub fn find_mut(&mut self, id: i32) -> Option<&mut Layer> {
        self.layers[..self.count].iter_mut().find(|l| l.id == id)
    }

    pub fn set_bounds(&mut self, id: i32, bounds: Rect) {
        let vp = self.viewport;
        if let Some(l) = self.find_mut(id) {
            l.bounds = bounds.intersect(vp);
            l.dirty = true;
        }
    }

    pub fn mark_all_dirty(&mut self) {
        for l in &mut self.layers[..self.count] {
            if l.visible {
                l.dirty = true;
            }
        }
    }

    pub fn set_visible(&mut self, id: i32, visible: bool) {
        let changed = match self.find_mut(id) {
            Some(l) if l.visible != visible => {
                l.visible = visible;
                true
            }
            _ => false,
        };
        if changed {
            self.mark_all_dirty();
        }
    }

    pub fn is_visible(&self, id: i32) -> bool {
        self.find(id).is_some_and(|l| l.visible)
    }

    /// Marca sucias todas las capas visibles por encima de `below_id` (preserva orden Z).
    pub fn invalidate_above(&mut self, below_id: i32) {
        let mut found = false;
        for l in &mut self.layers[..self.count] {
            if found && l.visible {
                l.dirty = true;
            }
            if l.id == below_id {
                found = true;
            }
        }
    }

    /// Retorna el ID de la capa superior activa que captura `(tx, ty)`, o `None`.
    pub fn top_hit(&self, tx: i32, ty: i32) -> Option<i32> {
        for l in self.layers[..self.count].iter().rev() {
            if !l.visible {
                continue;
            }
            if l.bounds.contains(tx, ty) || l.blocks_input {
                return Some(l.id);
            }
        }
        None
    }

    pub fn can_receive_input(&self, id: i32, tx: i32, ty: i32) -> bool {
        self.top_hit(tx, ty) == Some(id)
    }
}
