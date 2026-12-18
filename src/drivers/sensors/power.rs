use esp_hal::{
    gpio::{Input, InputConfig, InputPin, Pull},
    peripherals::{ADC, GPIO, GPIO17, GPIO18, HP_SYS_CLKRST, IO_MUX},
};

use crate::drivers::expander::{self, ExpPin};
use crate::kernel::{Event, EventBus, PowerCommand, Slice, PowerSample, Telemetry};
use crate::platform::{console, system};

const CH_VBUS: u8 = 1;
const CH_VBAT: u8 = 2;

const LP_PERI_CLK_EN: usize = 0x5012_0000;
const LP_PERI_RESET_EN: usize = 0x5012_0008;
const LP_PERI_ADC_CTRL: usize = 0x5012_002C;
const LP_ADC_MEAS1_CTRL1: usize = 0x5012_7008;
const LP_ADC_AMP_CTRL3: usize = 0x5012_7020;

const LP_I2C_I2C0_CTRL: usize = 0x5012_4000;
const LP_I2C_ANA_CONF2: usize = 0x5012_4020;
const LP_I2C_DATE: usize = 0x5012_4038;

const LP_ADC_READER1_CTRL: usize = 0x5012_7000;
const LP_ADC_MEAS1_CTRL2: usize = 0x5012_700C;
const LP_ADC_MEAS1_MUX: usize = 0x5012_7010;
const LP_ADC_ATTEN1: usize = 0x5012_7014;
const LP_ADC_FORCE_WPD_SAR: usize = 0x5012_703C;
const LP_ADC_REG_CLKEN: usize = 0x5012_7044;
const LP_ADC_COCPU_INT_RAW: usize = 0x5012_7048;
const LP_ADC_INT_CLR: usize = 0x5012_7054;

#[inline]
unsafe fn mmio_read(addr: usize) -> u32 {
    unsafe { (addr as *const u32).read_volatile() }
}

#[inline]
unsafe fn mmio_write(addr: usize, val: u32) {
    unsafe { (addr as *mut u32).write_volatile(val) }
}

fn configure_analog_pin(pin_num: usize) {
    IO_MUX::regs().gpio(pin_num).modify(|_, w| unsafe {
        w.mcu_sel().bits(1);
        w.fun_ie().clear_bit();
        w.fun_wpu().clear_bit();
        w.fun_wpd().clear_bit()
    });
    GPIO::regs()
        .enable_w1tc()
        .write(|w| unsafe { w.bits(1u32 << pin_num) });
}

fn regi2c_sar_prepare() {
    unsafe {
        mmio_write(LP_PERI_CLK_EN, mmio_read(LP_PERI_CLK_EN) | (1 << 27));
        mmio_write(LP_I2C_DATE, mmio_read(LP_I2C_DATE) | (1 << 28));
        mmio_write(LP_I2C_ANA_CONF2, mmio_read(LP_I2C_ANA_CONF2) | (1 << 7));
    }
}

fn regi2c_wait_idle() {
    unsafe {
        while (mmio_read(LP_I2C_I2C0_CTRL) & (1 << 25)) != 0 {
            core::hint::spin_loop();
        }
    }
}

fn regi2c_sar_read(reg: u8) -> u8 {
    regi2c_sar_prepare();
    regi2c_wait_idle();
    unsafe {
        mmio_write(LP_I2C_I2C0_CTRL, ((reg as u32) << 8) | 0x69);
    }
    regi2c_wait_idle();
    unsafe { ((mmio_read(LP_I2C_I2C0_CTRL) >> 16) & 0xFF) as u8 }
}

fn regi2c_sar_write(reg: u8, val: u8) {
    regi2c_sar_prepare();
    regi2c_wait_idle();
    unsafe {
        mmio_write(
            LP_I2C_I2C0_CTRL,
            (1 << 24) | ((val as u32) << 16) | ((reg as u32) << 8) | 0x69,
        );
    }
    regi2c_wait_idle();
}

fn init_lp_adc1() {
    let hp_clk = HP_SYS_CLKRST::regs();
    hp_clk
        .soc_clk_ctrl2()
        .modify(|_, w| w.adc_apb_clk_en().set_bit());
    hp_clk
        .hp_rst_en2()
        .modify(|_, w| w.rst_en_adc().clear_bit());
    hp_clk
        .peri_clk_ctrl23()
        .modify(|_, w| w.adc_clk_en().set_bit());
    hp_clk
        .clk_force_on_ctrl0()
        .modify(|_, w| w.sar1_clk_force_on().set_bit());

    ADC::regs().ctrl().modify(|_, w| unsafe {
        w.sar_clk_gated().set_bit();
        w.xpd_sar1_force().bits(0b11)
    });

    unsafe {
        mmio_write(LP_PERI_CLK_EN, mmio_read(LP_PERI_CLK_EN) | (1 << 23));
        mmio_write(LP_PERI_RESET_EN, mmio_read(LP_PERI_RESET_EN) | (1 << 24));
        mmio_write(LP_PERI_RESET_EN, mmio_read(LP_PERI_RESET_EN) & !(1 << 24));
        mmio_write(LP_PERI_ADC_CTRL, mmio_read(LP_PERI_ADC_CTRL) | (1 << 7));
    }

    let r1 = regi2c_sar_read(1);
    let r2 = regi2c_sar_read(2);

    regi2c_sar_write(2, (r2 & !(0x7 << 4)) | (4 << 4));
    regi2c_sar_write(0, 0x00);
    regi2c_sar_write(1, (r1 & 0xF0) | 0x08);

    unsafe {
        mmio_write(LP_ADC_REG_CLKEN, 1);
        mmio_write(LP_ADC_FORCE_WPD_SAR, 0b11);
        mmio_write(LP_ADC_MEAS1_CTRL1, 0b10 << 24);
        mmio_write(LP_ADC_AMP_CTRL3, mmio_read(LP_ADC_AMP_CTRL3) & !0x000F_FF00);
        mmio_write(LP_ADC_MEAS1_MUX, 0);
        mmio_write(LP_ADC_ATTEN1, 0xFFFF_FFFF);
        mmio_write(
            LP_ADC_READER1_CTRL,
            2 | (1 << 18) | (1 << 29) | (0b11 << 30),
        );
    }
}

fn read_adc1_once(channel: u8) -> Option<u16> {
    let base_cmd = (1u32 << 31) | ((1u32 << channel) << 19) | (1u32 << 18);
    unsafe {
        mmio_write(LP_ADC_MEAS1_CTRL2, base_cmd);
        mmio_write(LP_ADC_INT_CLR, 0x3F);
        for _ in 0..200 {
            core::hint::spin_loop();
        }

        mmio_write(LP_ADC_MEAS1_CTRL2, base_cmd | (1 << 17));

        let start = system::uptime_ms();
        loop {
            let int_raw = mmio_read(LP_ADC_COCPU_INT_RAW);
            if (int_raw & 1) != 0 {
                let val = mmio_read(LP_ADC_MEAS1_CTRL2);
                mmio_write(LP_ADC_INT_CLR, 0x3F);
                mmio_write(LP_ADC_MEAS1_CTRL2, 1 << 31);
                return Some((val & 0x0FFF) as u16);
            }
            if system::uptime_ms().saturating_sub(start) >= 10 {
                console::warn!(
                    "power",
                    "SAR1 timeout: ctrl2=0x{:08X} int_raw=0x{:08X} status=0x{:08X}",
                    mmio_read(LP_ADC_MEAS1_CTRL2),
                    int_raw,
                    mmio_read(0x5012_7040),
                );
                mmio_write(LP_ADC_MEAS1_CTRL2, 1 << 31);
                return None;
            }
            core::hint::spin_loop();
        }
    }
}

fn read_adc1_avg(channel: u8) -> Option<u16> {
    let mut sum: u32 = 0;
    for _ in 0..8 {
        sum += u32::from(read_adc1_once(channel)?);
    }
    Some((sum / 8) as u16)
}

const fn raw_to_mv_div2(raw: u16) -> u32 {
    (raw as u32 * 4000 * 2) / 4095
}

const fn vbat_percent(mv: u32) -> u8 {
    if mv <= 3300 {
        0
    } else if mv >= 4200 {
        100
    } else {
        (((mv - 3300) * 100) / (4200 - 3300)) as u8
    }
}

pub struct Power {
    _vbus_pin: GPIO17<'static>,
    _vbat_pin: GPIO18<'static>,
    vsys_pg: Input<'static>,
    charge_state: Input<'static>,
}

impl Power {
    pub fn new(
        vbus_pin: GPIO17<'static>,
        vbat_pin: GPIO18<'static>,
        pg_pin: impl InputPin + 'static,
        chg_pin: impl InputPin + 'static,
    ) -> Self {
        configure_analog_pin(17);
        configure_analog_pin(18);
        init_lp_adc1();

        let pull_up = InputConfig::default().with_pull(Pull::Up);
        Self {
            _vbus_pin: vbus_pin,
            _vbat_pin: vbat_pin,
            vsys_pg: Input::new(pg_pin, pull_up),
            charge_state: Input::new(chg_pin, pull_up),
        }
    }

    fn read_sample(&self) -> Option<PowerSample> {
        let usb_ok = self.vsys_pg.is_low();
        let charging = self.charge_state.is_low();
        let vbus_raw = read_adc1_avg(CH_VBUS)?;

        let vbat_raw = match expander::set_output(ExpPin::EnReadVbat, true) {
            Ok(()) => {
                system::delay_ms(3);
                let sample = read_adc1_avg(CH_VBAT);
                let _ = expander::set_output(ExpPin::EnReadVbat, false);
                sample?
            }
            Err(_) => return None,
        };

        let vbus_mv = raw_to_mv_div2(vbus_raw);
        let vbat_mv = raw_to_mv_div2(vbat_raw);
        Some(PowerSample {
            vbus_mv,
            vbat_mv,
            bat_pct: if vbat_mv >= 2500 {
                vbat_percent(vbat_mv)
            } else {
                0
            },
            usb_ok,
            charging,
        })
    }

    fn log_status(&self) {
        let usb_ok = self.vsys_pg.is_low();
        let charging = self.charge_state.is_low();

        let vbus_raw = read_adc1_avg(CH_VBUS);

        let vbat_raw = match expander::set_output(ExpPin::EnReadVbat, true) {
            Ok(()) => {
                system::delay_ms(3);
                let sample = read_adc1_avg(CH_VBAT);
                let _ = expander::set_output(ExpPin::EnReadVbat, false);
                sample
            }
            Err(e) => {
                console::warn!("power", "No se pudo habilitar EN_READ_VBAT: {:?}", e);
                None
            }
        };

        let pg_str = if usb_ok { "USB OK" } else { "SIN USB" };
        let chg_str = if charging { "CARGANDO" } else { "IDLE/LLENA" };

        match (vbus_raw, vbat_raw) {
            (Some(rv_bus), Some(rv_bat)) => {
                let vbus_mv = raw_to_mv_div2(rv_bus);
                let vbat_mv = raw_to_mv_div2(rv_bat);
                if vbat_mv >= 2500 {
                    console::info!(
                        "power",
                        "VBUS={} mV (raw {}) | VBAT={} mV (~{}%, raw {}) | {} | {}",
                        vbus_mv,
                        rv_bus,
                        vbat_mv,
                        vbat_percent(vbat_mv),
                        rv_bat,
                        pg_str,
                        chg_str,
                    );
                } else {
                    console::info!(
                        "power",
                        "VBUS={} mV (raw {}) | VBAT={} mV (sin bateria, raw {}) | {} | {}",
                        vbus_mv,
                        rv_bus,
                        vbat_mv,
                        rv_bat,
                        pg_str,
                        chg_str,
                    );
                }
            }
            _ => console::warn!("power", "Timeout leyendo LP_ADC (VBUS={:?}, VBAT={:?})", vbus_raw, vbat_raw),
        }
    }
}

impl Slice for Power {
    fn name(&self) -> &'static str {
        "power"
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => self.log_status(),
            &Event::Power(cmd) => match cmd {
                PowerCommand::Status => self.log_status(),
                PowerCommand::Sample => {
                    if let Some(sample) = self.read_sample() {
                        bus.emit(Event::Telemetry(Telemetry::Power(sample)));
                    }
                }
            },
            _ => {}
        }
    }
}