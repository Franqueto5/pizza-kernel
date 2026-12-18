use core::cell::RefCell;
use core::fmt::{self, Arguments, Write};
use core::sync::atomic::{AtomicU32, Ordering};

use critical_section::Mutex;

pub const LOG_CAPACITY: usize = 24;
pub const LOG_LINE_LEN: usize = 80;

#[allow(dead_code)]
#[derive(Clone, Copy)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub const fn tag(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERR ",
        }
    }

    pub const fn short_tag(self) -> &'static str {
        match self {
            Level::Info => "I",
            Level::Warn => "W",
            Level::Error => "E",
        }
    }
}

struct LogRing {
    lines: [[u8; LOG_LINE_LEN]; LOG_CAPACITY],
    lens: [u8; LOG_CAPACITY],
    head: usize,
    count: usize,
}

impl LogRing {
    const fn new() -> Self {
        Self {
            lines: [[0; LOG_LINE_LEN]; LOG_CAPACITY],
            lens: [0; LOG_CAPACITY],
            head: 0,
            count: 0,
        }
    }

    fn push(&mut self, buf: &[u8; LOG_LINE_LEN], len: usize) {
        let slot = if self.count < LOG_CAPACITY {
            let idx = (self.head + self.count) % LOG_CAPACITY;
            self.count += 1;
            idx
        } else {
            let idx = self.head;
            self.head = (self.head + 1) % LOG_CAPACITY;
            idx
        };
        self.lines[slot] = *buf;
        self.lens[slot] = len.min(LOG_LINE_LEN) as u8;
    }

    fn clear(&mut self) {
        self.head = 0;
        self.count = 0;
    }
}

struct LineBuf {
    buf: [u8; LOG_LINE_LEN],
    len: usize,
}

impl Write for LineBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for ch in s.chars() {
            if self.len >= LOG_LINE_LEN {
                break;
            }
            if ch == '\r' || ch == '\n' {
                continue;
            }
            let b = if ch.is_ascii() && (0x20..=0x7E).contains(&(ch as u8)) {
                ch as u8
            } else {
                b'?'
            };
            self.buf[self.len] = b;
            self.len += 1;
        }
        Ok(())
    }
}

static LOG_RING: Mutex<RefCell<LogRing>> = Mutex::new(RefCell::new(LogRing::new()));
static LOG_SEQ: AtomicU32 = AtomicU32::new(0);

/// Copia rápida en stack del historial (en orden cronológico) para renderizar sin retener el lock.
#[allow(dead_code)]
pub struct LogSnapshot {
    lines: [[u8; LOG_LINE_LEN]; LOG_CAPACITY],
    lens: [u8; LOG_CAPACITY],
    count: usize,
}

#[allow(dead_code)]
impl LogSnapshot {
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn line(&self, idx: usize) -> &str {
        if idx >= self.count {
            return "";
        }
        let len = self.lens[idx] as usize;
        core::str::from_utf8(&self.lines[idx][..len]).unwrap_or("")
    }
}

#[allow(dead_code)]
pub fn log_seq() -> u32 {
    LOG_SEQ.load(Ordering::Acquire)
}

#[allow(dead_code)]
pub fn clear_history() {
    critical_section::with(|cs| {
        LOG_RING.borrow_ref_mut(cs).clear();
    });
    LOG_SEQ.fetch_add(1, Ordering::Release);
}

#[allow(dead_code)]
pub fn snapshot() -> LogSnapshot {
    let mut snap = LogSnapshot {
        lines: [[0; LOG_LINE_LEN]; LOG_CAPACITY],
        lens: [0; LOG_CAPACITY],
        count: 0,
    };
    critical_section::with(|cs| {
        let ring = LOG_RING.borrow_ref(cs);
        snap.count = ring.count;
        for i in 0..ring.count {
            let src = (ring.head + i) % LOG_CAPACITY;
            snap.lines[i] = ring.lines[src];
            snap.lens[i] = ring.lens[src];
        }
    });
    snap
}

pub fn log(level: Level, slice: &str, args: Arguments<'_>) {
    let ms = crate::platform::system::uptime_ms();
    esp_println::println!("[{:>8} ms][{}][{}] {}", ms, level.tag(), slice, args);

    let mut line = LineBuf {
        buf: [0; LOG_LINE_LEN],
        len: 0,
    };
    let _ = write!(line, "[{}s][{}][{}] {}", ms / 1000, level.short_tag(), slice, args);

    critical_section::with(|cs| {
        LOG_RING.borrow_ref_mut(cs).push(&line.buf, line.len);
    });
    LOG_SEQ.fetch_add(1, Ordering::Release);
}

#[allow(unused_macros)]
macro_rules! log_info {
    ($slice:expr, $($arg:tt)*) => {
        crate::platform::console::log(
            crate::platform::console::Level::Info,
            $slice,
            core::format_args!($($arg)*),
        )
    };
}

#[allow(unused_macros)]
macro_rules! log_warn {
    ($slice:expr, $($arg:tt)*) => {
        crate::platform::console::log(
            crate::platform::console::Level::Warn,
            $slice,
            core::format_args!($($arg)*),
        )
    };
}

#[allow(unused_macros)]
macro_rules! log_error {
    ($slice:expr, $($arg:tt)*) => {
        crate::platform::console::log(
            crate::platform::console::Level::Error,
            $slice,
            core::format_args!($($arg)*),
        )
    };
}

#[allow(unused_imports)]
pub(crate) use {log_error as error, log_info as info, log_warn as warn};

pub fn write_str(s: &str) {
    esp_println::print!("{}", s);
}