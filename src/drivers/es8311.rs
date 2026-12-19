/// Driver bare-metal I2C1 para el códec DAC mono ES8311 (0x18) en modo esclavo I2S Philips 16-bit.

use crate::drivers::i2c::{self, Bus, I2cError};
use crate::platform::system;

pub const ES8311_ADDR: u8 = 0x18;

const REG_RESET: u8 = 0x00;
const REG_CLK_MGR1: u8 = 0x01;
const REG_CLK_MGR2: u8 = 0x02;
const REG_CLK_MGR3: u8 = 0x03;
const REG_CLK_MGR4: u8 = 0x04;
const REG_CLK_MGR5: u8 = 0x05;
const REG_CLK_MGR6: u8 = 0x06;
const REG_CLK_MGR7: u8 = 0x07;
const REG_CLK_MGR8: u8 = 0x08;
const REG_SDP_IN: u8 = 0x09;
const REG_SDP_OUT: u8 = 0x0A;
const REG_SYS_0D: u8 = 0x0D;
const REG_SYS_0E: u8 = 0x0E;
const REG_SYS_12: u8 = 0x12;
const REG_SYS_13: u8 = 0x13;
const REG_SYS_14: u8 = 0x14;
const REG_ADC_1C: u8 = 0x1C;
const REG_DAC_31: u8 = 0x31;
const REG_DAC_32: u8 = 0x32;
const REG_DAC_37: u8 = 0x37;
const REG_GP_44: u8 = 0x44;
const REG_GP_45: u8 = 0x45;
const REG_CHIP_ID1: u8 = 0xFD;
const REG_CHIP_ID2: u8 = 0xFE;
const REG_CHIP_VER: u8 = 0xFF;

fn write_reg(reg: u8, val: u8) -> Result<(), I2cError> {
    i2c::write_bus(Bus::I2c1, ES8311_ADDR, &[reg, val])
}

fn read_reg(reg: u8) -> Result<u8, I2cError> {
    let mut buf = [0u8; 1];
    i2c::write_read_bus(Bus::I2c1, ES8311_ADDR, &[reg], &mut buf)?;
    Ok(buf[0])
}

/// Lee los registros de identificación (`0xFD=0x83`, `0xFE=0x11`, `0xFF=rev`).
pub fn read_chip_id() -> Result<[u8; 3], I2cError> {
    Ok([
        read_reg(REG_CHIP_ID1)?,
        read_reg(REG_CHIP_ID2)?,
        read_reg(REG_CHIP_VER)?,
    ])
}

/// Mapea porcentaje `0..=100` a `REG_DAC_32` (`0x00` = silencio, `1..=100` = `-45..0 dB`, `0xBF` = 0 dB).
pub fn volume_pct_to_reg(pct: u8) -> u8 {
    let pct = pct.min(100);
    if pct == 0 {
        0x00
    } else {
        (100 + (u16::from(pct) * 91) / 100) as u8
    }
}

pub fn set_volume(pct: u8) -> Result<u8, I2cError> {
    let raw = volume_pct_to_reg(pct);
    write_reg(REG_DAC_32, raw)?;
    Ok(raw)
}

pub fn set_mute(muted: bool) -> Result<(), I2cError> {
    write_reg(REG_DAC_31, if muted { 0x60 } else { 0x00 })
}

/// Inicializa el ES8311 como esclavo I2S Philips 16-bit con `MCLK = 256 * Fs`.
/// Importante: el ESP32-P4 debe estar generando MCLK en GPIO33 antes de invocar esta función.
pub fn init_dac_256fs(volume_pct: u8) -> Result<[u8; 3], I2cError> {
    let id = read_chip_id()?;

    // Inmunidad a ruido I2C recomendada por Espressif en es8311.c
    write_reg(REG_GP_44, 0x08)?;
    write_reg(REG_GP_44, 0x08)?;

    // Reset completo + encendido de máquina de estados (CSM_ON=1, modo Slave)
    write_reg(REG_RESET, 0x1F)?;
    system::delay_ms(20);
    write_reg(REG_RESET, 0x00)?;
    write_reg(REG_RESET, 0x80)?;

    // Clock manager: MCLK desde pin externo, divisores exactos para 256 * Fs (single speed)
    write_reg(REG_CLK_MGR1, 0x3F)?; // Todos los clocks internos activos, fuente = MCLK pin
    write_reg(REG_CLK_MGR2, 0x00)?; // pre_div = 1, pre_multi = 1x
    write_reg(REG_CLK_MGR3, 0x10)?; // single speed, adc_osr = 0x10
    write_reg(REG_CLK_MGR4, 0x10)?; // dac_osr = 0x10 (64x OSR para 256fs)
    write_reg(REG_CLK_MGR5, 0x00)?; // adc_div = 1, dac_div = 1
    write_reg(REG_CLK_MGR6, 0x03)?; // bclk_div = 4
    write_reg(REG_CLK_MGR7, 0x00)?; // lrck_h = 0x00
    write_reg(REG_CLK_MGR8, 0xFF)?; // lrck_l = 0xFF (256 - 1)

    // Puerto serie digital: 16-bit (bits[4:2] = 0b011), I2S Philips (bits[1:0] = 0b00)
    write_reg(REG_SDP_IN, 0x0C)?;
    write_reg(REG_SDP_OUT, 0x0C)?;

    // Encendido de bloques analógicos y DAC en silencio (anti-pop)
    write_reg(REG_DAC_31, 0x60)?; // Soft-mute durante el power-up
    write_reg(REG_SYS_0D, 0x01)?; // Power-up analógico / VMID
    write_reg(REG_SYS_0E, 0x02)?; // Power-up modulador / PGA
    write_reg(REG_SYS_12, 0x00)?; // Power-up DAC
    write_reg(REG_SYS_13, 0x10)?; // Habilita driver de salida hacia amplificador NS4150B
    write_reg(REG_SYS_14, 0x1A)?; // Defaults de entrada analógica
    write_reg(REG_ADC_1C, 0x6A)?; // Defaults digitales ADC
    write_reg(REG_DAC_37, 0x08)?; // Rampa suave DAC / bypass EQ
    write_reg(REG_GP_45, 0x00)?;  // Operación normal

    system::delay_ms(20);
    let _ = set_volume(volume_pct)?;
    set_mute(false)?;

    Ok(id)
}