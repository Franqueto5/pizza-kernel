use crate::fs::{BlockDevice, BlockError};
use crate::fs::{DirKind, FsError, SYSTEM_DIRS};
use crate::platform::{console, system};

const PART_START_LBA: u32 = 2048; // Alineado a 1 MiB (óptimo para flash SDXC)
const RESERVED_SECTORS: u16 = 32;
const NUM_FATS: u8 = 2;
const ROOT_CLUSTER: u32 = 2;
const README_CLUSTER: u32 = 9; // Clusters 3..=8 son /BIN, /IMG, /VID, /CFG, /LOGS, /AUD
const FIRST_FREE_CLUSTER: u32 = 10;
const FAT_DATE_2026_01_01: u16 = ((2026 - 1980) << 9) | (1 << 5) | 1;

const README_TEXT: &[u8] = b"pizza-kernel FAT32 volume\r\n\
Typed directories (folder = file type & permissions):\r\n\
  /aud  -> audio       (aud <name>)\r\n\
  /bin  -> executables (bin <name>)\r\n\
  /img  -> images      (img <name>)\r\n\
  /vid  -> videos      (vid <name>)\r\n\
  /cfg  -> config      (read/write)\r\n\
  /logs -> kernel logs (read/write)\r\n\
Rule: unique file stem per folder (no duplicate names with different extensions).\r\n";

pub struct FormatReport {
    pub total_clusters: u32,
    pub cluster_kib: u32,
    pub fat_sectors: u32,
    pub elapsed_ms: u64,
}

fn write_dir_entry(dst: &mut [u8], name: &[u8; 11], attr: u8, cluster: u32, size: u32) {
    dst[0..11].copy_from_slice(name);
    dst[11] = attr;
    dst[12] = 0;
    dst[13] = 0;
    dst[14..16].copy_from_slice(&0u16.to_le_bytes());
    dst[16..18].copy_from_slice(&FAT_DATE_2026_01_01.to_le_bytes());
    dst[18..20].copy_from_slice(&FAT_DATE_2026_01_01.to_le_bytes());
    dst[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    dst[22..24].copy_from_slice(&0u16.to_le_bytes());
    dst[24..26].copy_from_slice(&FAT_DATE_2026_01_01.to_le_bytes());
    dst[26..28].copy_from_slice(&((cluster & 0xFFFF) as u16).to_le_bytes());
    dst[28..32].copy_from_slice(&size.to_le_bytes());
}

fn cluster_to_lba(data_lba: u32, spc: u32, cluster: u32) -> u32 {
    data_lba + (cluster - 2) * spc
}

/// Formatea todo el dispositivo en FAT32 estándar (compatible Windows/Linux/macOS)
/// y crea el árbol tipado del kernel (/bin, /img, /vid, /cfg, /logs + /cfg/README.TXT).
pub fn format_fat32<D: BlockDevice>(dev: &mut D) -> Result<FormatReport, BlockError> {
    let total_sectors = dev.num_blocks();
    if total_sectors < 131_072 || total_sectors > u64::from(u32::MAX) {
        return Err(BlockError::Unsupported);
    }

    let t0 = system::uptime_ms();
    let part_sectors = (total_sectors as u32) - PART_START_LBA;

    // Tamaño de cluster recomendado por especificación FAT32 (32 KiB para >= 32 GiB)
    let spc: u8 = if part_sectors >= 67_108_864 {
        64 // 32 KiB
    } else if part_sectors >= 33_554_432 {
        32 // 16 KiB
    } else if part_sectors >= 16_777_216 {
        16 // 8 KiB
    } else {
        8 // 4 KiB
    };
    let spc32 = u32::from(spc);

    // Fórmula oficial Microsoft fatgen103 para FATSz32
    let rsvd = u32::from(RESERVED_SECTORS);
    let tmp1 = part_sectors - rsvd;
    let tmp2 = 128 * spc32 + 1;
    let fat_sectors = (tmp1 + tmp2 - 1) / tmp2;

    let fat1_lba = PART_START_LBA + rsvd;
    let fat2_lba = fat1_lba + fat_sectors;
    let data_lba = fat2_lba + fat_sectors;
    let total_clusters = (part_sectors - rsvd - 2 * fat_sectors) / spc32;
    if total_clusters < 65_525 {
        return Err(BlockError::Unsupported);
    }

    console::info!(
        "fs",
        "Formateando FAT32 ({} MiB, clusters {} KiB, FAT={}x{} sectores)...",
        u64::from(part_sectors) / 2048,
        spc32 / 2,
        NUM_FATS,
        fat_sectors,
    );

    // 1) Limpiar región reservada (32 sectores desde PART_START_LBA)
    dev.write_zero_blocks(PART_START_LBA, rsvd)?;

    // 2) Escribir VBR (LBA 2048) y Backup VBR (LBA 2054)
    let mut vbr = [0u8; 512];
    vbr[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    vbr[3..11].copy_from_slice(b"PIZZAOS ");
    vbr[11..13].copy_from_slice(&512u16.to_le_bytes());
    vbr[13] = spc;
    vbr[14..16].copy_from_slice(&RESERVED_SECTORS.to_le_bytes());
    vbr[16] = NUM_FATS;
    vbr[21] = 0xF8;
    vbr[24..26].copy_from_slice(&63u16.to_le_bytes());
    vbr[26..28].copy_from_slice(&255u16.to_le_bytes());
    vbr[28..32].copy_from_slice(&PART_START_LBA.to_le_bytes());
    vbr[32..36].copy_from_slice(&part_sectors.to_le_bytes());
    vbr[36..40].copy_from_slice(&fat_sectors.to_le_bytes());
    vbr[44..48].copy_from_slice(&ROOT_CLUSTER.to_le_bytes());
    vbr[48..50].copy_from_slice(&1u16.to_le_bytes()); // FSInfo en sector +1
    vbr[50..52].copy_from_slice(&6u16.to_le_bytes()); // Backup VBR en sector +6
    vbr[64] = 0x80;
    vbr[66] = 0x29;
    let vol_id = 0x5049_5A5Au32 ^ (t0 as u32);
    vbr[67..71].copy_from_slice(&vol_id.to_le_bytes());
    vbr[71..82].copy_from_slice(b"PIZZAOS    ");
    vbr[82..90].copy_from_slice(b"FAT32   ");
    vbr[510] = 0x55;
    vbr[511] = 0xAA;
    dev.write_block(PART_START_LBA, &vbr)?;
    dev.write_block(PART_START_LBA + 6, &vbr)?;

    // 3) Escribir FSInfo (sector +1 y backup en sector +7)
    let free_clusters = total_clusters - (FIRST_FREE_CLUSTER - ROOT_CLUSTER);
    let mut fsinfo = [0u8; 512];
    fsinfo[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    fsinfo[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    fsinfo[488..492].copy_from_slice(&free_clusters.to_le_bytes());
    fsinfo[492..496].copy_from_slice(&FIRST_FREE_CLUSTER.to_le_bytes());
    fsinfo[508..512].copy_from_slice(&[0x00, 0x00, 0x55, 0xAA]);
    dev.write_block(PART_START_LBA + 1, &fsinfo)?;
    dev.write_block(PART_START_LBA + 7, &fsinfo)?;

    // 4) Limpiar FAT1 y FAT2 por tandas rápidas de 512 sectores mostrando avance
    let total_fat_zero = (fat_sectors - 1) * 2;
    let mut cleared = 0u32;
    let mut next_pct = 25u32;
    for &fat_base in &[fat1_lba, fat2_lba] {
        let mut off = 1u32;
        while off < fat_sectors {
            let step = (fat_sectors - off).min(512);
            dev.write_zero_blocks(fat_base + off, step)?;
            off += step;
            cleared += step;
            let pct = (cleared * 100) / total_fat_zero;
            if pct >= next_pct {
                console::info!("fs", "Limpiando tablas FAT... {}%", next_pct);
                next_pct += 25;
            }
        }
    }

    // 5) Escribir sector 0 de FAT1 y FAT2 (clusters 0..=8 asignados)
    let mut fat0 = [0u8; 512];
    let entries: [u32; 10] = [
        0x0FFF_FFF8, // Media F8
        0x0FFF_FFFF, // Clean shutdown
        0x0FFF_FFFF, // Cluster 2: / (Root)
        0x0FFF_FFFF, // Cluster 3: /BIN
        0x0FFF_FFFF, // Cluster 4: /IMG
        0x0FFF_FFFF, // Cluster 5: /VID
        0x0FFF_FFFF, // Cluster 6: /CFG
        0x0FFF_FFFF, // Cluster 7: /LOGS
        0x0FFF_FFFF, // Cluster 8: /AUD
        0x0FFF_FFFF, // Cluster 9: /CFG/README.TXT
    ];
    for (i, &val) in entries.iter().enumerate() {
        fat0[i * 4..i * 4 + 4].copy_from_slice(&val.to_le_bytes());
    }
    dev.write_block(fat1_lba, &fat0)?;
    dev.write_block(fat2_lba, &fat0)?;

    // 6) Limpiar todos los sectores de los clusters 2..=8 (7 clusters iniciales)
    dev.write_zero_blocks(data_lba, 8 * spc32)?;

    // 7) Directorio raíz (cluster 2): etiqueta de volumen + las 5 carpetas tipadas
    let mut root = [0u8; 512];
    write_dir_entry(&mut root[0..32], b"PIZZAOS    ", 0x08, 0, 0);
    for (idx, dir) in SYSTEM_DIRS.iter().enumerate() {
        let off = (idx + 1) * 32;
        write_dir_entry(
            &mut root[off..off + 32],
            &dir.fat_name,
            0x10,
            dir.initial_cluster,
            0,
        );
    }
    dev.write_block(cluster_to_lba(data_lba, spc32, ROOT_CLUSTER), &root)?;

    // 8) Subdirectorios /BIN, /IMG, /VID, /CFG, /LOGS ('.', '..' -> 0 en raíz FAT32)
    for dir in SYSTEM_DIRS.iter() {
        let mut sec = [0u8; 512];
        write_dir_entry(&mut sec[0..32], b".          ", 0x10, dir.initial_cluster, 0);
        write_dir_entry(&mut sec[32..64], b"..         ", 0x10, 0, 0);
        if dir.kind == DirKind::Cfg {
            write_dir_entry(
                &mut sec[64..96],
                b"README  TXT",
                0x20,
                README_CLUSTER,
                README_TEXT.len() as u32,
            );
        }
        dev.write_block(cluster_to_lba(data_lba, spc32, dir.initial_cluster), &sec)?;
    }

    // 9) Escribir /CFG/README.TXT (cluster 8)
    let mut readme = [0u8; 512];
    readme[..README_TEXT.len()].copy_from_slice(README_TEXT);
    dev.write_block(cluster_to_lba(data_lba, spc32, README_CLUSTER), &readme)?;

    // 10) Escribir MBR (LBA 0) al final como commit atómico del volumen
    let mut mbr = [0u8; 512];
    let p1 = &mut mbr[446..462];
    p1[0] = 0x00;
    p1[1..4].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    p1[4] = 0x0C; // W95 FAT32 (LBA)
    p1[5..8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    p1[8..12].copy_from_slice(&PART_START_LBA.to_le_bytes());
    p1[12..16].copy_from_slice(&part_sectors.to_le_bytes());
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    dev.write_block(0, &mbr)?;

    Ok(FormatReport {
        total_clusters,
        cluster_kib: spc32 / 2,
        fat_sectors,
        elapsed_ms: system::uptime_ms().saturating_sub(t0),
    })
}

const FAT_EOC_MIN: u32 = 0x0FFF_FFF8;
const FAT_EOC: u32 = 0x0FFF_FFFF;
const LFN_OFFSETS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

#[derive(Clone, Copy)]
pub struct DirEntry {
    pub name: [u8; 80],
    pub name_len: u8,
    pub attr: u8,
    pub first_cluster: u32,
    pub size: u32,
    pub entry_lba: u32,
    pub entry_offset: u16,
    pub lfn_slots: [(u32, u16); 6],
    pub lfn_count: u8,
}

impl DirEntry {
    pub fn name_str(&self) -> &str {
        let n = (self.name_len as usize).min(self.name.len());
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }

    pub fn is_dir(&self) -> bool {
        (self.attr & 0x10) != 0
    }
}

#[derive(Clone, Copy)]
pub struct Fat32Volume {
    pub part_lba: u32,
    pub fsinfo_lba: Option<u32>,
    pub fat1_lba: u32,
    pub fat2_lba: Option<u32>,
    pub data_lba: u32,
    pub spc: u32,
    pub fat_sectors: u32,
    pub root_cluster: u32,
    pub total_clusters: u32,
    pub next_free_hint: u32,
    pub label: [u8; 11],
}

fn sfn_checksum(sfn: &[u8; 11]) -> u8 {
    let mut sum = 0u8;
    for &b in sfn {
        sum = sum.rotate_right(1).wrapping_add(b);
    }
    sum
}

fn format_sfn_name(sfn: &[u8; 11], out: &mut [u8; 80]) -> u8 {
    let mut n = 0usize;
    let stem_end = sfn[0..8]
        .iter()
        .rposition(|&b| b != b' ')
        .map(|i| i + 1)
        .unwrap_or(0);
    for &b in &sfn[..stem_end] {
        out[n] = b;
        n += 1;
    }
    let ext_end = sfn[8..11]
        .iter()
        .rposition(|&b| b != b' ')
        .map(|i| i + 1)
        .unwrap_or(0);
    if ext_end > 0 {
        out[n] = b'.';
        n += 1;
        for &b in &sfn[8..8 + ext_end] {
            out[n] = b;
            n += 1;
        }
    }
    n as u8
}

fn is_valid_fat_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'~' | b'!' | b'#' | b'$' | b'%' | b'&')
}

fn try_clean_sfn(name: &str) -> Option<[u8; 11]> {
    let (stem, ext) = match name.rfind('.') {
        Some(dot) => (&name[..dot], &name[dot + 1..]),
        None => (name, ""),
    };
    if stem.is_empty() || stem.len() > 8 || ext.len() > 3 || stem.contains('.') {
        return None;
    }
    let mut sfn = [b' '; 11];
    for (i, &b) in stem.as_bytes().iter().enumerate() {
        if !is_valid_fat_char(b) {
            return None;
        }
        sfn[i] = b.to_ascii_uppercase();
    }
    for (i, &b) in ext.as_bytes().iter().enumerate() {
        if !is_valid_fat_char(b) {
            return None;
        }
        sfn[8 + i] = b.to_ascii_uppercase();
    }
    Some(sfn)
}

fn make_alias_sfn(name: &str, tail_num: u8) -> [u8; 11] {
    let (stem, ext) = match name.rfind('.') {
        Some(dot) => (&name[..dot], &name[dot + 1..]),
        None => (name, ""),
    };
    let mut sfn = [b' '; 11];
    let mut p = 0usize;
    for &b in stem.as_bytes() {
        if p >= 6 {
            break;
        }
        if is_valid_fat_char(b) {
            sfn[p] = b.to_ascii_uppercase();
            p += 1;
        }
    }
    if p == 0 {
        sfn[0] = b'F';
        p = 1;
    }
    sfn[p] = b'~';
    sfn[p + 1] = b'0' + (tail_num % 10);

    let mut e = 0usize;
    for &b in ext.as_bytes() {
        if e >= 3 {
            break;
        }
        if is_valid_fat_char(b) {
            sfn[8 + e] = b.to_ascii_uppercase();
            e += 1;
        }
    }
    sfn
}

fn fill_lfn_entry(dst: &mut [u8], seq: u8, is_last: bool, checksum: u8, name: &[u8]) {
    dst.fill(0);
    dst[0] = if is_last { seq | 0x40 } else { seq };
    dst[11] = 0x0F;
    dst[13] = checksum;
    let base = (usize::from(seq) - 1) * 13;
    for (j, &off) in LFN_OFFSETS.iter().enumerate() {
        let idx = base + j;
        let ch: u16 = if idx < name.len() {
            u16::from(name[idx])
        } else if idx == name.len() {
            0x0000
        } else {
            0xFFFF
        };
        dst[off..off + 2].copy_from_slice(&ch.to_le_bytes());
    }
}

impl Fat32Volume {
    pub fn mount<D: BlockDevice>(dev: &mut D) -> Result<Self, FsError> {
        if dev.num_blocks() == 0 {
            return Err(FsError::NotMounted);
        }
        let mut sec = [0u8; 512];
        dev.read_block(0, &mut sec)?;
        if sec[510] != 0x55 || sec[511] != 0xAA {
            return Err(FsError::InvalidFs);
        }

        // Buscar partición FAT32 (0x0B / 0x0C) en MBR, o fallback a superfloppy en LBA 0
        let mut part_lba = None;
        for p in 0..4 {
            let e = &sec[446 + p * 16..446 + (p + 1) * 16];
            if e[4] == 0x0B || e[4] == 0x0C {
                part_lba = Some(u32::from_le_bytes([e[8], e[9], e[10], e[11]]));
                break;
            }
        }
        let part_lba = match part_lba {
            Some(lba) => lba,
            None if sec[0] == 0xEB || sec[0] == 0xE9 => 0,
            None => return Err(FsError::InvalidFs),
        };

        let mut vbr = [0u8; 512];
        dev.read_block(part_lba, &mut vbr)?;
        if vbr[510] != 0x55 || vbr[511] != 0xAA {
            return Err(FsError::InvalidFs);
        }

        let byts_per_sec = u16::from_le_bytes([vbr[11], vbr[12]]);
        let spc = u32::from(vbr[13]);
        let rsvd = u32::from(u16::from_le_bytes([vbr[14], vbr[15]]));
        let num_fats = u32::from(vbr[16]);
        let tot_sec32 = u32::from_le_bytes([vbr[32], vbr[33], vbr[34], vbr[35]]);
        let fat_sectors = u32::from_le_bytes([vbr[36], vbr[37], vbr[38], vbr[39]]);
        let root_cluster = u32::from_le_bytes([vbr[44], vbr[45], vbr[46], vbr[47]]);
        let fsinfo_sec = u32::from(u16::from_le_bytes([vbr[48], vbr[49]]));

        if byts_per_sec != 512
            || spc == 0
            || !spc.is_power_of_two()
            || rsvd == 0
            || num_fats == 0
            || fat_sectors == 0
            || root_cluster < 2
        {
            return Err(FsError::InvalidFs);
        }

        let fat_area = num_fats.checked_mul(fat_sectors).ok_or(FsError::InvalidFs)?;
        let data_sectors = tot_sec32
            .checked_sub(rsvd + fat_area)
            .ok_or(FsError::InvalidFs)?;
        let total_clusters = data_sectors / spc;
        if total_clusters < 65_525 {
            return Err(FsError::InvalidFs);
        }

        let fat1_lba = part_lba + rsvd;
        let fat2_lba = if num_fats >= 2 {
            Some(fat1_lba + fat_sectors)
        } else {
            None
        };
        let data_lba = fat1_lba + fat_area;
        let fsinfo_lba = if fsinfo_sec > 0 && fsinfo_sec < rsvd {
            Some(part_lba + fsinfo_sec)
        } else {
            None
        };

        let mut next_free_hint = 2u32;
        if let Some(lba) = fsinfo_lba {
            let mut fsi = [0u8; 512];
            if dev.read_block(lba, &mut fsi).is_ok() {
                let s1 = u32::from_le_bytes([fsi[0], fsi[1], fsi[2], fsi[3]]);
                let s2 = u32::from_le_bytes([fsi[484], fsi[485], fsi[486], fsi[487]]);
                let hint = u32::from_le_bytes([fsi[492], fsi[493], fsi[494], fsi[495]]);
                if s1 == 0x4161_5252 && s2 == 0x6141_7272 && hint >= 2 && hint < total_clusters + 2
                {
                    next_free_hint = hint;
                }
            }
        }

        let mut label = [b' '; 11];
        label.copy_from_slice(&vbr[71..82]);

        Ok(Self {
            part_lba,
            fsinfo_lba,
            fat1_lba,
            fat2_lba,
            data_lba,
            spc,
            fat_sectors,
            root_cluster,
            total_clusters,
            next_free_hint,
            label,
        })
    }

    pub fn label_str(&self) -> &str {
        let s = core::str::from_utf8(&self.label).unwrap_or("FAT32");
        s.trim_end()
    }

    pub fn cluster_lba(&self, cluster: u32) -> u32 {
        cluster_to_lba(self.data_lba, self.spc, cluster)
    }

    pub fn read_fat<D: BlockDevice>(&self, dev: &mut D, cluster: u32) -> Result<u32, FsError> {
        let fat_sec = cluster / 128;
        let off = ((cluster % 128) * 4) as usize;
        let mut buf = [0u8; 512];
        dev.read_block(self.fat1_lba + fat_sec, &mut buf)?;
        Ok(u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) & 0x0FFF_FFFF)
    }

    pub fn write_fat<D: BlockDevice>(
        &self,
        dev: &mut D,
        cluster: u32,
        val: u32,
    ) -> Result<(), FsError> {
        let fat_sec = cluster / 128;
        let off = ((cluster % 128) * 4) as usize;
        let mut buf = [0u8; 512];
        dev.read_block(self.fat1_lba + fat_sec, &mut buf)?;
        let old = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
        let merged = (old & 0xF000_0000) | (val & 0x0FFF_FFFF);
        buf[off..off + 4].copy_from_slice(&merged.to_le_bytes());
        dev.write_block(self.fat1_lba + fat_sec, &buf)?;
        if let Some(fat2) = self.fat2_lba {
            dev.write_block(fat2 + fat_sec, &buf)?;
        }
        Ok(())
    }

    fn sync_fsinfo<D: BlockDevice>(&self, dev: &mut D) {
        let Some(lba) = self.fsinfo_lba else { return };
        let mut fsi = [0u8; 512];
        if dev.read_block(lba, &mut fsi).is_ok() {
            fsi[488..492].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // free count unknown (estándar FAT32)
            fsi[492..496].copy_from_slice(&self.next_free_hint.to_le_bytes());
            let _ = dev.write_block(lba, &fsi);
        }
    }

    pub fn alloc_cluster<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        zero_fill: bool,
    ) -> Result<u32, FsError> {
        let max_clus = self.total_clusters + 2;
        let start_sec = self.next_free_hint / 128;
        let mut buf = [0u8; 512];

        for step in 0..self.fat_sectors {
            let fat_sec = (start_sec + step) % self.fat_sectors;
            dev.read_block(self.fat1_lba + fat_sec, &mut buf)?;
            for i in 0..128u32 {
                let clus = fat_sec * 128 + i;
                if clus < 2 || clus >= max_clus {
                    continue;
                }
                let off = (i * 4) as usize;
                let entry = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
                    & 0x0FFF_FFFF;
                if entry == 0 {
                    self.write_fat(dev, clus, FAT_EOC)?;
                    if zero_fill {
                        dev.write_zero_blocks(self.cluster_lba(clus), self.spc)?;
                    }
                    self.next_free_hint = if clus + 1 < max_clus { clus + 1 } else { 2 };
                    return Ok(clus);
                }
            }
        }
        Err(FsError::NoSpace)
    }

    pub fn free_chain<D: BlockDevice>(&mut self, dev: &mut D, start: u32) -> Result<(), FsError> {
        let mut clus = start;
        let mut guard = 0u32;
        while clus >= 2 && clus < FAT_EOC_MIN && guard < self.total_clusters {
            let next = self.read_fat(dev, clus)?;
            self.write_fat(dev, clus, 0)?;
            if clus < self.next_free_hint {
                self.next_free_hint = clus;
            }
            clus = next;
            guard += 1;
        }
        self.sync_fsinfo(dev);
        Ok(())
    }

    /// Recorre todas las entradas de un directorio reconstruyendo nombres LFN y 8.3.
    pub fn for_each_entry<D, F>(
        &self,
        dev: &mut D,
        dir_cluster: u32,
        mut f: F,
    ) -> Result<(), FsError>
    where
        D: BlockDevice,
        F: FnMut(&DirEntry) -> bool,
    {
        let mut clus = dir_cluster;
        let mut sec = [0u8; 512];
        let mut lfn_buf = [0u8; 80];
        let mut lfn_slots = [(0u32, 0u16); 6];
        let mut lfn_count = 0u8;
        let mut lfn_cksum = 0u8;
        let mut guard = 0u32;

        while clus >= 2 && clus < FAT_EOC_MIN && guard < 1024 {
            let base_lba = self.cluster_lba(clus);
            for s in 0..self.spc {
                let lba = base_lba + s;
                dev.read_block(lba, &mut sec)?;
                for idx in 0..16 {
                    let off = idx * 32;
                    let raw = &sec[off..off + 32];
                    if raw[0] == 0x00 {
                        return Ok(());
                    }
                    if raw[0] == 0xE5 {
                        lfn_count = 0;
                        continue;
                    }
                    if raw[11] == 0x0F {
                        let seq = raw[0] & 0x1F;
                        if (raw[0] & 0x40) != 0 {
                            lfn_buf.fill(0);
                            lfn_count = 0;
                            lfn_cksum = raw[13];
                        }
                        if (1..=6).contains(&seq) && raw[13] == lfn_cksum && lfn_count < 6 {
                            lfn_slots[lfn_count as usize] = (lba, off as u16);
                            lfn_count += 1;
                            let base_pos = (usize::from(seq) - 1) * 13;
                            for (j, &c_off) in LFN_OFFSETS.iter().enumerate() {
                                let ch = u16::from_le_bytes([raw[c_off], raw[c_off + 1]]);
                                if ch == 0x0000 || ch == 0xFFFF {
                                    break;
                                }
                                let pos = base_pos + j;
                                if pos < lfn_buf.len() {
                                    lfn_buf[pos] = if (0x20..=0x7E).contains(&ch) {
                                        ch as u8
                                    } else {
                                        b'?'
                                    };
                                }
                            }
                        } else {
                            lfn_count = 0;
                        }
                        continue;
                    }

                    let attr = raw[11];
                    if (attr & 0x08) != 0 || raw[0] == b'.' {
                        lfn_count = 0;
                        continue;
                    }

                    let mut sfn = [0u8; 11];
                    sfn.copy_from_slice(&raw[0..11]);

                    let mut name = [0u8; 80];
                    let (name_len, valid_lfn) = if lfn_count > 0 && sfn_checksum(&sfn) == lfn_cksum
                    {
                        let len = lfn_buf.iter().position(|&b| b == 0).unwrap_or(lfn_buf.len());
                        name[..len].copy_from_slice(&lfn_buf[..len]);
                        (len as u8, lfn_count)
                    } else {
                        (format_sfn_name(&sfn, &mut name), 0)
                    };

                    let clus_hi = u32::from(u16::from_le_bytes([raw[20], raw[21]]));
                    let clus_lo = u32::from(u16::from_le_bytes([raw[26], raw[27]]));
                    let size = u32::from_le_bytes([raw[28], raw[29], raw[30], raw[31]]);

                    let entry = DirEntry {
                        name,
                        name_len,
                        attr,
                        first_cluster: (clus_hi << 16) | clus_lo,
                        size,
                        entry_lba: lba,
                        entry_offset: off as u16,
                        lfn_slots,
                        lfn_count: valid_lfn,
                    };
                    lfn_count = 0;

                    if !f(&entry) {
                        return Ok(());
                    }
                }
            }
            clus = self.read_fat(dev, clus)?;
            guard += 1;
        }
        Ok(())
    }

    pub fn read_file<D: BlockDevice>(
        &self,
        dev: &mut D,
        entry: &DirEntry,
        out: &mut [u8],
    ) -> Result<usize, FsError> {
        let to_read = (entry.size as usize).min(out.len());
        if to_read == 0 || entry.first_cluster < 2 {
            return Ok(0);
        }
        let mut done = 0usize;
        let mut clus = entry.first_cluster;
        let mut sec = [0u8; 512];

        while done < to_read && clus >= 2 && clus < FAT_EOC_MIN {
            let base = self.cluster_lba(clus);
            let mut s = 0u32;
            while s < self.spc && done < to_read {
                let rem = to_read - done;
                if rem >= 512 {
                    let secs = (rem / 512).min((self.spc - s) as usize);
                    let bytes = secs * 512;
                    dev.read_blocks(base + s, &mut out[done..done + bytes])?;
                    done += bytes;
                    s += secs as u32;
                } else {
                    dev.read_block(base + s, &mut sec)?;
                    out[done..done + rem].copy_from_slice(&sec[..rem]);
                    done += rem;
                    s += 1;
                }
            }
            if done < to_read {
                clus = self.read_fat(dev, clus)?;
            }
        }
        Ok(done)
    }

    fn unlink_dir_entry<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        entry: &DirEntry,
    ) -> Result<(), FsError> {
        let mut sec = [0u8; 512];
        for i in 0..entry.lfn_count as usize {
            let (lba, off) = entry.lfn_slots[i];
            dev.read_block(lba, &mut sec)?;
            sec[off as usize] = 0xE5;
            dev.write_block(lba, &sec)?;
        }
        dev.read_block(entry.entry_lba, &mut sec)?;
        sec[entry.entry_offset as usize] = 0xE5;
        dev.write_block(entry.entry_lba, &sec)?;
        Ok(())
    }

    pub fn delete_entry<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        entry: &DirEntry,
    ) -> Result<(), FsError> {
        if entry.first_cluster >= 2 {
            self.free_chain(dev, entry.first_cluster)?;
        }
        self.unlink_dir_entry(dev, entry)
    }

    /// Renombra o mueve un archivo regular de forma segura ante cortes de energía.
    ///
    /// - Si `existing_dst` existe, actualiza `first_cluster` y `size` en la entrada SFN
    ///   de destino en una sola escritura de sector de 512 B (sin ventana de archivo ausente
    ///   ni truncado a 0 B), luego desvincula `src` sin liberar su cadena y por último libera
    ///   la cadena previa de `existing_dst`.
    /// - Si `existing_dst` es `None`, crea primero la nueva entrada en `dst_dir_cluster`
    ///   apuntando a la cadena de `src` y luego desvincula `src`.
    pub fn rename_entry<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        src: &DirEntry,
        dst_dir_cluster: u32,
        dst_name: &str,
        existing_dst: Option<&DirEntry>,
    ) -> Result<(), FsError> {
        if let Some(old_dst) = existing_dst {
            if src.entry_lba == old_dst.entry_lba && src.entry_offset == old_dst.entry_offset {
                return Ok(());
            }
            let mut sec = [0u8; 512];
            dev.read_block(old_dst.entry_lba, &mut sec)?;
            let off = old_dst.entry_offset as usize;
            let hi = ((src.first_cluster >> 16) as u16).to_le_bytes();
            let lo = ((src.first_cluster & 0xFFFF) as u16).to_le_bytes();
            let sz = src.size.to_le_bytes();
            sec[off + 20..off + 22].copy_from_slice(&hi);
            sec[off + 26..off + 28].copy_from_slice(&lo);
            sec[off + 28..off + 32].copy_from_slice(&sz);
            dev.write_block(old_dst.entry_lba, &sec)?;

            self.unlink_dir_entry(dev, src)?;
            if old_dst.first_cluster >= 2 && old_dst.first_cluster != src.first_cluster {
                self.free_chain(dev, old_dst.first_cluster)?;
            }
            self.sync_fsinfo(dev);
            return Ok(());
        }

        let attr = if src.attr == 0 { 0x20 } else { src.attr & !0x10 };
        let _ = self.insert_file_entry(
            dev,
            dst_dir_cluster,
            dst_name,
            attr,
            src.first_cluster,
            src.size,
        )?;
        self.unlink_dir_entry(dev, src)?;
        self.sync_fsinfo(dev);
        Ok(())
    }

    fn sfn_exists<D: BlockDevice>(
        &self,
        dev: &mut D,
        dir_cluster: u32,
        target: &[u8; 11],
    ) -> Result<bool, FsError> {
        let mut clus = dir_cluster;
        let mut sec = [0u8; 512];
        while clus >= 2 && clus < FAT_EOC_MIN {
            let base = self.cluster_lba(clus);
            for s in 0..self.spc {
                dev.read_block(base + s, &mut sec)?;
                for idx in 0..16 {
                    let raw = &sec[idx * 32..idx * 32 + 32];
                    if raw[0] == 0x00 {
                        return Ok(false);
                    }
                    if raw[0] != 0xE5 && raw[11] != 0x0F && &raw[0..11] == target {
                        return Ok(true);
                    }
                }
            }
            clus = self.read_fat(dev, clus)?;
        }
        Ok(false)
    }

    /// Crea un archivo nuevo (soportando nombres 8.3 y LFN hasta 39 chars) y escribe `data`.
    pub fn create_file<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        dir_cluster: u32,
        name: &str,
        data: &[u8],
    ) -> Result<(), FsError> {
        let bytes = name.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 78
            || bytes[0] == b'.'
            || bytes[0] == b' '
            || bytes[bytes.len() - 1] == b'.'
            || bytes[bytes.len() - 1] == b' '
            || bytes.iter().any(|&b| {
                !(0x20..=0x7E).contains(&b)
                    || matches!(b, b'/' | b'\\' | b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|')
            })
        {
            return Err(FsError::InvalidName);
        }

        // 1) Decidir SFN puro vs alias SFN + entradas LFN
        let (sfn, lfn_count) = if let Some(clean) = try_clean_sfn(name) {
            (clean, 0usize)
        } else {
            let mut alias = make_alias_sfn(name, 1);
            for t in 1..=9u8 {
                let cand = make_alias_sfn(name, t);
                if !self.sfn_exists(dev, dir_cluster, &cand)? {
                    alias = cand;
                    break;
                }
            }
            (alias, (bytes.len() + 12) / 13)
        };
        let needed = lfn_count + 1; // <= 7 entradas contiguas

        // 2) Reservar cadena de clusters y escribir contenido del archivo
        let first_cluster = if data.is_empty() {
            0
        } else {
            let cluster_bytes = (self.spc as usize) * 512;
            let mut first = 0u32;
            let mut prev = 0u32;
            let mut offset = 0usize;
            let mut sec = [0u8; 512];

            while offset < data.len() {
                let clus = self.alloc_cluster(dev, false)?;
                if first == 0 {
                    first = clus;
                } else {
                    self.write_fat(dev, prev, clus)?;
                }
                let base = self.cluster_lba(clus);
                let mut s = 0u32;
                while s < self.spc && offset < data.len() {
                    let rem = data.len() - offset;
                    if rem >= 512 {
                        let secs = (rem / 512).min((self.spc - s) as usize);
                        let bytes = secs * 512;
                        dev.write_blocks(base + s, &data[offset..offset + bytes])?;
                        offset += bytes;
                        s += secs as u32;
                    } else {
                        sec.fill(0);
                        sec[..rem].copy_from_slice(&data[offset..offset + rem]);
                        dev.write_block(base + s, &sec)?;
                        offset += rem;
                        s += 1;
                    }
                }
                prev = clus;
                let _ = cluster_bytes;
            }
            first
        };

        // 3) Buscar `needed` slots contiguos libres en `dir_cluster` (o extender directorio)
        let mut slots = [(0u32, 0u16); 7];
        let mut run = 0usize;
        let mut clus = dir_cluster;
        let mut last_clus = dir_cluster;
        let mut sec = [0u8; 512];

        'search: while clus >= 2 && clus < FAT_EOC_MIN {
            last_clus = clus;
            let base = self.cluster_lba(clus);
            for s in 0..self.spc {
                let lba = base + s;
                dev.read_block(lba, &mut sec)?;
                for idx in 0..16 {
                    let off = idx * 32;
                    let b0 = sec[off];
                    if b0 == 0x00 || b0 == 0xE5 {
                        slots[run] = (lba, off as u16);
                        run += 1;
                        if run == needed {
                            break 'search;
                        }
                    } else {
                        run = 0;
                    }
                }
            }
            clus = self.read_fat(dev, clus)?;
        }

        if run < needed {
            let new_clus = self.alloc_cluster(dev, true)?;
            self.write_fat(dev, last_clus, new_clus)?;
            let base = self.cluster_lba(new_clus);
            for i in 0..needed {
                slots[i] = (base, (i * 32) as u16);
            }
        }

        // 4) Escribir entradas LFN (en orden inverso) + entrada SFN al final
        let cksum = sfn_checksum(&sfn);
        for i in 0..lfn_count {
            let seq = (lfn_count - i) as u8;
            let (lba, off) = slots[i];
            dev.read_block(lba, &mut sec)?;
            fill_lfn_entry(
                &mut sec[off as usize..off as usize + 32],
                seq,
                i == 0,
                cksum,
                bytes,
            );
            dev.write_block(lba, &sec)?;
        }
        let (sfn_lba, sfn_off) = slots[lfn_count];
        dev.read_block(sfn_lba, &mut sec)?;
        write_dir_entry(
            &mut sec[sfn_off as usize..sfn_off as usize + 32],
            &sfn,
            0x20,
            first_cluster,
            data.len() as u32,
        );
        dev.write_block(sfn_lba, &sec)?;
        self.sync_fsinfo(dev);

        Ok(())
    }

    /// Crea un subdirectorio con nombre 8.3 válido (ej. `"cfg"`) dentro de `parent_cluster`.
    pub fn create_dir_named<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        parent_cluster: u32,
        name: &str,
    ) -> Result<u32, FsError> {
        let sfn = try_clean_sfn(name).ok_or(FsError::InvalidName)?;
        self.create_dir(dev, parent_cluster, &sfn)
    }

    /// Crea un subdirectorio 8.3 (ej. `/AUD`) dentro de `parent_cluster` sin reformatear el volumen.
    /// Es idempotente si ya existe una carpeta con el mismo nombre 8.3 y devuelve `DuplicateStem` si choca con un archivo.
    pub fn create_dir<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        parent_cluster: u32,
        fat_name: &[u8; 11],
    ) -> Result<u32, FsError> {
        // 0) Verificar colisión previa en `parent_cluster` (evita entradas duplicadas y fuga de clusters)
        let mut scan_clus = parent_cluster;
        let mut scan_sec = [0u8; 512];
        'check: while scan_clus >= 2 && scan_clus < FAT_EOC_MIN {
            let base = self.cluster_lba(scan_clus);
            for s in 0..self.spc {
                dev.read_block(base + s, &mut scan_sec)?;
                for idx in 0..16 {
                    let off = idx * 32;
                    let first = scan_sec[off];
                    if first == 0x00 {
                        break 'check;
                    }
                    if first == 0xE5 || scan_sec[off + 11] == 0x0F {
                        continue;
                    }
                    if &scan_sec[off..off + 11] == fat_name {
                        if (scan_sec[off + 11] & 0x10) != 0 {
                            let hi = u16::from_le_bytes([scan_sec[off + 20], scan_sec[off + 21]]);
                            let lo = u16::from_le_bytes([scan_sec[off + 26], scan_sec[off + 27]]);
                            return Ok((u32::from(hi) << 16) | u32::from(lo));
                        }
                        return Err(FsError::DuplicateStem);
                    }
                }
            }
            scan_clus = self.read_fat(dev, scan_clus)?;
        }

        let new_clus = self.alloc_cluster(dev, true)?;

        // 1) Inicializar entradas estándar '.' y '..' (en FAT32 '..' -> 0 si el padre es root)
        let mut dir_sec = [0u8; 512];
        let parent_dotdot = if parent_cluster == self.root_cluster {
            0
        } else {
            parent_cluster
        };
        write_dir_entry(&mut dir_sec[0..32], b".          ", 0x10, new_clus, 0);
        write_dir_entry(&mut dir_sec[32..64], b"..         ", 0x10, parent_dotdot, 0);
        dev.write_block(self.cluster_lba(new_clus), &dir_sec)?;

        // 2) Buscar un slot libre en `parent_cluster` (o extenderlo si estuviera lleno)
        let mut clus = parent_cluster;
        let mut last_clus = parent_cluster;
        let mut sec = [0u8; 512];
        let mut slot: Option<(u32, usize)> = None;

        'search: while clus >= 2 && clus < FAT_EOC_MIN {
            last_clus = clus;
            let base = self.cluster_lba(clus);
            for s in 0..self.spc {
                let lba = base + s;
                dev.read_block(lba, &mut sec)?;
                for idx in 0..16 {
                    let off = idx * 32;
                    if sec[off] == 0x00 || sec[off] == 0xE5 {
                        slot = Some((lba, off));
                        break 'search;
                    }
                }
            }
            clus = self.read_fat(dev, clus)?;
        }

        let (lba, off) = match slot {
            Some(s) => s,
            None => {
                let ext = self.alloc_cluster(dev, true)?;
                self.write_fat(dev, last_clus, ext)?;
                (self.cluster_lba(ext), 0)
            }
        };

        dev.read_block(lba, &mut sec)?;
        write_dir_entry(&mut sec[off..off + 32], fat_name, 0x10, new_clus, 0);
        dev.write_block(lba, &sec)?;
        self.sync_fsinfo(dev);

        Ok(new_clus)
    }

    /// Inserta únicamente las entradas de directorio (LFN + SFN) apuntando a una cadena ya escrita.
    /// Devuelve `(sfn_lba, sfn_off)`.
    fn insert_file_entry<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        dir_cluster: u32,
        name: &str,
        attr: u8,
        first_cluster: u32,
        size: u32,
    ) -> Result<(u32, u16), FsError> {
        let bytes = name.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 78
            || bytes[0] == b'.'
            || bytes[0] == b' '
            || bytes[bytes.len() - 1] == b'.'
            || bytes[bytes.len() - 1] == b' '
            || bytes.iter().any(|&b| {
                !(0x20..=0x7E).contains(&b)
                    || matches!(b, b'/' | b'\\' | b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|')
            })
        {
            return Err(FsError::InvalidName);
        }

        let (sfn, lfn_count) = if let Some(clean) = try_clean_sfn(name) {
            (clean, 0usize)
        } else {
            let mut alias = make_alias_sfn(name, 1);
            for t in 1..=9u8 {
                let cand = make_alias_sfn(name, t);
                if !self.sfn_exists(dev, dir_cluster, &cand)? {
                    alias = cand;
                    break;
                }
            }
            (alias, (bytes.len() + 12) / 13)
        };
        let needed = lfn_count + 1;

        let mut slots = [(0u32, 0u16); 7];
        let mut run = 0usize;
        let mut clus = dir_cluster;
        let mut last_clus = dir_cluster;
        let mut sec = [0u8; 512];

        'search: while clus >= 2 && clus < FAT_EOC_MIN {
            last_clus = clus;
            let base = self.cluster_lba(clus);
            for s in 0..self.spc {
                let lba = base + s;
                dev.read_block(lba, &mut sec)?;
                for idx in 0..16 {
                    let off = idx * 32;
                    let b0 = sec[off];
                    if b0 == 0x00 || b0 == 0xE5 {
                        slots[run] = (lba, off as u16);
                        run += 1;
                        if run == needed {
                            break 'search;
                        }
                    } else {
                        run = 0;
                    }
                }
            }
            clus = self.read_fat(dev, clus)?;
        }

        if run < needed {
            let new_clus = self.alloc_cluster(dev, true)?;
            self.write_fat(dev, last_clus, new_clus)?;
            let base = self.cluster_lba(new_clus);
            for i in 0..needed {
                slots[i] = (base, (i * 32) as u16);
            }
        }

        let cksum = sfn_checksum(&sfn);
        for i in 0..lfn_count {
            let seq = (lfn_count - i) as u8;
            let (lba, off) = slots[i];
            dev.read_block(lba, &mut sec)?;
            fill_lfn_entry(
                &mut sec[off as usize..off as usize + 32],
                seq,
                i == 0,
                cksum,
                bytes,
            );
            dev.write_block(lba, &sec)?;
        }

        let (sfn_lba, sfn_off) = slots[lfn_count];
        dev.read_block(sfn_lba, &mut sec)?;
        write_dir_entry(
            &mut sec[sfn_off as usize..sfn_off as usize + 32],
            &sfn,
            attr,
            first_cluster,
            size,
        );
        dev.write_block(sfn_lba, &sec)?;
        Ok((sfn_lba, sfn_off))
    }

    /// Limpia archivos temporales `~PIZZADL.PRT` huérfanos de descargas interrumpidas.
    pub fn cleanup_part_files<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        dir_cluster: u32,
    ) -> Result<u32, FsError> {
        let mut removed = 0u32;
        let mut clus = dir_cluster;
        let mut sec = [0u8; 512];

        while clus >= 2 && clus < FAT_EOC_MIN {
            let base = self.cluster_lba(clus);
            for s in 0..self.spc {
                let lba = base + s;
                dev.read_block(lba, &mut sec)?;
                let mut dirty = false;
                for idx in 0..16 {
                    let off = idx * 32;
                    if sec[off] == 0x00 {
                        if dirty {
                            dev.write_block(lba, &sec)?;
                        }
                        return Ok(removed);
                    }
                    if sec[off] != 0xE5 && &sec[off..off + 11] == &PART_SFN {
                        let clus_hi = u32::from(u16::from_le_bytes([sec[off + 20], sec[off + 21]]));
                        let clus_lo = u32::from(u16::from_le_bytes([sec[off + 26], sec[off + 27]]));
                        let start = (clus_hi << 16) | clus_lo;
                        if start >= 2 {
                            let _ = self.free_chain(dev, start);
                        }
                        sec[off] = 0xE5;
                        dirty = true;
                        removed += 1;
                    }
                }
                if dirty {
                    dev.write_block(lba, &sec)?;
                }
            }
            clus = self.read_fat(dev, clus)?;
        }
        Ok(removed)
    }
}

const PART_SFN: [u8; 11] = *b"~PIZZADLPRT";
const ATTR_HIDDEN_ARCHIVE: u8 = 0x22;

/// Lector secuencial en streaming sobre FAT32 (permite reproducir archivos mayores a la PSRAM).
#[derive(Clone, Copy)]
pub struct Fat32FileReader {
    cur_cluster: u32,
    pos: u32,
    size: u32,
    in_cluster_off: u32,
    cache_lba: u32,
    cache_buf: [u8; 512],
}

impl Fat32FileReader {
    pub fn open(entry: &DirEntry) -> Self {
        Self {
            cur_cluster: entry.first_cluster,
            pos: 0,
            size: entry.size,
            in_cluster_off: 0,
            cache_lba: u32::MAX,
            cache_buf: [0u8; 512],
        }
    }

    #[inline]
    pub fn pos(&self) -> u32 {
        self.pos
    }

    #[inline]
    pub fn size(&self) -> u32 {
        self.size
    }

    #[inline]
    pub fn remaining(&self) -> u32 {
        self.size.saturating_sub(self.pos)
    }

    /// Lee secuencialmente en `out` usando `read_blocks` (CMD18) cuando está alineado a 512 B.
    pub fn read<D: BlockDevice>(
        &mut self,
        vol: &Fat32Volume,
        dev: &mut D,
        out: &mut [u8],
    ) -> Result<usize, FsError> {
        let to_read = out.len().min(self.remaining() as usize);
        if to_read == 0 || self.cur_cluster < 2 || self.cur_cluster >= FAT_EOC_MIN {
            return Ok(0);
        }

        let cluster_bytes = vol.spc * 512;
        let mut done = 0usize;

        while done < to_read && self.cur_cluster >= 2 && self.cur_cluster < FAT_EOC_MIN {
            if self.in_cluster_off >= cluster_bytes {
                self.cur_cluster = vol.read_fat(dev, self.cur_cluster)?;
                self.in_cluster_off = 0;
                continue;
            }

            let base = vol.cluster_lba(self.cur_cluster);
            let sec_idx = self.in_cluster_off / 512;
            let sec_off = (self.in_cluster_off % 512) as usize;
            let rem_file = to_read - done;
            let rem_cluster = (cluster_bytes - self.in_cluster_off) as usize;

            if sec_off == 0 && rem_file >= 512 {
                let secs = (rem_file.min(rem_cluster)) / 512;
                let bytes = secs * 512;
                dev.read_blocks(base + sec_idx, &mut out[done..done + bytes])?;
                done += bytes;
                self.pos += bytes as u32;
                self.in_cluster_off += bytes as u32;
            } else {
                let lba = base + sec_idx;
                if self.cache_lba != lba {
                    dev.read_block(lba, &mut self.cache_buf)?;
                    self.cache_lba = lba;
                }
                let take = rem_file.min(512 - sec_off);
                out[done..done + take].copy_from_slice(&self.cache_buf[sec_off..sec_off + take]);
                done += take;
                self.pos += take as u32;
                self.in_cluster_off += take as u32;
            }
        }

        Ok(done)
    }

    /// Avanza `n` bytes sin leer datos de la SD (solo recorre la FAT al cruzar clusters).
    pub fn skip<D: BlockDevice>(
        &mut self,
        vol: &Fat32Volume,
        dev: &mut D,
        n: u32,
    ) -> Result<u32, FsError> {
        let to_skip = n.min(self.remaining());
        let cluster_bytes = vol.spc * 512;
        let mut left = to_skip;

        while left > 0 && self.cur_cluster >= 2 && self.cur_cluster < FAT_EOC_MIN {
            let room = cluster_bytes.saturating_sub(self.in_cluster_off);
            if left < room {
                self.in_cluster_off += left;
                self.pos += left;
                left = 0;
            } else {
                left -= room;
                self.pos += room;
                self.cur_cluster = vol.read_fat(dev, self.cur_cluster)?;
                self.in_cluster_off = 0;
            }
        }

        Ok(to_skip - left)
    }
}

/// Escritor incremental en streaming con archivo temporal oculto `~PIZZADL.PRT` y commit atómico.
#[derive(Clone, Copy)]
pub struct Fat32FileWriter {
    dir_cluster: u32,
    first_cluster: u32,
    last_cluster: u32,
    written: u32,
    in_cluster_off: u32,
    part_lba: u32,
    part_off: u16,
    is_append: bool,
}

impl Fat32FileWriter {
    pub fn begin(dir_cluster: u32) -> Self {
        Self {
            dir_cluster,
            first_cluster: 0,
            last_cluster: 0,
            written: 0,
            in_cluster_off: 0,
            part_lba: 0,
            part_off: 0,
            is_append: false,
        }
    }

    /// Abre un archivo existente en modo append (O(1) al cerrar, sin reescribir el contenido previo).
    pub fn open_append<D: BlockDevice>(
        vol: &Fat32Volume,
        dev: &mut D,
        dir_cluster: u32,
        entry: &DirEntry,
    ) -> Result<Self, FsError> {
        let cluster_bytes = vol.spc * 512;
        let mut last = entry.first_cluster;
        if last >= 2 {
            let mut cur = last;
            let mut guard = 0u32;
            while cur >= 2 && cur < FAT_EOC_MIN && guard < 1_000_000 {
                last = cur;
                let nxt = vol.read_fat(dev, cur)?;
                if nxt >= FAT_EOC_MIN || nxt < 2 {
                    break;
                }
                cur = nxt;
                guard += 1;
            }
        }
        let in_cluster_off = if entry.size == 0 || entry.first_cluster < 2 {
            0
        } else {
            let rem = entry.size % cluster_bytes;
            if rem == 0 { cluster_bytes } else { rem }
        };
        Ok(Self {
            dir_cluster,
            first_cluster: entry.first_cluster,
            last_cluster: last,
            written: entry.size,
            in_cluster_off,
            part_lba: entry.entry_lba,
            part_off: entry.entry_offset,
            is_append: true,
        })
    }

    #[inline]
    pub fn written(&self) -> u32 {
        self.written
    }

    /// Agrega un bloque de bytes al temporal `.PRT` usando `write_blocks` (CMD25) en tramos alineados.
    pub fn write_chunk<D: BlockDevice>(
        &mut self,
        vol: &mut Fat32Volume,
        dev: &mut D,
        data: &[u8],
    ) -> Result<(), FsError> {
        if data.is_empty() {
            return Ok(());
        }

        let cluster_bytes = vol.spc * 512;
        let mut offset = 0usize;
        let mut sec = [0u8; 512];

        while offset < data.len() {
            if self.first_cluster == 0 {
                let first = vol.alloc_cluster(dev, false)?;
                if self.is_append && self.part_lba != 0 {
                    dev.read_block(self.part_lba, &mut sec)?;
                    let off = self.part_off as usize;
                    sec[off + 20..off + 22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
                    sec[off + 26..off + 28].copy_from_slice(&((first & 0xFFFF) as u16).to_le_bytes());
                    dev.write_block(self.part_lba, &sec)?;
                    self.first_cluster = first;
                    self.last_cluster = first;
                    self.in_cluster_off = 0;
                } else {
                    let (lba, off) = vol.insert_file_entry(
                        dev,
                        self.dir_cluster,
                        "~PIZZADL.PRT",
                        ATTR_HIDDEN_ARCHIVE,
                        first,
                        0,
                    )?;
                    self.first_cluster = first;
                    self.last_cluster = first;
                    self.in_cluster_off = 0;
                    self.part_lba = lba;
                    self.part_off = off;
                }
            } else if self.in_cluster_off >= cluster_bytes {
                let next = vol.alloc_cluster(dev, false)?;
                vol.write_fat(dev, self.last_cluster, next)?;
                self.last_cluster = next;
                self.in_cluster_off = 0;
            }

            let base = vol.cluster_lba(self.last_cluster);
            let sec_idx = self.in_cluster_off / 512;
            let sec_off = (self.in_cluster_off % 512) as usize;
            let rem_in = data.len() - offset;
            let rem_cluster = (cluster_bytes - self.in_cluster_off) as usize;

            if sec_off == 0 && rem_in >= 512 {
                let secs = (rem_in.min(rem_cluster)) / 512;
                let bytes = secs * 512;
                dev.write_blocks(base + sec_idx, &data[offset..offset + bytes])?;
                offset += bytes;
                self.in_cluster_off += bytes as u32;
                self.written += bytes as u32;
            } else {
                let take = rem_in.min(512 - sec_off);
                if sec_off == 0 {
                    sec.fill(0);
                } else {
                    dev.read_block(base + sec_idx, &mut sec)?;
                }
                sec[sec_off..sec_off + take].copy_from_slice(&data[offset..offset + take]);
                dev.write_block(base + sec_idx, &sec)?;
                offset += take;
                self.in_cluster_off += take as u32;
                self.written += take as u32;
            }
        }

        // Actualizar tamaño del temporal en disco
        if self.part_lba != 0 {
            dev.read_block(self.part_lba, &mut sec)?;
            let off = self.part_off as usize;
            sec[off + 28..off + 32].copy_from_slice(&self.written.to_le_bytes());
            dev.write_block(self.part_lba, &sec)?;
        }

        Ok(())
    }

    /// Commit atómico O(1): crea la entrada definitiva apuntando a los mismos clusters y borra `~PIZZADL.PRT`.
    pub fn commit<D: BlockDevice>(
        self,
        vol: &mut Fat32Volume,
        dev: &mut D,
        final_name: &str,
    ) -> Result<(), FsError> {
        vol.insert_file_entry(
            dev,
            self.dir_cluster,
            final_name,
            0x20,
            self.first_cluster,
            self.written,
        )?;
        if self.part_lba != 0 {
            let mut sec = [0u8; 512];
            dev.read_block(self.part_lba, &mut sec)?;
            sec[self.part_off as usize] = 0xE5;
            dev.write_block(self.part_lba, &sec)?;
        }
        vol.sync_fsinfo(dev);
        Ok(())
    }

    /// Finaliza una escritura en modo append sincronizando FSInfo (la entrada ya fue actualizada in-place).
    pub fn finish_append<D: BlockDevice>(self, vol: &mut Fat32Volume, dev: &mut D) -> Result<(), FsError> {
        vol.sync_fsinfo(dev);
        Ok(())
    }

    /// Aborta la escritura liberando todos los clusters reservados y borrando `~PIZZADL.PRT`.
    pub fn abort<D: BlockDevice>(self, vol: &mut Fat32Volume, dev: &mut D) -> Result<(), FsError> {
        if self.first_cluster >= 2 {
            vol.free_chain(dev, self.first_cluster)?;
        }
        if self.part_lba != 0 {
            let mut sec = [0u8; 512];
            dev.read_block(self.part_lba, &mut sec)?;
            sec[self.part_off as usize] = 0xE5;
            dev.write_block(self.part_lba, &sec)?;
        }
        Ok(())
    }
}