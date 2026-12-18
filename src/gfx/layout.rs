use super::{Canvas, Color};

/// Contenedor rectangular lógico (coordenadas en píxeles respecto a la orientación activa).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[allow(dead_code)]
impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn is_landscape(self) -> bool {
        self.w > self.h
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// Devuelve el rectángulo interior aplicando padding `pad` en los 4 lados.
    pub const fn inset(self, pad: i32) -> Self {
        let w = self.w - 2 * pad;
        let h = self.h - 2 * pad;
        Self {
            x: self.x + pad,
            y: self.y + pad,
            w: if w > 0 { w } else { 0 },
            h: if h > 0 { h } else { 0 },
        }
    }

    /// Corta una franja superior de alto `h` con separación `gap`: devuelve `(arriba, resto)`.
    pub const fn split_top(self, h: i32, gap: i32) -> (Self, Self) {
        let top_h = if h < self.h { h } else { self.h };
        let used = top_h + gap;
        let rest_h = self.h - used;
        (
            Self::new(self.x, self.y, self.w, if top_h > 0 { top_h } else { 0 }),
            Self::new(
                self.x,
                self.y + used,
                self.w,
                if rest_h > 0 { rest_h } else { 0 },
            ),
        )
    }

    /// Corta una columna izquierda de ancho `w` con separación `gap`: devuelve `(izq, resto)`.
    pub const fn split_left(self, w: i32, gap: i32) -> (Self, Self) {
        let left_w = if w < self.w { w } else { self.w };
        let used = left_w + gap;
        let rest_w = self.w - used;
        (
            Self::new(self.x, self.y, if left_w > 0 { left_w } else { 0 }, self.h),
            Self::new(
                self.x + used,
                self.y,
                if rest_w > 0 { rest_w } else { 0 },
                self.h,
            ),
        )
    }

    /// Divide en `N` columnas iguales en el stack (const generics, zero-alloc).
    pub fn split_h<const N: usize>(self, gap: i32) -> [Self; N] {
        let mut out = [Self::new(0, 0, 0, 0); N];
        if N == 0 {
            return out;
        }
        let total_gap = gap * (N as i32 - 1);
        let col_w = ((self.w - total_gap) / (N as i32)).max(0);
        for (i, slot) in out.iter_mut().enumerate() {
            let x = self.x + (i as i32) * (col_w + gap);
            let w = if i + 1 == N {
                (self.x + self.w - x).max(0)
            } else {
                col_w
            };
            *slot = Self::new(x, self.y, w, self.h);
        }
        out
    }

    /// Divide en `N` filas iguales en el stack (const generics, zero-alloc).
    pub fn split_v<const N: usize>(self, gap: i32) -> [Self; N] {
        let mut out = [Self::new(0, 0, 0, 0); N];
        if N == 0 {
            return out;
        }
        let total_gap = gap * (N as i32 - 1);
        let row_h = ((self.h - total_gap) / (N as i32)).max(0);
        for (i, slot) in out.iter_mut().enumerate() {
            let y = self.y + (i as i32) * (row_h + gap);
            let h = if i + 1 == N {
                (self.y + self.h - y).max(0)
            } else {
                row_h
            };
            *slot = Self::new(self.x, y, self.w, h);
        }
        out
    }
}

/// Dibuja un container tipo tarjeta con padding `pad` y devuelve su área interior `body`.
pub fn draw_card(
    canvas: &mut Canvas<'_>,
    rect: Rect,
    pad: i32,
    title: &str,
    accent: Color,
) -> Rect {
    canvas.fill_rect(rect.x, rect.y, rect.w, rect.h, Color::PANEL);
    canvas.draw_rect(rect.x, rect.y, rect.w, rect.h, 2, Color::BORDER);
    canvas.fill_rect(rect.x + 2, rect.y + 2, (rect.w - 4).max(0), 4, accent);

    let content = rect.inset(pad);
    let (title_bar, body) = content.split_top(22, 10);
    canvas.draw_text_in(title_bar, title, 2, accent, None);
    body
}