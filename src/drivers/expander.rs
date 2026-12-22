use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use esp_hal::gpio::{Level, Output, OutputConfig, OutputPin};

use crate::drivers::i2c::{self, I2cError};
use crate::kernel::{Event, EventBus, EventMask, ExpanderCommand, ExpanderEvent, Slice};
use crate::platform::{console, system};

const PCA9535_ADDR: u8 = 0x20;
const REG_INPUT_0: u8 = 0x00;
const REG_OUTPUT_0: u8 = 0x02;
const REG_CONFIG_0: u8 = 0x06;

/// Pines del expansor I2C PCA9535 (P00..P07 = 0..7, P10..P17 = 8..15) según esquemático D1001.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
#[allow(dead_code)]
pub enum ExpPin {
    LcdPwrEn = 0,   // EXP_GPO0 -> LCD_3V3 (U22)
    CamEn = 1,      // EXP_GPO1 -> CAM_1V8 / CAM_2V8 / 24MHz
    LcdRst = 2,     // EXP_GPO2 -> Reset panel LCD
    CamPwdn = 3,    // EXP_GPO3 -> CAM_PWDN
    PcieDtrn = 4,   // EXP_GPO4 -> PCIE_DTRn
    EnReadVbat = 6, // EXP_GPO6 -> Switch lectura VBAT (GPIO18)
    EnLcdPwr = 7,   // EXP_GPO7 -> Alimentación boost backlight (Q5/Q4)
    PwrHold = 8,    // EXP_GPO8 -> Latch de energía con batería
    CamRst = 9,     // EXP_GPO9 -> CAM_RST
    EnBatChgn = 10, // EXP_GPO10 -> Cargador BQ25616 CE#
    EnPa = 11,      // EXP_GPO11 -> Amplificador audio NS4150B
    TpRst = 12,     // EXP_GPO12 -> Reset panel táctil
    PciePwrEn = 15, // EXP_GPO15 -> Buck-boost PCIE_3V3
}

impl ExpPin {
    const fn port_and_mask(self) -> (u8, u8) {
        let idx = self as u8;
        let port = idx / 8;
        let mask = 1u8 << (idx % 8);
        (port, mask)
    }
}

struct ShadowState {
    synced: bool,
    output: [u8; 2],
    config: [u8; 2],
}

struct ShadowCell(UnsafeCell<ShadowState>);
unsafe impl Sync for ShadowCell {}

static EXP_LOCK: AtomicBool = AtomicBool::new(false);
static SHADOW: ShadowCell = ShadowCell(UnsafeCell::new(ShadowState {
    synced: false,
    output: [0xFF, 0xFF],
    config: [0xFF, 0xFF],
}));

struct ExpGuard;
impl Drop for ExpGuard {
    #[inline]
    fn drop(&mut self) {
        EXP_LOCK.store(false, Ordering::Release);
    }
}

#[inline]
fn lock_expander() -> ExpGuard {
    while EXP_LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    ExpGuard
}

fn write_reg(reg: u8, val: u8) -> Result<(), I2cError> {
    i2c::write(PCA9535_ADDR, &[reg, val])
}

fn ensure_synced(st: &mut ShadowState) -> Result<(), I2cError> {
    if st.synced {
        return Ok(());
    }
    i2c::write_read(PCA9535_ADDR, &[REG_OUTPUT_0], &mut st.output)?;
    i2c::write_read(PCA9535_ADDR, &[REG_CONFIG_0], &mut st.config)?;
    st.synced = true;
    Ok(())
}

/// Configura un pin del PCA9535 como salida en el nivel `high` sin glitch.
/// Usa registros sombra en RAM (de 4 transacciones I2C a 1 por cambio de bit).
pub fn set_output(pin: ExpPin, high: bool) -> Result<(), I2cError> {
    let (port, mask) = pin.port_and_mask();
    let idx = port as usize;
    let out_reg = REG_OUTPUT_0 + port;
    let cfg_reg = REG_CONFIG_0 + port;

    let _guard = lock_expander();
    let st = unsafe { &mut *SHADOW.0.get() };
    ensure_synced(st)?;

    let new_out = if high {
        st.output[idx] | mask
    } else {
        st.output[idx] & !mask
    };
    if new_out != st.output[idx] {
        if let Err(e) = write_reg(out_reg, new_out) {
            st.synced = false;
            return Err(e);
        }
        st.output[idx] = new_out;
    }

    let new_cfg = st.config[idx] & !mask;
    if new_cfg != st.config[idx] {
        if let Err(e) = write_reg(cfg_reg, new_cfg) {
            st.synced = false;
            return Err(e);
        }
        st.config[idx] = new_cfg;
    }

    Ok(())
}

pub struct Expander {
    lcd_pwm: Output<'static>,
}

impl Expander {
    pub fn new(lcd_pwm_pin: impl OutputPin + 'static) -> Self {
        let lcd_pwm = Output::new(lcd_pwm_pin, Level::Low, OutputConfig::default());
        Self { lcd_pwm }
    }

    fn dump_status(&self) {
        let mut input = [0u8; 2];
        let mut output = [0u8; 2];
        let mut config = [0u8; 2];

        let res = i2c::write_read(PCA9535_ADDR, &[REG_INPUT_0], &mut input)
            .and_then(|()| i2c::write_read(PCA9535_ADDR, &[REG_OUTPUT_0], &mut output))
            .and_then(|()| i2c::write_read(PCA9535_ADDR, &[REG_CONFIG_0], &mut config));

        match res {
            Ok(()) => {
                console::info!(
                    "exp",
                    "IN=(0x{:02X}, 0x{:02X}) OUT=(0x{:02X}, 0x{:02X}) CFG=(0x{:02X}, 0x{:02X})",
                    input[0],
                    input[1],
                    output[0],
                    output[1],
                    config[0],
                    config[1],
                );
            }
            Err(e) => console::warn!("exp", "Error leyendo PCA9535: {:?}", e),
        }
    }

    fn set_backlight(&mut self, on: bool) {
        let res = if on {
            set_output(ExpPin::EnLcdPwr, true).map(|()| self.lcd_pwm.set_high())
        } else {
            self.lcd_pwm.set_low();
            set_output(ExpPin::EnLcdPwr, false)
        };

        match res {
            Ok(()) => console::info!(
                "exp",
                "Backlight LCD -> {}",
                if on { "ON" } else { "OFF" }
            ),
            Err(e) => console::warn!("exp", "Error controlando backlight: {:?}", e),
        }
    }

    fn set_lcd_power(&self, on: bool, bus: &mut EventBus) {
        let res = if on {
            set_output(ExpPin::TpRst, false)
                .and_then(|()| set_output(ExpPin::LcdPwrEn, true))
                .and_then(|()| {
                    system::delay_ms(20);
                    set_output(ExpPin::TpRst, true)
                })
                .map(|()| system::delay_ms(50))
        } else {
            set_output(ExpPin::TpRst, false).and_then(|()| set_output(ExpPin::LcdPwrEn, false))
        };

        match res {
            Ok(()) => {
                console::info!(
                    "exp",
                    "LCD_3V3 + Touch Reset -> {}",
                    if on { "ON" } else { "OFF" }
                );
                if on {
                    bus.emit(Event::ExpanderEvent(ExpanderEvent::LcdPowerReady(true)));
                }
            }
            Err(e) => {
                console::warn!("exp", "Error controlando LCD_3V3: {:?}", e);
                if on {
                    bus.emit(Event::ExpanderEvent(ExpanderEvent::LcdPowerReady(false)));
                }
            }
        }
    }

    /// Pulso de reset físico del JD9365 (activo bajo en EXP_GPO2), invocado por evento
    /// después de que el D-PHY MIPI-DSI dejó las lanes en estado LP-11.
    fn reset_lcd(&self, bus: &mut EventBus) {
        let res = set_output(ExpPin::LcdRst, true)
            .and_then(|()| {
                system::delay_ms(5);
                set_output(ExpPin::LcdRst, false)
            })
            .and_then(|()| {
                system::delay_ms(20);
                set_output(ExpPin::LcdRst, true)
            })
            .map(|()| system::delay_ms(120));

        match res {
            Ok(()) => {
                console::info!("exp", "Reset físico LCD_RST completado");
                bus.emit(Event::ExpanderEvent(ExpanderEvent::LcdResetDone(true)));
            }
            Err(e) => {
                console::warn!("exp", "Error en reset LCD_RST: {:?}", e);
                bus.emit(Event::ExpanderEvent(ExpanderEvent::LcdResetDone(false)));
            }
        }
    }

    fn set_amp_power(&self, on: bool) {
        match set_output(ExpPin::EnPa, on) {
            Ok(()) => console::info!(
                "exp",
                "Amplificador audio NS4150B (EN_PA) -> {}",
                if on { "ON" } else { "OFF" }
            ),
            Err(e) => console::warn!("exp", "Error controlando NS4150B (EN_PA): {:?}", e),
        }
    }
}
impl Slice for Expander {
    fn name(&self) -> &'static str {
        "expander"
    }

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE.union(EventMask::EXPANDER)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                console::info!("exp", "Expansor PCA9535 (0x20) + Backlight (GPIO14) listos");
            }
            &Event::Expander(cmd) => match cmd {
                ExpanderCommand::Status => self.dump_status(),
                ExpanderCommand::Backlight(on) => self.set_backlight(on),
                ExpanderCommand::LcdPower(on) => self.set_lcd_power(on, bus),
                ExpanderCommand::LcdReset => self.reset_lcd(bus),
                ExpanderCommand::AmpPower(on) => self.set_amp_power(on),
            },
            _ => {}
        }
    }
}