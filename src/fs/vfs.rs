use crate::drivers::sd::BlockDevice;
use crate::fs::fat32::{DirEntry, Fat32Volume};
use crate::fs::{
    DirKind, FsError, PERM_EXEC, PERM_PLAY_VID, PERM_READ, PERM_VIEW_IMG, PERM_WRITE,
    SYSTEM_DIRS, SystemDir, file_stem, same_stem, system_dir_by_kind, system_dir_by_name,
};
use crate::kernel::FsCommand;
use crate::platform::console;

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

pub fn handle_command<D: BlockDevice>(
    vol_slot: &mut Option<Fat32Volume>,
    dev: &mut D,
    cmd: FsCommand,
) {
    let Some(vol) = vol_slot.as_mut() else {
        console::warn!("fs", "microSD no montada (ejecuta 'sd init' primero)");
        return;
    };

    match cmd {
        FsCommand::Ls(arg) => {
            let target = if arg.is_empty() { "" } else { arg.as_str() };
            cmd_ls(vol, dev, target);
        }
        FsCommand::Cat(path) => cmd_cat(vol, dev, path.as_str()),
        FsCommand::Write { path, text } => cmd_write(vol, dev, path.as_str(), text.as_str()),
        FsCommand::Rm(path) => cmd_rm(vol, dev, path.as_str()),
        FsCommand::Open { kind, target } => cmd_open(vol, dev, kind, target.as_str()),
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
            "Carpeta desconocida '{}' (usa: /bin /img /vid /cfg /logs)",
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

fn cmd_write<D: BlockDevice>(vol: &mut Fat32Volume, dev: &mut D, path: &str, text: &str) {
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
    if filename.len() > 39 || filename.starts_with('.') || file_stem(filename).is_empty() {
        console::warn!("fs", "Nombre invalido '{}' (max 39 chars ASCII)", filename);
        return;
    }

    let dir_clus = match find_dir_cluster(vol, dev, dir) {
        Ok(c) => c,
        Err(e) => {
            console::warn!("fs", "No se pudo abrir /{}: {:?}", dir.name, e);
            return;
        }
    };

    let mut existing_exact: Option<DirEntry> = None;
    let mut conflict_name = [0u8; 52];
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

    match vol.create_file(dev, dir_clus, filename, text.as_bytes()) {
        Ok(()) => console::info!(
            "fs",
            "{} [{}] /{}/{} ({} B, id='{}')",
            if replaced { "Actualizado" } else { "Creado" },
            dir.badge(),
            dir.name,
            filename,
            text.len(),
            file_stem(filename),
        ),
        Err(e) => console::warn!("fs", "Error escribiendo /{}/{}: {:?}", dir.name, filename, e),
    }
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

fn cmd_open<D: BlockDevice>(vol: &Fat32Volume, dev: &mut D, kind: DirKind, target: &str) {
    let (required_perm, op, verb) = match kind {
        DirKind::Bin => (PERM_EXEC, "bin", "ejecutar binario"),
        DirKind::Img => (PERM_VIEW_IMG, "img", "abrir imagen"),
        DirKind::Vid => (PERM_PLAY_VID, "vid", "reproducir video"),
        DirKind::Cfg | DirKind::Logs => (PERM_READ, "open", "leer archivo"),
    };

    let (dir, entry) = match resolve_typed(vol, dev, Some(kind), required_perm, target) {
        Ok(v) => v,
        Err(e) => {
            log_fs_err(op, target, e);
            return;
        }
    };

    let mut hdr = [0u8; 16];
    let n = vol.read_file(dev, &entry, &mut hdr).unwrap_or(0);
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