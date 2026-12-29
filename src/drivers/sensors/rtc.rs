use crate::drivers::i2c::{self, I2cError};
use crate::kernel::{DateTime, Event, EventBus, EventMask, RtcCommand, Slice, Telemetry};
use crate::platform::console;

const PCF8563_ADDR: u8 = 0x51;
const REG_CTRL_STATUS_1: u8 = 0x00;
const REG_VL_SECONDS: u8 = 0x02;

const fn bcd_to_bin(bcd: u8) -> u8 {
    (bcd >> 4) * 10 + (bcd & 0x0F)
}

const fn bin_to_bcd(val: u8) -> u8 {
    ((val / 10) << 4) | (val % 10)
}

pub fn read_datetime() -> Result<(DateTime, bool), I2cError> {
    let mut raw = [0u8; 7];
    i2c::write_read(PCF8563_ADDR, &[REG_VL_SECONDS], &mut raw)?;

    // Bit 7 de VL_seconds = 1 indica que el oscilador perdió energía/hora
    let clock_valid = (raw[0] & 0x80) == 0;
    let dt = DateTime {
        sec: bcd_to_bin(raw[0] & 0x7F),
        min: bcd_to_bin(raw[1] & 0x7F),
        hour: bcd_to_bin(raw[2] & 0x3F),
        day: bcd_to_bin(raw[3] & 0x3F),
        month: bcd_to_bin(raw[5] & 0x1F),
        year: 2000 + u16::from(bcd_to_bin(raw[6])),
    };
    Ok((dt, clock_valid))
}

pub fn write_datetime(dt: DateTime) -> Result<(), I2cError> {
    // Aseguramos STOP = 0 en Control_status_1
    i2c::write(PCF8563_ADDR, &[REG_CTRL_STATUS_1, 0x00])?;

    let yy = dt.year.saturating_sub(2000).min(99) as u8;
    let payload = [
        REG_VL_SECONDS,
        bin_to_bcd(dt.sec) & 0x7F, // VL = 0
        bin_to_bcd(dt.min),
        bin_to_bcd(dt.hour),
        bin_to_bcd(dt.day),
        0, // weekday
        bin_to_bcd(dt.month),
        bin_to_bcd(yy),
    ];
    i2c::write(PCF8563_ADDR, &payload)
}

pub struct Rtc;

impl Rtc {
    fn log_current(&self) {
        match read_datetime() {
            Ok((dt, valid)) => {
                let status = if valid { "OK" } else { "SIN HORA (VL=1)" };
                console::info!(
                    "rtc",
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02} [{}]",
                    dt.year,
                    dt.month,
                    dt.day,
                    dt.hour,
                    dt.min,
                    dt.sec,
                    status
                );
            }
            Err(e) => console::warn!("rtc", "Error leyendo PCF8563: {:?}", e),
        }
    }
}

impl Slice for Rtc {
    fn name(&self) -> &'static str {
        "rtc"
    }

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE.union(EventMask::RTC)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                self.log_current();
                if let Ok((dt, valid)) = read_datetime() {
                    bus.emit(Event::Telemetry(Telemetry::Rtc(dt, valid)));
                }
            }
            &Event::Rtc(cmd) => match cmd {
                RtcCommand::Get => self.log_current(),
                RtcCommand::Set(dt) => match write_datetime(dt) {
                    Ok(()) => {
                        console::info!("rtc", "Hora actualizada:");
                        self.log_current();
                        bus.emit(Event::Telemetry(Telemetry::Rtc(dt, true)));
                    }
                    Err(e) => console::warn!("rtc", "Error escribiendo PCF8563: {:?}", e),
                },
                RtcCommand::Sample => {
                    if let Ok((dt, valid)) = read_datetime() {
                        bus.emit(Event::Telemetry(Telemetry::Rtc(dt, valid)));
                    }
                }
            },
            _ => {}
        }
    }
}