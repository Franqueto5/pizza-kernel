mod font;
mod layout;

pub mod dashboard;
pub mod terminal;

pub use layout::{Rect, draw_card};

use core::fmt;

/// Geometría física única del panel JD9365DA-H3 compartida entre drivers y servicios (`C3-P06`).
pub const PANEL_W: usize = 800;
pub const PANEL_H: usize = 1280;
pub const PANEL_W_I32: i32 = PANEL_W as i32;
pub const PANEL_H_I32: i32 = PANEL_H as i32;

/// Color RGB lógico (24 bits), convertido a RGB565 LE (2 bytes/px) al escribir en el framebuffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[allow(dead_code)]
impl Color {
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const RED: Self = Self::rgb(230, 50, 50);
    pub const GREEN: Self = Self::rgb(40, 200, 90);
    pub const BLUE: Self = Self::rgb(50, 120, 245);
    pub const YELLOW: Self = Self::rgb(250, 210, 40);
    pub const CYAN: Self = Self::rgb(40, 210, 220);
    pub const ORANGE: Self = Self::rgb(244, 140, 6);
    pub const BG_DARK: Self = Self::rgb(18, 22, 30);
    pub const PANEL: Self = Self::rgb(30, 36, 48);
    pub const BORDER: Self = Self::rgb(65, 78, 102);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    #[inline]
    pub const fn to_rgb565_le(self) -> [u8; 2] {
        let px = (((self.r as u16) & 0xF8) << 8)
            | (((self.g as u16) & 0xFC) << 3)
            | ((self.b as u16) >> 3);
        px.to_le_bytes()
    }

    #[inline]
    pub const fn from_rgb565(px: u16) -> Self {
        let r5 = ((px >> 11) & 0x1F) as u8;
        let g6 = ((px >> 5) & 0x3F) as u8;
        let b5 = (px & 0x1F) as u8;
        Self {
            r: (r5 << 3) | (r5 >> 2),
            g: (g6 << 2) | (g6 >> 4),
            b: (b5 << 3) | (b5 >> 2),
        }
    }
}

pub use crate::kernel::Orientation;

/// Lienzo 2D zero-alloc prestado sobre un framebuffer RGB565 (16 bpp) en PSRAM, con rotación lógica
/// y rastreo de scanlines físicos sucios (`C3-M10`) para acotar el write-back de caché.
pub struct Canvas<'a> {
    fb: &'a mut [u8],
    phys_w: usize,
    phys_h: usize,
    orientation: Orientation,
    dirty_py0: usize,
    dirty_py1: usize,
}

#[allow(dead_code)]
impl<'a> Canvas<'a> {
    pub fn new(fb: &'a mut [u8], phys_w: usize, phys_h: usize, orientation: Orientation) -> Self {
        Self {
            fb,
            phys_w,
            phys_h,
            orientation,
            dirty_py0: phys_h,
            dirty_py1: 0,
        }
    }

    #[inline]
    fn mark_dirty_rows(&mut self, py0: usize, py1: usize) {
        if py0 < self.dirty_py0 {
            self.dirty_py0 = py0;
        }
        if py1 > self.dirty_py1 {
            self.dirty_py1 = py1.min(self.phys_h);
        }
    }

    /// Devuelve `(offset_bytes, len_bytes)` del rango físico tocado en el framebuffer RGB565,
    /// o `None` si no se dibujó ningún píxel.
    pub fn dirty_byte_range(&self) -> Option<(usize, usize)> {
        if self.dirty_py0 >= self.dirty_py1 {
            return None;
        }
        let row_stride = self.phys_w * 2;
        let start = self.dirty_py0 * row_stride;
        let end = (self.dirty_py1 * row_stride).min(self.fb.len());
        if end > start {
            Some((start, end - start))
        } else {
            None
        }
    }

    /// Ancho lógico visible según la orientación actual.
    pub fn width(&self) -> usize {
        match self.orientation {
            Orientation::Portrait0 | Orientation::Portrait180 => self.phys_w,
            Orientation::Landscape90 | Orientation::Landscape270 => self.phys_h,
        }
    }

    /// Alto lógico visible según la orientación actual.
    pub fn height(&self) -> usize {
        match self.orientation {
            Orientation::Portrait0 | Orientation::Portrait180 => self.phys_h,
            Orientation::Landscape90 | Orientation::Landscape270 => self.phys_w,
        }
    }

    /// Rectángulo raíz lógico `(0, 0, width, height)` para alimentar el motor de layout.
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width() as i32, self.height() as i32)
    }

    pub fn clear(&mut self, color: Color) {
        let [lo, hi] = color.to_rgb565_le();
        let pat = [lo, hi, lo, hi, lo, hi, lo, hi];
        for chunk in self.fb.chunks_exact_mut(8) {
            chunk.copy_from_slice(&pat);
        }
        self.mark_dirty_rows(0, self.phys_h);
    }

    #[inline]
    pub fn put_pixel(&mut self, x: i32, y: i32, color: Color) {
        if x < 0 || y < 0 {
            return;
        }
        let (lx, ly) = (x as usize, y as usize);
        if lx >= self.width() || ly >= self.height() {
            return;
        }
        let (px, py) = match self.orientation {
            Orientation::Portrait0 => (lx, ly),
            Orientation::Landscape90 => (self.phys_w - 1 - ly, lx),
            Orientation::Portrait180 => (self.phys_w - 1 - lx, self.phys_h - 1 - ly),
            Orientation::Landscape270 => (ly, self.phys_h - 1 - lx),
        };
        let off = (py * self.phys_w + px) * 2;
        self.fb[off..off + 2].copy_from_slice(&color.to_rgb565_le());
        self.mark_dirty_rows(py, py + 1);
    }

    /// Rectángulo relleno con clipping lógico + proyección O(1) al rectángulo físico + escritura x4 px.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Color) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = x.saturating_add(w).min(self.width() as i32).max(0) as usize;
        let y1 = y.saturating_add(h).min(self.height() as i32).max(0) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let (px0, px1, py0, py1) = match self.orientation {
            Orientation::Portrait0 => (x0, x1, y0, y1),
            Orientation::Landscape90 => (self.phys_w - y1, self.phys_w - y0, x0, x1),
            Orientation::Portrait180 => (
                self.phys_w - x1,
                self.phys_w - x0,
                self.phys_h - y1,
                self.phys_h - y0,
            ),
            Orientation::Landscape270 => (y0, y1, self.phys_h - x1, self.phys_h - x0),
        };

        let [lo, hi] = color.to_rgb565_le();
        let pat4 = [lo, hi, lo, hi, lo, hi, lo, hi];
        let pat1 = [lo, hi];
        let row_stride = self.phys_w * 2;
        for row in py0..py1 {
            let slice = &mut self.fb[row * row_stride + px0 * 2..row * row_stride + px1 * 2];
            let mut chunks = slice.chunks_exact_mut(8);
            for c4 in &mut chunks {
                c4.copy_from_slice(&pat4);
            }
            for c1 in chunks.into_remainder().chunks_exact_mut(2) {
                c1.copy_from_slice(&pat1);
            }
        }
        self.mark_dirty_rows(py0, py1);
    }

    /// Marco rectangular de grosor `t` píxeles.
    pub fn draw_rect(&mut self, x: i32, y: i32, w: i32, h: i32, t: i32, color: Color) {
        if w <= 0 || h <= 0 || t <= 0 {
            return;
        }
        self.fill_rect(x, y, w, t, color);                     // Arriba
        self.fill_rect(x, y + h - t, w, t, color);             // Abajo
        self.fill_rect(x, y + t, t, h - 2 * t, color);         // Izquierda
        self.fill_rect(x + w - t, y + t, t, h - 2 * t, color); // Derecha
    }

    /// Línea entera con el algoritmo de Bresenham (sin punto flotante).
    pub fn draw_line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: Color) {
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;

        loop {
            self.put_pixel(x0, y0, color);
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    /// Círculo relleno trazando tramos horizontales por cada fila (entero puro).
    pub fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, color: Color) {
        if r <= 0 {
            return;
        }
        let r2 = r * r;
        for dy in -r..=r {
            let mut dx = 0;
            while (dx + 1) * (dx + 1) + dy * dy <= r2 {
                dx += 1;
            }
            self.fill_rect(cx - dx, cy + dy, 2 * dx + 1, 1, color);
        }
    }

    /// Dibuja un carácter 8x8 escalado por `scale`. Si `bg` es `Some`, limpia el fondo de la celda.
    pub fn draw_char(
        &mut self,
        x: i32,
        y: i32,
        ch: char,
        scale: i32,
        fg: Color,
        bg: Option<Color>,
    ) {
        if scale <= 0 {
            return;
        }
        let rows = font::glyph(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            let py = y + (ry as i32) * scale;
            for rx in 0..8 {
                let px = x + (rx as i32) * scale;
                if (bits & (0x80 >> rx)) != 0 {
                    self.fill_rect(px, py, scale, scale, fg);
                } else if let Some(bg_col) = bg {
                    self.fill_rect(px, py, scale, scale, bg_col);
                }
            }
        }
    }

    /// Dibuja texto con word-wrap y clipping dentro de `bounds` (respeta los márgenes del container).
    pub fn draw_text_in(
        &mut self,
        bounds: Rect,
        text: &str,
        scale: i32,
        fg: Color,
        bg: Option<Color>,
    ) {
        let mut w = self.text_in(bounds, scale, fg, bg);
        let _ = fmt::Write::write_str(&mut w, text);
    }

    /// Atajo que acota automáticamente el texto a los bordes visibles de la pantalla.
    pub fn draw_text(
        &mut self,
        x: i32,
        y: i32,
        text: &str,
        scale: i32,
        fg: Color,
        bg: Option<Color>,
    ) {
        let bounds = Rect::new(
            x,
            y,
            (self.width() as i32 - x).max(0),
            (self.height() as i32 - y).max(0),
        );
        self.draw_text_in(bounds, text, scale, fg, bg);
    }

    /// Devuelve un escritor `core::fmt::Write` acotado al rectángulo `bounds` (con word-wrap + clip).
    pub fn text_in<'b>(
        &'b mut self,
        bounds: Rect,
        scale: i32,
        fg: Color,
        bg: Option<Color>,
    ) -> TextWriter<'a, 'b> {
        TextWriter {
            canvas: self,
            bounds,
            x: bounds.x,
            y: bounds.y,
            scale: scale.max(1),
            fg,
            bg,
        }
    }

    pub fn orientation(&self) -> Orientation {
        self.orientation
    }

    /// Copia un sprite/bloque RGB565 (`w × h`, con `src_stride_px >= w`) en coordenadas lógicas
    /// `(dst_x, dst_y)`, respetando clipping y la rotación activa del lienzo.
    pub fn blit_rgb565(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        w: i32,
        h: i32,
        src: &[u16],
        src_stride_px: usize,
    ) {
        if w <= 0 || h <= 0 {
            return;
        }
        let stride = if src_stride_px == 0 {
            w as usize
        } else {
            src_stride_px
        };
        if stride < w as usize {
            return;
        }
        let lw = self.width() as i32;
        let lh = self.height() as i32;
        let x0 = dst_x.max(0);
        let y0 = dst_y.max(0);
        let x1 = (dst_x + w).min(lw);
        let y1 = (dst_y + h).min(lh);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let sx0 = (x0 - dst_x) as usize;
        let sy0 = (y0 - dst_y) as usize;
        let copy_w = (x1 - x0) as usize;
        let copy_h = (y1 - y0) as usize;
        let needed = (sy0 + copy_h - 1)
            .saturating_mul(stride)
            .saturating_add(sx0 + copy_w);
        if src.len() < needed {
            return;
        }

        if matches!(self.orientation, Orientation::Portrait0) {
            let py0 = y0 as usize;
            let py1 = y1 as usize;
            self.mark_dirty_rows(py0, py1);
            let px0 = x0 as usize;
            for row in 0..copy_h {
                let src_row = &src[(sy0 + row) * stride + sx0..(sy0 + row) * stride + sx0 + copy_w];
                let dst_off = ((py0 + row) * self.phys_w + px0) * 2;
                let dst_slice = &mut self.fb[dst_off..dst_off + copy_w * 2];
                for (i, &px) in src_row.iter().enumerate() {
                    let b = px.to_le_bytes();
                    dst_slice[i * 2] = b[0];
                    dst_slice[i * 2 + 1] = b[1];
                }
            }
            return;
        }

        for row in 0..copy_h {
            let src_row = &src[(sy0 + row) * stride + sx0..(sy0 + row) * stride + sx0 + copy_w];
            let ly = y0 + row as i32;
            for (col, &px) in src_row.iter().enumerate() {
                self.put_pixel(x0 + col as i32, ly, Color::from_rgb565(px));
            }
        }
    }

    /// Dibuja una imagen BGR888 escalada con aspect-fit y centrada (letterbox negro si sobra),
    /// convirtiendo al vuelo a RGB565 LE en el framebuffer.
    /// Recorre el framebuffer en orden físico `(py, px)` para maximizar localidad de caché PSRAM.
    pub fn blit_bgr_fit(&mut self, src_bgr: &[u8], src_w: usize, src_h: usize) {
        if src_w == 0
            || src_h == 0
            || src_bgr.len() < src_w.saturating_mul(src_h).saturating_mul(3)
        {
            return;
        }
        let cw = self.width();
        let ch = self.height();
        let (dst_w, dst_h) = if (cw as u64) * (src_h as u64) <= (ch as u64) * (src_w as u64) {
            let h = ((cw as u64) * (src_h as u64) / (src_w as u64)).max(1) as usize;
            (cw, h.min(ch))
        } else {
            let w = ((ch as u64) * (src_w as u64) / (src_h as u64)).max(1) as usize;
            (w.min(cw), ch)
        };
        let x0 = (cw - dst_w) / 2;
        let y0 = (ch - dst_h) / 2;
        let x1 = x0 + dst_w;
        let y1 = y0 + dst_h;

        if y0 > 0 {
            self.fill_rect(0, 0, cw as i32, y0 as i32, Color::BLACK);
        }
        if y1 < ch {
            self.fill_rect(0, y1 as i32, cw as i32, (ch - y1) as i32, Color::BLACK);
        }
        if x0 > 0 {
            self.fill_rect(0, y0 as i32, x0 as i32, dst_h as i32, Color::BLACK);
        }
        if x1 < cw {
            self.fill_rect(x1 as i32, y0 as i32, (cw - x1) as i32, dst_h as i32, Color::BLACK);
        }

        let (px0, px1, py0, py1) = match self.orientation {
            Orientation::Portrait0 => (x0, x1, y0, y1),
            Orientation::Landscape90 => (self.phys_w - y1, self.phys_w - y0, x0, x1),
            Orientation::Portrait180 => (
                self.phys_w - x1,
                self.phys_w - x0,
                self.phys_h - y1,
                self.phys_h - y0,
            ),
            Orientation::Landscape270 => (y0, y1, self.phys_h - x1, self.phys_h - x0),
        };

        #[inline(always)]
        fn bgr_to_565(b: u8, g: u8, r: u8) -> [u8; 2] {
            let px = (((r as u16) & 0xF8) << 8)
                | (((g as u16) & 0xFC) << 3)
                | ((b as u16) >> 3);
            px.to_le_bytes()
        }

        let step_x = (((src_w as u64) << 16) / (dst_w as u64)) as u32;
        let src_stride = src_w * 3;
        let dst_stride = self.phys_w * 2;

        match self.orientation {
            Orientation::Portrait0 => {
                for py in py0..py1 {
                    let sy = ((py - y0) as u64 * src_h as u64 / dst_h as u64) as usize;
                    let srow = &src_bgr[sy * src_stride..(sy + 1) * src_stride];
                    let drow = &mut self.fb[py * dst_stride + px0 * 2..py * dst_stride + px1 * 2];
                    let mut fx = 0u32;
                    for px_out in drow.chunks_exact_mut(2) {
                        let s = ((fx >> 16) as usize) * 3;
                        px_out.copy_from_slice(&bgr_to_565(srow[s], srow[s + 1], srow[s + 2]));
                        fx = fx.wrapping_add(step_x);
                    }
                }
            }
            Orientation::Portrait180 => {
                let fx_start = ((dst_w - 1) as u32).wrapping_mul(step_x);
                for py in py0..py1 {
                    let ly = self.phys_h - 1 - py;
                    let sy = ((ly - y0) as u64 * src_h as u64 / dst_h as u64) as usize;
                    let srow = &src_bgr[sy * src_stride..(sy + 1) * src_stride];
                    let drow = &mut self.fb[py * dst_stride + px0 * 2..py * dst_stride + px1 * 2];
                    let mut fx = fx_start;
                    for px_out in drow.chunks_exact_mut(2) {
                        let s = ((fx >> 16) as usize) * 3;
                        px_out.copy_from_slice(&bgr_to_565(srow[s], srow[s + 1], srow[s + 2]));
                        fx = fx.wrapping_sub(step_x);
                    }
                }
            }
            Orientation::Landscape90 => {
                const TILE: usize = 16;
                let mut tile = [0u8; TILE * TILE * 2];
                let mut sy_lut = [0usize; TILE];
                let mut sx3_lut = [0usize; TILE];

                let mut by = 0;
                while by < dst_h {
                    let th = (dst_h - by).min(TILE);
                    for ty in 0..th {
                        sy_lut[ty] = if dst_h == src_h {
                            by + ty
                        } else {
                            ((by + ty) as u64 * src_h as u64 / dst_h as u64) as usize
                        };
                    }
                    let px_start = self.phys_w - (y0 + by + th);

                    let mut bx = 0;
                    while bx < dst_w {
                        let tw = (dst_w - bx).min(TILE);
                        for tx in 0..tw {
                            let sx = if dst_w == src_w {
                                bx + tx
                            } else {
                                ((bx + tx) as u64 * src_w as u64 / dst_w as u64) as usize
                            };
                            sx3_lut[tx] = sx * 3;
                        }

                        for ty in 0..th {
                            let row_off = sy_lut[ty] * src_stride;
                            let rev_ty = th - 1 - ty;
                            for tx in 0..tw {
                                let s = row_off + sx3_lut[tx];
                                let d = (tx * TILE + rev_ty) * 2;
                                let p = bgr_to_565(src_bgr[s], src_bgr[s + 1], src_bgr[s + 2]);
                                tile[d] = p[0];
                                tile[d + 1] = p[1];
                            }
                        }

                        let copy_bytes = th * 2;
                        for tx in 0..tw {
                            let py = x0 + bx + tx;
                            let d0 = py * dst_stride + px_start * 2;
                            let t0 = tx * (TILE * 2);
                            self.fb[d0..d0 + copy_bytes]
                                .copy_from_slice(&tile[t0..t0 + copy_bytes]);
                        }

                        bx += TILE;
                    }
                    by += TILE;
                }
            }
            Orientation::Landscape270 => {
                const TILE: usize = 16;
                let mut tile = [0u8; TILE * TILE * 2];
                let mut sy_lut = [0usize; TILE];
                let mut sx3_lut = [0usize; TILE];

                let mut by = 0;
                while by < dst_h {
                    let th = (dst_h - by).min(TILE);
                    for ty in 0..th {
                        sy_lut[ty] = if dst_h == src_h {
                            by + ty
                        } else {
                            ((by + ty) as u64 * src_h as u64 / dst_h as u64) as usize
                        };
                    }
                    let px_start = y0 + by;

                    let mut bx = 0;
                    while bx < dst_w {
                        let tw = (dst_w - bx).min(TILE);
                        for tx in 0..tw {
                            let sx = if dst_w == src_w {
                                bx + tx
                            } else {
                                ((bx + tx) as u64 * src_w as u64 / dst_w as u64) as usize
                            };
                            sx3_lut[tx] = sx * 3;
                        }

                        for ty in 0..th {
                            let row_off = sy_lut[ty] * src_stride;
                            for tx in 0..tw {
                                let s = row_off + sx3_lut[tx];
                                let d = (tx * TILE + ty) * 2;
                                let p = bgr_to_565(src_bgr[s], src_bgr[s + 1], src_bgr[s + 2]);
                                tile[d] = p[0];
                                tile[d + 1] = p[1];
                            }
                        }

                        let copy_bytes = th * 2;
                        for tx in 0..tw {
                            let py = self.phys_h - 1 - (x0 + bx + tx);
                            let d0 = py * dst_stride + px_start * 2;
                            let t0 = tx * (TILE * 2);
                            self.fb[d0..d0 + copy_bytes]
                                .copy_from_slice(&tile[t0..t0 + copy_bytes]);
                        }

                        bx += TILE;
                    }
                    by += TILE;
                }
            }
        }
        self.mark_dirty_rows(0, self.phys_h);
    }
}

pub struct TextWriter<'a, 'b> {
    canvas: &'b mut Canvas<'a>,
    bounds: Rect,
    x: i32,
    y: i32,
    scale: i32,
    fg: Color,
    bg: Option<Color>,
}

impl TextWriter<'_, '_> {
    fn newline(&mut self) {
        self.x = self.bounds.x;
        self.y += 10 * self.scale;
    }

    fn put_char_clipped(&mut self, ch: char) {
        let step_x = 8 * self.scale;
        let max_x = self.bounds.x + self.bounds.w;
        let max_y = self.bounds.y + self.bounds.h;

        if self.x + step_x > max_x {
            self.newline();
        }
        if self.y + 8 * self.scale > max_y {
            return;
        }
        self.canvas
            .draw_char(self.x, self.y, ch, self.scale, self.fg, self.bg);
        self.x += step_x;
    }
}

impl fmt::Write for TextWriter<'_, '_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let step_x = 8 * self.scale;
        let max_x = self.bounds.x + self.bounds.w;
        if self.bounds.w < step_x || self.bounds.h < 8 * self.scale {
            return Ok(());
        }

        let mut chars = s.chars().peekable();
        while let Some(&ch) = chars.peek() {
            if ch == '\n' {
                chars.next();
                self.newline();
                continue;
            }
            if ch == ' ' {
                chars.next();
                // Evitar espacio colgando al comienzo de una línea recién envuelta
                if self.x > self.bounds.x {
                    if self.x + step_x <= max_x {
                        self.put_char_clipped(' ');
                    } else {
                        self.newline();
                    }
                }
                continue;
            }

            // Medir la siguiente palabra sin allocar (clone del iterador es O(1) en stack)
            let word_chars = chars
                .clone()
                .take_while(|&c| c != ' ' && c != '\n')
                .count() as i32;
            let word_w = word_chars * step_x;

            if self.x > self.bounds.x && self.x + word_w > max_x {
                self.newline();
            }

            for _ in 0..word_chars {
                if let Some(c) = chars.next() {
                    self.put_char_clipped(c);
                }
            }
        }
        Ok(())
    }
}