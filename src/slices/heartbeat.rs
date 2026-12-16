use crate::kernel::{Event, EventBus, Slice};
use crate::slices::console;

pub struct Heartbeat {
    report_every: u32,
}

impl Heartbeat {
    pub fn new(report_every: u32) -> Self {
        Self { report_every }
    }
}

impl Slice for Heartbeat {
    fn name(&self) -> &'static str {
        "heartbeat"
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                console::info!(
                    "heartbeat",
                    "Activa (pedira reporte de memoria cada {} ticks)",
                    self.report_every
                );
            }
            Event::Tick(tick) => {
                console::info!("heartbeat", "Latido #{}", tick);
                if self.report_every > 0 && tick % self.report_every == 0 {
                    bus.emit(Event::MemoryReportRequested);
                }
            }
            _ => {}
        }
    }
}