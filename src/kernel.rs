use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::slices::{console, shell, system, timer};

const MAX_QUEUE_LEN: usize = 64;

pub enum Event {
    BootComplete,
    Tick(u32),
    MemoryReportRequested,
    SerialByte(u8),
    ToggleHeartbeat,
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
            
            if !self.bus.is_empty() {
                self.dispatch_pending();
            } else {
                system::wait_for_interrupt();
            }
        }
    }
}