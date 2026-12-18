use esp_hal::gpio::{Input, InputConfig, InputPin, Pull};

use crate::drivers::expander::{self, ExpPin};
use crate::drivers::i2c::{self, Bus, I2cError};
use crate::kernel::{Event, EventBus, Slice, TouchCommand, TouchFrame, TouchPoint};
use crate::platform::{console, system};

const GSL3670_ADDR: u8 = 0x40;
const REG_TOUCH_DATA: u8 = 0x80;
const REG_MEM_CHECK: u8 = 0xB0;
const REG_RESET: u8 = 0xE0;
const REG_PAGE: u8 = 0xF0;

const PANEL_WIDTH: u16 = 800;
const PANEL_HEIGHT: u16 = 1280;
const RAW_DRV_MAX: u32 = 26 * 64; // 1664 -> eje largo (1280 px)
const RAW_SEN_MAX: u32 = 14 * 64; //  896 -> eje corto (800 px)
const MAX_POINTS: usize = 3;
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
    int_pin: Input<'static>,
    ready: bool,
    live: bool,
    enabled: bool,
    was_touching: bool,
    last_log_ms: u64,
}

impl Touch {
    pub fn new(int_pin: impl InputPin + 'static) -> Self {
        Self {
            int_pin: Input::new(int_pin, InputConfig::default().with_pull(Pull::Up)),
            ready: false,
            live: false,
            enabled: true,
            was_touching: false,
            last_log_ms: 0,
        }
    }

    fn init_controller(&mut self) {
        if self.ready {
            console::info!("touch", "GSL3670 ya inicializado");
            return;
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

    fn read_frame(&self) -> Result<TouchFrame, I2cError> {
        // 4 bytes cabecera + 3 dedos * 4 bytes = 16 bytes (entra en RX_FIFO de 32 B)
        let mut buf = [0u8; 4 + MAX_POINTS * 4];
        read_reg(REG_TOUCH_DATA, &mut buf)?;

        let mut frame = TouchFrame {
            count: 0,
            points: [TouchPoint { id: 0, x: 0, y: 0 }; MAX_POINTS],
        };

        let raw_count = buf[0];
        if raw_count == 0 || raw_count > 10 {
            return Ok(frame);
        }

        let count = (raw_count as usize).min(MAX_POINTS);
        for j in 0..count {
            let base = (j + 1) * 4;
            let raw_y = u16::from_le_bytes([buf[base], buf[base + 1]]);
            let raw_x = u16::from_le_bytes([buf[base + 2], buf[base + 3] & 0x0F]);
            let id = buf[base + 3] >> 4;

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

            frame.points[j] = TouchPoint { id, x, y };
        }
        frame.count = count as u8;
        Ok(frame)
    }

    fn log_frame(&self, frame: &TouchFrame) {
        let int_lvl = if self.int_pin.is_high() { "HIGH" } else { "LOW" };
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
        match self.read_frame() {
            Ok(frame) => self.log_frame(&frame),
            Err(e) => console::warn!("touch", "Error leyendo 0x80: {:?}", e),
        }
    }

    fn poll_fast(&mut self, bus: &mut EventBus) {
        let Ok(frame) = self.read_frame() else {
            return;
        };

        if frame.count > 0 {
            self.was_touching = true;
            if self.live {
                let now = system::uptime_ms();
                if now.saturating_sub(self.last_log_ms) >= 150 {
                    self.last_log_ms = now;
                    self.log_frame(&frame);
                }
            }
            bus.emit(Event::TouchFrame(frame));
        } else if self.was_touching {
            self.was_touching = false;
            bus.emit(Event::TouchFrame(frame)); // Release (count = 0)
        }
    }
}

impl Slice for Touch {
    fn name(&self) -> &'static str {
        "touch"
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                console::info!("touch", "Driver GSL3670 registrado (usa 'touch init' para cargar FW)");
            }
            Event::FastTick if self.ready && self.enabled => self.poll_fast(bus),
            &Event::Touch(cmd) => match cmd {
                TouchCommand::Init => self.init_controller(),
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
                    if !on && self.was_touching {
                        self.was_touching = false;
                        bus.emit(Event::TouchFrame(TouchFrame {
                            count: 0,
                            points: [TouchPoint { id: 0, x: 0, y: 0 }; MAX_POINTS],
                        }));
                    }
                    console::info!(
                        "touch",
                        "Panel tactil -> {}",
                        if on { "HABILITADO" } else { "BLOQUEADO" }
                    );
                }
            },
            _ => {}
        }
    }
}