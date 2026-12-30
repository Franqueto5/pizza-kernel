pub mod arbiter;
pub mod bus;
pub mod event;
pub mod runtime;
pub mod touch_tracker;

pub use bus::{EventBus, Slice, dropped_events as bus_dropped_events};
pub use event::{
    ArbiterCommand, AudioCommand, CommandLine, CompositorCommand, Core1Job, C6Command,
    DashboardCommand, DashboardData, DateTime, DisplayCommand, DisplayEvent, Event, EventMask,
    ExpanderCommand, ExpanderEvent, FsCommand, FsDirKind, FsStr, I2cCommand, ImuCommand, ImuData,
    KbdState, LedAction, LedColor, NetCommand, Orientation, PowerCommand, PowerSample, PsramCommand,
    RtcCommand, SdCommand, SmpCommand, Telemetry, TerminalCommand, TouchCommand, TouchFrame,
    TouchPoint, VideoCommand, VideoPlayRequest, WgetRequest, WifiCommand, WifiConnectRequest,
};
pub use touch_tracker::{
    MAX_TOUCH_POINTS, TouchDiffEvent, TouchDiffKind, TouchDiffer, TouchTracker,
};

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::platform::{console, dma_irq, gpio_irq, smp, system, timer, usb_rx};

/// Hook inyectado desde `main` para ejecutar binarios `/bin` fuera de `dispatch_pending()`.
pub type ExecHook = fn(&mut Kernel, runtime::ExecRequest);

pub struct Kernel {
    bus: EventBus,
    slices: Vec<(EventMask, Box<dyn Slice>)>,
    exec_hook: Option<ExecHook>,
    dispatching: bool,
    last_reported_drops: u32,
}

impl Kernel {
    pub fn new() -> Self {
        Self {
            bus: EventBus::new(),
            slices: Vec::new(),
            exec_hook: None,
            dispatching: false,
            last_reported_drops: 0,
        }
    }

    pub fn set_exec_hook(&mut self, hook: ExecHook) {
        self.exec_hook = Some(hook);
    }

    pub fn register<S: Slice + 'static>(&mut self, slice: S) {
        console::info!("kernel", "Slice registrada: '{}'", slice.name());
        let mask = slice.interests();
        self.slices.push((mask, Box::new(slice)));
    }

    /// Encola un evento directamente en el bus del kernel (útil para llamadas síncronas ABI).
    #[allow(dead_code)]
    pub fn emit(&mut self, event: Event) {
        self.bus.emit(event);
    }

    /// Entrega un evento de forma inmediata a las slices interesadas sin pasar por `BUS_RING`
    /// (garantiza que llamadas síncronas ABI y eventos de limpieza jamás se pierdan por cola llena).
    pub fn dispatch_immediate(&mut self, event: Event) {
        if self.dispatching {
            self.bus.emit(event);
            return;
        }
        self.dispatch_pending();
        self.dispatching = true;
        let ev_mask = event.mask();
        for (mask, slice) in &mut self.slices {
            if mask.intersects(ev_mask) {
                slice.on_event(&event, &mut self.bus);
            }
        }
        self.dispatching = false;
        self.dispatch_pending();
    }

    /// Vacía la cola entregando cada evento solo a las slices suscritas por `EventMask`.
    pub fn dispatch_pending(&mut self) {
        if self.dispatching {
            return;
        }
        self.dispatching = true;
        while let Some(event) = self.bus.pop() {
            let ev_mask = event.mask();
            for (mask, slice) in &mut self.slices {
                if mask.intersects(ev_mask) {
                    slice.on_event(&event, &mut self.bus);
                }
            }
        }
        self.dispatching = false;
    }

    /// Ejecuta un ciclo cooperativo de sondeo de IRQs/timers + despacho del `EventBus`.
    /// Devuelve `true` si se procesó al menos un evento.
    pub fn poll_once(&mut self) -> bool {
        if timer::take_media_tick() {
            self.bus.emit(Event::MediaTick);
        }

        if timer::take_fast_tick() {
            self.bus.emit(Event::FastTick);
        }

        if timer::take_tick() {
            self.bus.emit(Event::Tick(timer::ticks()));
        }

        if usb_rx::take_rescue_pending() {
            timer::clear_usb_rescue_timer();
            if runtime::exec::is_active() {
                timer::request_app_abort(timer::ABORT_USB);
            }
        }

        while let Some(byte) = usb_rx::take_byte() {
            if runtime::usb_serial::is_claimed() {
                runtime::usb_serial::push(byte);
            } else {
                self.bus.emit(Event::SerialByte(byte));
            }
        }

        if gpio_irq::take_power_button() {
            self.bus.emit(Event::PowerButtonPressed);
        }

        if gpio_irq::take_touch_irq() {
            self.bus.emit(Event::TouchIrq);
        }

        if dma_irq::take_audio_eof() {
            self.bus.emit(Event::AudioDmaEof);
        }

        if dma_irq::take_sdio_irq() {
            self.bus.emit(Event::SdioIrq);
        }

        while let Some(res) = smp::take_done() {
            self.bus.emit(Event::Core1Done(res));
        }

        if console::take_log_dirty() {
            self.bus.emit(Event::ConsoleLogUpdated);
        }

        let worked = if !self.bus.is_empty() {
            self.dispatch_pending();
            true
        } else {
            false
        };

        let drops = bus::dropped_events();
        if drops != self.last_reported_drops {
            let delta = drops.wrapping_sub(self.last_reported_drops);
            self.last_reported_drops = drops;
            console::warn!(
                "bus",
                "EventBus lleno: +{} eventos descartados (total={})",
                delta,
                drops
            );
        }

        worked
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
            let mut worked = self.poll_once();
            if let Some(req) = runtime::exec::take_pending() {
                if let Some(hook) = self.exec_hook {
                    hook(self, req);
                    worked = true;
                }
            }
            if !worked {
                let saved = system::local_irq_disable();
                let pending = timer::has_pending()
                    || usb_rx::has_pending()
                    || gpio_irq::has_pending()
                    || dma_irq::has_audio_eof_pending()
                    || dma_irq::has_sdio_irq_pending()
                    || smp::has_done_pending()
                    || console::has_log_dirty()
                    || runtime::exec::has_pending();
                if !pending {
                    system::wait_for_interrupt();
                }
                system::local_irq_restore(saved);
            }
        }
    }
}