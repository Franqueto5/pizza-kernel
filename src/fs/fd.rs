//! Fachada VFS síncrona orientada a descriptores (`fd`) sobre `Fat32Volume` + `BlockDevice`.
//!
//! Diseñada sin dependencia de `EventBus` ni de `drivers`, lista para ser consumida tanto por
//! servicios internos del kernel como por la futura capa `abi` para binarios nativos en `/bin`.

#![allow(dead_code)]

use crate::fs::{
    BlockDevice, FsError,
    fat32::{DirEntry, Fat32FileReader, Fat32FileWriter, Fat32Volume},
};

/// Máximo de descriptores abiertos en simultáneo (lectura, escritura o directorio).
pub const MAX_FDS: usize = 8;

/// Descriptor numérico 1-based (`1..=MAX_FDS`). El valor `0` nunca es válido.
pub type Fd = u32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpenMode {
    Read,
    WriteTruncate,
    Append,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SeekFrom {
    Start(u32),
    Current(i32),
    End(i32),
}

#[derive(Clone, Copy, Debug)]
pub struct FileStat {
    pub size: u32,
    pub is_dir: bool,
}

#[derive(Clone, Copy)]
pub struct DirEntryInfo {
    pub name: [u8; 80],
    pub name_len: u8,
    pub size: u32,
    pub is_dir: bool,
}

impl DirEntryInfo {
    pub fn name_str(&self) -> &str {
        let n = (self.name_len as usize).min(self.name.len());
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }
}

enum FdSlot {
    Read {
        entry: DirEntry,
        reader: Fat32FileReader,
    },
    Write {
        dir_cluster: u32,
        name: [u8; 64],
        name_len: u8,
        writer: Fat32FileWriter,
    },
    Append {
        writer: Fat32FileWriter,
    },
    Dir {
        dir_cluster: u32,
        next_index: u32,
    },
}

pub struct FdTable {
    slots: [Option<FdSlot>; MAX_FDS],
}

impl FdTable {
    pub const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_FDS],
        }
    }

    pub fn open_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    fn has_active_writer(&self) -> bool {
        self.slots
            .iter()
            .any(|s| matches!(s, Some(FdSlot::Write { .. } | FdSlot::Append { .. })))
    }

    fn alloc_slot(&self) -> Result<usize, FsError> {
        self.slots
            .iter()
            .position(|s| s.is_none())
            .ok_or(FsError::TooManyOpenFiles)
    }

    fn slot_index(fd: Fd) -> Result<usize, FsError> {
        if fd == 0 || (fd as usize) > MAX_FDS {
            return Err(FsError::InvalidFd);
        }
        Ok((fd as usize) - 1)
    }

    /// Abre un archivo por ruta absoluta o relativa al raíz (ej. `"/cfg/app.txt"` o `"/bin/app.elf"`).
    pub fn open<D: BlockDevice>(
        &mut self,
        vol: &mut Fat32Volume,
        dev: &mut D,
        path: &str,
        mode: OpenMode,
    ) -> Result<Fd, FsError> {
        let idx = self.alloc_slot()?;
        let (dir_cluster, leaf) = resolve_parent(vol, dev, path)?;
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            return Err(FsError::InvalidName);
        }

        match mode {
            OpenMode::Read => {
                let entry = find_in_dir(vol, dev, dir_cluster, leaf)?.ok_or(FsError::NotFound)?;
                if entry.is_dir() {
                    return Err(FsError::NotAFile);
                }
                let reader = Fat32FileReader::open(&entry);
                self.slots[idx] = Some(FdSlot::Read { entry, reader });
                Ok((idx as u32) + 1)
            }
            OpenMode::WriteTruncate => {
                // `Fat32FileWriter` usa un temporal `~PIZZADL.PRT` único por volumen: limitar a 1 writer activo.
                if self.has_active_writer() {
                    return Err(FsError::Busy);
                }
                let bytes = leaf.as_bytes();
                if bytes.len() > 64 || leaf.eq_ignore_ascii_case("~PIZZADL.PRT") {
                    return Err(FsError::InvalidName);
                }
                if let Some(existing) = find_in_dir(vol, dev, dir_cluster, leaf)? {
                    if existing.is_dir() {
                        return Err(FsError::NotAFile);
                    }
                }
                let mut name = [0u8; 64];
                name[..bytes.len()].copy_from_slice(bytes);
                let writer = Fat32FileWriter::begin(dir_cluster);
                self.slots[idx] = Some(FdSlot::Write {
                    dir_cluster,
                    name,
                    name_len: bytes.len() as u8,
                    writer,
                });
                Ok((idx as u32) + 1)
            }
            OpenMode::Append => {
                if self.has_active_writer() {
                    return Err(FsError::Busy);
                }
                let bytes = leaf.as_bytes();
                if bytes.len() > 64 || leaf.eq_ignore_ascii_case("~PIZZADL.PRT") {
                    return Err(FsError::InvalidName);
                }
                if let Some(existing) = find_in_dir(vol, dev, dir_cluster, leaf)? {
                    if existing.is_dir() {
                        return Err(FsError::NotAFile);
                    }
                    let writer = Fat32FileWriter::open_append(vol, dev, dir_cluster, &existing)?;
                    self.slots[idx] = Some(FdSlot::Append { writer });
                    Ok((idx as u32) + 1)
                } else {
                    let mut name = [0u8; 64];
                    name[..bytes.len()].copy_from_slice(bytes);
                    let writer = Fat32FileWriter::begin(dir_cluster);
                    self.slots[idx] = Some(FdSlot::Write {
                        dir_cluster,
                        name,
                        name_len: bytes.len() as u8,
                        writer,
                    });
                    Ok((idx as u32) + 1)
                }
            }
        }
    }

    /// Abre un directorio para iterar sus entradas con `readdir`.
    pub fn open_dir<D: BlockDevice>(
        &mut self,
        vol: &Fat32Volume,
        dev: &mut D,
        path: &str,
    ) -> Result<Fd, FsError> {
        let idx = self.alloc_slot()?;
        let dir_cluster = resolve_dir(vol, dev, path)?;
        self.slots[idx] = Some(FdSlot::Dir {
            dir_cluster,
            next_index: 0,
        });
        Ok((idx as u32) + 1)
    }

    /// Lee hasta `out.len()` bytes desde un descriptor abierto en modo lectura.
    pub fn read<D: BlockDevice>(
        &mut self,
        vol: &Fat32Volume,
        dev: &mut D,
        fd: Fd,
        out: &mut [u8],
    ) -> Result<usize, FsError> {
        let idx = Self::slot_index(fd)?;
        match self.slots[idx].as_mut() {
            Some(FdSlot::Read { reader, .. }) => reader.read(vol, dev, out),
            Some(_) => Err(FsError::PermissionDenied),
            None => Err(FsError::InvalidFd),
        }
    }

    /// Escribe `data` en un descriptor abierto en modo escritura.
    pub fn write<D: BlockDevice>(
        &mut self,
        vol: &mut Fat32Volume,
        dev: &mut D,
        fd: Fd,
        data: &[u8],
    ) -> Result<usize, FsError> {
        let idx = Self::slot_index(fd)?;
        match self.slots[idx].as_mut() {
            Some(FdSlot::Write { writer, .. } | FdSlot::Append { writer }) => {
                writer.write_chunk(vol, dev, data)?;
                Ok(data.len())
            }
            Some(_) => Err(FsError::PermissionDenied),
            None => Err(FsError::InvalidFd),
        }
    }

    /// Reposiciona el cursor de lectura de un archivo y devuelve la nueva posición absoluta.
    pub fn seek<D: BlockDevice>(
        &mut self,
        vol: &Fat32Volume,
        dev: &mut D,
        fd: Fd,
        from: SeekFrom,
    ) -> Result<u32, FsError> {
        let idx = Self::slot_index(fd)?;
        let Some(FdSlot::Read { entry, reader }) = self.slots[idx].as_mut() else {
            return match self.slots[idx] {
                Some(_) => Err(FsError::PermissionDenied),
                None => Err(FsError::InvalidFd),
            };
        };

        let size = reader.size();
        let cur = reader.pos();
        let target_i64 = match from {
            SeekFrom::Start(off) => i64::from(off),
            SeekFrom::Current(delta) => i64::from(cur) + i64::from(delta),
            SeekFrom::End(delta) => i64::from(size) + i64::from(delta),
        };
        if target_i64 < 0 {
            return Err(FsError::InvalidName);
        }
        let target = (target_i64 as u64).min(u64::from(size)) as u32;

        if target >= cur {
            let delta = target - cur;
            if delta > 0 {
                reader.skip(vol, dev, delta)?;
            }
        } else {
            *reader = Fat32FileReader::open(entry);
            if target > 0 {
                reader.skip(vol, dev, target)?;
            }
        }
        Ok(reader.pos())
    }

    /// Devuelve la siguiente entrada visible del directorio abierto (`None` al llegar al final).
    pub fn readdir<D: BlockDevice>(
        &mut self,
        vol: &Fat32Volume,
        dev: &mut D,
        fd: Fd,
    ) -> Result<Option<DirEntryInfo>, FsError> {
        let idx = Self::slot_index(fd)?;
        let (dir_cluster, target_idx) = match self.slots[idx].as_ref() {
            Some(FdSlot::Dir {
                dir_cluster,
                next_index,
            }) => (*dir_cluster, *next_index),
            Some(_) => return Err(FsError::NotADir),
            None => return Err(FsError::InvalidFd),
        };

        let mut seen = 0u32;
        let mut found: Option<DirEntryInfo> = None;
        vol.for_each_entry(dev, dir_cluster, |e| {
            let n = e.name_str();
            if n == "." || n == ".." || n.eq_ignore_ascii_case("~PIZZADL.PRT") {
                return true;
            }
            if seen == target_idx {
                found = Some(DirEntryInfo {
                    name: e.name,
                    name_len: e.name_len,
                    size: e.size,
                    is_dir: e.is_dir(),
                });
                return false;
            }
            seen += 1;
            true
        })?;

        if found.is_some() {
            if let Some(FdSlot::Dir { next_index, .. }) = self.slots[idx].as_mut() {
                *next_index = target_idx.saturating_add(1);
            }
        }
        Ok(found)
    }

    /// Consulta metadatos (`size`, `is_dir`) de una ruta sin abrir un descriptor.
    pub fn stat<D: BlockDevice>(
        &self,
        vol: &Fat32Volume,
        dev: &mut D,
        path: &str,
    ) -> Result<FileStat, FsError> {
        let trimmed = path.trim().trim_matches('/');
        if trimmed.is_empty() {
            return Ok(FileStat {
                size: 0,
                is_dir: true,
            });
        }
        let (dir_cluster, leaf) = resolve_parent(vol, dev, path)?;
        let entry = find_in_dir(vol, dev, dir_cluster, leaf)?.ok_or(FsError::NotFound)?;
        Ok(FileStat {
            size: entry.size,
            is_dir: entry.is_dir(),
        })
    }

    /// Borra un archivo regular por ruta.
    pub fn remove<D: BlockDevice>(
        &mut self,
        vol: &mut Fat32Volume,
        dev: &mut D,
        path: &str,
    ) -> Result<(), FsError> {
        let (dir_cluster, leaf) = resolve_parent(vol, dev, path)?;
        let entry = find_in_dir(vol, dev, dir_cluster, leaf)?.ok_or(FsError::NotFound)?;
        if entry.is_dir() {
            return Err(FsError::NotAFile);
        }
        vol.delete_entry(dev, &entry)
    }

    /// Renombra o mueve un archivo regular (sobrescribiendo atómicamente si el destino existe).
    pub fn rename<D: BlockDevice>(
        &mut self,
        vol: &mut Fat32Volume,
        dev: &mut D,
        src_path: &str,
        dst_path: &str,
    ) -> Result<(), FsError> {
        let (src_dir, src_leaf) = resolve_parent(vol, dev, src_path)?;
        let (dst_dir, dst_leaf) = resolve_parent(vol, dev, dst_path)?;
        if self.has_active_writer()
            && (src_leaf.eq_ignore_ascii_case("~PIZZADL.PRT")
                || dst_leaf.eq_ignore_ascii_case("~PIZZADL.PRT"))
        {
            return Err(FsError::Busy);
        }
        let src_entry = find_in_dir(vol, dev, src_dir, src_leaf)?.ok_or(FsError::NotFound)?;
        if src_entry.is_dir() {
            return Err(FsError::NotAFile);
        }
        let existing_dst = find_in_dir(vol, dev, dst_dir, dst_leaf)?;
        if let Some(d) = existing_dst {
            if d.is_dir() {
                return Err(FsError::NotAFile);
            }
        }
        vol.rename_entry(dev, &src_entry, dst_dir, dst_leaf, existing_dst.as_ref())
    }

    /// Crea un subdirectorio 8.3 (idempotente: retorna `Ok(())` si ya existe como directorio).
    pub fn mkdir<D: BlockDevice>(
        &mut self,
        vol: &mut Fat32Volume,
        dev: &mut D,
        path: &str,
    ) -> Result<(), FsError> {
        let (parent_cluster, leaf) = resolve_parent(vol, dev, path)?;
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            return Err(FsError::InvalidName);
        }
        if let Some(existing) = find_in_dir(vol, dev, parent_cluster, leaf)? {
            return if existing.is_dir() {
                Ok(())
            } else {
                Err(FsError::NotADir)
            };
        }
        let _ = vol.create_dir_named(dev, parent_cluster, leaf)?;
        Ok(())
    }

    /// Cierra un descriptor. Si estaba en modo escritura, hace commit atómico del archivo.
    pub fn close<D: BlockDevice>(
        &mut self,
        vol: &mut Fat32Volume,
        dev: &mut D,
        fd: Fd,
    ) -> Result<(), FsError> {
        let idx = Self::slot_index(fd)?;
        let slot = self.slots[idx].take().ok_or(FsError::InvalidFd)?;
        match slot {
            FdSlot::Read { .. } | FdSlot::Dir { .. } => Ok(()),
            FdSlot::Write {
                dir_cluster,
                name,
                name_len,
                writer,
            } => {
                let n = (name_len as usize).min(name.len());
                let final_name = core::str::from_utf8(&name[..n]).map_err(|_| FsError::InvalidName)?;
                if let Some(old) = find_in_dir(vol, dev, dir_cluster, final_name)? {
                    if old.is_dir() {
                        let _ = writer.abort(vol, dev);
                        return Err(FsError::NotAFile);
                    }
                    vol.delete_entry(dev, &old)?;
                }
                writer.commit(vol, dev, final_name)
            }
            FdSlot::Append { writer } => writer.finish_append(vol, dev),
        }
    }

    /// Cierra todos los descriptores abiertos (aborta escrituras sin cerrar y sincroniza appends).
    pub fn close_all<D: BlockDevice>(&mut self, vol: &mut Fat32Volume, dev: &mut D) {
        for slot in &mut self.slots {
            match slot.take() {
                Some(FdSlot::Write { writer, .. }) => {
                    let _ = writer.abort(vol, dev);
                }
                Some(FdSlot::Append { writer }) => {
                    let _ = writer.finish_append(vol, dev);
                }
                _ => {}
            }
        }
    }
}

fn find_in_dir<D: BlockDevice>(
    vol: &Fat32Volume,
    dev: &mut D,
    dir_cluster: u32,
    name: &str,
) -> Result<Option<DirEntry>, FsError> {
    let mut found = None;
    vol.for_each_entry(dev, dir_cluster, |e| {
        if e.name_str().eq_ignore_ascii_case(name) {
            found = Some(*e);
            return false;
        }
        true
    })?;
    Ok(found)
}

fn resolve_dir<D: BlockDevice>(
    vol: &Fat32Volume,
    dev: &mut D,
    path: &str,
) -> Result<u32, FsError> {
    let trimmed = path.trim().trim_matches('/');
    let mut cur = vol.root_cluster;
    if trimmed.is_empty() {
        return Ok(cur);
    }
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(FsError::InvalidName);
        }
        let entry = find_in_dir(vol, dev, cur, seg)?.ok_or(FsError::NotFound)?;
        if !entry.is_dir() {
            return Err(FsError::NotADir);
        }
        cur = if entry.first_cluster < 2 {
            vol.root_cluster
        } else {
            entry.first_cluster
        };
    }
    Ok(cur)
}

fn resolve_parent<'a, D: BlockDevice>(
    vol: &Fat32Volume,
    dev: &mut D,
    path: &'a str,
) -> Result<(u32, &'a str), FsError> {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Err(FsError::InvalidName);
    }
    match trimmed.rfind('/') {
        Some(pos) => {
            let parent = &trimmed[..pos];
            let leaf = &trimmed[pos + 1..];
            if leaf.is_empty() || leaf == "." || leaf == ".." {
                return Err(FsError::InvalidName);
            }
            let dir_cluster = resolve_dir(vol, dev, parent)?;
            Ok((dir_cluster, leaf))
        }
        None => {
            if trimmed == "." || trimmed == ".." {
                return Err(FsError::InvalidName);
            }
            Ok((vol.root_cluster, trimmed))
        }
    }
}
