use esp_hal::{
    gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull},
    peripherals::{GPIO39, GPIO40, GPIO41, GPIO42, GPIO43, GPIO44, GPIO45, GPIO46},
};

use crate::drivers::sdhost::{
    self, CMD_CHECK_CRC, CMD_RESP_EXPECT, CMD_RESP_LONG, CMD_SEND_INIT, CMD_WAIT_PRVDATA,
    SdHostError,
};
use crate::kernel::{Event, EventBus, SdCommand, Slice};
use crate::kernel::arbiter::{self, Access, ArbiterError, Owner, ResourceId};
use crate::fs::fat32::Fat32Volume;
use crate::platform::{console, system};

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub enum SdError {
    NoCard,
    NotReady,
    Host(SdHostError),
    Timeout,
    UnsupportedCard,
    CardStatus(u32),
    WritePermissionDenied(ArbiterError),
}

impl From<SdHostError> for SdError {
    fn from(e: SdHostError) -> Self {
        Self::Host(e)
    }
}

/// Interfaz genérica de dispositivo de bloques (512 B) para desacoplar FAT32 del bus físico.
pub trait BlockDevice {
    fn num_blocks(&self) -> u64;
    fn read_block(&mut self, lba: u32, buf: &mut [u8; 512]) -> Result<(), SdError>;
    fn read_blocks(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), SdError>;
    fn write_block(&mut self, lba: u32, buf: &[u8; 512]) -> Result<(), SdError>;
    fn write_blocks(&mut self, lba: u32, buf: &[u8]) -> Result<(), SdError>;
    fn write_zero_blocks(&mut self, lba: u32, count: u32) -> Result<(), SdError>;
}

#[derive(Clone, Copy)]
pub struct CardInfo {
    pub sdhc: bool,
    pub rca: u16,
    pub total_sectors: u64,
    pub mid: u8,
    pub product: [u8; 5],
}

impl CardInfo {
    pub fn product_str(&self) -> &str {
        core::str::from_utf8(&self.product).unwrap_or("?????")
    }

    pub fn size_mib(&self) -> u64 {
        self.total_sectors / 2048
    }
}

pub struct SdCard {
    detect: Input<'static>,
    pwr_en: Output<'static>,
    info: Option<CardInfo>,
    vol: Option<Fat32Volume>,
    stream_write: Option<crate::fs::vfs::ActiveStreamWrite>,
    video: Option<crate::fs::video_stream::ActiveVideo>,
}
impl SdCard {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        clk: GPIO43<'static>,
        cmd: GPIO44<'static>,
        d0: GPIO39<'static>,
        d1: GPIO40<'static>,
        d2: GPIO41<'static>,
        d3: GPIO42<'static>,
        detect: GPIO45<'static>,
        pwr_en: GPIO46<'static>,
    ) -> Self {
        // Tomamos ownership de los 6 pines SDMMC Slot 0 para garantizar exclusividad
        let _ = (clk, cmd, d0, d1, d2, d3);

        Self::enable_ldo_vo4_3v3();
        sdhost::park_slot0_pins();

        Self {
            detect: Input::new(detect, InputConfig::default().with_pull(Pull::Up)),
            pwr_en: Output::new(pwr_en, Level::Low, OutputConfig::default()),
            info: None,
            vol: None,
            stream_write: None,
            video: None,
        }
    }

    pub fn is_inserted(&self) -> bool {
        self.detect.is_low()
    }

    /// Enciende el LDO interno VO4 (ext_ldo[4] = PMU +0x1D8/+0x1DC) a 3.3 V
    /// para alimentar VDD_IO_5 / VDD_SDIO (GPIO39..48), apagado por Psram::new().
    fn enable_ldo_vo4_3v3() {
        unsafe {
            (0x5011_51DC as *mut u32).write_volatile(0x5700_0000);
            (0x5011_51D8 as *mut u32).write_volatile(0x4020_0180);
        }
        system::delay_ms(15);
    }

    fn init_card(&mut self) -> Result<CardInfo, SdError> {
        self.info = None;
        self.vol = None;
        self.stream_write = None;
        self.stream_write = None;
        Self::enable_ldo_vo4_3v3();
        if !self.is_inserted() {
            return Err(SdError::NoCard);
        }

        // 1) Corte limpio de energía en U11 (SY6280AAC, activo ALTO) sin back-powering
        sdhost::park_slot0_pins();
        self.pwr_en.set_low();
        system::delay_ms(150);
        self.pwr_en.set_high();
        system::delay_ms(100);

        // 2) Mapear GPIO39..44 a SDMMC Slot 0 (IO_MUX Func 0) y levantar SDHOST @ 200-400 kHz
        sdhost::configure_slot0_pins();
        sdhost::init_slot(0)?;

        // 3) CMD0 (GO_IDLE_STATE) con SEND_INIT (el hardware envía los 80 clocks iniciales)
        sdhost::send_cmd(0, 0, 0, CMD_SEND_INIT)?;
        system::delay_ms(2);

        // 4) CMD8 (SEND_IF_COND: 2.7-3.6V, patrón 0xAA) -> obligatorio en SD v2 / SDHC / SDXC
        let r8 = sdhost::send_cmd(0, 8, 0x0000_01AA, CMD_RESP_EXPECT | CMD_CHECK_CRC)?;
        if (r8[0] & 0xFFF) != 0x1AA {
            console::warn!("sd", "CMD8 respuesta invalida: 0x{:08X}", r8[0]);
            return Err(SdError::UnsupportedCard);
        }
        console::info!("sd", "CMD8 OK (R7=0x{:08X})", r8[0]);

        // 5) CMD55 + ACMD41 (HCS=1, ventana 2.7-3.6V, S18R=0 -> 3.3V) hasta bit 31 (ready) = 1
        let t0 = system::uptime_ms();
        let ocr = loop {
            sdhost::send_cmd(0, 55, 0, CMD_RESP_EXPECT | CMD_CHECK_CRC)?;
            // ACMD41 devuelve R3 (sin CRC válido)
            let r41 = sdhost::send_cmd(0, 41, 0x40FF_8000, CMD_RESP_EXPECT)?;
            if (r41[0] & (1 << 31)) != 0 {
                break r41[0];
            }
            if system::uptime_ms().saturating_sub(t0) > 1500 {
                return Err(SdError::Timeout);
            }
            system::delay_ms(5);
        };
        let sdhc = (ocr & (1 << 30)) != 0;
        console::info!("sd", "ACMD41 OK (OCR=0x{:08X}, SDHC/SDXC={})", ocr, sdhc);

        // 6) CMD2 (ALL_SEND_CID, respuesta larga R2 = 128 bits)
        let cid = sdhost::send_cmd(0, 2, 0, CMD_RESP_EXPECT | CMD_RESP_LONG)?;
        let mid = (cid[3] >> 24) as u8;
        let raw_pnm = [
            (cid[3] & 0xFF) as u8,
            ((cid[2] >> 24) & 0xFF) as u8,
            ((cid[2] >> 16) & 0xFF) as u8,
            ((cid[2] >> 8) & 0xFF) as u8,
            (cid[2] & 0xFF) as u8,
        ];
        let mut product = [b'?'; 5];
        for (dst, &src) in product.iter_mut().zip(raw_pnm.iter()) {
            *dst = if (0x20..=0x7E).contains(&src) { src } else { b'?' };
        }

        // 7) CMD3 (SEND_RELATIVE_ADDR) -> obtener RCA de la tarjeta
        let r3 = sdhost::send_cmd(0, 3, 0, CMD_RESP_EXPECT | CMD_CHECK_CRC)?;
        let rca = (r3[0] >> 16) as u16;
        if rca == 0 {
            return Err(SdError::UnsupportedCard);
        }

        // 8) CMD9 (SEND_CSD) -> capacidad exacta en sectores de 512 B
        let csd = sdhost::send_cmd(
            0,
            9,
            u32::from(rca) << 16,
            CMD_RESP_EXPECT | CMD_RESP_LONG,
        )?;
        let csd_ver = (csd[3] >> 30) & 0x3;
        let total_sectors = if csd_ver == 1 {
            // CSD v2.0 (SDHC / SDXC)
            let c_size = ((csd[2] & 0x3F) << 16) | (csd[1] >> 16);
            (u64::from(c_size) + 1) * 1024
        } else {
            // CSD v1.0 (SDSC)
            let read_bl_len = (csd[2] >> 16) & 0x0F;
            let c_size = ((csd[2] & 0x03FF) << 2) | ((csd[1] >> 30) & 0x03);
            let c_size_mult = (csd[1] >> 15) & 0x07;
            let bytes = (u64::from(c_size) + 1) << (c_size_mult + 2 + read_bl_len);
            bytes / 512
        };

        // 9) CMD7 (SELECT_CARD) -> pasar la tarjeta a Transfer State
        sdhost::send_cmd(
            0,
            7,
            u32::from(rca) << 16,
            CMD_RESP_EXPECT | CMD_CHECK_CRC | CMD_WAIT_PRVDATA,
        )?;
        sdhost::wait_not_busy(250)?;

        if !sdhc {
            // SDSC: fijar tamaño de bloque en 512 B (CMD16)
            sdhost::send_cmd(0, 16, 512, CMD_RESP_EXPECT | CMD_CHECK_CRC)?;
        }

        // 10) Cambiar a bus de 4 bits (CMD55 + ACMD6 arg=2) y subir reloj (~10-20 MHz)
        sdhost::send_cmd(0, 55, u32::from(rca) << 16, CMD_RESP_EXPECT | CMD_CHECK_CRC)?;
        sdhost::send_cmd(0, 6, 2, CMD_RESP_EXPECT | CMD_CHECK_CRC)?;
        sdhost::set_bus_width_4bit(0, true)?;
        sdhost::set_card_clock_div(0, 1)?;

        // 11) Verificación de lectura de datos (ACMD51 = SEND_SCR, 8 bytes de ROM de la tarjeta)
        let mut scr = [0xAAu8; 8];
        let _ = sdhost::send_cmd(0, 55, u32::from(rca) << 16, CMD_RESP_EXPECT | CMD_CHECK_CRC);
        if sdhost::read_bytes_dma(0, 51, 0, &mut scr).is_ok() {
            console::info!("sd", "SCR={:02X} {:02X} {:02X} {:02X}", scr[0], scr[1], scr[2], scr[3]);
        }
        let info = CardInfo {
            sdhc,
            rca,
            total_sectors,
            mid,
            product,
        };
        self.info = Some(info);
        Ok(info)
    }

    fn try_mount(&mut self) {
        match Fat32Volume::mount(self) {
            Ok(mut v) => {
                console::info!(
                    "fs",
                    "Volumen FAT32 '{}' montado (LBA {}, clusters {} KiB, {} clusters)",
                    v.label_str(),
                    v.part_lba,
                    (v.spc * 512) / 1024,
                    v.total_clusters,
                );
                crate::fs::vfs::ensure_system_dirs(&mut v, self);
                self.vol = Some(v);
            }
            Err(e) => {
                self.vol = None;
                console::warn!(
                    "fs",
                    "Sin volumen FAT32 montado ({:?}) — usa 'sd format confirm' si la tarjeta es nueva",
                    e
                );
            }
        }
    }

    fn log_info(&self) {
        let det = if self.is_inserted() {
            "INSERTADA (LOW)"
        } else {
            "AUSENTE (HIGH)"
        };
        match self.info {
            Some(info) => {
                let gib_x10 = (info.total_sectors * 10) / (2 * 1024 * 1024);
                console::info!(
                    "sd",
                    "SDHOST 4-bit {} | {} '{}' (MID=0x{:02X}, RCA=0x{:04X}) | {}.{} GiB ({} MiB, {} sectores)",
                    det,
                    if info.sdhc { "SDHC/SDXC" } else { "SDSC" },
                    info.product_str(),
                    info.mid,
                    info.rca,
                    gib_x10 / 10,
                    gib_x10 % 10,
                    info.size_mib(),
                    info.total_sectors,
                );
            }
            None => {
                console::info!(
                    "sd",
                    "Ranura microSD: {} | No inicializada (usa 'sd init')",
                    det
                );
            }
        }
    }

    fn dump_sector(&mut self, lba: u32) {
        let mut buf = [0u8; 512];
        let t0 = system::uptime_us();
        if let Err(e) = self.read_block(lba, &mut buf) {
            console::warn!("sd", "Error leyendo sector {}: {:?}", lba, e);
            return;
        }
        let dt_us = system::uptime_us().saturating_sub(t0);
        console::info!(
            "sd",
            "Sector {} leido en {} us (firma [510..512] = {:02X} {:02X}):",
            lba,
            dt_us,
            buf[510],
            buf[511],
        );
        for row in 0..4 {
            let off = row * 16;
            let s = &buf[off..off + 16];
            console::info!(
                "sd",
                "{:03X}: {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X}  {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X}",
                off,
                s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
                s[8], s[9], s[10], s[11], s[12], s[13], s[14], s[15],
            );
        }

        if lba == 0 && buf[510] == 0x55 && buf[511] == 0xAA {
            for p in 0..4 {
                let e = &buf[446 + p * 16..446 + (p + 1) * 16];
                let ptype = e[4];
                if ptype != 0 {
                    let start = u32::from_le_bytes([e[8], e[9], e[10], e[11]]);
                    let count = u32::from_le_bytes([e[12], e[13], e[14], e[15]]);
                    let fs = match ptype {
                        0x07 => "exFAT/NTFS",
                        0x0B | 0x0C => "FAT32",
                        0x06 | 0x0E => "FAT16",
                        0x83 => "Linux",
                        _ => "Otro",
                    };
                    console::info!(
                        "sd",
                        "  Part #{}: type=0x{:02X} ({}) start={} sectores={} ({} MiB)",
                        p + 1,
                        ptype,
                        fs,
                        start,
                        count,
                        u64::from(count) / 2048,
                    );
                }
            }
        }
    }
}

fn check_card_status(resp0: u32) -> Result<(), SdError> {
    if (resp0 & 0xFFFF_E008) != 0 {
        return Err(SdError::CardStatus(resp0));
    }
    Ok(())
}

fn retry_sd_io<F>(mut op: F) -> Result<(), SdError>
where
    F: FnMut() -> Result<u32, SdHostError>,
{
    let mut last_err = SdError::Timeout;
    for attempt in 0..3u8 {
        match op().map_err(SdError::from).and_then(check_card_status) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = e;
                let _ = sdhost::wait_not_busy(250);
                if attempt < 2 {
                    console::warn!("sd", "Error transitorio SD ({:?}), reintento {}/2...", e, attempt + 1);
                }
            }
        }
    }
    Err(last_err)
}

impl BlockDevice for SdCard {
    fn num_blocks(&self) -> u64 {
        self.info.map(|i| i.total_sectors).unwrap_or(0)
    }

    fn read_block(&mut self, lba: u32, buf: &mut [u8; 512]) -> Result<(), SdError> {
        let Some(info) = self.info else {
            return Err(SdError::NotReady);
        };
        let addr = if info.sdhc {
            lba
        } else {
            lba.checked_mul(512).ok_or(SdError::UnsupportedCard)?
        };
        retry_sd_io(|| sdhost::read_bytes_dma(0, 17, addr, buf))
    }

    fn write_block(&mut self, lba: u32, buf: &[u8; 512]) -> Result<(), SdError> {
        let _write_lease =
            arbiter::try_acquire(ResourceId::SdWrite, Owner::Core0Sd, Access::WriteExclusive)
                .map_err(SdError::WritePermissionDenied)?;
        let Some(info) = self.info else {
            return Err(SdError::NotReady);
        };
        let addr = if info.sdhc {
            lba
        } else {
            lba.checked_mul(512).ok_or(SdError::UnsupportedCard)?
        };
        retry_sd_io(|| sdhost::write_block_dma(0, 24, addr, buf))
    }

    fn write_zero_blocks(&mut self, lba: u32, count: u32) -> Result<(), SdError> {
        let _write_lease =
            arbiter::try_acquire(ResourceId::SdWrite, Owner::Core0Sd, Access::WriteExclusive)
                .map_err(SdError::WritePermissionDenied)?;
        let Some(info) = self.info else {
            return Err(SdError::NotReady);
        };
        let mut done = 0u32;
        while done < count {
            let chunk = (count - done).min(8) as usize;
            let addr = if info.sdhc {
                lba + done
            } else {
                (lba + done)
                    .checked_mul(512)
                    .ok_or(SdError::UnsupportedCard)?
            };
            retry_sd_io(|| sdhost::write_zero_blocks_dma(0, addr, chunk))?;
            done += chunk as u32;
        }
        Ok(())
    }

    fn read_blocks(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), SdError> {
        if buf.is_empty() {
            return Ok(());
        }
        if (buf.len() % 512) != 0 {
            return Err(SdError::Host(SdHostError::InvalidLen));
        }
        let Some(info) = self.info else {
            return Err(SdError::NotReady);
        };
        let total_secs = (buf.len() / 512) as u32;
        let mut done = 0u32;
        while done < total_secs {
            let chunk = (total_secs - done).min(8);
            let addr = if info.sdhc {
                lba + done
            } else {
                (lba + done)
                    .checked_mul(512)
                    .ok_or(SdError::UnsupportedCard)?
            };
            let byte_off = (done as usize) * 512;
            let byte_len = (chunk as usize) * 512;
            retry_sd_io(|| {
                sdhost::read_blocks_dma(0, addr, &mut buf[byte_off..byte_off + byte_len])
            })?;
            done += chunk;
        }
        Ok(())
    }

    fn write_blocks(&mut self, lba: u32, buf: &[u8]) -> Result<(), SdError> {
        if buf.is_empty() {
            return Ok(());
        }
        if (buf.len() % 512) != 0 {
            return Err(SdError::Host(SdHostError::InvalidLen));
        }
        let _write_lease =
            arbiter::try_acquire(ResourceId::SdWrite, Owner::Core0Sd, Access::WriteExclusive)
                .map_err(SdError::WritePermissionDenied)?;
        let Some(info) = self.info else {
            return Err(SdError::NotReady);
        };
        let total_secs = (buf.len() / 512) as u32;
        let mut done = 0u32;
        while done < total_secs {
            let chunk = (total_secs - done).min(8);
            let addr = if info.sdhc {
                lba + done
            } else {
                (lba + done)
                    .checked_mul(512)
                    .ok_or(SdError::UnsupportedCard)?
            };
            let byte_off = (done as usize) * 512;
            let byte_len = (chunk as usize) * 512;
            retry_sd_io(|| {
                sdhost::write_blocks_dma(0, addr, &buf[byte_off..byte_off + byte_len])
            })?;
            done += chunk;
        }
        Ok(())
    }
}

impl Slice for SdCard {
    fn name(&self) -> &'static str {
        "sd"
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => self.log_info(),
            &Event::Sd(cmd) => match cmd {
                SdCommand::Init => match self.init_card() {
                    Ok(_) => {
                        self.log_info();
                        self.try_mount();
                    }
                    Err(e) => console::warn!("sd", "Fallo al iniciar microSD (SDHOST): {:?}", e),
                },
                SdCommand::Info => self.log_info(),
                SdCommand::Dump(lba) => self.dump_sector(lba),
                SdCommand::Format => {
                    self.vol = None;
                    self.video = None;
                    match crate::fs::fat32::format_fat32(self) {
                        Ok(rep) => {
                            console::info!(
                                "fs",
                                "FAT32 PIZZAOS listo en {} ms ({} clusters x {} KiB, FAT={} sect) | Carpetas: /bin /img /vid /cfg /logs",
                                rep.elapsed_ms,
                                rep.total_clusters,
                                rep.cluster_kib,
                                rep.fat_sectors,
                            );
                            self.try_mount();
                        }
                        Err(e) => console::warn!("fs", "Error formateando microSD: {:?}", e),
                    }
                }
            },
            &Event::Fs(cmd) => {
                let mut vol = self.vol.take();
                let mut stream = self.stream_write.take();
                crate::fs::vfs::handle_command(&mut vol, &mut stream, self, cmd, bus);
                self.vol = vol;
                self.stream_write = stream;
            }
            &Event::Video(cmd) => {
                let vol = self.vol.take();
                let mut video = self.video.take();
                crate::fs::video_stream::handle_command(&vol, &mut video, self, cmd, bus);
                self.vol = vol;
                self.video = video;
            }
            Event::MediaTick if self.video.is_some() => {
                let vol = self.vol.take();
                let mut video = self.video.take();
                crate::fs::video_stream::tick(&vol, &mut video, self, bus);
                self.vol = vol;
                self.video = video;
            }
            _ => {}
        }
    }
}