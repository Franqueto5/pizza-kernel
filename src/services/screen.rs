use crate::gfx::{PANEL_H_I32, PANEL_W_I32};
use crate::kernel::{
    DashboardCommand, DisplayCommand, DisplayEvent, Event, EventBus, EventMask, ExpanderCommand,
    Slice, TerminalCommand, TouchCommand,
};
use crate::platform::{console, system};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScreenState {
    Idle,
    Booting,
    Awake,
    Sleeping,
}

const CORNER_RADIUS: i32 = 160;
const CORNER_RADIUS_SQ: i32 = CORNER_RADIUS * CORNER_RADIUS;

/// Devuelve el índice de esquina (0..=3) si el toque cae dentro de su circunferencia de margen.
fn hit_corner(x: u16, y: u16) -> Option<u8> {
    const CORNERS: [(i32, i32); 4] = [
        (0, 0),                           // 0: Sup-Izq
        (PANEL_W_I32 - 1, 0),             // 1: Sup-Der
        (0, PANEL_H_I32 - 1),             // 2: Inf-Izq
        (PANEL_W_I32 - 1, PANEL_H_I32 - 1), // 3: Inf-Der
    ];
    let (px, py) = (i32::from(x), i32::from(y));
    for (idx, &(cx, cy)) in CORNERS.iter().enumerate() {
        let dx = px - cx;
        let dy = py - cy;
        if dx * dx + dy * dy <= CORNER_RADIUS_SQ {
            return Some(idx as u8);
        }
    }
    None
}

pub struct ScreenManager {
    state: ScreenState,
    auto_start_stack: bool,
    dashboard_active: bool,
    resume_dashboard: bool,
    gesture_latched: bool,
    last_gesture_ms: u64,
}

impl ScreenManager {
    pub fn new() -> Self {
        Self {
            state: ScreenState::Idle,
            auto_start_stack: false,
            dashboard_active: false,
            resume_dashboard: false,
            gesture_latched: false,
            last_gesture_ms: 0,
        }
    }

    fn on_power_button(&mut self, bus: &mut EventBus) {
        match self.state {
            ScreenState::Idle => {
                self.state = ScreenState::Booting;
                self.auto_start_stack = true;
                console::info!("screen", "POWER -> iniciando pantalla, touch y dashboard...");
                bus.emit(Event::Display(DisplayCommand::Init));
            }
            ScreenState::Booting => {}
            ScreenState::Awake => {
                self.state = ScreenState::Sleeping;
                self.resume_dashboard = self.dashboard_active;
                console::info!("screen", "Pantalla -> SLEEP (backlight OFF + touch bloqueado)");
                bus.emit(Event::Touch(TouchCommand::SetEnabled(false)));
                bus.emit(Event::Expander(ExpanderCommand::Backlight(false)));
                if self.dashboard_active {
                    bus.emit(Event::Dashboard(DashboardCommand::Off));
                }
            }
            ScreenState::Sleeping => {
                self.state = ScreenState::Awake;
                console::info!("screen", "Pantalla -> WAKE (backlight ON + touch habilitado)");
                bus.emit(Event::Expander(ExpanderCommand::Backlight(true)));
                bus.emit(Event::Touch(TouchCommand::SetEnabled(true)));
                if self.resume_dashboard {
                    bus.emit(Event::Dashboard(DashboardCommand::On));
                }
            }
        }
    }
}

impl Slice for ScreenManager {
    fn name(&self) -> &'static str {
        "screen"
    }

    fn interests(&self) -> EventMask {
        EventMask::POWER_BUTTON
            .union(EventMask::TOUCH_FRAME)
            .union(EventMask::DISPLAY_EVENT)
            .union(EventMask::DASHBOARD)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::PowerButtonPressed => {
                if crate::kernel::runtime::exec::is_active()
                    || crate::kernel::runtime::display::is_app_active()
                {
                    return;
                }
                self.on_power_button(bus);
            }
            &Event::TouchFrame(frame) if self.state == ScreenState::Awake => {
                if crate::kernel::runtime::display::is_app_active() {
                    self.gesture_latched = false;
                    return;
                }
                if frame.count == 0 {
                    self.gesture_latched = false;
                    return;
                }
                let mut mask = 0u8;
                for p in frame.points() {
                    if let Some(c) = hit_corner(p.x, p.y) {
                        mask |= 1 << c;
                    }
                }
                if mask.count_ones() >= 2 && !self.gesture_latched {
                    let now = system::uptime_ms();
                    if now.saturating_sub(self.last_gesture_ms) >= 600 {
                        self.gesture_latched = true;
                        self.last_gesture_ms = now;
                        console::info!(
                            "screen",
                            "Gesto 2 esquinas detectado! (mask=0b{:04b}) -> abrir/cerrar consola",
                            mask
                        );
                        bus.emit(Event::Terminal(TerminalCommand::Toggle));
                    }
                }
            }
            &Event::DisplayEvent(DisplayEvent::Ready) => {
                self.state = ScreenState::Awake;
                if self.auto_start_stack {
                    self.auto_start_stack = false;
                    bus.emit(Event::Touch(TouchCommand::Init));
                    bus.emit(Event::Touch(TouchCommand::SetEnabled(true)));
                    bus.emit(Event::Dashboard(DashboardCommand::On));
                }
            }
            &Event::Dashboard(cmd) => match cmd {
                DashboardCommand::On => self.dashboard_active = true,
                DashboardCommand::Off => self.dashboard_active = false,
                DashboardCommand::Toggle => self.dashboard_active = !self.dashboard_active,
            },
            _ => {}
        }
    }
}