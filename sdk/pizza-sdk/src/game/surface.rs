//! Superficies offscreen RGB565 y paleteadas 8-bit, sprites, tilemaps y 2.5D/3D (`pizza_game_surface.h`).

use super::math::{FX_SHIFT, Fx16, fx_div, fx_from_int};

pub const FLIP_NONE: u32 = 0;
pub const FLIP_H: u32 = 1;
pub const FLIP_V: u32 = 2;
pub const SPR_ALPHA50: u32 = 4;
pub const COLORKEY_NONE: u32 = 0x1_0000;

#[inline]
pub const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    (((r as u16) & 0xF8) << 8) | (((g as u16) & 0xFC) << 3) | ((b as u16) >> 3)
}

#[inline]
pub const fn rgb565_blend50(a: u16, b: u16) -> u16 {
    ((((a & 0xF7DE) as u32) + ((b & 0xF7DE) as u32)) >> 1) as u16
}

#[inline]
pub const fn rgb565_shade(c: u16, shade: u32) -> u16 {
    if shade >= 31 {
        return c;
    }
    if shade == 0 {
        return 0;
    }
    let r = (((c >> 11) as u32) * shade) >> 5;
    let g = ((((c >> 5) & 0x3F) as u32) * shade) >> 5;
    let b = (((c & 0x1F) as u32) * shade) >> 5;
    ((r << 11) | (g << 5) | b) as u16
}

#[derive(Clone, Copy)]
pub struct Palette256 {
    pub entries: [u16; 256],
}

impl Palette256 {
    pub const fn new() -> Self {
        Self { entries: [0; 256] }
    }

    pub fn set_rgb888(&mut self, rgb768: &[u8]) {
        let n = (rgb768.len() / 3).min(256);
        for i in 0..n {
            self.entries[i] = rgb565(rgb768[i * 3], rgb768[i * 3 + 1], rgb768[i * 3 + 2]);
        }
    }

    pub fn set_rgb888_tinted(&mut self, rgb768: &[u8], tr: u8, tg: u8, tb: u8, alpha: u8) {
        let n = (rgb768.len() / 3).min(256);
        let a = alpha as u32;
        let inv = 255 - a;
        for i in 0..n {
            let r = ((rgb768[i * 3] as u32 * inv + tr as u32 * a) / 255) as u8;
            let g = ((rgb768[i * 3 + 1] as u32 * inv + tg as u32 * a) / 255) as u8;
            let b = ((rgb768[i * 3 + 2] as u32 * inv + tb as u32 * a) / 255) as u8;
            self.entries[i] = rgb565(r, g, b);
        }
    }
}

#[derive(Clone, Copy)]
pub struct Sprite<'a> {
    pub pixels: &'a [u16],
    pub w: u16,
    pub h: u16,
    pub stride: u16,
    pub colorkey: u32,
}

#[derive(Clone, Copy)]
pub struct Tilemap<'a> {
    pub tiles: &'a [u8],
    pub map_w: u16,
    pub map_h: u16,
    pub atlas: &'a [u16],
    pub atlas_stride: u16,
    pub atlas_cols: u16,
    pub tile_w: u16,
    pub tile_h: u16,
    pub colorkey: u32,
}

pub struct GameSurface<'a> {
    pub pixels: &'a mut [u16],
    pub w: u16,
    pub h: u16,
    pub stride: u16,
}

impl<'a> GameSurface<'a> {
    pub fn new(pixels: &'a mut [u16], w: u16, h: u16, stride: u16) -> Self {
        let s = if stride >= w { stride } else { w };
        Self {
            pixels,
            w,
            h,
            stride: s,
        }
    }

    pub fn clear(&mut self, color: u16) {
        if self.stride == self.w {
            let total = (self.w as usize) * (self.h as usize);
            let n = total.min(self.pixels.len());
            self.pixels[..n].fill(color);
        } else {
            for y in 0..self.h as usize {
                let row = y * self.stride as usize;
                let end = (row + self.w as usize).min(self.pixels.len());
                if row < end {
                    self.pixels[row..end].fill(color);
                }
            }
        }
    }

    #[inline]
    pub fn put_px(&mut self, x: i32, y: i32, color: u16) {
        if x >= 0 && y >= 0 && (x as u16) < self.w && (y as u16) < self.h {
            let idx = (y as usize) * (self.stride as usize) + (x as usize);
            if idx < self.pixels.len() {
                self.pixels[idx] = color;
            }
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u16) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0).min(self.w as i32) as usize;
        let y0 = y.max(0).min(self.h as i32) as usize;
        let x1 = x.saturating_add(w).max(0).min(self.w as i32) as usize;
        let y1 = y.saturating_add(h).max(0).min(self.h as i32) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let st = self.stride as usize;
        for py in y0..y1 {
            let base = py * st;
            self.pixels[base + x0..base + x1].fill(color);
        }
    }

    pub fn fill_rect_alpha50(&mut self, x: i32, y: i32, w: i32, h: i32, color: u16) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0).min(self.w as i32) as usize;
        let y0 = y.max(0).min(self.h as i32) as usize;
        let x1 = x.saturating_add(w).max(0).min(self.w as i32) as usize;
        let y1 = y.saturating_add(h).max(0).min(self.h as i32) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let st = self.stride as usize;
        for py in y0..y1 {
            let row = &mut self.pixels[py * st + x0..py * st + x1];
            for px in row.iter_mut() {
                *px = rgb565_blend50(*px, color);
            }
        }
    }

    pub fn draw_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u16) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.fill_rect(x, y, w, 1, color);
        self.fill_rect(x, y + h - 1, w, 1, color);
        self.fill_rect(x, y, 1, h, color);
        self.fill_rect(x + w - 1, y, 1, h, color);
    }

    pub fn draw_line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: u16) {
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            self.put_px(x0, y0, color);
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = err * 2;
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

    pub fn blit_indexed8(
        &mut self,
        src: &[u8],
        src_w: u16,
        src_h: u16,
        src_stride: u16,
        pal: &Palette256,
    ) {
        let cw = src_w.min(self.w) as usize;
        let ch = src_h.min(self.h) as usize;
        let s_str = src_stride.max(src_w) as usize;
        let d_str = self.stride as usize;
        let lut = &pal.entries;
        for y in 0..ch {
            let s_off = y * s_str;
            let d_off = y * d_str;
            if s_off + cw > src.len() || d_off + cw > self.pixels.len() {
                break;
            }
            let srow = &src[s_off..s_off + cw];
            let drow = &mut self.pixels[d_off..d_off + cw];
            for x in 0..cw {
                drow[x] = lut[srow[x] as usize];
            }
        }
    }

    pub fn blit_sprite(&mut self, dx: i32, dy: i32, spr: &Sprite<'_>, flags: u32) {
        let x0 = dx.max(0).min(self.w as i32);
        let y0 = dy.max(0).min(self.h as i32);
        let x1 = dx.saturating_add(spr.w as i32).max(0).min(self.w as i32);
        let y1 = dy.saturating_add(spr.h as i32).max(0).min(self.h as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let flip_h = (flags & FLIP_H) != 0;
        let flip_v = (flags & FLIP_V) != 0;
        let alpha = (flags & SPR_ALPHA50) != 0;
        let s_str = spr.stride.max(spr.w) as usize;
        let d_str = self.stride as usize;
        for py in y0..y1 {
            let sy = if flip_v {
                (spr.h as i32 - 1 - (py - dy)) as usize
            } else {
                (py - dy) as usize
            };
            let srow_off = sy * s_str;
            let drow_off = (py as usize) * d_str;
            for px in x0..x1 {
                let sx = if flip_h {
                    (spr.w as i32 - 1 - (px - dx)) as usize
                } else {
                    (px - dx) as usize
                };
                let c = spr.pixels[srow_off + sx];
                if (c as u32) == spr.colorkey {
                    continue;
                }
                let dst_idx = drow_off + px as usize;
                self.pixels[dst_idx] = if alpha {
                    rgb565_blend50(self.pixels[dst_idx], c)
                } else {
                    c
                };
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn blit_sprite_scaled_z(
        &mut self,
        zbuf_cols: Option<&[Fx16]>,
        dx: i32,
        dy: i32,
        dw: i32,
        dh: i32,
        spr: &Sprite<'_>,
        z_depth: Fx16,
        shade: u32,
    ) {
        if dw <= 0 || dh <= 0 {
            return;
        }
        let x0 = dx.max(0).min(self.w as i32);
        let y0 = dy.max(0).min(self.h as i32);
        let x1 = dx.saturating_add(dw).max(0).min(self.w as i32);
        let y1 = dy.saturating_add(dh).max(0).min(self.h as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let s_str = spr.stride.max(spr.w) as usize;
        let d_str = self.stride as usize;
        for px in x0..x1 {
            if let Some(zb) = zbuf_cols {
                if (px as usize) < zb.len() && z_depth >= zb[px as usize] {
                    continue;
                }
            }
            let sx = (((px - dx) as usize) * (spr.w as usize)) / (dw as usize);
            for py in y0..y1 {
                let sy = (((py - dy) as usize) * (spr.h as usize)) / (dh as usize);
                let c = spr.pixels[sy * s_str + sx];
                if (c as u32) == spr.colorkey {
                    continue;
                }
                self.pixels[(py as usize) * d_str + (px as usize)] = rgb565_shade(c, shade);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_tex_column(
        &mut self,
        x: i32,
        y_top: i32,
        y_bot: i32,
        tex: &[u16],
        tex_w: u16,
        tex_h: u16,
        u: u16,
        shade: u32,
    ) {
        if x < 0 || (x as u16) >= self.w || tex_w == 0 || tex_h == 0 {
            return;
        }
        let col_h = y_bot - y_top;
        if col_h <= 0 {
            return;
        }
        let cy0 = y_top.max(0);
        let cy1 = y_bot.min(self.h as i32);
        if cy0 >= cy1 {
            return;
        }
        let v_step = fx_div(fx_from_int(tex_h as i32), fx_from_int(col_h));
        let mut v = (cy0 - y_top).wrapping_mul(v_step);
        let uu = (u % tex_w) as usize;
        let tw = tex_w as usize;
        let th = tex_h as usize;
        let st = self.stride as usize;
        for y in cy0..cy1 {
            let vv = ((v >> FX_SHIFT).max(0) as usize).min(th - 1);
            self.pixels[(y as usize) * st + (x as usize)] = rgb565_shade(tex[vv * tw + uu], shade);
            v = v.wrapping_add(v_step);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_tex_span(
        &mut self,
        y: i32,
        mut x0: i32,
        mut x1: i32,
        mut u: Fx16,
        mut v: Fx16,
        du: Fx16,
        dv: Fx16,
        tex: &[u16],
        mask_w: u32,
        mask_h: u32,
        shift_w: u32,
        shade: u32,
    ) {
        if y < 0 || (y as u16) >= self.h {
            return;
        }
        if x0 < 0 {
            u = u.wrapping_add(du.wrapping_mul(-x0));
            v = v.wrapping_add(dv.wrapping_mul(-x0));
            x0 = 0;
        }
        if x1 > self.w as i32 {
            x1 = self.w as i32;
        }
        if x0 >= x1 {
            return;
        }
        let base = (y as usize) * (self.stride as usize);
        for x in x0..x1 {
            let tu = ((u >> FX_SHIFT) as u32) & mask_w;
            let tv = ((v >> FX_SHIFT) as u32) & mask_h;
            let idx = ((tv << shift_w) | tu) as usize;
            self.pixels[base + x as usize] = rgb565_shade(tex[idx], shade);
            u = u.wrapping_add(du);
            v = v.wrapping_add(dv);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fill_triangle(
        &mut self,
        mut x0: i32,
        mut y0: i32,
        mut x1: i32,
        mut y1: i32,
        mut x2: i32,
        mut y2: i32,
        color: u16,
    ) {
        if y0 > y1 {
            core::mem::swap(&mut y0, &mut y1);
            core::mem::swap(&mut x0, &mut x1);
        }
        if y1 > y2 {
            core::mem::swap(&mut y1, &mut y2);
            core::mem::swap(&mut x1, &mut x2);
        }
        if y0 > y1 {
            core::mem::swap(&mut y0, &mut y1);
            core::mem::swap(&mut x0, &mut x1);
        }
        if y0 == y2 {
            return;
        }
        let total_h = y2 - y0;
        let st = self.stride as usize;
        for y in y0..=y2 {
            if y < 0 || (y as u16) >= self.h {
                continue;
            }
            let second = y > y1 || y1 == y0;
            let seg_h = if second { y2 - y1 } else { y1 - y0 };
            if seg_h == 0 {
                continue;
            }
            let mut xa = x0 + ((x2 - x0) * (y - y0)) / total_h;
            let mut xb = if second {
                x1 + ((x2 - x1) * (y - y1)) / seg_h
            } else {
                x0 + ((x1 - x0) * (y - y0)) / seg_h
            };
            if xa > xb {
                core::mem::swap(&mut xa, &mut xb);
            }
            xa = xa.max(0);
            xb = xb.min(self.w as i32 - 1);
            if xa <= xb {
                let base = (y as usize) * st;
                self.pixels[base + xa as usize..=base + xb as usize].fill(color);
            }
        }
    }

    pub fn draw_text(&mut self, x: i32, mut y: i32, s: &str, scale: i32, color: u16) {
        if scale <= 0 {
            return;
        }
        let mut cx = x;
        for b in s.bytes() {
            if b == b'\n' {
                cx = x;
                y += 6 * scale;
                continue;
            }
            let bits = glyph3x5(b);
            for row in 0..5i32 {
                for col in 0..3i32 {
                    let bit = 14 - (row * 3 + col);
                    if (bits & (1u16 << bit)) != 0 {
                        self.fill_rect(cx + col * scale, y + row * scale, scale, scale, color);
                    }
                }
            }
            cx += 4 * scale;
        }
    }
}

const fn glyph3x5(mut b: u8) -> u16 {
    if b >= b'a' && b <= b'z' {
        b -= 32;
    }
    match b {
        b'0' => 0x7B6F, b'1' => 0x2492, b'2' => 0x73E7, b'3' => 0x72CF, b'4' => 0x5BC9,
        b'5' => 0x79CF, b'6' => 0x79EF, b'7' => 0x7249, b'8' => 0x7BEF, b'9' => 0x7BCF,
        b'A' => 0x2BED, b'B' => 0x6BE6, b'C' => 0x7927, b'D' => 0x6B6E, b'E' => 0x79E7,
        b'F' => 0x79E4, b'G' => 0x796F, b'H' => 0x5BED, b'I' => 0x7497, b'J' => 0x326E,
        b'K' => 0x5B6D, b'L' => 0x4927, b'M' => 0x5FED, b'N' => 0x7B6D, b'O' => 0x7B6F,
        b'P' => 0x7BE4, b'Q' => 0x7B6B, b'R' => 0x7BAD, b'S' => 0x79CF, b'T' => 0x7492,
        b'U' => 0x5B6F, b'V' => 0x5B6A, b'W' => 0x5B7D, b'X' => 0x5AAD, b'Y' => 0x5AA2,
        b'Z' => 0x72A7, b':' => 0x0410, b'-' => 0x01C0, b'+' => 0x05D0, b'/' => 0x12A4,
        b'.' => 0x0002, b'%' => 0x52A5, b'!' => 0x2482,
        _ => 0,
    }
}
