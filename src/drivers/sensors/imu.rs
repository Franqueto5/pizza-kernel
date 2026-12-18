use crate::drivers::i2c::{self, I2cError};
use crate::kernel::{Event, EventBus, ImuCommand, Slice, ImuData, Telemetry};
use crate::platform::console;

const LSM6DS3_ADDR: u8 = 0x6A;
const REG_WHO_AM_I: u8 = 0x0F;
const REG_CTRL1_XL: u8 = 0x10;
const REG_CTRL2_G: u8 = 0x11;
const REG_CTRL3_C: u8 = 0x12;
const REG_OUT_TEMP_L: u8 = 0x20;
const EXPECTED_WHO_AM_I: u8 = 0x6A;

#[derive(Clone, Copy)]
pub struct ImuSample {
    /// Aceleración en mg (1 g ≈ 1000 mg)
    pub accel_mg: [i32; 3],
    /// Velocidad angular en mdps (1 °/s = 1000 mdps)
    pub gyro_mdps: [i32; 3],
    /// Temperatura del chip en décimas de °C (ej: 324 = 32.4 °C)
    pub temp_dc: i32,
}

impl ImuSample {
    /// Devuelve qué eje siente mayor gravedad (útil para detectar orientación).
    pub fn gravity_axis(&self) -> &'static str {
        let [x, y, z] = self.accel_mg;
        let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
        if ax >= ay && ax >= az && ax >= 700 {
            if x >= 0 { "+X" } else { "-X" }
        } else if ay >= ax && ay >= az && ay >= 700 {
            if y >= 0 { "+Y" } else { "-Y" }
        } else if az >= 700 {
            if z >= 0 { "+Z" } else { "-Z" }
        } else {
            "inclinado"
        }
    }
}

fn le_i16(raw: &[u8; 14], offset: usize) -> i16 {
    i16::from_le_bytes([raw[offset], raw[offset + 1]])
}

pub fn init_sensor() -> Result<(), I2cError> {
    let mut who = [0u8; 1];
    i2c::write_read(LSM6DS3_ADDR, &[REG_WHO_AM_I], &mut who)?;
    if who[0] != EXPECTED_WHO_AM_I {
        console::warn!(
            "imu",
            "WHO_AM_I inesperado: 0x{:02X} (esperado 0x{:02X})",
            who[0],
            EXPECTED_WHO_AM_I
        );
    }

    // CTRL3_C: BDU = 1 (bit 6), IF_INC = 1 (bit 2)
    i2c::write(LSM6DS3_ADDR, &[REG_CTRL3_C, 0x44])?;
    // CTRL1_XL: 104 Hz (0100), ±2g (00) -> 0.061 mg/LSB
    i2c::write(LSM6DS3_ADDR, &[REG_CTRL1_XL, 0x40])?;
    // CTRL2_G: 104 Hz (0100), ±250 dps (00) -> 8.75 mdps/LSB
    i2c::write(LSM6DS3_ADDR, &[REG_CTRL2_G, 0x40])?;
    Ok(())
}

pub fn read_sample() -> Result<ImuSample, I2cError> {
    // 14 bytes contiguos desde 0x20: TEMP(2) + GYRO XYZ(6) + ACCEL XYZ(6)
    let mut raw = [0u8; 14];
    i2c::write_read(LSM6DS3_ADDR, &[REG_OUT_TEMP_L], &mut raw)?;

    let temp_raw = i32::from(le_i16(&raw, 0));
    let gx = i32::from(le_i16(&raw, 2));
    let gy = i32::from(le_i16(&raw, 4));
    let gz = i32::from(le_i16(&raw, 6));
    let ax = i32::from(le_i16(&raw, 8));
    let ay = i32::from(le_i16(&raw, 10));
    let az = i32::from(le_i16(&raw, 12));

    Ok(ImuSample {
        // 0.061 mg/LSB -> (raw * 61) / 1000
        accel_mg: [(ax * 61) / 1000, (ay * 61) / 1000, (az * 61) / 1000],
        // 8.75 mdps/LSB -> (raw * 35) / 4
        gyro_mdps: [(gx * 35) / 4, (gy * 35) / 4, (gz * 35) / 4],
        // 256 LSB/°C con offset 25.0 °C
        temp_dc: 250 + (temp_raw * 10) / 256,
    })
}

pub struct Imu {
    live: bool,
}

impl Imu {
    pub fn new() -> Self {
        Self { live: false }
    }

    fn log_sample(&self) {
        match read_sample() {
            Ok(s) => {
                let t_int = s.temp_dc / 10;
                let t_frac = (s.temp_dc % 10).abs();
                console::info!(
                    "imu",
                    "A=({:+5},{:+5},{:+5}) mg [{}] | G=({:+6},{:+6},{:+6}) mdps | T={}.{} C",
                    s.accel_mg[0],
                    s.accel_mg[1],
                    s.accel_mg[2],
                    s.gravity_axis(),
                    s.gyro_mdps[0],
                    s.gyro_mdps[1],
                    s.gyro_mdps[2],
                    t_int,
                    t_frac,
                );
            }
            Err(e) => console::warn!("imu", "Error leyendo LSM6DS3TR-C: {:?}", e),
        }
    }
}

impl Slice for Imu {
    fn name(&self) -> &'static str {
        "imu"
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => match init_sensor() {
                Ok(()) => console::info!(
                    "imu",
                    "LSM6DS3TR-C activo (104 Hz, +/-2g, +/-250 dps)"
                ),
                Err(e) => console::warn!("imu", "Fallo al iniciar LSM6DS3TR-C: {:?}", e),
            },
            Event::Tick(_) if self.live => self.log_sample(),
            &Event::Imu(cmd) => match cmd {
                ImuCommand::Read => self.log_sample(),
                ImuCommand::ToggleLive => {
                    self.live = !self.live;
                    let estado = if self.live { "ON (1 Hz)" } else { "OFF" };
                    console::info!("imu", "Lectura continua -> {}", estado);
                }
                ImuCommand::Sample => {
                    if let Ok(s) = read_sample() {
                        bus.emit(Event::Telemetry(Telemetry::Imu(ImuData {
                            accel_mg: [
                                s.accel_mg[0] as i16,
                                s.accel_mg[1] as i16,
                                s.accel_mg[2] as i16,
                            ],
                            gyro_mdps: s.gyro_mdps,
                            temp_dc: s.temp_dc as i16,
                        })));
                    }
                }
            },
            _ => {}
        }
    }
}