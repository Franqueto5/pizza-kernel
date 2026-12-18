use crate::kernel::{
    DashboardCommand, DashboardData, DisplayCommand, Event, EventBus, ImuCommand, PowerCommand,
    RtcCommand, Slice, Telemetry,
};
use crate::platform::{console, memory, system, timer};

pub struct Dashboard {
    active: bool,
    data: DashboardData,
}

impl Dashboard {
    pub fn new() -> Self {
        Self {
            active: false,
            data: DashboardData {
                rtc: None,
                power: None,
                imu: None,
                uptime_ms: 0,
                heap_used: 0,
                heap_total: 0,
                tick: 0,
            },
        }
    }

    fn request_refresh(&mut self, tick: u32, bus: &mut EventBus) {
        let mem = memory::stats();
        self.data.uptime_ms = system::uptime_ms() as u32;
        self.data.heap_used = mem.used;
        self.data.heap_total = mem.total;
        self.data.tick = tick;

        bus.emit(Event::Rtc(RtcCommand::Sample));
        bus.emit(Event::Power(PowerCommand::Sample));
        bus.emit(Event::Imu(ImuCommand::Sample));
    }

    fn set_active(&mut self, on: bool, bus: &mut EventBus) {
        self.active = on;
        console::info!(
            "dash",
            "Dashboard en vivo -> {}",
            if on { "ON (1 Hz)" } else { "OFF" }
        );
        if on {
            self.request_refresh(timer::ticks(), bus);
        }
    }
}

impl Slice for Dashboard {
    fn name(&self) -> &'static str {
        "dashboard"
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            &Event::Dashboard(cmd) => match cmd {
                DashboardCommand::On => self.set_active(true, bus),
                DashboardCommand::Off => self.set_active(false, bus),
                DashboardCommand::Toggle => self.set_active(!self.active, bus),
            },
            &Event::Tick(t) if self.active => self.request_refresh(t, bus),
            &Event::Telemetry(t) if self.active => match t {
                Telemetry::Rtc(dt, valid) => self.data.rtc = Some((dt, valid)),
                Telemetry::Power(sample) => self.data.power = Some(sample),
                Telemetry::Imu(imu) => {
                    self.data.imu = Some(imu);
                    bus.emit(Event::Display(DisplayCommand::Dashboard(self.data)));
                }
            },
            _ => {}
        }
    }
}