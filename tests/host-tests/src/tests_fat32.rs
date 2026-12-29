//! Tests de host para FAT32 real (`src/fs/fat32.rs`) sobre un `MemBlockDevice` disperso en RAM.

use std::collections::HashMap;

use crate::fs::fat32::{DirEntry, Fat32FileReader, Fat32FileWriter, Fat32Volume, format_fat32};
use crate::fs::{BlockDevice, BlockError, FsError};

/// Dispositivo de bloques virtual (512 B/sector) en RAM dispersa (~100 KiB reales para simular 68 MiB).
struct MemBlockDevice {
    total_sectors: u64,
    sectors: HashMap<u32, [u8; 512]>,
}

impl MemBlockDevice {
    fn new(total_sectors: u64) -> Self {
        Self {
            total_sectors,
            sectors: HashMap::new(),
        }
    }
}

impl BlockDevice for MemBlockDevice {
    fn num_blocks(&self) -> u64 {
        self.total_sectors
    }

    fn read_block(&mut self, lba: u32, buf: &mut [u8; 512]) -> Result<(), BlockError> {
        if u64::from(lba) >= self.total_sectors {
            return Err(BlockError::InvalidParam);
        }
        if let Some(sec) = self.sectors.get(&lba) {
            buf.copy_from_slice(sec);
        } else {
            buf.fill(0);
        }
        Ok(())
    }

    fn read_blocks(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), BlockError> {
        if buf.len() % 512 != 0 {
            return Err(BlockError::InvalidParam);
        }
        for (i, chunk) in buf.chunks_exact_mut(512).enumerate() {
            let mut tmp = [0u8; 512];
            self.read_block(lba + i as u32, &mut tmp)?;
            chunk.copy_from_slice(&tmp);
        }
        Ok(())
    }

    fn write_block(&mut self, lba: u32, buf: &[u8; 512]) -> Result<(), BlockError> {
        if u64::from(lba) >= self.total_sectors {
            return Err(BlockError::InvalidParam);
        }
        if buf.iter().all(|&b| b == 0) {
            self.sectors.remove(&lba);
        } else {
            self.sectors.insert(lba, *buf);
        }
        Ok(())
    }

    fn write_blocks(&mut self, lba: u32, buf: &[u8]) -> Result<(), BlockError> {
        if buf.len() % 512 != 0 {
            return Err(BlockError::InvalidParam);
        }
        for (i, chunk) in buf.chunks_exact(512).enumerate() {
            let mut tmp = [0u8; 512];
            tmp.copy_from_slice(chunk);
            self.write_block(lba + i as u32, &tmp)?;
        }
        Ok(())
    }

    fn write_zero_blocks(&mut self, lba: u32, count: u32) -> Result<(), BlockError> {
        for i in 0..count {
            self.sectors.remove(&(lba + i));
        }
        Ok(())
    }
}

fn find_entry(vol: &Fat32Volume, dev: &mut MemBlockDevice, dir_cluster: u32, name: &str) -> Option<DirEntry> {
    let mut found = None;
    let _ = vol.for_each_entry(dev, dir_cluster, |e| {
        if e.name_str().eq_ignore_ascii_case(name) {
            found = Some(*e);
            false
        } else {
            true
        }
    });
    found
}

#[test]
fn format_mount_system_dirs_and_readme() {
    let mut dev = MemBlockDevice::new(600_000); // ~293 MiB dispersos en RAM (>= 65525 clusters FAT32)
    let rep = format_fat32(&mut dev).expect("format_fat32");
    assert!(rep.total_clusters > 1000);

    let vol = Fat32Volume::mount(&mut dev).expect("mount");
    assert_eq!(vol.label_str(), "PIZZAOS");

    // Verificar que las 6 carpetas tipadas existen y /cfg/README.TXT es legible
    for dir_name in ["BIN", "IMG", "VID", "CFG", "LOGS", "AUD"] {
        let d = find_entry(&vol, &mut dev, vol.root_cluster, dir_name)
            .unwrap_or_else(|| panic!("falta carpeta /{dir_name}"));
        assert!(d.is_dir());
    }
    let cfg_cluster = find_entry(&vol, &mut dev, vol.root_cluster, "CFG").unwrap().first_cluster;
    let readme = find_entry(&vol, &mut dev, cfg_cluster, "README.TXT").expect("README.TXT");
    let mut out = vec![0u8; readme.size as usize];
    let n = vol.read_file(&mut dev, &readme, &mut out).expect("read README");
    let txt = core::str::from_utf8(&out[..n]).unwrap();
    assert!(txt.contains("pizza-kernel FAT32 volume"));
}

#[test]
fn create_write_read_append_atomic_rename_and_mkdir() {
    let mut dev = MemBlockDevice::new(600_000);
    format_fat32(&mut dev).unwrap();
    let mut vol = Fat32Volume::mount(&mut dev).unwrap();
    let cfg = find_entry(&vol, &mut dev, vol.root_cluster, "CFG").unwrap().first_cluster;

    // 1) Crear subdirectorio 8.3 (IFACE_FS v3) e idempotencia (sin duplicar clusters)
    let sub_c = vol.create_dir_named(&mut dev, cfg, "STATE").expect("mkdir STATE");
    assert!(sub_c >= 10);
    let sub_c2 = vol.create_dir_named(&mut dev, cfg, "STATE").expect("mkdir idempotente");
    assert_eq!(sub_c, sub_c2);
    // Chocar con un archivo existente (`README.TXT`) debe devolver DuplicateStem
    assert_eq!(vol.create_dir_named(&mut dev, cfg, "README.TXT"), Err(FsError::DuplicateStem));

    // 2) Escribir archivo multi-sector (6 KiB) vía Fat32FileWriter y leerlo por chunks con Fat32FileReader
    let payload: Vec<u8> = (0..6144u32).map(|i| ((i * 31 + 7) & 0xFF) as u8).collect();
    let mut w = Fat32FileWriter::begin(sub_c);
    w.write_chunk(&mut vol, &mut dev, &payload[..2000]).unwrap();
    w.write_chunk(&mut vol, &mut dev, &payload[2000..]).unwrap();
    w.commit(&mut vol, &mut dev, "config.dat").expect("commit config.dat");

    let entry = find_entry(&vol, &mut dev, sub_c, "config.dat").expect("config.dat");
    assert_eq!(entry.size as usize, payload.len());
    let mut reader = Fat32FileReader::open(&entry);
    let mut read_back = Vec::new();
    let mut chunk = [0u8; 777];
    loop {
        let got = reader.read(&vol, &mut dev, &mut chunk).unwrap();
        if got == 0 {
            break;
        }
        read_back.extend_from_slice(&chunk[..got]);
    }
    assert_eq!(read_back, payload);

    // 3) Append (PIZZA_FS_APPEND) y verificar concatenación exacta
    let extra = b"\nAPPEND_OK_FASE30";
    let mut app = Fat32FileWriter::open_append(&vol, &mut dev, sub_c, &entry).expect("open_append");
    app.write_chunk(&mut vol, &mut dev, extra).unwrap();
    app.finish_append(&mut vol, &mut dev).expect("finish_append");

    let entry2 = find_entry(&vol, &mut dev, sub_c, "config.dat").expect("config.dat tras append");
    assert_eq!(entry2.size as usize, payload.len() + extra.len());
    let mut full = vec![0u8; entry2.size as usize];
    vol.read_file(&mut dev, &entry2, &mut full).unwrap();
    assert_eq!(&full[..payload.len()], &payload[..]);
    assert_eq!(&full[payload.len()..], extra);

    // 4) Persistencia atómica: escribir `.tmp` y renombrar sobre `config.dat` existente (in-place)
    let new_data = b"V2_ATOMIC_COMMIT";
    let mut w_tmp = Fat32FileWriter::begin(sub_c);
    w_tmp.write_chunk(&mut vol, &mut dev, new_data).unwrap();
    w_tmp.commit(&mut vol, &mut dev, "config.tmp").unwrap();

    let tmp_entry = find_entry(&vol, &mut dev, sub_c, "config.tmp").expect("config.tmp");
    vol.rename_entry(&mut dev, &tmp_entry, sub_c, "config.dat", Some(&entry2))
        .expect("atomic rename_entry");
    assert!(find_entry(&vol, &mut dev, sub_c, "config.tmp").is_none());
    let final_e = find_entry(&vol, &mut dev, sub_c, "config.dat").expect("config.dat tras rename");
    let mut buf = vec![0u8; final_e.size as usize];
    vol.read_file(&mut dev, &final_e, &mut buf).unwrap();
    assert_eq!(&buf[..], new_data);

    // 5) Borrar entrada y verificar limpieza
    vol.delete_entry(&mut dev, &final_e).expect("delete_entry");
    assert!(find_entry(&vol, &mut dev, sub_c, "config.dat").is_none());

    // 6) Rechazar mount sobre dispositivo en ceros
    let mut blank = MemBlockDevice::new(140_000);
    assert_eq!(Fat32Volume::mount(&mut blank).err(), Some(FsError::InvalidFs));
}
