//! SDK modular de UI `#![no_std]` para apps `/bin` en Rust (espejo 1-a-1 de `sdk/pizza_ui.h`).
//!
//! Módulos (DAG acíclico, 0 heap, 0 libc, 0 cambios de ABI):
//! - `board`: constantes del hardware/panel (`800×1280`), fuente `8×8`, métricas táctiles y U-mode/WDT.
//! - `theme`: `rgb565`, mezcla entera, `Role` semántico y 4 paletas (`Midnight`, `Industrial`, `Daylight`, `Phosphor`).
//! - `layout`: `Rect`, `Insets`, motor de grillas acotadas `Grid` (`Px`/`Fr`/`Pct`) y capas Z `LayerStack`.
//! - `signal`: cola reactiva `SignalQueue` y temporizador sin deriva `Timer`.
//! - `widgets`: `DrawCtx`, Panel/Badge/Header/Label/Progress, `Button` y `List<N>`.
//! - `controls`: `Slider` (H/V), `Switch`, `Stepper` (hold-repeat) y `Segmented` (pestañas).
//! - `keyboard`: `TextInput<CAP>` y `Keyboard` profesional de 3 layouts sin zonas muertas.
//! - `extras`: `Chart<CAP>` multi-canal en vivo, `Toast` con auto-TTL y `Dialog` modal.
//! - `app`: runtime RAII `UiApp`.

pub mod app;
pub mod board;
pub mod controls;
pub mod extras;
pub mod keyboard;
pub mod layout;
pub mod signal;
pub mod theme;
pub mod widgets;

pub use app::{LAYER_BASE_ID, UiApp, is_exit_event};
pub use board::*;
pub use controls::{SEG_MAX_ITEMS, Segmented, Slider, Stepper, Switch};
pub use extras::{
    Chart, ChartChannel, DIALOG_MSG_CAP, DIALOG_TITLE_CAP, Dialog, TOAST_TEXT_CAP, Toast,
};
pub use keyboard::{
    INPUT_FLAG_NONE, INPUT_FLAG_NUM_ONLY, INPUT_FLAG_PASSWORD, INPUT_FLAG_READONLY, KBD_EDIT_CAP,
    KBD_MAX_KEYS, KbdLayout, Keyboard, ShiftMode, TextInput,
};
pub use layout::{Align, GRID_MAX_TRACKS, Grid, Insets, Layer, LayerStack, MAX_LAYERS, Rect, Track};
pub use signal::{SIGNAL_CAP, Signal, SignalKind, SignalQueue, Timer};
pub use theme::{
    COL_AMBER, COL_BLACK, COL_BLUE, COL_CYAN, COL_GREEN, COL_MAGENTA, COL_RED, COL_SLATE,
    COL_WHITE, COL_YELLOW, ResolvedColors, Role, THEME_PRESET_COUNT, Theme, color_blend,
    color_darken, color_lighten, rgb565, rgb565_to_rgb888,
};
pub use widgets::{
    BTN_FLAG_DISABLED, BTN_FLAG_HIDDEN, BTN_FLAG_NONE, BTN_FLAG_TOGGLE, Button, DrawCtx,
    ITEM_FLAG_CHECKED, ITEM_FLAG_DISABLED, ITEM_FLAG_HIGHLIGHT, ITEM_FLAG_NONE, LIST_META_CAP,
    LIST_TITLE_CAP, List, ListItem, copy_utf8_bytes, draw_button_group, fit_utf8,
    handle_button_group, mark_button_group_dirty,
};
