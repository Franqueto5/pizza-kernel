//! Paletas de colores RGB565 y roles semánticos para `/bin` (espejo de `sdk/ui/pizza_theme.h`).

use super::board::{GAP_MD, PAD_MD, PAD_SM, RADIUS_MD, RADIUS_SM};

/// Convierte RGB888 a RGB565 en tiempo de compilación.
#[inline]
pub const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    (((r as u16) & 0xF8) << 8) | (((g as u16) & 0xFC) << 3) | ((b as u16) >> 3)
}

/// Extrae componentes RGB888 desde un color RGB565.
#[inline]
pub const fn rgb565_to_rgb888(c: u16) -> (u8, u8, u8) {
    let r = (((c >> 11) & 0x1F) << 3) as u8;
    let g = (((c >> 5) & 0x3F) << 2) as u8;
    let b = ((c & 0x1F) << 3) as u8;
    (r, g, b)
}

pub const COL_BLACK: u16 = rgb565(0, 0, 0);
pub const COL_WHITE: u16 = rgb565(255, 255, 255);
pub const COL_RED: u16 = rgb565(235, 68, 76);
pub const COL_GREEN: u16 = rgb565(48, 209, 118);
pub const COL_BLUE: u16 = rgb565(56, 146, 255);
pub const COL_CYAN: u16 = rgb565(34, 211, 238);
pub const COL_YELLOW: u16 = rgb565(250, 204, 21);
pub const COL_AMBER: u16 = rgb565(245, 158, 11);
pub const COL_MAGENTA: u16 = rgb565(236, 72, 153);
pub const COL_SLATE: u16 = rgb565(100, 116, 139);

/// Mezcla dos colores RGB565 con `alpha` en `[0..=255]` (`0 = c0`, `255 = c1`).
#[inline]
pub const fn color_blend(c0: u16, c1: u16, alpha: u8) -> u16 {
    let a = alpha as u32;
    let inv = 255 - a;
    let r0 = ((c0 >> 11) & 0x1F) as u32;
    let g0 = ((c0 >> 5) & 0x3F) as u32;
    let b0 = (c0 & 0x1F) as u32;
    let r1 = ((c1 >> 11) & 0x1F) as u32;
    let g1 = ((c1 >> 5) & 0x3F) as u32;
    let b1 = (c1 & 0x1F) as u32;
    let r = (r0 * inv + r1 * a + 127) / 255;
    let g = (g0 * inv + g1 * a + 127) / 255;
    let b = (b0 * inv + b1 * a + 127) / 255;
    ((r << 11) | (g << 5) | b) as u16
}

#[inline]
pub const fn color_darken(c: u16, amount_0_255: u8) -> u16 {
    color_blend(c, COL_BLACK, amount_0_255)
}

#[inline]
pub const fn color_lighten(c: u16, amount_0_255: u8) -> u16 {
    color_blend(c, COL_WHITE, amount_0_255)
}

/// Roles semánticos de interfaz (espejo de `PizzaUiRole`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Surface = 0,
    Primary = 1,
    Secondary = 2,
    Success = 3,
    Warning = 4,
    Danger = 5,
    Info = 6,
    Ghost = 7,
}

impl Role {
    pub const fn from_i32(v: i32) -> Self {
        match v {
            0 => Self::Surface,
            1 => Self::Primary,
            2 => Self::Secondary,
            3 => Self::Success,
            4 => Self::Warning,
            5 => Self::Danger,
            6 => Self::Info,
            7 => Self::Ghost,
            _ => Self::Warning,
        }
    }
}

/// Colores resueltos `(bg, fg, border)` para un rol y estado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedColors {
    pub bg: u16,
    pub fg: u16,
    pub border: u16,
}

/// Paleta completa intercambiable en tiempo real (espejo de `PizzaTheme`).
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub name: &'static str,
    // Superficies y estructura
    pub bg: u16,
    pub surface: u16,
    pub surface_alt: u16,
    pub surface_pressed: u16,
    pub surface_selected: u16,
    pub border: u16,
    pub border_focus: u16,
    pub divider: u16,
    // Texto
    pub text: u16,
    pub text_muted: u16,
    pub text_on_accent: u16,
    // Semánticos
    pub primary: u16,
    pub primary_pressed: u16,
    pub secondary: u16,
    pub secondary_pressed: u16,
    pub success: u16,
    pub warning: u16,
    pub danger: u16,
    pub info: u16,
    pub modal_bg: u16,
    // Métricas por defecto
    pub radius: i32,
    pub pad_outer: i32,
    pub pad_inner: i32,
    pub gap: i32,
    pub scale_title: i32,
    pub scale_body: i32,
    pub scale_small: i32,
}

pub const THEME_PRESET_COUNT: u32 = 4;

impl Theme {
    /// Paleta 1: Midnight Slate — oscura moderna para dashboards y control.
    pub const fn midnight() -> Self {
        Self {
            name: "Midnight",
            bg: rgb565(12, 16, 24),
            surface: rgb565(22, 30, 44),
            surface_alt: rgb565(30, 41, 59),
            surface_pressed: rgb565(45, 62, 88),
            surface_selected: rgb565(28, 56, 94),
            border: rgb565(56, 72, 98),
            border_focus: rgb565(56, 189, 248),
            divider: rgb565(38, 50, 70),
            text: rgb565(241, 245, 249),
            text_muted: rgb565(148, 163, 184),
            text_on_accent: rgb565(255, 255, 255),
            primary: rgb565(37, 99, 235),
            primary_pressed: rgb565(29, 78, 216),
            secondary: rgb565(51, 65, 85),
            secondary_pressed: rgb565(71, 85, 105),
            success: rgb565(22, 163, 74),
            warning: rgb565(217, 119, 6),
            danger: rgb565(220, 38, 38),
            info: rgb565(8, 145, 178),
            modal_bg: rgb565(18, 26, 40),
            radius: RADIUS_MD,
            pad_outer: PAD_MD,
            pad_inner: PAD_SM,
            gap: GAP_MD,
            scale_title: 3,
            scale_body: 2,
            scale_small: 2,
        }
    }

    /// Paleta 2: Industrial SCADA — grafito + ámbar de alta legibilidad.
    pub const fn industrial() -> Self {
        Self {
            name: "Industrial",
            bg: rgb565(18, 18, 20),
            surface: rgb565(30, 31, 35),
            surface_alt: rgb565(42, 44, 50),
            surface_pressed: rgb565(64, 58, 42),
            surface_selected: rgb565(72, 54, 20),
            border: rgb565(82, 84, 92),
            border_focus: rgb565(245, 158, 11),
            divider: rgb565(52, 54, 60),
            text: rgb565(244, 244, 245),
            text_muted: rgb565(161, 161, 170),
            text_on_accent: rgb565(16, 16, 18),
            primary: rgb565(245, 158, 11),
            primary_pressed: rgb565(217, 119, 6),
            secondary: rgb565(63, 63, 70),
            secondary_pressed: rgb565(82, 82, 91),
            success: rgb565(34, 197, 94),
            warning: rgb565(234, 179, 8),
            danger: rgb565(239, 68, 68),
            info: rgb565(56, 189, 248),
            modal_bg: rgb565(24, 24, 28),
            radius: RADIUS_SM,
            pad_outer: PAD_MD,
            pad_inner: PAD_SM,
            gap: GAP_MD,
            scale_title: 3,
            scale_body: 2,
            scale_small: 2,
        }
    }

    /// Paleta 3: Daylight — clara de alto contraste para ambientes luminosos.
    pub const fn daylight() -> Self {
        Self {
            name: "Daylight",
            bg: rgb565(236, 240, 245),
            surface: rgb565(255, 255, 255),
            surface_alt: rgb565(241, 245, 249),
            surface_pressed: rgb565(203, 213, 225),
            surface_selected: rgb565(219, 234, 254),
            border: rgb565(180, 192, 208),
            border_focus: rgb565(37, 99, 235),
            divider: rgb565(218, 226, 236),
            text: rgb565(15, 23, 42),
            text_muted: rgb565(71, 85, 105),
            text_on_accent: rgb565(255, 255, 255),
            primary: rgb565(37, 99, 235),
            primary_pressed: rgb565(29, 78, 216),
            secondary: rgb565(226, 232, 240),
            secondary_pressed: rgb565(203, 213, 225),
            success: rgb565(21, 128, 61),
            warning: rgb565(180, 83, 9),
            danger: rgb565(185, 28, 28),
            info: rgb565(2, 132, 199),
            modal_bg: rgb565(248, 250, 252),
            radius: RADIUS_MD,
            pad_outer: PAD_MD,
            pad_inner: PAD_SM,
            gap: GAP_MD,
            scale_title: 3,
            scale_body: 2,
            scale_small: 2,
        }
    }

    /// Paleta 4: Phosphor — terminal técnica verde esmeralda sobre negro.
    pub const fn phosphor() -> Self {
        Self {
            name: "Phosphor",
            bg: rgb565(6, 12, 8),
            surface: rgb565(12, 24, 16),
            surface_alt: rgb565(18, 36, 24),
            surface_pressed: rgb565(28, 66, 40),
            surface_selected: rgb565(20, 62, 36),
            border: rgb565(34, 108, 62),
            border_focus: rgb565(74, 222, 128),
            divider: rgb565(22, 60, 36),
            text: rgb565(187, 247, 208),
            text_muted: rgb565(110, 178, 134),
            text_on_accent: rgb565(6, 16, 10),
            primary: rgb565(34, 197, 94),
            primary_pressed: rgb565(22, 163, 74),
            secondary: rgb565(22, 48, 32),
            secondary_pressed: rgb565(32, 72, 48),
            success: rgb565(74, 222, 128),
            warning: rgb565(250, 204, 21),
            danger: rgb565(248, 113, 113),
            info: rgb565(45, 212, 191),
            modal_bg: rgb565(10, 20, 14),
            radius: RADIUS_SM,
            pad_outer: PAD_MD,
            pad_inner: PAD_SM,
            gap: GAP_MD,
            scale_title: 3,
            scale_body: 2,
            scale_small: 2,
        }
    }

    /// Acceso indexado a las 4 paletas integradas.
    pub const fn preset(idx: u32) -> Self {
        match idx % THEME_PRESET_COUNT {
            1 => Self::industrial(),
            2 => Self::daylight(),
            3 => Self::phosphor(),
            _ => Self::midnight(),
        }
    }

    /// Resuelve `(bg, fg, border)` con contraste garantizado según rol y estado interactivo.
    pub const fn resolve_role(
        &self,
        role: Role,
        pressed: bool,
        selected: bool,
        disabled: bool,
    ) -> ResolvedColors {
        let (mut bg, mut fg, mut border) = match role {
            Role::Primary => {
                let b = if pressed { self.primary_pressed } else { self.primary };
                let bd = if selected { self.border_focus } else { color_lighten(b, 40) };
                (b, self.text_on_accent, bd)
            }
            Role::Secondary => {
                let b = if pressed { self.secondary_pressed } else { self.secondary };
                let bd = if selected { self.border_focus } else { self.border };
                (b, self.text, bd)
            }
            Role::Success => {
                let b = if pressed { color_darken(self.success, 50) } else { self.success };
                let bd = if selected { self.border_focus } else { color_lighten(b, 36) };
                (b, self.text_on_accent, bd)
            }
            Role::Warning => {
                let b = if pressed { color_darken(self.warning, 50) } else { self.warning };
                let bd = if selected { self.border_focus } else { color_lighten(b, 36) };
                (b, self.text_on_accent, bd)
            }
            Role::Danger => {
                let b = if pressed { color_darken(self.danger, 50) } else { self.danger };
                let bd = if selected { self.border_focus } else { color_lighten(b, 36) };
                (b, COL_WHITE, bd)
            }
            Role::Info => {
                let b = if pressed { color_darken(self.info, 50) } else { self.info };
                let bd = if selected { self.border_focus } else { color_lighten(b, 36) };
                (b, self.text_on_accent, bd)
            }
            Role::Ghost => {
                let b = if pressed {
                    self.surface_pressed
                } else if selected {
                    self.surface_selected
                } else {
                    self.bg
                };
                let bd = if selected { self.border_focus } else { self.border };
                (b, self.text, bd)
            }
            Role::Surface => {
                let b = if pressed {
                    self.surface_pressed
                } else if selected {
                    self.surface_selected
                } else {
                    self.surface
                };
                let bd = if selected { self.border_focus } else { self.border };
                (b, self.text, bd)
            }
        };

        if disabled {
            bg = color_blend(bg, self.bg, 140);
            fg = self.text_muted;
            border = self.divider;
        }
        ResolvedColors { bg, fg, border }
    }
}
