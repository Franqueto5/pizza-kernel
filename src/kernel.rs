pub mod bus;
pub mod event;
pub mod arbiter;

pub use bus::{EventBus, Slice};
pub use event::{
    ArbiterCommand, AudioCommand, CommandLine, Core1Job, Core1Result, C6Command, DashboardCommand, DashboardData, DateTime, DisplayCommand, DisplayEvent,
    Event, ExpanderCommand, ExpanderEvent, I2cCommand, ImuCommand, ImuData, KbdState, FsCommand, FsDirKind, FsStr,
    LedAction, LedColor, NetCommand, Orientation, PowerCommand, PowerSample, PsramCommand, RtcCommand, SdCommand, SmpCommand,
    Telemetry, TerminalCommand, TouchCommand, TouchFrame, TouchPoint, VideoCommand, WifiCommand,
};

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::drivers::gpio;
use crate::platform::{console, smp, system, timer};
use crate::services::shell;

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
            if timer::take_media_tick() {
                self.bus.emit(Event::MediaTick);
            }
            
            if timer::take_fast_tick() {
                self.bus.emit(Event::FastTick);
            }

            if timer::take_tick() {
                self.bus.emit(Event::Tick(timer::ticks()));
            }

            while let Some(byte) = shell::take_byte() {
                self.bus.emit(Event::SerialByte(byte));
            }

            if gpio::take_power_button() {
                self.bus.emit(Event::PowerButtonPressed);
            }

            while let Some(res) = smp::take_done() {
                self.bus.emit(Event::Core1Done(res));
            }

            if !self.bus.is_empty() {
                self.dispatch_pending();
            } else {
                system::wait_for_interrupt();
            }
        }
    }
}