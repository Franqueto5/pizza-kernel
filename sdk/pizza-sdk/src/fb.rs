//! Primitivas 2D RGB565 sobre `AppSurface`, clipping 2D, dirty rect y utilidades freestanding.
//!
//! Espejo 1-a-1 de las primitivas gráficas y utilidades de `sdk/pizza_helpers.h` y
//! `sdk/pizza_contracts.h`, sin heap y sin aritmética de 64 bits.

use core::fmt;

use crate::ffi::{AppSurface, ORIENT_90, ORIENT_270};
use crate::{Display, Result};

/// Ventana de recorte 2D (`[x0..x1) × [y0..y1)`), equivalente a `PizzaClipRect`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl ClipRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x0: x,
            y0: y,
            x1: if w > 0 { x + w } else { x },
            y1: if h > 0 { y + h } else { y },
        }
    }

    #[inline]
    pub const fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
}

/// Acumulador de región sucia 2D (bounding box), equivalente a `PizzaDirtyRect`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub dirty: bool,
}

impl DirtyRect {
    pub const fn empty() -> Self {
        Self {
            x0: 0,
            y0: 0,
            x1: 0,
            y1: 0,
            dirty: false,
        }
    }

    pub fn reset(&mut self) {
        self.x0 = 0;
        self.y0 = 0;
        self.x1 = 0;
        self.y1 = 0;
        self.dirty = false;
    }

    pub fn add(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let nx0 = x.max(0);
        let ny0 = y.max(0);
        let nx1 = x + w;
        let ny1 = y + h;
        if nx1 <= nx0 || ny1 <= ny0 {
            return;
        }
        if !self.dirty {
            self.x0 = nx0;
            self.y0 = ny0;
            self.x1 = nx1;
            self.y1 = ny1;
            self.dirty = true;
        } else {
            if nx0 < self.x0 {
                self.x0 = nx0;
            }
            if ny0 < self.y0 {
                self.y0 = ny0;
            }
            if nx1 > self.x1 {
                self.x1 = nx1;
            }
            if ny1 > self.y1 {
                self.y1 = ny1;
            }
        }
    }

    /// Envía la región sucia al display (vía `present_rect` v2 acelerado por PPA o fallback v1).
    pub fn flush(&mut self, disp: &Display, surf: &AppSurface) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let x = self.x0;
        let y = self.y0;
        let w = self.x1 - self.x0;
        let h = self.y1 - self.y0;
        self.reset();
        present_rect_compat(disp, surf, x, y, w, h)
    }
}

/// Presenta un rectángulo lógico usando `IFACE_DISPLAY` v2 (`present_rect`) con fallback seguro v1.
pub fn present_rect_compat(
    disp: &Display,
    surf: &AppSurface,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> Result<()> {
    if w <= 0 || h <= 0 {
        return Ok(());
    }
    if disp.version() >= 2 {
        return disp.present_rect(x, y, w, h);
    }
    // Fallback v1: en Landscape (90°/270°) el rango lineal no es contiguo -> presentar todo
    if surf.orientation == ORIENT_90 || surf.orientation == ORIENT_270 {
        return disp.present(0, 0);
    }
    let sh = surf.height as i32;
    let y0 = y.clamp(0, sh);
    let y1 = (y + h).clamp(0, sh);
    if y1 <= y0 {
        return Ok(());
    }
    let row_bytes = (surf.stride_px as u32) * 2;
    let off = (y0 as u32) * row_bytes;
    let len = ((y1 - y0) as u32) * row_bytes;
    disp.present(off, len)
}

/// Ancho lógico de `AppSurface` considerando orientación actual.
#[inline]
pub const fn fb_width(s: &AppSurface) -> i32 {
    if s.orientation == ORIENT_90 || s.orientation == ORIENT_270 {
        s.height as i32
    } else {
        s.width as i32
    }
}

/// Alto lógico de `AppSurface` considerando orientación actual.
#[inline]
pub const fn fb_height(s: &AppSurface) -> i32 {
    if s.orientation == ORIENT_90 || s.orientation == ORIENT_270 {
        s.width as i32
    } else {
        s.height as i32
    }
}

/// Escribe un píxel RGB565 en coordenadas lógicas rotadas sobre `AppSurface`.
#[inline]
pub fn put_pixel(s: &AppSurface, x: i32, y: i32, color: u16) {
    if s.fb_ptr.is_null() || x < 0 || y < 0 {
        return;
    }
    let lw = fb_width(s);
    let lh = fb_height(s);
    if x >= lw || y >= lh {
        return;
    }
    let (px, py) = match s.orientation {
        1 => (s.width as i32 - 1 - y, x),
        2 => (s.width as i32 - 1 - x, s.height as i32 - 1 - y),
        3 => (y, s.height as i32 - 1 - x),
        _ => (x, y),
    };
    let idx = (py as usize) * (s.stride_px as usize) + (px as usize);
    unsafe {
        *s.fb_ptr.add(idx) = color;
    }
}

/// Rellena un rectángulo sólido RGB565 en coordenadas lógicas.
pub fn fill_rect(s: &AppSurface, x: i32, y: i32, w: i32, h: i32, color: u16) {
    if s.fb_ptr.is_null() || w <= 0 || h <= 0 {
        return;
    }
    let lw = fb_width(s);
    let lh = fb_height(s);
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(lw);
    let y1 = (y + h).min(lh);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    if s.orientation == 0 {
        let stride = s.stride_px as usize;
        for cy in y0..y1 {
            let row = (cy as usize) * stride;
            for cx in x0..x1 {
                unsafe {
                    *s.fb_ptr.add(row + cx as usize) = color;
                }
            }
        }
    } else {
        for cy in y0..y1 {
            for cx in x0..x1 {
                put_pixel(s, cx, cy, color);
            }
        }
    }
}

/// Dibuja el contorno de 1 px de un rectángulo.
pub fn draw_rect(s: &AppSurface, x: i32, y: i32, w: i32, h: i32, color: u16) {
    if w <= 0 || h <= 0 {
        return;
    }
    fill_rect(s, x, y, w, 1, color);
    fill_rect(s, x, y + h - 1, w, 1, color);
    fill_rect(s, x, y, 1, h, color);
    fill_rect(s, x + w - 1, y, 1, h, color);
}

/// Línea Bresenham de 1 px.
pub fn draw_line(s: &AppSurface, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: u16) {
    let dx = (x1 - x0).abs();
    let dy = (y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx - dy;
    loop {
        put_pixel(s, x0, y0, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = err * 2;
        if e2 > -dy {
            err -= dy;
            x0 += sx;
        }
        if e2 < dx {
            err += dx;
            y0 += sy;
        }
    }
}

/// Línea horizontal discontinua (ideal para grillas de gráficos).
pub fn draw_hline_dashed(
    s: &AppSurface,
    x: i32,
    y: i32,
    w: i32,
    dash_on: i32,
    dash_off: i32,
    color: u16,
) {
    if s.fb_ptr.is_null() || w <= 0 || dash_on <= 0 {
        return;
    }
    if dash_off <= 0 {
        fill_rect(s, x, y, w, 1, color);
        return;
    }
    let period = dash_on + dash_off;
    for i in 0..w {
        if (i % period) < dash_on {
            put_pixel(s, x + i, y, color);
        }
    }
}

/// Círculo relleno (algoritmo midpoint).
pub fn fill_circle(s: &AppSurface, cx: i32, cy: i32, r: i32, color: u16) {
    if s.fb_ptr.is_null() || r < 0 {
        return;
    }
    if r == 0 {
        put_pixel(s, cx, cy, color);
        return;
    }
    let mut x = r;
    let mut y = 0;
    let mut err = 1 - r;
    while x >= y {
        fill_rect(s, cx - x, cy + y, 2 * x + 1, 1, color);
        fill_rect(s, cx - x, cy - y, 2 * x + 1, 1, color);
        fill_rect(s, cx - y, cy + x, 2 * y + 1, 1, color);
        fill_rect(s, cx - y, cy - x, 2 * y + 1, 1, color);
        y += 1;
        if err < 0 {
            err += 2 * y + 1;
        } else {
            x -= 1;
            err += 2 * (y - x) + 1;
        }
    }
}

/// Contorno de círculo de 1 px (algoritmo midpoint).
pub fn draw_circle(s: &AppSurface, cx: i32, cy: i32, r: i32, color: u16) {
    if s.fb_ptr.is_null() || r < 0 {
        return;
    }
    if r == 0 {
        put_pixel(s, cx, cy, color);
        return;
    }
    let mut x = r;
    let mut y = 0;
    let mut err = 1 - r;
    while x >= y {
        put_pixel(s, cx + x, cy + y, color);
        put_pixel(s, cx - x, cy + y, color);
        put_pixel(s, cx + x, cy - y, color);
        put_pixel(s, cx - x, cy - y, color);
        put_pixel(s, cx + y, cy + x, color);
        put_pixel(s, cx - y, cy + x, color);
        put_pixel(s, cx + y, cy - x, color);
        put_pixel(s, cx - y, cy - x, color);
        y += 1;
        if err < 0 {
            err += 2 * y + 1;
        } else {
            x -= 1;
            err += 2 * (y - x) + 1;
        }
    }
}

/// Línea con grosor configurable.
pub fn draw_line_thick(
    s: &AppSurface,
    mut x0: i32,
    mut y0: i32,
    x1: i32,
    y1: i32,
    thickness: i32,
    color: u16,
) {
    if s.fb_ptr.is_null() || thickness <= 0 {
        return;
    }
    if thickness == 1 {
        draw_line(s, x0, y0, x1, y1, color);
        return;
    }
    let dx = (x1 - x0).abs();
    let dy = (y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx - dy;
    let rad = thickness / 2;
    loop {
        if thickness <= 3 {
            fill_rect(s, x0 - rad, y0 - rad, thickness, thickness, color);
        } else {
            fill_circle(s, x0, y0, rad, color);
        }
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = err * 2;
        if e2 > -dy {
            err -= dy;
            x0 += sx;
        }
        if e2 < dx {
            err += dx;
            y0 += sy;
        }
    }
}

/// Rectángulo redondeado relleno.
pub fn fill_round_rect(s: &AppSurface, x: i32, y: i32, w: i32, h: i32, mut r: i32, color: u16) {
    if s.fb_ptr.is_null() || w <= 0 || h <= 0 {
        return;
    }
    if r <= 0 {
        fill_rect(s, x, y, w, h, color);
        return;
    }
    let max_r = w.min(h) / 2;
    if r > max_r {
        r = max_r;
    }
    if h > 2 * r {
        fill_rect(s, x, y + r, w, h - 2 * r, color);
    }
    let cx0 = x + r;
    let cx1 = x + w - 1 - r;
    let cy0 = y + r;
    let cy1 = y + h - 1 - r;
    let mut ox = r;
    let mut oy = 0;
    let mut err = 1 - r;
    while ox >= oy {
        let span_a = (cx1 - cx0) + 2 * ox + 1;
        let span_b = (cx1 - cx0) + 2 * oy + 1;
        fill_rect(s, cx0 - ox, cy0 - oy, span_a, 1, color);
        fill_rect(s, cx0 - ox, cy1 + oy, span_a, 1, color);
        fill_rect(s, cx0 - oy, cy0 - ox, span_b, 1, color);
        fill_rect(s, cx0 - oy, cy1 + ox, span_b, 1, color);
        oy += 1;
        if err < 0 {
            err += 2 * oy + 1;
        } else {
            ox -= 1;
            err += 2 * (oy - ox) + 1;
        }
    }
}

/// Contorno de 1 px de rectángulo redondeado.
pub fn draw_round_rect(s: &AppSurface, x: i32, y: i32, w: i32, h: i32, mut r: i32, color: u16) {
    if s.fb_ptr.is_null() || w <= 0 || h <= 0 {
        return;
    }
    if r <= 0 {
        draw_rect(s, x, y, w, h, color);
        return;
    }
    let max_r = w.min(h) / 2;
    if r > max_r {
        r = max_r;
    }
    if w > 2 * r {
        fill_rect(s, x + r, y, w - 2 * r, 1, color);
        fill_rect(s, x + r, y + h - 1, w - 2 * r, 1, color);
    }
    if h > 2 * r {
        fill_rect(s, x, y + r, 1, h - 2 * r, color);
        fill_rect(s, x + w - 1, y + r, 1, h - 2 * r, color);
    }
    let cx0 = x + r;
    let cx1 = x + w - 1 - r;
    let cy0 = y + r;
    let cy1 = y + h - 1 - r;
    let mut ox = r;
    let mut oy = 0;
    let mut err = 1 - r;
    while ox >= oy {
        put_pixel(s, cx0 - ox, cy0 - oy, color);
        put_pixel(s, cx1 + ox, cy0 - oy, color);
        put_pixel(s, cx0 - ox, cy1 + oy, color);
        put_pixel(s, cx1 + ox, cy1 + oy, color);
        put_pixel(s, cx0 - oy, cy0 - ox, color);
        put_pixel(s, cx1 + oy, cy0 - ox, color);
        put_pixel(s, cx0 - oy, cy1 + ox, color);
        put_pixel(s, cx1 + oy, cy1 + ox, color);
        oy += 1;
        if err < 0 {
            err += 2 * oy + 1;
        } else {
            ox -= 1;
            err += 2 * (oy - ox) + 1;
        }
    }
}

// ---- Primitivas con ClipRect ----

#[inline]
pub fn put_pixel_clipped(s: &AppSurface, clip: &ClipRect, x: i32, y: i32, color: u16) {
    if clip.contains(x, y) {
        put_pixel(s, x, y, color);
    }
}

pub fn fill_rect_clipped(
    s: &AppSurface,
    clip: &ClipRect,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: u16,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let x0 = x.max(clip.x0);
    let y0 = y.max(clip.y0);
    let x1 = (x + w).min(clip.x1);
    let y1 = (y + h).min(clip.y1);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    fill_rect(s, x0, y0, x1 - x0, y1 - y0, color);
}

pub fn draw_line_clipped(
    s: &AppSurface,
    clip: &ClipRect,
    mut x0: i32,
    mut y0: i32,
    x1: i32,
    y1: i32,
    color: u16,
) {
    let dx = (x1 - x0).abs();
    let dy = (y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx - dy;
    loop {
        put_pixel_clipped(s, clip, x0, y0, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = err * 2;
        if e2 > -dy {
            err -= dy;
            x0 += sx;
        }
        if e2 < dx {
            err += dx;
            y0 += sy;
        }
    }
}

pub fn draw_line_thick_clipped(
    s: &AppSurface,
    clip: &ClipRect,
    mut x0: i32,
    mut y0: i32,
    x1: i32,
    y1: i32,
    thickness: i32,
    color: u16,
) {
    if s.fb_ptr.is_null() || thickness <= 0 {
        return;
    }
    if thickness == 1 {
        draw_line_clipped(s, clip, x0, y0, x1, y1, color);
        return;
    }
    let dx = (x1 - x0).abs();
    let dy = (y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx - dy;
    let rad = thickness / 2;
    loop {
        fill_rect_clipped(s, clip, x0 - rad, y0 - rad, thickness, thickness, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = err * 2;
        if e2 > -dy {
            err -= dy;
            x0 += sx;
        }
        if e2 < dx {
            err += dx;
            y0 += sy;
        }
    }
}

// ---- Builder de strings sin heap (`StrBuf`) + utilidades UTF-8 / punto fijo ----

/// Buffer de texto acotado sin heap con protección contra cortes UTF-8, espejo de `PizzaStrBuf`.
#[derive(Clone, Copy)]
pub struct StrBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
    truncated: bool,
}

impl<const N: usize> StrBuf<N> {
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
            truncated: false,
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.truncated = false;
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    pub fn set(&mut self, s: &str) {
        self.clear();
        self.push_str(s);
    }

    pub fn push_str(&mut self, s: &str) {
        for ch in s.chars() {
            let mut tmp = [0u8; 4];
            let encoded = ch.encode_utf8(&mut tmp).as_bytes();
            if self.len + encoded.len() > N {
                self.truncated = true;
                break;
            }
            self.buf[self.len..self.len + encoded.len()].copy_from_slice(encoded);
            self.len += encoded.len();
        }
    }

    pub fn push_char(&mut self, ch: char) -> bool {
        let mut tmp = [0u8; 4];
        let encoded = ch.encode_utf8(&mut tmp).as_bytes();
        if self.len + encoded.len() > N {
            self.truncated = true;
            return false;
        }
        self.buf[self.len..self.len + encoded.len()].copy_from_slice(encoded);
        self.len += encoded.len();
        true
    }

    pub fn pop_char(&mut self) -> bool {
        if self.len == 0 {
            return false;
        }
        while self.len > 0 {
            self.len -= 1;
            if (self.buf[self.len] & 0xC0) != 0x80 {
                break;
            }
        }
        true
    }

    pub fn push_u32(&mut self, mut v: u32) {
        let mut tmp = [0u8; 10];
        let mut n = 0usize;
        if v == 0 {
            let _ = self.push_char('0');
            return;
        }
        while v > 0 {
            tmp[n] = b'0' + (v % 10) as u8;
            v /= 10;
            n += 1;
        }
        while n > 0 {
            n -= 1;
            let _ = self.push_char(tmp[n] as char);
        }
    }

    pub fn push_u2(&mut self, v: u32) {
        let _ = self.push_char((b'0' + ((v / 10) % 10) as u8) as char);
        let _ = self.push_char((b'0' + (v % 10) as u8) as char);
    }

    pub fn push_i32(&mut self, v: i32) {
        let mag = if v < 0 {
            let _ = self.push_char('-');
            (-(v + 1)) as u32 + 1
        } else {
            v as u32
        };
        self.push_u32(mag);
    }

    /// Formatea valor entero escalado en 32 bits: `val=-42, scale=100, decimals=2` -> `"-0.42"`.
    pub fn push_fixed(&mut self, val: i32, scale: u32, mut decimals: u8) {
        if scale == 0 {
            return;
        }
        let mag = if val < 0 {
            let _ = self.push_char('-');
            (-(val + 1)) as u32 + 1
        } else {
            val as u32
        };
        let whole = mag / scale;
        let mut frac = mag % scale;
        self.push_u32(whole);
        if decimals > 0 {
            if decimals > 9 {
                decimals = 9;
            }
            let _ = self.push_char('.');
            let mut fbuf = [b'0'; 9];
            let mut d = decimals as usize;
            while d > 0 {
                d -= 1;
                fbuf[d] = b'0' + (frac % 10) as u8;
                frac /= 10;
            }
            for b in &fbuf[..decimals as usize] {
                let _ = self.push_char(*b as char);
            }
        }
    }

    pub fn push_ipv4(&mut self, ip: [u8; 4]) {
        for (i, &octet) in ip.iter().enumerate() {
            if i > 0 {
                let _ = self.push_char('.');
            }
            self.push_u32(octet as u32);
        }
    }
}

impl<const N: usize> fmt::Write for StrBuf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.push_str(s);
        Ok(())
    }
}

/// CRC32 IEEE 802.3 sin tabla (espejo de `pizza_crc32`).
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}
