use crate::gfx::Orientation;
use crate::kernel::{
    CommandLine, CompositorCommand, DashboardCommand, DashboardData, DisplayCommand, DisplayEvent,
    Event, EventBus, EventMask, KbdState, Slice, TerminalCommand, VideoCommand,
};
use crate::media::{self, ImageInfo, MediaError};
use crate::platform::{console, system};

#[derive(Clone, Copy)]
enum ActiveView {
    None,
    Demo,
    Bars,
    Fill(u16),
    Dashboard(DashboardData),
    Terminal(CommandLine, KbdState),
    Image {
        info: ImageInfo,
        used_hw: bool,
        is_rgb565: bool,
    },
    Video,
    App,
}

/// Compositor único de vistas UI (`C3-P04`): centraliza `ActiveView`, orientación lógica y
/// coordinación de ciclo de vida entre `Dashboard`, `Terminal`, `Image`, `Video` y vistas demo,
/// dejando a `drivers/display.rs` como driver puro de MIPI-DSI/VDMA/PPA (`C2-M08`).
pub struct Compositor {
    display_ready: bool,
    orientation: Orientation,
    view: ActiveView,
    dashboard_active: bool,
    terminal_active: bool,
    resume_dashboard_after_term: bool,
}

impl Compositor {
    pub fn new() -> Self {
        Self {
            display_ready: false,
            orientation: Orientation::Portrait0,
            view: ActiveView::None,
            dashboard_active: false,
            terminal_active: false,
            resume_dashboard_after_term: false,
        }
    }

    /// Pausa `Dashboard` (evitando muestreo I2C en segundo plano, `C3-M08`) y cierra `Terminal`
    /// silenciosamente cuando otra vista toma la pantalla.
    fn leave_managed_views(&mut self, bus: &mut EventBus) {
        if self.dashboard_active {
            self.dashboard_active = false;
            bus.emit(Event::Dashboard(DashboardCommand::Off));
        }
        if self.terminal_active {
            self.terminal_active = false;
            self.resume_dashboard_after_term = false;
            bus.emit(Event::Terminal(TerminalCommand::CloseSilent));
        }
    }

    fn set_orientation(&mut self, orient: Orientation, bus: &mut EventBus) {
        self.orientation = orient;
        console::info!("disp", "Orientacion -> {}", orient.as_str());
        bus.emit(Event::Display(DisplayCommand::SetOrientation(orient)));
        bus.emit(Event::DisplayEvent(DisplayEvent::OrientationChanged(orient)));

        if !self.display_ready {
            return;
        }
        match self.view {
            ActiveView::Dashboard(data) => {
                bus.emit(Event::Display(DisplayCommand::Dashboard(data)));
            }
            ActiveView::Demo | ActiveView::None => {
                self.view = ActiveView::Demo;
                bus.emit(Event::Display(DisplayCommand::Demo));
            }
            ActiveView::Bars => {
                bus.emit(Event::Display(DisplayCommand::Bars));
            }
            ActiveView::Fill(color) => {
                bus.emit(Event::Display(DisplayCommand::Fill(color)));
            }
            ActiveView::Terminal(input, kbd) => {
                bus.emit(Event::Display(DisplayCommand::Terminal(input, kbd)));
            }
            ActiveView::Image {
                info,
                used_hw,
                is_rgb565,
            } => {
                bus.emit(Event::Display(DisplayCommand::BlitImage {
                    width: info.width,
                    height: info.height,
                    rgb_offset: media::MEDIA_RGB_OFFSET as u32,
                    used_hw,
                    is_rgb565,
                }));
            }
            ActiveView::Video | ActiveView::App => {
                // El siguiente frame de video o app aplicará la nueva orientación vía Display::orientation
            }
        }
    }

    fn show_image_raw(&mut self, raw_offset: usize, raw_len: usize, bus: &mut EventBus) {
        if !self.display_ready {
            console::warn!("disp", "Pantalla no iniciada (usa 'disp init' o boton power)");
            return;
        }
        self.leave_managed_views(bus);
        let t0 = system::uptime_ms();
        match media::decode_from_psram(raw_offset, raw_len) {
            Ok(res) => {
                console::info!(
                    "media",
                    "Decodificado {} {}x{} en {} ms",
                    res.info.format,
                    res.info.width,
                    res.info.height,
                    system::uptime_ms().saturating_sub(t0),
                );
                self.view = ActiveView::Image {
                    info: res.info,
                    used_hw: res.used_hw,
                    is_rgb565: res.is_rgb565,
                };
                bus.emit(Event::Display(DisplayCommand::BlitImage {
                    width: res.info.width,
                    height: res.info.height,
                    rgb_offset: media::MEDIA_RGB_OFFSET as u32,
                    used_hw: res.used_hw,
                    is_rgb565: res.is_rgb565,
                }));
            }
            Err(MediaError::Unsupported(msg)) => {
                console::warn!("media", "Formato no soportado: {}", msg);
            }
            Err(MediaError::Corrupt(msg)) => {
                console::warn!("media", "Imagen invalida/corrupta: {}", msg);
            }
            Err(MediaError::TooLarge) => {
                console::warn!("media", "Imagen excede buffer PSRAM (max 8 MiB BGR)");
            }
            Err(MediaError::NoPsram) => {
                console::warn!("media", "PSRAM no disponible para decodificar imagen");
            }
            Err(MediaError::Overlap) => {
                console::warn!("media", "Buffers PSRAM origen/destino solapados");
            }
        }
    }

    fn on_terminal_open(&mut self, bus: &mut EventBus) {
        if self.terminal_active {
            return;
        }
        self.terminal_active = true;
        self.resume_dashboard_after_term = self.dashboard_active;
        if self.dashboard_active {
            self.dashboard_active = false;
            bus.emit(Event::Dashboard(DashboardCommand::Off));
        }
    }

    fn on_terminal_close(&mut self, bus: &mut EventBus) {
        if !self.terminal_active {
            return;
        }
        self.terminal_active = false;
        if self.resume_dashboard_after_term {
            self.resume_dashboard_after_term = false;
            bus.emit(Event::Dashboard(DashboardCommand::On));
        } else {
            self.view = ActiveView::Demo;
            bus.emit(Event::Display(DisplayCommand::Demo));
        }
    }
}

impl Slice for Compositor {
    fn name(&self) -> &'static str {
        "compositor"
    }

    fn interests(&self) -> EventMask {
        EventMask::COMPOSITOR
            .union(EventMask::DISPLAY)
            .union(EventMask::DISPLAY_EVENT)
            .union(EventMask::DASHBOARD)
            .union(EventMask::TERMINAL)
            .union(EventMask::VIDEO)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            &Event::DisplayEvent(DisplayEvent::Ready) => {
                self.display_ready = true;
            }
            &Event::Compositor(cmd) => match cmd {
                CompositorCommand::ShowBars => {
                    self.leave_managed_views(bus);
                    self.view = ActiveView::Bars;
                    bus.emit(Event::Display(DisplayCommand::Bars));
                }
                CompositorCommand::ShowFill(color) => {
                    self.leave_managed_views(bus);
                    self.view = ActiveView::Fill(color);
                    bus.emit(Event::Display(DisplayCommand::Fill(color)));
                }
                CompositorCommand::ShowDemo => {
                    self.leave_managed_views(bus);
                    self.view = ActiveView::Demo;
                    bus.emit(Event::Display(DisplayCommand::Demo));
                }
                CompositorCommand::SetOrientation(orient) => {
                    self.set_orientation(orient, bus);
                }
                CompositorCommand::RotateNext => {
                    let next = self.orientation.next_cw();
                    self.set_orientation(next, bus);
                }
                CompositorCommand::ShowImageRaw {
                    raw_offset,
                    raw_len,
                } => {
                    self.show_image_raw(raw_offset as usize, raw_len as usize, bus);
                }
                CompositorCommand::EnterApp => {
                    self.leave_managed_views(bus);
                    self.view = ActiveView::App;
                    crate::kernel::runtime::input::clear();
                    crate::kernel::runtime::display::set_app_active(true);
                    if self.display_ready {
                        bus.emit(Event::Display(DisplayCommand::AppSyncSurface));
                    }
                }
                CompositorCommand::ExitApp => {
                    crate::kernel::runtime::display::set_app_active(false);
                    crate::kernel::runtime::input::clear();
                    if matches!(self.view, ActiveView::App) {
                        self.view = ActiveView::Demo;
                        if self.display_ready {
                            bus.emit(Event::Display(DisplayCommand::Demo));
                        }
                    }
                }
            },
            &Event::Dashboard(cmd) => match cmd {
                DashboardCommand::On => {
                    self.dashboard_active = true;
                    if self.terminal_active {
                        self.terminal_active = false;
                        self.resume_dashboard_after_term = false;
                        bus.emit(Event::Terminal(TerminalCommand::CloseSilent));
                    }
                }
                DashboardCommand::Off => {
                    self.dashboard_active = false;
                }
                DashboardCommand::Toggle => {
                    self.dashboard_active = !self.dashboard_active;
                    if self.dashboard_active && self.terminal_active {
                        self.terminal_active = false;
                        self.resume_dashboard_after_term = false;
                        bus.emit(Event::Terminal(TerminalCommand::CloseSilent));
                    }
                }
            },
            &Event::Terminal(cmd) => match cmd {
                TerminalCommand::Open => self.on_terminal_open(bus),
                TerminalCommand::Close => self.on_terminal_close(bus),
                TerminalCommand::CloseSilent => {
                    self.terminal_active = false;
                    self.resume_dashboard_after_term = false;
                }
                TerminalCommand::Toggle => {
                    if self.terminal_active {
                        self.on_terminal_close(bus);
                    } else {
                        self.on_terminal_open(bus);
                    }
                }
            },
            Event::Video(VideoCommand::Play(_)) => {
                self.leave_managed_views(bus);
                self.view = ActiveView::Video;
            }
            &Event::Display(cmd) => match cmd {
                DisplayCommand::Dashboard(data) if self.dashboard_active => {
                    self.view = ActiveView::Dashboard(data);
                }
                DisplayCommand::Terminal(input, kbd) if self.terminal_active => {
                    self.view = ActiveView::Terminal(input, kbd);
                }
                _ => {}
            },
            _ => {}
        }
    }
}
