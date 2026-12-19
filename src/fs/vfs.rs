use crate::drivers::sd::BlockDevice;
use crate::fs::fat32::{DirEntry, Fat32FileWriter, Fat32Volume};
use crate::fs::{
    DirKind, FsError, PERM_EXEC, PERM_PLAY_AUD, PERM_PLAY_VID, PERM_READ, PERM_VIEW_IMG,
    PERM_WRITE, SYSTEM_DIRS, SystemDir, file_stem, same_stem, system_dir_by_kind,
    system_dir_by_name,
};
use crate::kernel::arbiter::{self, Access, Owner, ResourceId};
use crate::kernel::{AudioCommand, DisplayCommand, Event, EventBus, FsCommand, FsStr, NetCommand};
use crate::media;
use crate::platform::{console, psram, system};

fn find_dir_cluster<D: BlockDevice>(
    vol: &Fat32Volume,
    dev: &mut D,
    dir: &SystemDir,
) -> Result<u32, FsError> {
    let mut found = None;
    vol.for_each_entry(dev, vol.root_cluster, |e| {
        if e.is_dir() && e.name_str().eq_ignore_ascii_case(dir.name) {
            found = Some(e.first_cluster);
            false
        } else {
            true
        }
    })?;
    found.filter(|&c| c >= 2).ok_or(FsError::NotFound)
}

fn ensure_dir_cluster<D: BlockDevice>(
    vol: &mut Fat32Volume,
    dev: &mut D,
    dir: &SystemDir,
) -> Result<u32, FsError> {
    match find_dir_cluster(vol, dev, dir) {
        Ok(c) => Ok(c),
        Err(FsError::NotFound) => {
            let c = vol.create_dir(dev, vol.root_cluster, &dir.fat_name)?;
            console::info!(
                "fs",
                "Carpeta tipada /{} creada automaticamente (clus={})",
                dir.name,
                c,
            );
            Ok(c)
        }
        Err(e) => Err(e),
    }
}

/// Garantiza que todas las carpetas tipadas existan al montar una SD ya formateada.
pub fn ensure_system_dirs<D: BlockDevice>(vol: &mut Fat32Volume, dev: &mut D) {
    for dir in &SYSTEM_DIRS {
        match ensure_dir_cluster(vol, dev, dir) {
            Ok(clus) => {
                if let Ok(n) = vol.cleanup_part_files(dev, clus) {
                    if n > 0 {
                        console::info!(
                            "fs",
                            "Limpiados {} archivos temporales .PRT en /{}",
                            n,
                            dir.name,
                        );
                    }
                }
            }
            Err(e) => console::warn!("fs", "No se pudo asegurar /{}: {:?}", dir.name, e),
        }
    }
}

fn parse_target<'a>(
    input: &'a str,
    default_kind: Option<DirKind>,
) -> Result<(&'static SystemDir, &'a str), FsError> {
    let trimmed = input.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        return Err(FsError::InvalidName);
    }
    if let Some((folder, rest)) = trimmed.split_once('/') {
        if rest.is_empty() || rest.contains('/') {
            return Err(FsError::InvalidName);
        }
        let dir = system_dir_by_name(folder).ok_or(FsError::NotFound)?;
        Ok((dir, rest))
    } else {
        let kind = default_kind.ok_or(FsError::InvalidName)?;
        Ok((system_dir_by_kind(kind), trimmed))
    }
}

fn resolve_file_by_stem<D: BlockDevice>(
    vol: &Fat32Volume,
    dev: &mut D,
    dir_cluster: u32,
    target_name: &str,
) -> Result<DirEntry, FsError> {
    let mut matched: Option<DirEntry> = None;
    let mut matches = 0u32;

    vol.for_each_entry(dev, dir_cluster, |e| {
        if !e.is_dir() && same_stem(e.name_str(), target_name) {
            matched = Some(*e);
            matches += 1;
        }
        true
    })?;

    match matches {
        0 => Err(FsError::NotFound),
        1 => Ok(matched.unwrap()),
        _ => Err(FsError::AmbiguousName),
    }
}

/// API pública reutilizable del VFS: valida permisos de carpeta y resuelve por stem.
pub fn resolve_typed<D: BlockDevice>(
    vol: &Fat32Volume,
    dev: &mut D,
    default_kind: Option<DirKind>,
    required_perm: u8,
    input: &str,
) -> Result<(&'static SystemDir, DirEntry), FsError> {
    let (dir, name) = parse_target(input, default_kind)?;
    if !dir.allows(required_perm) {
        return Err(FsError::PermissionDenied);
    }
    let dir_clus = find_dir_cluster(vol, dev, dir)?;
    let entry = resolve_file_by_stem(vol, dev, dir_clus, name)?;
    Ok((dir, entry))
}

fn detect_magic(hdr: &[u8]) -> &'static str {
    if hdr.len() >= 4 && &hdr[0..4] == b"\x7FELF" {
        "ELF"
    } else if hdr.len() >= 3 && hdr[0] == 0xFF && hdr[1] == 0xD8 && hdr[2] == 0xFF {
        "JPEG/MJPEG"
    } else if hdr.len() >= 2 && &hdr[0..2] == b"BM" {
        "BMP"
    } else if hdr.len() >= 8 && &hdr[0..8] == b"\x89PNG\r\n\x1A\n" {
        "PNG"
    } else if hdr.len() >= 12 && &hdr[0..4] == b"RIFF" && &hdr[8..12] == b"WAVE" {
        "WAV"
    } else if hdr.len() >= 4 && &hdr[0..4] == b"RIFF" {
        "RIFF/AVI"
    } else if hdr.is_empty() {
        "vacio"
    } else if hdr
        .iter()
        .all(|&b| (0x20..=0x7E).contains(&b) || matches!(b, b'\r' | b'\n' | b'\t'))
    {
        "texto/raw"
    } else {
        "binario/raw"
    }
}

/// Valida que la firma real (magic bytes) del contenido coincida con la carpeta tipada.
/// Protege tanto escritura (`wget`/`write`) como apertura/ejecución (`bin`/`img`/`vid`).
fn validate_content_for_dir(kind: DirKind, data: &[u8]) -> Result<(), &'static str> {
    match kind {
        DirKind::Bin => {
            // Solo ELF 32-bit RISC-V (e_ident[4]=1 ELFCLASS32, e_machine=0x00F3 EM_RISCV)
            if data.len() >= 20
                && &data[0..4] == b"\x7FELF"
                && data[4] == 1
                && data[18] == 0xF3
                && data[19] == 0x00
            {
                Ok(())
            } else {
                Err("solo se permiten binarios ELF RISC-V 32-bit en /bin")
            }
        }
        DirKind::Img => {
            let is_jpg = data.len() >= 3 && data[0] == 0xFF && data[1] == 0xD8 && data[2] == 0xFF;
            let is_bmp = data.len() >= 2 && &data[0..2] == b"BM";
            let is_png = data.len() >= 8 && &data[0..8] == b"\x89PNG\r\n\x1A\n";
            let is_qoi = data.len() >= 4 && &data[0..4] == b"qoif";
            if is_jpg || is_bmp || is_png || is_qoi {
                Ok(())
            } else {
                Err("solo se permiten imagenes (JPEG/BMP/PNG/QOI) en /img")
            }
        }
        DirKind::Vid => {
            let is_mjpeg = data.len() >= 3 && data[0] == 0xFF && data[1] == 0xD8 && data[2] == 0xFF;
            let is_avi = data.len() >= 4 && &data[0..4] == b"RIFF";
            let is_mp4 = data.len() >= 8 && &data[4..8] == b"ftyp";
            let is_mkv = data.len() >= 4 && &data[0..4] == b"\x1A\x45\xDF\xA3";
            if is_mjpeg || is_avi || is_mp4 || is_mkv {
                Ok(())
            } else {
                Err("solo se permiten videos (MJPEG/AVI/MP4/MKV) en /vid")
            }
        }
        DirKind::Cfg | DirKind::Logs => {
            let sample = &data[..data.len().min(64)];
            let is_text = !sample.contains(&0)
                && !sample.iter().any(|&b| b < 0x09 || (0x0E..0x20).contains(&b));
            if is_text {
                Ok(())
            } else {
                Err("solo se permite texto en /cfg y /logs")
            }
        }
        DirKind::Aud => {
            if media::wav::matches(data) {
                Ok(())
            } else {
                Err("solo se permiten audios WAV PCM (RIFF/WAVE) en /aud")
            }
        }
    }
}

fn log_fs_err(op: &str, target: &str, err: FsError) {
    match err {
        FsError::PermissionDenied => console::warn!(
            "fs",
            "Permiso denegado: '{}' no permitido sobre '{}' (la carpeta define los permisos)",
            op,
            target,
        ),
        FsError::NotFound => console::warn!("fs", "{}: '{}' no encontrado", op, target),
        FsError::AmbiguousName => console::warn!(
            "fs",
            "{}: nombre ambiguo '{}' (multiples archivos con mismo stem)",
            op,
            target,
        ),
        FsError::InvalidName => console::warn!("fs", "{}: ruta invalida '{}'", op, target),
        other => console::warn!("fs", "{}: error en '{}': {:?}", op, target, other),
    }
}

pub struct ActiveStreamWrite {
    dir: &'static SystemDir,
    filename: FsStr<80>,
    replace_existing: Option<DirEntry>,
    writer: Fat32FileWriter,
    magic_checked: bool,
}

pub fn handle_command<D: BlockDevice>(
    vol_slot: &mut Option<Fat32Volume>,
    stream_slot: &mut Option<ActiveStreamWrite>,
    dev: &mut D,
    cmd: FsCommand,
    bus: &mut EventBus,
) {
    let Some(vol) = vol_slot.as_mut() else {
        console::warn!("fs", "microSD no montada (ejecuta 'sd init' primero)");
        if matches!(cmd, FsCommand::StreamBegin { .. } | FsCommand::StreamChunk { .. }) {
            bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
        }
        return;
    };

    match cmd {
        FsCommand::Ls(arg) => {
            let target = if arg.is_empty() { "" } else { arg.as_str() };
            cmd_ls(vol, dev, target);
        }
        FsCommand::Cat(path) => cmd_cat(vol, dev, path.as_str()),
        FsCommand::Write { path, text } => {
            write_bytes_checked(vol, dev, path.as_str(), text.as_str().as_bytes())
        }
        FsCommand::Rm(path) => cmd_rm(vol, dev, path.as_str()),
        FsCommand::Open { kind, target } => cmd_open(vol, dev, kind, target.as_str(), bus),
        FsCommand::SavePsram { path, offset, len } => {
            cmd_save_psram(vol, dev, path.as_str(), offset as usize, len as usize);
        }
        FsCommand::StreamBegin { path } => {
            cmd_stream_begin(vol, stream_slot, dev, path.as_str(), bus);
        }
        FsCommand::StreamChunk {
            offset,
            len,
            is_final,
        } => {
            cmd_stream_chunk(vol, stream_slot, dev, offset as usize, len as usize, is_final, bus);
        }
        FsCommand::StreamAbort => cmd_stream_abort(vol, stream_slot, dev),
    }
}

fn cmd_ls<D: BlockDevice>(vol: &Fat32Volume, dev: &mut D, target: &str) {
    let clean = target.trim().trim_matches('/');
    if clean.is_empty() {
        console::info!(
            "fs",
            "Volumen '{}' (FAT32, clusters {} KiB) — carpetas tipadas:",
            vol.label_str(),
            (vol.spc * 512) / 1024,
        );
        for dir in &SYSTEM_DIRS {
            match find_dir_cluster(vol, dev, dir) {
                Ok(clus) => {
                    let mut count = 0u32;
                    let _ = vol.for_each_entry(dev, clus, |e| {
                        if !e.is_dir() {
                            count += 1;
                        }
                        true
                    });
                    console::info!(
                        "fs",
                        "  [{}] /{:<4}  ({} archivos, clus={})",
                        dir.badge(),
                        dir.name,
                        count,
                        clus,
                    );
                }
                Err(_) => {
                    console::warn!("fs", "  [{}] /{:<4}  (ausente)", dir.badge(), dir.name);
                }
            }
        }
        return;
    }

    let Some(dir) = system_dir_by_name(clean) else {
        console::warn!(
            "fs",
            "Carpeta desconocida '{}' (usa: /bin /img /aud /vid /cfg /logs)",
            clean
        );
        return;
    };
    let clus = match find_dir_cluster(vol, dev, dir) {
        Ok(c) => c,
        Err(e) => {
            console::warn!("fs", "No se pudo abrir /{}: {:?}", dir.name, e);
            return;
        }
    };

    console::info!("fs", "[{}] /{} (clus={}):", dir.badge(), dir.name, clus);
    let mut count = 0u32;
    if let Err(e) = vol.for_each_entry(dev, clus, |e| {
        if !e.is_dir() {
            count += 1;
            let name = e.name_str();
            console::info!(
                "fs",
                "  {:<22} {:>8} B  (id='{}', clus={})",
                name,
                e.size,
                file_stem(name),
                e.first_cluster,
            );
        }
        true
    }) {
        console::warn!("fs", "Error listando /{}: {:?}", dir.name, e);
        return;
    }
    if count == 0 {
        console::info!("fs", "  (vacio)");
    }
}

fn cmd_cat<D: BlockDevice>(vol: &Fat32Volume, dev: &mut D, path: &str) {
    let (dir, entry) = match resolve_typed(vol, dev, None, PERM_READ, path) {
        Ok(v) => v,
        Err(FsError::InvalidName) => {
            console::warn!("fs", "Uso: cat /<cfg|logs>/<archivo> (ej: cat /cfg/readme)");
            return;
        }
        Err(e) => {
            log_fs_err("cat", path, e);
            return;
        }
    };

    let mut buf = [0u8; 1024];
    let n = match vol.read_file(dev, &entry, &mut buf) {
        Ok(n) => n,
        Err(e) => {
            console::warn!("fs", "Error leyendo /{}/{}: {:?}", dir.name, entry.name_str(), e);
            return;
        }
    };

    console::info!(
        "fs",
        "[{}] /{}/{} ({} B):",
        dir.badge(),
        dir.name,
        entry.name_str(),
        entry.size,
    );
    match core::str::from_utf8(&buf[..n]) {
        Ok(text) => {
            for line in text.split('\n') {
                console::info!("fs", "  {}", line.trim_end_matches('\r'));
            }
        }
        Err(_) => console::warn!("fs", "  (contenido binario no UTF-8, {} B)", n),
    }
    if (entry.size as usize) > n {
        console::info!("fs", "  ... ({} B truncados)", (entry.size as usize) - n);
    }
}

fn write_bytes_checked<D: BlockDevice>(vol: &mut Fat32Volume, dev: &mut D, path: &str, data: &[u8]){
    let (dir, filename) = match parse_target(path, None) {
        Ok(v) => v,
        Err(FsError::InvalidName) => {
            console::warn!("fs", "Uso: write /<carpeta>/<archivo> <texto>");
            return;
        }
        Err(e) => {
            log_fs_err("write", path, e);
            return;
        }
    };

    if !dir.allows(PERM_WRITE) {
        log_fs_err("write", path, FsError::PermissionDenied);
        return;
    }

    if let Err(reason) = validate_content_for_dir(dir.kind, data) {
        console::warn!(
            "fs",
            "Seguridad: escritura rechazada en /{} (firma='{}') — {}",
            dir.name,
            detect_magic(data),
            reason,
        );
        return;
    }    

    if filename.len() > 78 || filename.starts_with('.') || file_stem(filename).is_empty() {
        console::warn!("fs", "Nombre invalido '{}' (max 78 chars ASCII)", filename);
        return;
    }

    let dir_clus = match ensure_dir_cluster(vol, dev, dir) {
        Ok(c) => c,
        Err(e) => {
            console::warn!("fs", "No se pudo abrir /{}: {:?}", dir.name, e);
            return;
        }
    };

    let mut existing_exact: Option<DirEntry> = None;
    let mut conflict_name = [0u8; 80];
    let mut conflict_len = 0usize;

    if let Err(e) = vol.for_each_entry(dev, dir_clus, |e| {
        if !e.is_dir() && same_stem(e.name_str(), filename) {
            if e.name_str().eq_ignore_ascii_case(filename) {
                existing_exact = Some(*e);
            } else {
                let bytes = e.name_str().as_bytes();
                let n = bytes.len().min(conflict_name.len());
                conflict_name[..n].copy_from_slice(&bytes[..n]);
                conflict_len = n;
            }
        }
        true
    }) {
        console::warn!("fs", "Error escaneando /{}: {:?}", dir.name, e);
        return;
    }

    if conflict_len > 0 {
        let existing = core::str::from_utf8(&conflict_name[..conflict_len]).unwrap_or("?");
        console::warn!(
            "fs",
            "Rechazado (DuplicateStem): /{}/{} ya usa el id '{}' (la carpeta define la extension)",
            dir.name,
            existing,
            file_stem(filename),
        );
        return;
    }

    let replaced = existing_exact.is_some();
    if let Some(old) = existing_exact {
        if let Err(e) = vol.delete_entry(dev, &old) {
            console::warn!("fs", "Error reemplazando /{}/{}: {:?}", dir.name, old.name_str(), e);
            return;
        }
    }

    match vol.create_file(dev, dir_clus, filename, data) {
        Ok(()) => console::info!(
            "fs",
            "{} [{}] /{}/{} ({} B, id='{}')",
            if replaced { "Actualizado" } else { "Creado" },
            dir.badge(),
            dir.name,
            filename,
            data.len(),
            file_stem(filename),
        ),
        Err(e) => console::warn!("fs", "Error escribiendo /{}/{}: {:?}", dir.name, filename, e),
    }
}

fn cmd_save_psram<D: BlockDevice>(
    vol: &mut Fat32Volume,
    dev: &mut D,
    path: &str,
    offset: usize,
    len: usize,
) {
    let Some(buf) = (unsafe { psram::slice_at(offset, len) }) else {
        console::warn!("fs", "SavePsram: rango PSRAM invalido (off={}, len={})", offset, len);
        return;
    };
    write_bytes_checked(vol, dev, path, buf);
}

fn cmd_rm<D: BlockDevice>(vol: &mut Fat32Volume, dev: &mut D, path: &str) {
    let (dir, entry) = match resolve_typed(vol, dev, None, PERM_WRITE, path) {
        Ok(v) => v,
        Err(FsError::InvalidName) => {
            console::warn!("fs", "Uso: rm /<carpeta>/<archivo>");
            return;
        }
        Err(e) => {
            log_fs_err("rm", path, e);
            return;
        }
    };

    match vol.delete_entry(dev, &entry) {
        Ok(()) => console::info!(
            "fs",
            "Eliminado [{}] /{}/{} ({} B)",
            dir.badge(),
            dir.name,
            entry.name_str(),
            entry.size,
        ),
        Err(e) => console::warn!("fs", "Error eliminando /{}/{}: {:?}", dir.name, entry.name_str(), e),
    }
}

fn cmd_open<D: BlockDevice>(
    vol: &Fat32Volume,
    dev: &mut D,
    kind: DirKind,
    target: &str,
    bus: &mut EventBus,
) {
    let (required_perm, op, verb) = match kind {
        DirKind::Bin => (PERM_EXEC, "bin", "ejecutar binario"),
        DirKind::Img => (PERM_VIEW_IMG, "img", "abrir imagen"),
        DirKind::Vid => (PERM_PLAY_VID, "vid", "reproducir video"),
        DirKind::Cfg | DirKind::Logs => (PERM_READ, "open", "leer archivo"),
        DirKind::Aud => (PERM_PLAY_AUD, "aud", "reproducir audio"),
    };

    let (dir, entry) = match resolve_typed(vol, dev, Some(kind), required_perm, target) {
        Ok(v) => v,
        Err(e) => {
            log_fs_err(op, target, e);
            return;
        }
    };

    let mut hdr = [0u8; 24];
    let n = vol.read_file(dev, &entry, &mut hdr).unwrap_or(0);
    if let Err(reason) = validate_content_for_dir(dir.kind, &hdr[..n]) {
        console::warn!(
            "fs",
            "Seguridad: '{}' bloqueado sobre /{}/{} (firma='{}') — {}",
            op,
            dir.name,
            entry.name_str(),
            detect_magic(&hdr[..n]),
            reason,
        );
        return;
    }

    if dir.kind == DirKind::Img {
        let size = entry.size as usize;
        if size == 0 || size > media::MEDIA_RAW_MAX {
            console::warn!(
                "fs",
                "Imagen /{}/{} fuera de limite ({} B, max {} MiB)",
                dir.name,
                entry.name_str(),
                size,
                media::MEDIA_RAW_MAX / (1024 * 1024),
            );
            return;
        }
        let Some(raw_buf) = (unsafe { psram::slice_at(media::MEDIA_RAW_OFFSET, size) }) else {
            console::warn!("fs", "PSRAM no disponible para cargar imagen");
            return;
        };
        let t0 = system::uptime_ms();
        match vol.read_file(dev, &entry, raw_buf) {
            Ok(read_n) => {
                console::info!(
                    "fs",
                    "[{}] /{}/{} ({} B, firma={}) cargado a PSRAM en {} ms -> Display",
                    dir.badge(),
                    dir.name,
                    entry.name_str(),
                    read_n,
                    detect_magic(&hdr[..n]),
                    system::uptime_ms().saturating_sub(t0),
                );
                bus.emit(Event::Display(DisplayCommand::ShowImage {
                    raw_offset: media::MEDIA_RAW_OFFSET as u32,
                    raw_len: read_n as u32,
                }));
            }
            Err(e) => console::warn!(
                "fs",
                "Error leyendo /{}/{}: {:?}",
                dir.name,
                entry.name_str(),
                e,
            ),
        }
        return;
    }

    if dir.kind == DirKind::Aud {
        let size = entry.size as usize;
        if size == 0 || size > media::MEDIA_RAW_MAX {
            console::warn!(
                "fs",
                "Audio /{}/{} fuera de limite ({} B, max {} MiB)",
                dir.name,
                entry.name_str(),
                size,
                media::MEDIA_RAW_MAX / (1024 * 1024),
            );
            return;
        }
        let Some(raw_buf) = (unsafe { psram::slice_at(media::MEDIA_RAW_OFFSET, size) }) else {
            console::warn!("fs", "PSRAM no disponible para cargar audio");
            return;
        };
        let t0 = system::uptime_ms();
        match vol.read_file(dev, &entry, raw_buf) {
            Ok(read_n) => {
                console::info!(
                    "fs",
                    "[{}] /{}/{} ({} B, firma={}) cargado a PSRAM en {} ms -> Audio",
                    dir.badge(),
                    dir.name,
                    entry.name_str(),
                    read_n,
                    detect_magic(&hdr[..n]),
                    system::uptime_ms().saturating_sub(t0),
                );
                bus.emit(Event::Audio(AudioCommand::PlayPsram {
                    offset: media::MEDIA_RAW_OFFSET as u32,
                    len: read_n as u32,
                }));
            }
            Err(e) => console::warn!(
                "fs",
                "Error leyendo /{}/{}: {:?}",
                dir.name,
                entry.name_str(),
                e,
            ),
        }
        return;
    }

    console::info!(
        "fs",
        "[{}] /{}/{} ({} B, clus={}, firma={}) -> listo para {} (loader pendiente)",
        dir.badge(),
        dir.name,
        entry.name_str(),
        entry.size,
        entry.first_cluster,
        detect_magic(&hdr[..n]),
        verb,
    );
}

fn cmd_stream_begin<D: BlockDevice>(
    vol: &mut Fat32Volume,
    stream_slot: &mut Option<ActiveStreamWrite>,
    dev: &mut D,
    path: &str,
    bus: &mut EventBus,
) {
    // Si había una escritura previa colgada, abortarla limpio
    if let Some(prev) = stream_slot.take() {
        let _ = prev.writer.abort(vol, dev);
    }

    // Pre-flight 1a: permiso global SD_WRITE en el Arbiter
    if let Err(e) = arbiter::try_acquire(ResourceId::SdWrite, Owner::Core0Sd, Access::WriteExclusive)
    {
        console::warn!("fs", "StreamBegin rechazado (SD_WRITE bloqueado: {:?})", e);
        bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
        return;
    }

    // Pre-flight 1b: ruta, permisos de carpeta y nombre válido
    let (dir, filename) = match parse_target(path, None) {
        Ok(v) => v,
        Err(e) => {
            log_fs_err("stream", path, e);
            bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
            return;
        }
    };
    if !dir.allows(PERM_WRITE) {
        log_fs_err("stream", path, FsError::PermissionDenied);
        bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
        return;
    }
    if filename.len() > 78 || filename.starts_with('.') || file_stem(filename).is_empty() {
        console::warn!("fs", "Nombre invalido '{}' (max 78 chars ASCII)", filename);
        bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
        return;
    }

    let dir_clus = match ensure_dir_cluster(vol, dev, dir) {
        Ok(c) => c,
        Err(e) => {
            console::warn!("fs", "No se pudo abrir /{}: {:?}", dir.name, e);
            bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
            return;
        }
    };

    // Pre-flight 1c: validar unicidad de stem ANTES de descargar nada
    let mut existing_exact: Option<DirEntry> = None;
    let mut conflict_name = [0u8; 80];
    let mut conflict_len = 0usize;

    if let Err(e) = vol.for_each_entry(dev, dir_clus, |e| {
        if !e.is_dir() && same_stem(e.name_str(), filename) {
            if e.name_str().eq_ignore_ascii_case(filename) {
                existing_exact = Some(*e);
            } else {
                let bytes = e.name_str().as_bytes();
                let n = bytes.len().min(conflict_name.len());
                conflict_name[..n].copy_from_slice(&bytes[..n]);
                conflict_len = n;
            }
        }
        true
    }) {
        console::warn!("fs", "Error escaneando /{}: {:?}", dir.name, e);
        bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
        return;
    }

    if conflict_len > 0 {
        let existing = core::str::from_utf8(&conflict_name[..conflict_len]).unwrap_or("?");
        console::warn!(
            "fs",
            "Rechazado (DuplicateStem): /{}/{} ya usa el id '{}'",
            dir.name,
            existing,
            file_stem(filename),
        );
        bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
        return;
    }

    *stream_slot = Some(ActiveStreamWrite {
        dir,
        filename: FsStr::from_str(filename),
        replace_existing: existing_exact,
        writer: Fat32FileWriter::begin(dir_clus),
        magic_checked: false,
    });
    bus.emit(Event::Net(NetCommand::StreamAck { ok: true }));
}

fn cmd_stream_chunk<D: BlockDevice>(
    vol: &mut Fat32Volume,
    stream_slot: &mut Option<ActiveStreamWrite>,
    dev: &mut D,
    offset: usize,
    len: usize,
    is_final: bool,
    bus: &mut EventBus,
) {
    let Some(mut st) = stream_slot.take() else {
        console::warn!("fs", "StreamChunk recibido sin StreamBegin activo");
        bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
        return;
    };

    let data: &[u8] = if len == 0 {
        &[]
    } else {
        match unsafe { psram::slice_at(offset, len) } {
            Some(b) => b,
            None => {
                console::warn!("fs", "StreamChunk: rango PSRAM invalido (off={}, len={})", offset, len);
                let _ = st.writer.abort(vol, dev);
                bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
                return;
            }
        }
    };

    // Pre-flight 2: validar magic bytes en el primer bloque (0 bytes escritos aún en SD)
    if !st.magic_checked {
        if let Err(reason) = validate_content_for_dir(st.dir.kind, data) {
            console::warn!(
                "fs",
                "Seguridad: descarga rechazada en /{} (firma='{}') — {}",
                st.dir.name,
                detect_magic(data),
                reason,
            );
            let _ = st.writer.abort(vol, dev);
            bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
            return;
        }
        st.magic_checked = true;
    }

    if let Err(e) = st.writer.write_chunk(vol, dev, data) {
        console::warn!("fs", "Error escribiendo chunk en /{}: {:?}", st.dir.name, e);
        let _ = st.writer.abort(vol, dev);
        bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
        return;
    }

    if is_final {
        let replaced = st.replace_existing.is_some();
        if let Some(old) = st.replace_existing {
            if let Err(e) = vol.delete_entry(dev, &old) {
                console::warn!("fs", "Error reemplazando /{}/{}: {:?}", st.dir.name, old.name_str(), e);
                let _ = st.writer.abort(vol, dev);
                bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
                return;
            }
        }
        let total = st.writer.written();
        let name = st.filename;
        let dir = st.dir;
        match st.writer.commit(vol, dev, name.as_str()) {
            Ok(()) => {
                console::info!(
                    "fs",
                    "{} [{}] /{}/{} ({} B, id='{}')",
                    if replaced { "Actualizado" } else { "Creado" },
                    dir.badge(),
                    dir.name,
                    name.as_str(),
                    total,
                    file_stem(name.as_str()),
                );
                bus.emit(Event::Net(NetCommand::StreamAck { ok: true }));
            }
            Err(e) => {
                console::warn!("fs", "Error en commit /{}/{}: {:?}", dir.name, name.as_str(), e);
                bus.emit(Event::Net(NetCommand::StreamAck { ok: false }));
            }
        }
    } else {
        *stream_slot = Some(st);
        bus.emit(Event::Net(NetCommand::StreamAck { ok: true }));
    }
}

fn cmd_stream_abort<D: BlockDevice>(
    vol: &mut Fat32Volume,
    stream_slot: &mut Option<ActiveStreamWrite>,
    dev: &mut D,
) {
    if let Some(st) = stream_slot.take() {
        let _ = st.writer.abort(vol, dev);
        console::warn!("fs", "Descarga en curso abortada (temporal .PRT eliminado)");
    }
}