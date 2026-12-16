use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::slices::{console, gpio, shell, system, timer};

const MAX_QUEUE_LEN: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LedColor {
    Off,
    Red,
    Green,
    Blue,
    Yellow,
    Cyan,
    Magenta,
    White,
}

#[derive(Clone, Copy)]
pub enum LedAction {
    Set(LedColor),
    Toggle,
    Status,
}

#[derive(Clone, Copy)]
pub enum I2cCommand {
    Scan,
    WhoAmI,
}

#[derive(Clone, Copy)]
pub enum ExpanderCommand {
    Status,
    Backlight(bool),
}

pub enum Event {
    BootComplete,
    Tick(u32),
    MemoryReportRequested,
    SerialByte(u8),
    ToggleHeartbeat,
    Led(LedAction),
    PowerButtonPressed,
    I2c(I2cCommand),
    Expander(ExpanderCommand),
}

pub trait Slice {
    fn name(&self) -> &'static str;
    fn on_event(&mut self, event: &Event, bus: &mut EventBus);
}

pub struct EventBus {
    queue: VecDeque<Event>,
}

impl EventBus {
    fn new() -> Self {
        Self {
            queue: VecDeque::with_capacity(16),
        }
    }

    pub fn emit(&mut self, event: Event) {
        if self.queue.len() >= MAX_QUEUE_LEN {
            console::warn!("bus", "Cola llena ({}), descartando evento", MAX_QUEUE_LEN);
            return;
        }
        self.queue.push_back(event);
    }

    fn pop(&mut self) -> Option<Event> {
        self.queue.pop_front()
    }

    fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

impl LedColor {
    pub fn rgb(self) -> (bool, bool, bool) {
        match self {
            Self::Off => (false, false, false),
            Self::Red => (true, false, false),
            Self::Green => (false, true, false),
            Self::Blue => (false, false, true),
            Self::Yellow => (true, true, false),
            Self::Cyan => (false, true, true),
            Self::Magenta => (true, false, true),
            Self::White => (true, true, true),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Red => "RED",
            Self::Green => "GREEN",
            Self::Blue => "BLUE",
            Self::Yellow => "YELLOW",
            Self::Cyan => "CYAN",
            Self::Magenta => "MAGENTA",
            Self::White => "WHITE",
        }
    }
}

pub struct Kernel {
    bus: EventBus,
    slices: Vec<Box<dyn Slice>>,
}

impl Kernel {
    pub fn new() -> Self {
        Self {
            bus: EventBus::new(),
            slices: Vec::new(),
        }
    }

    pub fn register<S: Slice + 'static>(&mut self, slice: S) {
        console::info!("kernel", "Slice registrada: '{}'", slice.name());
        self.slices.push(Box::new(slice));
    }

    /// Vacía la cola entregando cada evento (y los nuevos que disparen las slices).
    fn dispatch_pending(&mut self) {
        while let Some(event) = self.bus.pop() {
            for slice in &mut self.slices {
                slice.on_event(&event, &mut self.bus);
            }
        }
    }

    pub fn run(&mut self) -> ! {
        console::info!(
            "kernel",
            "Iniciando despachador ({} slices activas)",
            self.slices.len()
        );
        self.bus.emit(Event::BootComplete);
        self.dispatch_pending();

        loop {
            if timer::take_tick() {
                self.bus.emit(Event::Tick(timer::ticks()));
            }

            while let Some(byte) = shell::take_byte() {
                self.bus.emit(Event::SerialByte(byte));
            }

            if gpio::take_power_button() {
                self.bus.emit(Event::PowerButtonPressed);
            }

            if !self.bus.is_empty() {
                self.dispatch_pending();
            } else {
                system::wait_for_interrupt();
            }
        }
    }
}