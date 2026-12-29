use crate::gfx::{Orientation, PANEL_H_I32, PANEL_W_I32};
use crate::kernel::{
    Core1Job, DisplayEvent, Event, EventBus, EventMask, PsramCommand, Slice, SmpCommand, Telemetry,
    runtime::{self, InputEvent, InputKind},
};
use crate::platform::{console, memory, psram::PsramController, smp};

pub struct MemoryMonitor;

impl Slice for MemoryMonitor {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE.union(EventMask::MEMORY_REPORT)
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        match event {
            Event::BootComplete | Event::MemoryReportRequested => {
                let s = memory::stats();
                console::info!(
                    "memory",
                    "Heap: {} B usados / {} B libres (total: {} B)",
                    s.used,
                    s.free,
                    s.total
                );
            }
            _ => {}
        }
    }
}

pub struct PsramMonitor {
    ctrl: PsramController,
}

impl PsramMonitor {
    pub fn new(ctrl: PsramController) -> Self {
        Self { ctrl }
    }
}

impl Slice for PsramMonitor {
    fn name(&self) -> &'static str {
        "psram"
    }

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE.union(EventMask::PSRAM)
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        match event {
            Event::BootComplete => self.ctrl.report(),
            &Event::Psram(cmd) => match cmd {
                PsramCommand::Info => self.ctrl.report(),
                PsramCommand::Test => self.ctrl.run_test(),
            },
            _ => {}
        }
    }
}

pub struct SmpMonitor;

impl Slice for SmpMonitor {
    fn name(&self) -> &'static str {
        "smp"
    }

    fn interests(&self) -> EventMask {
        EventMask::SMP.union(EventMask::CORE1_DONE)
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        match event {
            &Event::Smp(cmd) => match cmd {
                SmpCommand::Status => smp::log_status(),
                SmpCommand::Ping => smp::run_ping(),
                SmpCommand::Bench => smp::run_bench(),
                SmpCommand::Bg(m) => smp::run_bg(m),
            },
            &Event::Core1Done(res) if matches!(res.job, Core1Job::BackgroundWork) => {
                console::info!(
                    "smp",
                    "Core 1 termino {:?} en {} ms (res=0x{:08X})",
                    res.job,
                    res.elapsed_us / 1000,
                    res.value,
                );
            }
            _ => {}
        }
    }
}

/// Puente ligero entre el `EventBus` y las fachadas síncronas de `kernel::runtime`
/// (snapshot de telemetría y cola de entrada para binarios `/bin`).
pub struct RuntimeBridge {
    orientation: Orientation,
    touch_down: bool,
    last_touch_x: i32,
    last_touch_y: i32,
    last_touch_id: u8,
}

impl RuntimeBridge {
    pub fn new() -> Self {
        Self {
            orientation: Orientation::Portrait0,
            touch_down: false,
            last_touch_x: 0,
            last_touch_y: 0,
            last_touch_id: 0,
        }
    }
}

impl Slice for RuntimeBridge {
    fn name(&self) -> &'static str {
        "runtime"
    }

    fn interests(&self) -> EventMask {
        EventMask::TELEMETRY
            .union(EventMask::TOUCH_FRAME)
            .union(EventMask::POWER_BUTTON)
            .union(EventMask::SERIAL_BYTE)
            .union(EventMask::DISPLAY_EVENT)
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        match event {
            &Event::DisplayEvent(DisplayEvent::OrientationChanged(orient)) => {
                self.orientation = orient;
            }
            &Event::Telemetry(t) => match t {
                Telemetry::Rtc(dt, ok) => runtime::telemetry::update_rtc(dt, ok),
                Telemetry::Power(p) => runtime::telemetry::update_power(p),
                Telemetry::Imu(imu) => runtime::telemetry::update_imu(imu),
            },
            &Event::TouchFrame(frame) => {
                if !runtime::display::is_app_active() {
                    self.touch_down = false;
                    return;
                }
                if let Some(pt) = frame.points().first() {
                    let (lx, ly) =
                        self.orientation
                            .map_touch(pt.x, pt.y, PANEL_W_I32, PANEL_H_I32);
                    let kind = if self.touch_down {
                        InputKind::TouchMove
                    } else {
                        self.touch_down = true;
                        InputKind::TouchDown
                    };
                    self.last_touch_x = lx;
                    self.last_touch_y = ly;
                    self.last_touch_id = pt.id;
                    runtime::input::push(InputEvent::touch(kind, lx, ly, pt.id));
                } else if self.touch_down {
                    self.touch_down = false;
                    runtime::input::push(InputEvent::touch(
                        InputKind::TouchUp,
                        self.last_touch_x,
                        self.last_touch_y,
                        self.last_touch_id,
                    ));
                }
            }
            &Event::SerialByte(b) => {
                if runtime::exec::is_active() || runtime::display::is_app_active() {
                    runtime::input::push(InputEvent::key_byte(b));
                }
            }
            Event::PowerButtonPressed => {
                if runtime::exec::is_active() || runtime::display::is_app_active() {
                    runtime::input::push(InputEvent::power_button());
                }
            }
            _ => {}
        }
    }
}
