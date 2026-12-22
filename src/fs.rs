pub mod fat32;
pub mod fd;
pub mod vfs;
pub mod video_stream;

pub use crate::kernel::FsDirKind as DirKind;

/// Error genérico de dispositivo de bloques (independiente del bus físico SD/SPI/RAM).
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub enum BlockError {
    NoMedia,
    NotReady,
    Timeout,
    Unsupported,
    InvalidParam,
    IoError(u32),
    PermissionDenied,
}

/// Interfaz genérica de dispositivo de bloques (512 B) para desacoplar FAT32 del bus físico.
pub trait BlockDevice {
    fn num_blocks(&self) -> u64;
    fn read_block(&mut self, lba: u32, buf: &mut [u8; 512]) -> Result<(), BlockError>;
    fn read_blocks(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), BlockError>;
    fn write_block(&mut self, lba: u32, buf: &[u8; 512]) -> Result<(), BlockError>;
    fn write_blocks(&mut self, lba: u32, buf: &[u8]) -> Result<(), BlockError>;
    fn write_zero_blocks(&mut self, lba: u32, count: u32) -> Result<(), BlockError>;
}

/// Permisos tipados por carpeta del kernel ("la carpeta define el tipo de archivo").
pub const PERM_EXEC: u8 = 1 << 0;      // Ejecutar binarios (/bin)
pub const PERM_VIEW_IMG: u8 = 1 << 1;  // Ver imágenes (/img)
pub const PERM_PLAY_VID: u8 = 1 << 2;  // Reproducir videos (/vid)
pub const PERM_READ: u8 = 1 << 3;      // Leer texto/datos (/cfg, /logs)
pub const PERM_WRITE: u8 = 1 << 4;     // Cargar/escribir archivos
pub const PERM_PLAY_AUD: u8 = 1 << 5;  // Reproducir audio (/aud)

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub enum FsError {
    Io(BlockError),
    NotMounted,
    InvalidFs,
    NotFound,
    NotAFile,
    NotADir,
    InvalidName,
    PermissionDenied,
    DuplicateStem,
    AmbiguousName,
    NoSpace,
    InvalidFd,
    TooManyOpenFiles,
    Busy,
}

impl From<BlockError> for FsError {
    fn from(e: BlockError) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Copy)]
pub struct SystemDir {
    pub kind: DirKind,
    pub name: &'static str,
    pub fat_name: [u8; 11],
    pub initial_cluster: u32,
    pub perms: u8,
}

pub const SYSTEM_DIRS: [SystemDir; 6] = [
    SystemDir {
        kind: DirKind::Bin,
        name: "bin",
        fat_name: *b"BIN        ",
        initial_cluster: 3,
        perms: PERM_EXEC | PERM_WRITE,
    },
    SystemDir {
        kind: DirKind::Img,
        name: "img",
        fat_name: *b"IMG        ",
        initial_cluster: 4,
        perms: PERM_VIEW_IMG | PERM_WRITE,
    },
    SystemDir {
        kind: DirKind::Vid,
        name: "vid",
        fat_name: *b"VID        ",
        initial_cluster: 5,
        perms: PERM_PLAY_VID | PERM_WRITE,
    },
    SystemDir {
        kind: DirKind::Cfg,
        name: "cfg",
        fat_name: *b"CFG        ",
        initial_cluster: 6,
        perms: PERM_READ | PERM_WRITE,
    },
    SystemDir {
        kind: DirKind::Logs,
        name: "logs",
        fat_name: *b"LOGS       ",
        initial_cluster: 7,
        perms: PERM_READ | PERM_WRITE,
    },
    SystemDir {
        kind: DirKind::Aud,
        name: "aud",
        fat_name: *b"AUD        ",
        initial_cluster: 8,
        perms: PERM_PLAY_AUD | PERM_WRITE,
    },
];

impl SystemDir {
    pub const fn allows(&self, required_perm: u8) -> bool {
        (self.perms & required_perm) == required_perm
    }

    pub const fn badge(&self) -> &'static str {
        match self.kind {
            DirKind::Bin => "EXEC",
            DirKind::Img => "IMG ",
            DirKind::Vid => "VID ",
            DirKind::Cfg => "CFG ",
            DirKind::Logs => "LOG ",
            DirKind::Aud => "AUD ",
        }
    }
}

pub fn system_dir_by_kind(kind: DirKind) -> &'static SystemDir {
    for d in &SYSTEM_DIRS {
        if d.kind == kind {
            return d;
        }
    }
    &SYSTEM_DIRS[0]
}

pub fn system_dir_by_name(name: &str) -> Option<&'static SystemDir> {
    let clean = name.trim_matches('/');
    SYSTEM_DIRS
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(clean))
}

/// Extrae el nombre base (stem) sin extensión: "wallpaper.mjpeg" -> "wallpaper".
pub fn file_stem(filename: &str) -> &str {
    match filename.rfind('.') {
        Some(dot) if dot > 0 => &filename[..dot],
        _ => filename,
    }
}

/// Comparación ASCII insensible a mayúsculas del stem.
pub fn same_stem(a: &str, b: &str) -> bool {
    file_stem(a).eq_ignore_ascii_case(file_stem(b))
}