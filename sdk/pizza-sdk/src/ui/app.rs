//! Runtime gráfico RAII sin fricción con hardware para apps `/bin` (espejo de `sdk/ui/pizza_app.h`).
//!
//! Encapsula `Display` (con `Drop` automático), `Input`, `AppSurface`, `Theme`, `DirtyRect`,
//! `LayerStack`, `SignalQueue`, gestión de orientación, detección de salida limpia y pacing cooperativo.

use crate::fb::{self, DirtyRect};
use crate::ffi::{
    AppSurface, INPUT_KEY_BYTE, INPUT_POWER_BTN, InputEvent, PIZZA_ERR_UNSUPPORTED,
};
use crate::{App, Device, Display, Fs, Input, Net, PizzaError, Result, Telemetry};

use super::board::{FRAME_30FPS_MS, surface_h, surface_w};
use super::layout::{LayerStack, Rect};
use super::signal::{Signal, SignalQueue};
use super::theme::{Theme, rgb565_to_rgb888};
use super::widgets::DrawCtx;

pub const LAYER_BASE_ID: i32 = 0;

/// Evalúa si un `InputEvent` corresponde a salida estándar (`POWER`, `q`/`Q`, `ESC` o `Ctrl+C`).
pub const fn is_exit_event(ev: &InputEvent) -> bool {
    if ev.kind == INPUT_POWER_BTN {
        return true;
    }
    if ev.kind == INPUT_KEY_BYTE {
        let b = (ev.key & 0xFF) as u8;
        return b == b'q' || b == b'Q' || b == 27 || b == 3;
    }
    false
}

/// Runtime gráfico completo con liberación automática de pantalla vía `Drop`.
pub struct UiApp {
    pub app: App,
    pub disp: Display,
    pub inp: Input,
    pub surf: AppSurface,
    pub telem: Option<Telemetry>,
    pub fs: Option<Fs>,
    pub net: Option<Net>,
    pub dev: Option<Device>,

    pub theme: Theme,
    pub dirty: DirtyRect,
    pub layers: LayerStack,
    pub signals: SignalQueue,
    pub screen: Rect,
    pub orient: u8,
    pub exit_requested: bool,
    pub needs_full_redraw: bool,
    pub frame_ms: u32,
    pub last_present_ms: u32,
}

impl UiApp {
    /// Adquiere `DISPLAY` + `INPUT` (y enlaza opcionalmente `Telemetry`/`Fs`/`Net`/`Device`),
    /// aplica orientación, calcula viewport real, registra `LAYER_BASE_ID` y aplica la paleta.
    pub fn init(app: App, orient: u8, theme: Theme) -> Result<Self> {
        let disp = app
            .display()
            .ok_or(PizzaError(PIZZA_ERR_UNSUPPORTED))?;
        let inp = app
            .input()
            .ok_or(PizzaError(PIZZA_ERR_UNSUPPORTED))?;
        let mut surf = disp.acquire()?;
        let _ = disp.set_orientation(orient);
        if let Ok(s) = disp.surface() {
            surf = s;
        }
        surf.orientation = orient;

        let w = surface_w(&surf);
        let h = surface_h(&surf);
        let screen = Rect::new(0, 0, w, h);

        let mut layers = LayerStack::new(screen);
        let _ = layers.add(LAYER_BASE_ID, screen, true, false);
        let now = app.uptime_ms() as u32;

        Ok(Self {
            app,
            disp,
            inp,
            surf,
            telem: app.telemetry(),
            fs: app.fs(),
            net: app.net(),
            dev: app.device(),
            theme,
            dirty: DirtyRect::empty(),
            layers,
            signals: SignalQueue::new(),
            screen,
            orient,
            exit_requested: false,
            needs_full_redraw: true,
            frame_ms: FRAME_30FPS_MS,
            last_present_ms: now,
        })
    }

    #[inline]
    pub fn uptime_ms(&self) -> u32 {
        self.app.uptime_ms() as u32
    }

    /// Cambia la paleta en vivo y marca todas las capas visibles para repintado completo.
    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
        self.needs_full_redraw = true;
        self.layers.mark_all_dirty();
    }

    /// Cambia la orientación lógica en vivo, actualiza `screen` y `LAYER_BASE_ID`.
    pub fn set_orientation(&mut self, orient: u8) -> Result<()> {
        self.disp.set_orientation(orient)?;
        if let Ok(s) = self.disp.surface() {
            self.surf = s;
        }
        self.surf.orientation = orient;
        self.orient = orient;
        let w = surface_w(&self.surf);
        let h = surface_h(&self.surf);
        self.screen = Rect::new(0, 0, w, h);
        self.layers.viewport = self.screen;
        self.layers.set_bounds(LAYER_BASE_ID, self.screen);
        self.needs_full_redraw = true;
        self.layers.mark_all_dirty();
        Ok(())
    }

    /// Limpia todo el framebuffer con `theme.bg` (acelerado por kernel) y marca dirty.
    pub fn clear_bg(&mut self) {
        let (r, g, b) = rgb565_to_rgb888(self.theme.bg);
        if self.disp.clear(r, g, b).is_err() {
            fb::fill_rect(&self.surf, 0, 0, self.screen.w, self.screen.h, self.theme.bg);
        }
        self.dirty.add(0, 0, self.screen.w, self.screen.h);
    }

    /// Devuelve un contexto liviano `DrawCtx` para dibujar widgets sobre este frame.
    #[inline]
    pub fn draw_ctx(&mut self) -> DrawCtx<'_> {
        DrawCtx {
            disp: &self.disp,
            surf: &self.surf,
            theme: &self.theme,
            dirty: &mut self.dirty,
        }
    }

    /// Obtiene el siguiente evento de entrada; marca `exit_requested` ante `POWER`/`q`/`ESC`/`Ctrl+C`.
    pub fn poll_input(&mut self) -> Option<InputEvent> {
        let ev = self.inp.poll()?;
        if is_exit_event(&ev) {
            self.exit_requested = true;
        }
        Some(ev)
    }

    /// Obtiene el siguiente evento sin marcar salida en `ESC`/`q` (útil cuando el teclado está abierto).
    pub fn poll_input_raw(&mut self) -> Option<InputEvent> {
        let ev = self.inp.poll()?;
        if ev.kind == INPUT_POWER_BTN || (ev.kind == INPUT_KEY_BYTE && (ev.key & 0xFF) == 3) {
            self.exit_requested = true;
        }
        Some(ev)
    }

    #[inline]
    pub fn emit(&mut self, sig: Signal) -> bool {
        self.signals.emit(sig)
    }

    #[inline]
    pub fn pop_signal(&mut self) -> Option<Signal> {
        self.signals.pop()
    }

    /// Presenta únicamente las regiones sucias (PPA/2D-DMA) y realiza pacing reactivo:
    /// despierta de inmediato (< 1 ms) si llega entrada táctil o serial pendiente.
    pub fn present(&mut self) -> Result<()> {
        let mut res = Ok(());
        if self.dirty.dirty {
            res = self.dirty.flush(&self.disp, &self.surf);
            self.last_present_ms = self.uptime_ms();
        }
        let now = self.uptime_ms();
        let dt = now.wrapping_sub(self.last_present_ms);
        if dt < self.frame_ms {
            let wait = (self.frame_ms - dt).min(16);
            let deadline = now.wrapping_add(wait);
            while (self.uptime_ms().wrapping_sub(deadline) as i32) < 0 {
                self.app.yield_kernel();
                if self.inp.pending() > 0 {
                    break;
                }
                self.app.sleep_ms(1);
            }
        } else {
            self.app.yield_kernel();
        }
        res
    }
}

impl Drop for UiApp {
    fn drop(&mut self) {
        let _ = self.disp.release();
    }
}
