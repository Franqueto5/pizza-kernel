use crate::gfx::{
    Orientation, PANEL_H_I32, PANEL_W_I32, Rect,
    terminal::{self, KeyAction},
};
use crate::kernel::{
    CommandLine, CompositorCommand, DashboardCommand, DisplayCommand, DisplayEvent, Event,
    EventBus, EventMask, KbdState, Slice, TerminalCommand, TouchCommand,
};
use crate::platform::console;

pub struct Terminal {
    active: bool,
    orientation: Orientation,
    input: CommandLine,
    fingers_down: u8,
    wait_release: bool,
    kbd: KbdState,
}

impl Terminal {
    pub fn new() -> Self {
        Self {
            active: false,
            orientation: Orientation::Portrait0,
            input: CommandLine::empty(),
            fingers_down: 0,
            wait_release: false,
            kbd: KbdState::default(),
        }
    }

    fn redraw(&self, bus: &mut EventBus) {
        if crate::kernel::runtime::display::is_app_active() {
            return;
        }
        bus.emit(Event::Display(DisplayCommand::Terminal(self.input, self.kbd)));
    }

    fn open(&mut self, bus: &mut EventBus) {
        if self.active {
            return;
        }
        self.active = true;
        self.wait_release = self.fingers_down > 0;
        console::info!("term", "Consola tactil abierta");
        bus.emit(Event::Touch(TouchCommand::EnsureInit));
        self.redraw(bus);
    }

    fn close(&mut self, silent: bool) {
        if !self.active {
            return;
        }
        self.active = false;
        if !silent {
            console::info!("term", "Consola tactil cerrada");
        }
    }

    fn handle_action(&mut self, action: KeyAction, bus: &mut EventBus) {
        match action {
            KeyAction::Char(ch) => {
                if self.input.push_char(ch) {
                    self.redraw(bus);
                }
            }
            KeyAction::Backspace => {
                if self.input.pop_char() {
                    self.redraw(bus);
                }
            }
            KeyAction::ToggleShift => {
                self.kbd.shift = !self.kbd.shift;
                self.redraw(bus);
            }
            KeyAction::ToggleSymbols => {
                self.kbd.symbols = !self.kbd.symbols;
                self.kbd.shift = false;
                self.redraw(bus);
            }
            KeyAction::Enter => {
                if !self.input.is_empty() {
                    let cmd = self.input;
                    self.input.clear();
                    bus.emit(Event::RunCommand(cmd));
                    self.redraw(bus);
                }
            }
            KeyAction::ClearLogs => {
                console::clear_history();
                self.redraw(bus);
            }
            KeyAction::Rotate => {
                bus.emit(Event::Compositor(CompositorCommand::RotateNext));
            }
            KeyAction::OpenDashboard => {
                self.active = false;
                bus.emit(Event::Dashboard(DashboardCommand::On));
            }
            KeyAction::QuickCmd(cmd) => {
                bus.emit(Event::RunCommand(CommandLine::from_str(cmd)));
            }
        }
    }
}

impl Slice for Terminal {
    fn name(&self) -> &'static str {
        "terminal"
    }

    fn interests(&self) -> EventMask {
        EventMask::TERMINAL
            .union(EventMask::DISPLAY_EVENT)
            .union(EventMask::CONSOLE_LOG)
            .union(EventMask::TOUCH_FRAME)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            &Event::Terminal(cmd) => match cmd {
                TerminalCommand::Open => self.open(bus),
                TerminalCommand::Close => self.close(false),
                TerminalCommand::CloseSilent => self.close(true),
                TerminalCommand::Toggle => {
                    if self.active {
                        self.close(false);
                    } else {
                        self.open(bus);
                    }
                }
            },
            &Event::DisplayEvent(DisplayEvent::OrientationChanged(orient)) => {
                self.orientation = orient;
            }
            // Refresco dirigido por evento en vez de polling de `log_seq()` en `FastTick` (`C3-P03`)
            Event::ConsoleLogUpdated if self.active => {
                self.redraw(bus);
            }
            &Event::TouchFrame(frame) => {
                self.fingers_down = frame.count;
                if !self.active {
                    return;
                }
                if frame.count == 0 {
                    self.wait_release = false;
                    return;
                }
                if frame.count >= 2 {
                    self.wait_release = true;
                    return;
                }
                if self.wait_release {
                    return;
                }
                self.wait_release = true;

                let p = frame.points[0];
                let (lw, lh) = self.orientation.logical_size(PANEL_W_I32, PANEL_H_I32);
                let (lx, ly) = self.orientation.map_touch(p.x, p.y, PANEL_W_I32, PANEL_H_I32);
                let root = Rect::new(0, 0, lw, lh);
                if let Some(action) = terminal::hit_test(root, lx, ly, self.kbd) {
                    self.handle_action(action, bus);
                }
            }
            _ => {}
        }
    }
}