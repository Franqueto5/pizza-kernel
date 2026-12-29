use esp_hal::{
    gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull},
    peripherals::{GPIO39, GPIO40, GPIO41, GPIO42, GPIO43, GPIO44, GPIO45, GPIO46},
};

use crate::drivers::sdhost::{
    self, CMD_CHECK_CRC, CMD_RESP_EXPECT, CMD_RESP_LONG, CMD_SEND_INIT, CMD_WAIT_PRVDATA,
    SdHostError,
};
use crate::kernel::{
    Event, EventBus, EventMask, FsCommand, SdCommand, Slice,
    runtime::{self, FdDirOut, FdOp, FdStatOut},
};
use crate::kernel::arbiter::{self, Access, Owner, ResourceId};
use crate::fs::{
    BlockDevice, BlockError, FsError,
    fat32::Fat32Volume,
    fd::{FdTable, OpenMode, SeekFrom},
};
use crate::platform::{boot, console, system, timer};

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub enum SdError {
    NoCard,
    NotReady,
    Host(SdHostError),
    Timeout,
    UnsupportedCard,
    CardStatus(u32),
}

impl From<SdHostError> for SdError {
    fn from(e: SdHostError) -> Self {
        Self::Host(e)
    }
}

impl From<SdError> for BlockError {
    fn from(e: SdError) -> Self {
        match e {
            SdError::NoCard => Self::NoMedia,
            SdError::NotReady => Self::NotReady,
            SdError::Timeout => Self::Timeout,
            SdError::UnsupportedCard => Self::Unsupported,
            SdError::Host(SdHostError::InvalidLen) => Self::InvalidParam,
            SdError::Host(_) => Self::IoError(0),
            SdError::CardStatus(s) => Self::IoError(s),
        }
    }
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
    fds: FdTable,
    stream_write: Option<crate::fs::vfs::ActiveStreamWrite>,
    video: Option<crate::fs::video_stream::ActiveVideo>,
    boot_script_loaded: bool,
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

        boot::enable_ldo_vo4_3v3();
        sdhost::park_slot0_pins();

        Self {
            detect: Input::new(detect, InputConfig::default().with_pull(Pull::Up)),
            pwr_en: Output::new(pwr_en, Level::Low, OutputConfig::default()),
            info: None,
            vol: None,
            fds: FdTable::new(),
            stream_write: None,
            video: None,
            boot_script_loaded: false,
        }
    }

    pub fn is_inserted(&self) -> bool {
        self.detect.is_low()
    }

    fn init_card(&mut self) -> Result<CardInfo, SdError> {
        self.info = None;
        self.vol = None;
        self.stream_write = None;
        boot::enable_ldo_vo4_3v3();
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
                if !self.boot_script_loaded {
                    self.boot_script_loaded = true;
                    self.load_init_rc(false);
                }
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


    fn load_init_rc(&mut self, verbose_missing: bool) {
        let Some(mut vol) = self.vol.take() else {
            if verbose_missing {
                console::warn!("init", "microSD no montada (usa 'sd init')");
            }
            return;
        };
        let mut fds = core::mem::replace(&mut self.fds, FdTable::new());
        let mut buf = [0u8; runtime::init_rc::MAX_SCRIPT_LEN];
        let mut total = 0usize;
        let open_res = fds.open(&mut vol, self, "/cfg/init.rc", OpenMode::Read);
        match open_res {
            Ok(fd) => {
                while total < buf.len() {
                    match fds.read(&vol, self, fd, &mut buf[total..]) {
                        Ok(0) => break,
                        Ok(n) => total += n,
                        Err(e) => {
                            console::warn!("init", "Error leyendo /cfg/init.rc: {:?}", e);
                            break;
                        }
                    }
                }
                let _ = fds.close(&mut vol, self, fd);
                self.vol = Some(vol);
                self.fds = fds;
                if total == 0 {
                    if verbose_missing {
                        console::info!("init", "/cfg/init.rc esta vacio");
                    }
                    return;
                }
                console::info!("init", "Cargando /cfg/init.rc ({} B)...", total);
                runtime::init_rc::load(&buf[..total]);
            }
            Err(FsError::NotFound) => {
                self.vol = Some(vol);
                self.fds = fds;
                if verbose_missing {
                    console::warn!("init", "/cfg/init.rc no existe (usa 'initrc set <cmds>')");
                }
            }
            Err(e) => {
                self.vol = Some(vol);
                self.fds = fds;
                console::warn!("init", "No se pudo abrir /cfg/init.rc: {:?}", e);
            }
        }
    }

    fn save_init_rc(&mut self, append: bool) {
        let mut staged = [0u8; runtime::init_rc::MAX_SCRIPT_LEN];
        let Some(staged_len) = runtime::init_rc::take_pending_save(&mut staged) else {
            return;
        };
        let Some(mut vol) = self.vol.take() else {
            console::warn!("init", "microSD no montada — no se pudo guardar /cfg/init.rc");
            return;
        };
        let mut fds = core::mem::replace(&mut self.fds, FdTable::new());

        let mut final_buf = [0u8; runtime::init_rc::MAX_SCRIPT_LEN];
        let mut final_len = 0usize;

        if append {
            if let Ok(fd) = fds.open(&mut vol, self, "/cfg/init.rc", OpenMode::Read) {
                while final_len < final_buf.len() {
                    match fds.read(&vol, self, fd, &mut final_buf[final_len..]) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => final_len += n,
                    }
                }
                let _ = fds.close(&mut vol, self, fd);
            }
            if final_len > 0 && final_buf[final_len - 1] != b'\n' && final_len < final_buf.len() {
                final_buf[final_len] = b'\n';
                final_len += 1;
            }
        }

        let copy_len = staged_len.min(final_buf.len().saturating_sub(final_len));
        final_buf[final_len..final_len + copy_len].copy_from_slice(&staged[..copy_len]);
        final_len += copy_len;

        let res = match fds.open(&mut vol, self, "/cfg/init.rc", OpenMode::WriteTruncate) {
            Ok(fd) => {
                let w = fds.write(&mut vol, self, fd, &final_buf[..final_len]);
                let c = fds.close(&mut vol, self, fd);
                w.and(c)
            }
            Err(e) => Err(e),
        };

        self.vol = Some(vol);
        self.fds = fds;

        match res {
            Ok(()) => console::info!(
                "init",
                "Guardado /cfg/init.rc ({} B) — proba 'initrc show' o reinicia con CTRL+R",
                final_len
            ),
            Err(e) => console::warn!("init", "Error guardando /cfg/init.rc: {:?}", e),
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

fn fs_err_to_abi(e: FsError) -> i32 {
    match e {
        FsError::NotFound => -2,          // PIZZA_ERR_NOT_FOUND
        FsError::PermissionDenied => -3,  // PIZZA_ERR_NO_PERM
        FsError::Busy => -4,              // PIZZA_ERR_BUSY
        FsError::NoSpace => -5,           // PIZZA_ERR_NO_MEM
        FsError::Io(_) => -6,             // PIZZA_ERR_IO
        FsError::NotMounted => -7,        // PIZZA_ERR_NOT_READY
        FsError::TooManyOpenFiles => -9,  // PIZZA_ERR_TOO_MANY
        FsError::InvalidFs
        | FsError::NotAFile
        | FsError::NotADir
        | FsError::InvalidName
        | FsError::DuplicateStem
        | FsError::AmbiguousName
        | FsError::InvalidFd => -1,       // PIZZA_ERR_INVALID
    }
}

impl SdCard {
    fn handle_fd_sync(&mut self) {
        let Some(op) = runtime::fs_sync::take_req() else {
            return;
        };
        let Some(mut vol) = self.vol.take() else {
            runtime::fs_sync::set_result(-7); // PIZZA_ERR_NOT_READY
            return;
        };
        let mut fds = core::mem::replace(&mut self.fds, FdTable::new());

        let rc: i32 = match op {
            FdOp::Open {
                path_ptr,
                path_len,
                mode,
            } => {
                let path = unsafe {
                    let bytes = core::slice::from_raw_parts(path_ptr as *const u8, path_len);
                    core::str::from_utf8(bytes).ok()
                };
                match (path, mode) {
                    (Some(p), 0) => match fds.open(&mut vol, self, p, OpenMode::Read) {
                        Ok(fd) => fd as i32,
                        Err(e) => fs_err_to_abi(e),
                    },
                    (Some(p), 1) => match fds.open(&mut vol, self, p, OpenMode::WriteTruncate) {
                        Ok(fd) => fd as i32,
                        Err(e) => fs_err_to_abi(e),
                    },
                    (Some(p), 2) => match fds.open(&mut vol, self, p, OpenMode::Append) {
                        Ok(fd) => fd as i32,
                        Err(e) => fs_err_to_abi(e),
                    },
                    _ => -1,
                }
            }
            FdOp::OpenDir { path_ptr, path_len } => {
                let path = unsafe {
                    let bytes = core::slice::from_raw_parts(path_ptr as *const u8, path_len);
                    core::str::from_utf8(bytes).ok()
                };
                match path {
                    Some(p) => match fds.open_dir(&vol, self, p) {
                        Ok(fd) => fd as i32,
                        Err(e) => fs_err_to_abi(e),
                    },
                    None => -1,
                }
            }
            FdOp::Read {
                fd,
                out_ptr,
                out_len,
            } => {
                if fd <= 0 {
                    -1
                } else {
                    let out = unsafe { core::slice::from_raw_parts_mut(out_ptr as *mut u8, out_len) };
                    match fds.read(&vol, self, fd as u32, out) {
                        Ok(n) => n as i32,
                        Err(e) => fs_err_to_abi(e),
                    }
                }
            }
            FdOp::Write {
                fd,
                data_ptr,
                data_len,
            } => {
                if fd <= 0 {
                    -1
                } else {
                    let data = unsafe { core::slice::from_raw_parts(data_ptr as *const u8, data_len) };
                    match fds.write(&mut vol, self, fd as u32, data) {
                        Ok(n) => n as i32,
                        Err(e) => fs_err_to_abi(e),
                    }
                }
            }
            FdOp::Seek { fd, offset, whence } => {
                if fd <= 0 {
                    -1
                } else {
                    let from = match whence {
                        0 if offset >= 0 => Some(SeekFrom::Start(offset as u32)),
                        1 => Some(SeekFrom::Current(offset)),
                        2 => Some(SeekFrom::End(offset)),
                        _ => None,
                    };
                    match from {
                        Some(f) => match fds.seek(&vol, self, fd as u32, f) {
                            Ok(pos) => pos as i32,
                            Err(e) => fs_err_to_abi(e),
                        },
                        None => -1,
                    }
                }
            }
            FdOp::ReadDir { fd, out_entry_ptr } => {
                if fd <= 0 || out_entry_ptr == 0 {
                    -1
                } else {
                    match fds.readdir(&vol, self, fd as u32) {
                        Ok(Some(info)) => {
                            let dst = unsafe { &mut *(out_entry_ptr as *mut FdDirOut) };
                            dst.name = info.name;
                            dst.name_len = info.name_len;
                            dst.is_dir = u8::from(info.is_dir);
                            dst._pad = [0; 2];
                            dst.size = info.size;
                            1
                        }
                        Ok(None) => 0,
                        Err(e) => fs_err_to_abi(e),
                    }
                }
            }
            FdOp::Stat {
                path_ptr,
                path_len,
                out_stat_ptr,
            } => {
                let path = unsafe {
                    let bytes = core::slice::from_raw_parts(path_ptr as *const u8, path_len);
                    core::str::from_utf8(bytes).ok()
                };
                match path {
                    Some(p) if out_stat_ptr != 0 => match fds.stat(&vol, self, p) {
                        Ok(st) => {
                            let dst = unsafe { &mut *(out_stat_ptr as *mut FdStatOut) };
                            dst.size = st.size;
                            dst.is_dir = u8::from(st.is_dir);
                            dst._pad = [0; 3];
                            0
                        }
                        Err(e) => fs_err_to_abi(e),
                    },
                    _ => -1,
                }
            }
            FdOp::Remove { path_ptr, path_len } => {
                let path = unsafe {
                    let bytes = core::slice::from_raw_parts(path_ptr as *const u8, path_len);
                    core::str::from_utf8(bytes).ok()
                };
                match path {
                    Some(p) => match fds.remove(&mut vol, self, p) {
                        Ok(()) => 0,
                        Err(e) => fs_err_to_abi(e),
                    },
                    None => -1,
                }
            }
            FdOp::Rename {
                src_ptr,
                src_len,
                dst_ptr,
                dst_len,
            } => {
                let src = unsafe {
                    let bytes = core::slice::from_raw_parts(src_ptr as *const u8, src_len);
                    core::str::from_utf8(bytes).ok()
                };
                let dst = unsafe {
                    let bytes = core::slice::from_raw_parts(dst_ptr as *const u8, dst_len);
                    core::str::from_utf8(bytes).ok()
                };
                match (src, dst) {
                    (Some(s), Some(d)) => match fds.rename(&mut vol, self, s, d) {
                        Ok(()) => 0,
                        Err(e) => fs_err_to_abi(e),
                    },
                    _ => -1,
                }
            }
            FdOp::Mkdir { path_ptr, path_len } => {
                let path = unsafe {
                    let bytes = core::slice::from_raw_parts(path_ptr as *const u8, path_len);
                    core::str::from_utf8(bytes).ok()
                };
                match path {
                    Some(p) => match fds.mkdir(&mut vol, self, p) {
                        Ok(()) => 0,
                        Err(e) => fs_err_to_abi(e),
                    },
                    None => -1,
                }
            }
            FdOp::Close { fd } => {
                if fd <= 0 {
                    -1
                } else {
                    match fds.close(&mut vol, self, fd as u32) {
                        Ok(()) => 0,
                        Err(e) => fs_err_to_abi(e),
                    }
                }
            }
            FdOp::CloseAll => {
                fds.close_all(&mut vol, self);
                0
            }
        };

        self.vol = Some(vol);
        self.fds = fds;
        runtime::fs_sync::set_result(rc);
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

    fn read_block(&mut self, lba: u32, buf: &mut [u8; 512]) -> Result<(), BlockError> {
        let Some(info) = self.info else {
            return Err(BlockError::NotReady);
        };
        let addr = if info.sdhc {
            lba
        } else {
            lba.checked_mul(512).ok_or(BlockError::Unsupported)?
        };
        retry_sd_io(|| sdhost::read_bytes_dma(0, 17, addr, buf)).map_err(BlockError::from)
    }

    fn write_block(&mut self, lba: u32, buf: &[u8; 512]) -> Result<(), BlockError> {
        let _write_lease =
            arbiter::try_acquire(ResourceId::SdWrite, Owner::Core0Sd, Access::WriteExclusive)
                .map_err(|_| BlockError::PermissionDenied)?;
        let Some(info) = self.info else {
            return Err(BlockError::NotReady);
        };
        let addr = if info.sdhc {
            lba
        } else {
            lba.checked_mul(512).ok_or(BlockError::Unsupported)?
        };
        retry_sd_io(|| sdhost::write_block_dma(0, 24, addr, buf)).map_err(BlockError::from)
    }

    fn write_zero_blocks(&mut self, lba: u32, count: u32) -> Result<(), BlockError> {
        let _write_lease =
            arbiter::try_acquire(ResourceId::SdWrite, Owner::Core0Sd, Access::WriteExclusive)
                .map_err(|_| BlockError::PermissionDenied)?;
        let Some(info) = self.info else {
            return Err(BlockError::NotReady);
        };
        let mut done = 0u32;
        while done < count {
            let chunk = (count - done).min(sdhost::MAX_DMA_SECTORS as u32) as usize;
            let addr = if info.sdhc {
                lba + done
            } else {
                (lba + done)
                    .checked_mul(512)
                    .ok_or(BlockError::Unsupported)?
            };
            retry_sd_io(|| sdhost::write_zero_blocks_dma(0, addr, chunk))?;
            done += chunk as u32;
        }
        Ok(())
    }

    fn read_blocks(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), BlockError> {
        if buf.is_empty() {
            return Ok(());
        }
        if (buf.len() % 512) != 0 {
            return Err(BlockError::InvalidParam);
        }
        let Some(info) = self.info else {
            return Err(BlockError::NotReady);
        };
        let total_secs = (buf.len() / 512) as u32;
        let mut done = 0u32;
        while done < total_secs {
            let chunk = (total_secs - done).min(sdhost::MAX_DMA_SECTORS as u32);
            let addr = if info.sdhc {
                lba + done
            } else {
                (lba + done)
                    .checked_mul(512)
                    .ok_or(BlockError::Unsupported)?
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

    fn write_blocks(&mut self, lba: u32, buf: &[u8]) -> Result<(), BlockError> {
        if buf.is_empty() {
            return Ok(());
        }
        if (buf.len() % 512) != 0 {
            return Err(BlockError::InvalidParam);
        }
        let _write_lease =
            arbiter::try_acquire(ResourceId::SdWrite, Owner::Core0Sd, Access::WriteExclusive)
                .map_err(|_| BlockError::PermissionDenied)?;
        let Some(info) = self.info else {
            return Err(BlockError::NotReady);
        };
        let total_secs = (buf.len() / 512) as u32;
        let mut done = 0u32;
        while done < total_secs {
            let chunk = (total_secs - done).min(sdhost::MAX_DMA_SECTORS as u32);
            let addr = if info.sdhc {
                lba + done
            } else {
                (lba + done)
                    .checked_mul(512)
                    .ok_or(BlockError::Unsupported)?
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

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE.union(EventMask::SD).union(EventMask::FS).union(EventMask::VIDEO).union(EventMask::MEDIA_TICK)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                self.log_info();
                if self.is_inserted() {
                    console::info!("sd", "microSD detectada al arranque — montando automaticamente...");
                    bus.emit(Event::Sd(SdCommand::Init));
                }
            }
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
                    if let Some(mut v) = self.vol.take() {
                        let mut fds = core::mem::replace(&mut self.fds, FdTable::new());
                        fds.close_all(&mut v, self);
                        self.fds = fds;
                    }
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
                SdCommand::RunInitRc => self.load_init_rc(true),
                SdCommand::SaveInitRc { append } => self.save_init_rc(append),
            },
            Event::FsSync => {
                self.handle_fd_sync();
            }
            Event::FsStreamAbort => {
                let mut vol = self.vol.take();
                let mut stream = self.stream_write.take();
                crate::fs::vfs::handle_command(
                    &mut vol,
                    &mut stream,
                    self,
                    &FsCommand::StreamAbort,
                    bus,
                );
                self.vol = vol;
                self.stream_write = stream;
            }
            Event::Fs(cmd) => {
                if matches!(
                    cmd.as_ref(),
                    FsCommand::Open {
                        kind: crate::kernel::FsDirKind::Bin,
                        ..
                    }
                ) && self.video.is_some()
                {
                    // Detener video inmediatamente ANTES de leer el ELF sobre MEDIA_RAW
                    let vol = self.vol.take();
                    let mut video = self.video.take();
                    crate::fs::video_stream::handle_command(
                        &vol,
                        &mut video,
                        self,
                        &crate::kernel::VideoCommand::Stop,
                        bus,
                    );
                    self.vol = vol;
                    self.video = video;
                }
                let mut vol = self.vol.take();
                let mut stream = self.stream_write.take();
                crate::fs::vfs::handle_command(&mut vol, &mut stream, self, cmd, bus);
                self.vol = vol;
                self.stream_write = stream;
            }
            Event::Video(cmd) => {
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
        timer::set_media_source(timer::MEDIA_SRC_VIDEO, self.video.is_some());
    }
}