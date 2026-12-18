use crate::kernel::{Event, EventBus, Slice};
use crate::platform::console;

pub struct Heartbeat {
    report_every: u32,
    enabled: bool,
}

impl Heartbeat {
    pub fn new(report_every: u32) -> Self {
        Self {
            report_every,
            enabled: false,
        }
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
                    "Listo en silencio (usa 'hb' para activar, mem cada {} ticks)",
                    self.report_every
                );
            }
            Event::ToggleHeartbeat => {
                self.enabled = !self.enabled;
                let estado = if self.enabled { "activado" } else { "silenciado" };
                console::info!("heartbeat", "Latido {}", estado);
            }
            Event::Tick(tick) if self.enabled => {
                console::info!("heartbeat", "Latido #{}", tick);
                if self.report_every > 0 && tick % self.report_every == 0 {
                    bus.emit(Event::MemoryReportRequested);
                }
            }
            _ => {}
        }
    }
}
