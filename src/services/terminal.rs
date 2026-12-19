use crate::gfx::{
    Orientation, Rect,
    terminal::{self, KeyAction},
};
use crate::kernel::{
    CommandLine, DashboardCommand, DisplayCommand, Event, EventBus, KbdState, Slice, TerminalCommand,
};
use crate::platform::console;

const PANEL_W: i32 = 800;
const PANEL_H: i32 = 1280;

pub struct Terminal {
    active: bool,
    orientation: Orientation,
    input: CommandLine,
    last_seq: u32,
    fingers_down: u8,
    wait_release: bool,
    dashboard_running: bool,
    resume_dashboard: bool,
    kbd: KbdState,
}

impl Terminal {
    pub fn new() -> Self {
        Self {
            active: false,
            orientation: Orientation::Portrait0,
            input: CommandLine::empty(),
            last_seq: 0,
            fingers_down: 0,
            wait_release: false,
            dashboard_running: false,
            resume_dashboard: false,
            kbd: KbdState::default(),
        }
    }

    fn redraw(&mut self, bus: &mut EventBus) {
        self.last_seq = console::log_seq();
        bus.emit(Event::Display(DisplayCommand::Terminal(self.input, self.kbd)));
    }

    fn open(&mut self, bus: &mut EventBus) {
        if self.active {
            return;
        }
        self.active = true;
        self.wait_release = self.fingers_down > 0;
        self.resume_dashboard = self.dashboard_running;
        if self.dashboard_running {
            bus.emit(Event::Dashboard(DashboardCommand::Off));
        }
        console::info!("term", "Consola tactil abierta");
        self.redraw(bus);
    }

    fn close(&mut self, bus: &mut EventBus) {
        if !self.active {
            return;
        }
        self.active = false;
        console::info!("term", "Consola tactil cerrada");
        if self.resume_dashboard {
            self.resume_dashboard = false;
            bus.emit(Event::Dashboard(DashboardCommand::On));
        } else {
            bus.emit(Event::Display(DisplayCommand::Demo));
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
                let next = match self.orientation {
                    Orientation::Portrait0 => Orientation::Landscape90,
                    Orientation::Landscape90 => Orientation::Portrait180,
                    Orientation::Portrait180 => Orientation::Landscape270,
                    Orientation::Landscape270 => Orientation::Portrait0,
                };
                bus.emit(Event::Display(DisplayCommand::SetOrientation(next)));
            }
            KeyAction::OpenDashboard => {
                self.active = false;
                self.resume_dashboard = false;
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

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            &Event::Terminal(cmd) => match cmd {
                TerminalCommand::Open => self.open(bus),
                TerminalCommand::Close => self.close(bus),
                TerminalCommand::Toggle => {
                    if self.active {
                        self.close(bus);
                    } else {
                        self.open(bus);
                    }
                }
            },
            &Event::Dashboard(cmd) => match cmd {
                DashboardCommand::On => {
                    self.dashboard_running = true;
                    if self.active {
                        self.active = false;
                        self.resume_dashboard = false;
                    }
                }
                DashboardCommand::Off => self.dashboard_running = false,
                DashboardCommand::Toggle => {
                    self.dashboard_running = !self.dashboard_running;
                    if self.dashboard_running && self.active {
                        self.active = false;
                        self.resume_dashboard = false;
                    }
                }
            },
            &Event::Display(cmd) => match cmd {
                DisplayCommand::SetOrientation(orient) => self.orientation = orient,
                DisplayCommand::Demo
                | DisplayCommand::Bars
                | DisplayCommand::Fill(_)
                | DisplayCommand::ShowImage { .. }
                    if self.active =>
                {
                    self.active = false;
                    self.resume_dashboard = false;
                }
                _ => {}
            },
            Event::FastTick if self.active => {
                if console::log_seq() != self.last_seq {
                    self.redraw(bus);
                }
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
                let (lw, lh) = self.orientation.logical_size(PANEL_W, PANEL_H);
                let (lx, ly) = self.orientation.map_touch(p.x, p.y, PANEL_W, PANEL_H);
                let root = Rect::new(0, 0, lw, lh);
                if let Some(action) = terminal::hit_test(root, lx, ly, self.kbd) {
                    self.handle_action(action, bus);
                }
            }
            _ => {}
        }
    }
}