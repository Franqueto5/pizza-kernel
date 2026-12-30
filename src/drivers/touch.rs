use crate::drivers::expander::{self, ExpPin};
use crate::drivers::i2c::{self, Bus, I2cError};
use crate::kernel::{
    Event, EventBus, EventMask, ExpanderEvent, MAX_TOUCH_POINTS, Slice, TouchCommand, TouchFrame,
    TouchPoint, TouchTracker,
};
use crate::platform::{console, gpio_irq, system, timer};

const GSL3670_ADDR: u8 = 0x40;
const REG_TOUCH_DATA: u8 = 0x80;
const REG_MEM_CHECK: u8 = 0xB0;
const REG_RESET: u8 = 0xE0;
const REG_PAGE: u8 = 0xF0;

const PANEL_WIDTH: u16 = crate::gfx::PANEL_W as u16;
const PANEL_HEIGHT: u16 = crate::gfx::PANEL_H as u16;
const RAW_DRV_MAX: u32 = 26 * 64; // 1664 -> eje largo (1280 px)
const RAW_SEN_MAX: u32 = 14 * 64; //  896 -> eje corto (800 px)
const MAX_POINTS: usize = MAX_TOUCH_POINTS;
const RELEASE_TIMEOUT_MS: u64 = 22; // 1.3x del periodo nativo 60 Hz (16.68 ms) del GSL3670
const INVERT_X: bool = true;
const INVERT_Y: bool = true;

const FIRMWARE: &[u8] = include_bytes!("../../assets/gsl3670_fw.bin");

fn write_reg(reg: u8, data: &[u8]) -> Result<(), I2cError> {
    let mut buf = [0u8; 5];
    buf[0] = reg;
    buf[1..1 + data.len()].copy_from_slice(data);
    i2c::write_bus(Bus::I2c0, GSL3670_ADDR, &buf[..1 + data.len()])
}

fn read_reg(reg: u8, out: &mut [u8]) -> Result<(), I2cError> {
    i2c::write_read_bus(Bus::I2c0, GSL3670_ADDR, &[reg], out)
}

fn pulse_reset(low_ms: u32, high_ms: u32) -> Result<(), I2cError> {
    expander::set_output(ExpPin::TpRst, false)?;
    system::delay_ms(low_ms);
    expander::set_output(ExpPin::TpRst, true)?;
    system::delay_ms(high_ms);
    Ok(())
}

fn clear_reg() -> Result<(), I2cError> {
    pulse_reset(20, 20)?;
    write_reg(0x88, &[0x01])?;
    system::delay_ms(5);
    write_reg(0xE4, &[0x04])?;
    system::delay_ms(5);
    write_reg(REG_RESET, &[0x00])?;
    system::delay_ms(20);
    Ok(())
}

fn reset_chip() -> Result<(), I2cError> {
    pulse_reset(20, 20)?;
    write_reg(0xE4, &[0x04])?;
    system::delay_ms(10);
    write_reg(0xBC, &[0x00, 0x00, 0x00, 0x00])?;
    system::delay_ms(10);
    Ok(())
}

fn startup_chip() -> Result<(), I2cError> {
    write_reg(REG_RESET, &[0x00])?;
    system::delay_ms(10);
    Ok(())
}

fn load_firmware() -> Result<(), I2cError> {
    for entry in FIRMWARE.chunks_exact(5) {
        if entry[0] == REG_PAGE {
            i2c::write_bus(Bus::I2c0, GSL3670_ADDR, &[REG_PAGE, entry[1]])?;
        } else {
            // `entry` ya es `[reg, b0, b1, b2, b3]` listo para enviar por I2C0
            i2c::write_bus(Bus::I2c0, GSL3670_ADDR, entry)?;
        }
    }
    Ok(())
}

pub struct Touch {
    ready: bool,
    live: bool,
    enabled: bool,
    was_touching: bool,
    last_log_ms: u64,
    last_irq_ms: u64,
    tracker: TouchTracker,
}

impl Touch {
    pub fn new() -> Self {
        Self {
            ready: false,
            live: false,
            enabled: true,
            was_touching: false,
            last_log_ms: 0,
            last_irq_ms: 0,
            tracker: TouchTracker::new(),
        }
    }

    fn clear_touch_state(&mut self) {
        if self.was_touching {
            self.was_touching = false;
            timer::set_media_source(timer::MEDIA_SRC_TOUCH, false);
        }
        self.tracker.reset();
    }

    fn init_controller(&mut self) {
        if self.ready {
            let mut sig = [0u8; 4];
            if matches!(read_reg(REG_MEM_CHECK, &mut sig), Ok(()) if sig == [0x5A; 4]) {
                self.enabled = true;
                gpio_irq::set_touch_irq_enabled(true);
                console::info!("touch", "GSL3670 ya inicializado (0xB0 OK)");
                return;
            }
            console::warn!("touch", "GSL3670 perdio firmware en RAM -> recargando...");
            self.ready = false;
            self.clear_touch_state();
            gpio_irq::set_touch_irq_enabled(false);
        }
        console::info!(
            "touch",
            "Iniciando GSL3670 (subiendo {} B de firmware por I2C0)...",
            FIRMWARE.len()
        );
        let t0 = system::uptime_ms();

        let res = expander::set_output(ExpPin::LcdPwrEn, true)
            .and_then(|()| pulse_reset(10, 50))
            .and_then(|()| clear_reg())
            .and_then(|()| reset_chip())
            .and_then(|()| load_firmware())
            .and_then(|()| startup_chip())
            .and_then(|()| reset_chip())
            .and_then(|()| startup_chip())
            .and_then(|()| {
                system::delay_ms(30);
                let mut sig = [0u8; 4];
                read_reg(REG_MEM_CHECK, &mut sig)?;
                Ok(sig)
            });

        let elapsed = system::uptime_ms().saturating_sub(t0);
        match res {
            Ok([0x5A, 0x5A, 0x5A, 0x5A]) => {
                self.ready = true;
                self.enabled = true;
                gpio_irq::set_touch_irq_enabled(true);
                console::info!(
                    "touch",
                    "GSL3670 listo en {} ms (firma 0xB0 = 5A 5A 5A 5A OK)",
                    elapsed
                );
            }
            Ok(sig) => {
                self.ready = false;
                console::warn!(
                    "touch",
                    "Firma 0xB0 inesperada tras {} ms: {:02X} {:02X} {:02X} {:02X}",
                    elapsed,
                    sig[0],
                    sig[1],
                    sig[2],
                    sig[3],
                );
            }
            Err(e) => {
                self.ready = false;
                console::warn!("touch", "Error iniciando GSL3670 ({} ms): {:?}", elapsed, e);
            }
        }
    }

    fn read_raw_points(&self) -> Result<([(u16, u16); MAX_POINTS], usize), I2cError> {
        // 4 bytes cabecera + 5 dedos * 4 bytes = 24 bytes (entra en RX_FIFO de 32 B)
        let mut buf = [0u8; 4 + MAX_POINTS * 4];
        read_reg(REG_TOUCH_DATA, &mut buf)?;

        let mut pts = [(0u16, 0u16); MAX_POINTS];
        let raw_count = buf[0];
        if raw_count == 0 || raw_count > 10 {
            return Ok((pts, 0));
        }

        let count = (raw_count as usize).min(MAX_POINTS);
        for j in 0..count {
            let base = (j + 1) * 4;
            // En Silead GSLx680 el nibble alto de `buf[base + 1]` lleva bits de estado
            // (`SILEAD_EXTRA_DATA_MASK = 0xF0`): enmascarar `& 0x0F` elimina el glitch `x = 0`.
            let raw_y = u16::from_le_bytes([buf[base], buf[base + 1] & 0x0F]);
            let raw_x = u16::from_le_bytes([buf[base + 2], buf[base + 3] & 0x0F]);

            let mut x = ((u32::from(raw_y) * u32::from(PANEL_WIDTH)) / RAW_SEN_MAX)
                .min(u32::from(PANEL_WIDTH - 1)) as u16;
            let mut y = ((u32::from(raw_x) * u32::from(PANEL_HEIGHT)) / RAW_DRV_MAX)
                .min(u32::from(PANEL_HEIGHT - 1)) as u16;

            if INVERT_X {
                x = (PANEL_WIDTH - 1) - x;
            }
            if INVERT_Y {
                y = (PANEL_HEIGHT - 1) - y;
            }

            pts[j] = (x, y);
        }
        Ok((pts, count))
    }

    fn read_frame_raw_only(&self) -> Result<TouchFrame, I2cError> {
        let (pts, count) = self.read_raw_points()?;
        let mut frame = TouchFrame::empty();
        for (j, &(x, y)) in pts.iter().take(count).enumerate() {
            frame.points[j] = TouchPoint { id: 0, x, y };
        }
        frame.count = count as u8;
        Ok(frame)
    }

    fn log_frame(&self, frame: &TouchFrame) {
        let int_lvl = if gpio_irq::touch_int_is_high() { "HIGH" } else { "LOW" };
        if frame.count == 0 {
            console::info!("touch", "Sin toques (INT_TP={})", int_lvl);
            return;
        }
        for (j, p) in frame.points().iter().enumerate() {
            console::info!(
                "touch",
                "Dedo #{}/{} (id={}) -> ({:3}, {:4}) [INT={}]",
                j + 1,
                frame.count,
                p.id,
                p.x,
                p.y,
                int_lvl,
            );
        }
    }

    fn log_points(&self) {
        if !self.ready {
            console::warn!("touch", "No inicializado (ejecuta 'touch init' primero)");
            return;
        }
        if !self.enabled {
            console::info!("touch", "Panel tactil bloqueado (pantalla en sleep)");
            return;
        }
        match self.read_frame_raw_only() {
            Ok(frame) => self.log_frame(&frame),
            Err(e) => console::warn!("touch", "Error leyendo 0x80: {:?}", e),
        }
    }

    fn poll_fast(&mut self, bus: &mut EventBus) {
        let Ok((raw, raw_n)) = self.read_raw_points() else {
            return;
        };

        if raw_n > 0 {
            if !self.was_touching {
                self.was_touching = true;
                timer::set_media_source(timer::MEDIA_SRC_TOUCH, true);
            }
            let (tracked, count) = self.tracker.update(&raw[..raw_n]);
            let mut frame = TouchFrame::empty();
            for j in 0..usize::from(count) {
                frame.points[j] = TouchPoint {
                    id: tracked[j].id,
                    x: tracked[j].x,
                    y: tracked[j].y,
                };
            }
            frame.count = count;
            if self.live {
                let now = system::uptime_ms();
                if now.saturating_sub(self.last_log_ms) >= 150 {
                    self.last_log_ms = now;
                    self.log_frame(&frame);
                }
            }
            bus.emit(Event::TouchFrame(frame));
        } else if self.was_touching {
            self.clear_touch_state();
            bus.emit(Event::TouchFrame(TouchFrame::empty())); // Release (count = 0)
        }
    }
}

impl Slice for Touch {
    fn name(&self) -> &'static str {
        "touch"
    }

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE
            .union(EventMask::TOUCH_IRQ)
            .union(EventMask::MEDIA_TICK)
            .union(EventMask::FAST_TICK)
            .union(EventMask::TOUCH)
            .union(EventMask::EXPANDER_EVENT)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                console::info!("touch", "Driver GSL3670 registrado (IRQ GPIO16 FallingEdge, 5 dedos + tracker)");
            }
            Event::TouchIrq if self.ready && self.enabled => {
                self.last_irq_ms = system::uptime_ms();
                self.poll_fast(bus);
            }
            // Watchdog de Release rápido (~22 ms vía MediaTick 5 ms, solo mientras hay dedos
            // apoyados -> 0 tráfico I2C0 y 0 ticks extra en reposo).
            Event::MediaTick | Event::FastTick if self.ready && self.enabled && self.was_touching => {
                let now = system::uptime_ms();
                if now.saturating_sub(self.last_irq_ms) >= RELEASE_TIMEOUT_MS {
                    self.last_irq_ms = now;
                    self.poll_fast(bus);
                }
            }
            &Event::Touch(cmd) => match cmd {
                TouchCommand::Init => self.init_controller(),
                TouchCommand::EnsureInit => {
                    if !self.ready {
                        self.init_controller();
                    }
                }
                TouchCommand::Read => self.log_points(),
                TouchCommand::ToggleLive => {
                    self.live = !self.live;
                    console::info!(
                        "touch",
                        "Lectura reactiva -> {}",
                        if self.live { "ON" } else { "OFF" }
                    );
                }
                TouchCommand::SetEnabled(on) => {
                    self.enabled = on;
                    gpio_irq::set_touch_irq_enabled(self.ready && on);
                    if !on && self.was_touching {
                        self.clear_touch_state();
                        bus.emit(Event::TouchFrame(TouchFrame::empty()));
                    }
                    if !self.ready {
                        console::warn!(
                            "touch",
                            "Panel tactil -> {} (GSL3670 sin FW; ejecuta 'touch init')",
                            if on { "DESBLOQUEADO" } else { "BLOQUEADO" }
                        );
                    } else {
                        console::info!(
                            "touch",
                            "Panel tactil -> {}",
                            if on { "HABILITADO" } else { "BLOQUEADO" }
                        );
                    }
                }
            },
            // `Expander::set_lcd_power(true)` pulsa `TP_RST` en bajo y borra la RAM del GSL3670
            &Event::ExpanderEvent(ExpanderEvent::LcdPowerReady(_)) => {
                if self.ready {
                    self.ready = false;
                    self.clear_touch_state();
                    gpio_irq::set_touch_irq_enabled(false);
                    console::warn!(
                        "touch",
                        "TP_RST pulsado por LCD_3V3 -> requiere 'touch init' para recargar FW"
                    );
                }
            }
            _ => {}
        }
    }
}