//! Arnés de pruebas de host sobre los archivos reales de `pizza-kernel` (sin duplicar código).
//!
//! Monta vía `#[path = "..."]` los módulos reales del kernel (`src/abi/elf.rs`, `src/fs/fat32.rs`,
//! `src/net.rs` + `sockets`/`sntp`/`dns`/`tcp_http`, `src/kernel/bus.rs`) usando únicamente stubs
//! mínimos para consola/reloj/PSRAM en `x86_64`.

#![allow(dead_code)]

pub mod platform {
    pub mod console {
        #[macro_export]
        macro_rules! _host_noop_log {
            ($tag:expr, $($arg:tt)*) => {{
                let _ = ($tag, core::format_args!($($arg)*));
            }};
        }
        pub use crate::_host_noop_log as error;
        pub use crate::_host_noop_log as info;
        pub use crate::_host_noop_log as warn;
    }

    pub mod system {
        use core::sync::atomic::{AtomicU64, Ordering};
        static NOW_MS: AtomicU64 = AtomicU64::new(0);
        pub fn set_uptime_ms(ms: u64) {
            NOW_MS.store(ms, Ordering::Relaxed);
        }
        pub fn uptime_ms() -> u64 {
            NOW_MS.load(Ordering::Relaxed)
        }
    }

    pub mod psram {
        pub mod map {
            pub const APP_CODE_OFFSET: usize = 4 * 1024 * 1024;
            pub const APP_CODE_MAX: usize = 2 * 1024 * 1024;
            pub const NET_DL_OFFSET: usize = 8 * 1024 * 1024;
            pub const NET_DL_MAX: usize = 8 * 1024 * 1024;
        }
        pub mod app_arena {
            pub fn code_base() -> usize {
                0x4840_0000
            }
        }
        pub unsafe fn slice_at(_offset: usize, _len: usize) -> Option<&'static mut [u8]> {
            None
        }
        pub unsafe fn slice_mut_at(_offset: usize, _len: usize) -> Option<&'static mut [u8]> {
            None
        }
    }

    pub mod cache {
        pub unsafe fn sync_icache_range(_addr: usize, _len: usize) {}
    }

    pub mod smp {
        pub fn hart_id() -> u32 {
            0
        }
        pub fn request_icache_invalidate() {}
    }
}

pub mod kernel {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct DateTime {
        pub year: u16,
        pub month: u8,
        pub day: u8,
        pub hour: u8,
        pub min: u8,
        pub sec: u8,
    }

    #[derive(Clone, Copy, Debug)]
    pub struct FsStr<const N: usize> {
        pub buf: [u8; N],
        pub len: u8,
    }

    impl<const N: usize> FsStr<N> {
        pub fn from_str(s: &str) -> Self {
            let mut buf = [0u8; N];
            let bytes = s.as_bytes();
            let n = bytes.len().min(N);
            buf[..n].copy_from_slice(&bytes[..n]);
            Self { buf, len: n as u8 }
        }

        pub fn as_str(&self) -> &str {
            let n = (self.len as usize).min(N);
            core::str::from_utf8(&self.buf[..n]).unwrap_or("")
        }

        pub fn is_empty(&self) -> bool {
            self.len == 0
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FsDirKind {
        Bin,
        Img,
        Aud,
        Vid,
        Cfg,
        Logs,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct EventMask(pub u64);

    impl EventMask {
        pub const ALL: Self = Self(u64::MAX);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Event {
        Ping(u32),
    }

    pub mod runtime {
        #[derive(Clone, Copy)]
        pub enum SockOp {
            TcpConnect { ip: [u8; 4], port: u16 },
            TcpSend { sock: i32, data_ptr: usize, data_len: usize },
            TcpRecv { sock: i32, out_ptr: usize, out_len: usize },
            TcpClose { sock: i32 },
            TcpState { sock: i32 },
            UdpOpen { local_port: u16 },
            UdpSendTo { sock: i32, ip: [u8; 4], port: u16, data_ptr: usize, data_len: usize },
            UdpRecvFrom {
                sock: i32,
                out_ptr: usize,
                out_len: usize,
                out_ip_ptr: usize,
                out_port_ptr: usize,
            },
            UdpClose { sock: i32 },
            TcpListen { local_port: u16 },
            TcpAccept { listener: i32, out_ip_ptr: usize, out_port_ptr: usize },
            CloseAll,
        }

        pub mod net {
            pub fn publish_info(_bound: bool, _ip: [u8; 4], _mask: [u8; 4], _gw: [u8; 4], _dns: [u8; 4]) {}
            pub fn finish_ping(_rtt_ms: u32) {}
            pub fn finish_dns(_ip: Option<[u8; 4]>) {}
            pub fn finish_http(_ok: bool, _bytes: u32) {}
        }
    }

    #[path = "../../../../src/kernel/bus.rs"]
    pub mod bus;

    #[path = "../../../../src/kernel/touch_tracker.rs"]
    pub mod touch_tracker;

    pub fn new_bus() -> bus::EventBus {
        bus::EventBus::new()
    }

    pub fn pop_bus(b: &mut bus::EventBus) -> Option<Event> {
        b.pop()
    }
}

pub mod abi {
    pub type PizzaEntryFn = extern "C" fn(usize, i32, *const *const u8) -> i32;

    #[path = "../../../../src/abi/bounds.rs"]
    pub mod bounds;

    #[path = "../../../../src/abi/elf.rs"]
    pub mod elf;
}

pub mod fs {
    pub use crate::kernel::FsDirKind as DirKind;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum BlockError {
        NoMedia,
        NotReady,
        Timeout,
        Unsupported,
        InvalidParam,
        IoError(u32),
        PermissionDenied,
    }

    pub trait BlockDevice {
        fn num_blocks(&self) -> u64;
        fn read_block(&mut self, lba: u32, buf: &mut [u8; 512]) -> Result<(), BlockError>;
        fn read_blocks(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), BlockError>;
        fn write_block(&mut self, lba: u32, buf: &[u8; 512]) -> Result<(), BlockError>;
        fn write_blocks(&mut self, lba: u32, buf: &[u8]) -> Result<(), BlockError>;
        fn write_zero_blocks(&mut self, lba: u32, count: u32) -> Result<(), BlockError>;
    }

    pub const PERM_EXEC: u8 = 1 << 0;
    pub const PERM_VIEW_IMG: u8 = 1 << 1;
    pub const PERM_PLAY_VID: u8 = 1 << 2;
    pub const PERM_READ: u8 = 1 << 3;
    pub const PERM_WRITE: u8 = 1 << 4;
    pub const PERM_PLAY_AUD: u8 = 1 << 5;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
        SystemDir { kind: DirKind::Bin, name: "bin", fat_name: *b"BIN        ", initial_cluster: 3, perms: PERM_EXEC | PERM_WRITE },
        SystemDir { kind: DirKind::Img, name: "img", fat_name: *b"IMG        ", initial_cluster: 4, perms: PERM_VIEW_IMG | PERM_WRITE },
        SystemDir { kind: DirKind::Vid, name: "vid", fat_name: *b"VID        ", initial_cluster: 5, perms: PERM_PLAY_VID | PERM_WRITE },
        SystemDir { kind: DirKind::Cfg, name: "cfg", fat_name: *b"CFG        ", initial_cluster: 6, perms: PERM_READ | PERM_WRITE },
        SystemDir { kind: DirKind::Logs, name: "logs", fat_name: *b"LOGS       ", initial_cluster: 7, perms: PERM_READ | PERM_WRITE },
        SystemDir { kind: DirKind::Aud, name: "aud", fat_name: *b"AUD        ", initial_cluster: 8, perms: PERM_PLAY_AUD | PERM_WRITE },
    ];

    #[path = "../../../../src/fs/fat32.rs"]
    pub mod fat32;
}

#[path = "../../../src/net.rs"]
pub mod net;

#[cfg(test)]
mod tests_abi;
#[cfg(test)]
mod tests_bus;
#[cfg(test)]
mod tests_elf;
#[cfg(test)]
mod tests_fat32;
#[cfg(test)]
mod tests_net;
#[cfg(test)]
mod tests_touch;
