use crate::gfx::{
    Orientation, PANEL_H_I32, PANEL_W_I32, Rect,
    terminal::{self, KeyAction},
};
use crate::kernel::{
    CommandLine, CompositorCommand, DashboardCommand, DisplayCommand, DisplayEvent, Event,
    EventBus, EventMask, KbdState, MAX_TOUCH_POINTS, Slice, TerminalCommand, TouchCommand,
};
use crate::platform::console;

pub struct Terminal {
    active: bool,
    orientation: Orientation,
    input: CommandLine,
    prev_ids: [u8; MAX_TOUCH_POINTS],
    prev_count: u8,
    kbd: KbdState,
}

impl Terminal {
    pub fn new() -> Self {
        Self {
            active: false,
            orientation: Orientation::Portrait0,
            input: CommandLine::empty(),
            prev_ids: [0; MAX_TOUCH_POINTS],
            prev_count: 0,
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
                let pts = frame.points();
                let mut cur_ids = [0u8; MAX_TOUCH_POINTS];
                let mut cur_count = 0usize;
                for p in pts.iter().take(MAX_TOUCH_POINTS) {
                    cur_ids[cur_count] = p.id;
                    cur_count += 1;
                }

                if self.active && cur_count > 0 && cur_count <= 2 {
                    // Evitar disparar teclas si el usuario está haciendo el gesto de 2 esquinas
                    let mut corner_mask = 0u8;
                    if cur_count == 2 {
                        const CORNERS: [(i32, i32); 4] = [
                            (0, 0),
                            (PANEL_W_I32 - 1, 0),
                            (0, PANEL_H_I32 - 1),
                            (PANEL_W_I32 - 1, PANEL_H_I32 - 1),
                        ];
                        for p in pts.iter().take(cur_count) {
                            let (px, py) = (i32::from(p.x), i32::from(p.y));
                            for (ci, &(cx, cy)) in CORNERS.iter().enumerate() {
                                let dx = px - cx;
                                let dy = py - cy;
                                if dx * dx + dy * dy <= 160 * 160 {
                                    corner_mask |= 1 << ci;
                                }
                            }
                        }
                    }
                    if corner_mask.count_ones() < 2 {
                        let prev_ids = self.prev_ids;
                        let prev_slice = &prev_ids[..usize::from(self.prev_count)];
                        let (lw, lh) = self.orientation.logical_size(PANEL_W_I32, PANEL_H_I32);
                        let root = Rect::new(0, 0, lw, lh);
                        // Key rollover: dispara acción por cada `id` nuevo aunque el dedo anterior
                        // aún no se haya levantado completamente.
                        for p in pts.iter().take(cur_count) {
                            if p.id != 0 && !prev_slice.contains(&p.id) {
                                let (lx, ly) =
                                    self.orientation.map_touch(p.x, p.y, PANEL_W_I32, PANEL_H_I32);
                                if let Some(action) = terminal::hit_test(root, lx, ly, self.kbd) {
                                    self.handle_action(action, bus);
                                    if !self.active {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }

                self.prev_ids = cur_ids;
                self.prev_count = cur_count as u8;
            }
            _ => {}
        }
    }
}