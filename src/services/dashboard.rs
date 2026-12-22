use crate::kernel::{
    DashboardCommand, DashboardData, DisplayCommand, Event, EventBus, EventMask, ImuCommand,
    PowerCommand, RtcCommand, Slice, Telemetry,
};
use crate::platform::{console, memory, system, timer};

const SAMPLE_RTC: u8 = 1 << 0;
const SAMPLE_POWER: u8 = 1 << 1;
const SAMPLE_IMU: u8 = 1 << 2;
const SAMPLES_ALL: u8 = SAMPLE_RTC | SAMPLE_POWER | SAMPLE_IMU;

pub struct Dashboard {
    active: bool,
    pending_flush: bool,
    samples_mask: u8,
    data: DashboardData,
}

impl Dashboard {
    pub fn new() -> Self {
        Self {
            active: false,
            pending_flush: false,
            samples_mask: 0,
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

    fn flush(&mut self, bus: &mut EventBus) {
        self.pending_flush = false;
        self.samples_mask = 0;
        if crate::kernel::runtime::display::is_app_active() {
            return;
        }
        bus.emit(Event::Display(DisplayCommand::Dashboard(self.data)));
    }

    fn request_refresh(&mut self, tick: u32, bus: &mut EventBus) {
        let mem = memory::stats();
        self.data.uptime_ms = system::uptime_ms() as u32;
        self.data.heap_used = mem.used;
        self.data.heap_total = mem.total;
        self.data.tick = tick;
        self.pending_flush = true;
        self.samples_mask = 0;

        bus.emit(Event::Rtc(RtcCommand::Sample));
        bus.emit(Event::Power(PowerCommand::Sample));
        bus.emit(Event::Imu(ImuCommand::Sample));
    }

    fn set_active(&mut self, on: bool, bus: &mut EventBus) {
        if self.active == on {
            return;
        }
        self.active = on;
        self.pending_flush = false;
        self.samples_mask = 0;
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

    fn interests(&self) -> EventMask {
        EventMask::DASHBOARD
            .union(EventMask::TICK)
            .union(EventMask::FAST_TICK)
            .union(EventMask::TELEMETRY)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            &Event::Dashboard(cmd) => match cmd {
                DashboardCommand::On => self.set_active(true, bus),
                DashboardCommand::Off => self.set_active(false, bus),
                DashboardCommand::Toggle => self.set_active(!self.active, bus),
            },
            &Event::Tick(t) if self.active => self.request_refresh(t, bus),
            // Si algún sensor (ej. IMU) falló en responder en la ronda actual, redibujar igual (`C3-M08`)
            Event::FastTick if self.active && self.pending_flush => {
                self.flush(bus);
            }
            &Event::Telemetry(t) if self.active => {
                match t {
                    Telemetry::Rtc(dt, valid) => {
                        self.data.rtc = Some((dt, valid));
                        self.samples_mask |= SAMPLE_RTC;
                    }
                    Telemetry::Power(sample) => {
                        self.data.power = Some(sample);
                        self.samples_mask |= SAMPLE_POWER;
                    }
                    Telemetry::Imu(imu) => {
                        self.data.imu = Some(imu);
                        self.samples_mask |= SAMPLE_IMU;
                    }
                }
                if self.pending_flush && self.samples_mask == SAMPLES_ALL {
                    self.flush(bus);
                }
            }
            _ => {}
        }
    }
}