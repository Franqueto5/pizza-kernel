use core::cell::RefCell;
use core::fmt::{self, Arguments, Write};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use critical_section::Mutex;

pub const LOG_CAPACITY: usize = 24;
pub const LOG_LINE_LEN: usize = 80;
const MSG_BUF_LEN: usize = 192;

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
        let n = len.min(LOG_LINE_LEN);
        self.lines[slot][..n].copy_from_slice(&buf[..n]);
        self.lens[slot] = n as u8;
    }

    fn clear(&mut self) {
        self.head = 0;
        self.count = 0;
    }
}

struct MsgBuf {
    buf: [u8; MSG_BUF_LEN],
    len: usize,
}

impl MsgBuf {
    const fn new() -> Self {
        Self {
            buf: [0; MSG_BUF_LEN],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl Write for MsgBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let space = self.buf.len().saturating_sub(self.len);
        if space == 0 {
            return Ok(());
        }
        let mut n = bytes.len().min(space);
        if n < bytes.len() {
            while n > 0 && (bytes[n] & 0xC0) == 0x80 {
                n -= 1;
            }
        }
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
        Ok(())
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

static SERIAL_LOCK: AtomicBool = AtomicBool::new(false);
static LOG_RING: Mutex<RefCell<LogRing>> = Mutex::new(RefCell::new(LogRing::new()));
static LOG_SEQ: AtomicU32 = AtomicU32::new(0);
static LOG_DIRTY: AtomicBool = AtomicBool::new(false);

#[inline]
fn with_serial_lock<R>(f: impl FnOnce() -> R) -> R {
    while SERIAL_LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    let res = f();
    SERIAL_LOCK.store(false, Ordering::Release);
    res
}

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

/// Consume el flag dirty de nuevos logs para emitir `Event::ConsoleLogUpdated` sin polling (`C3-P03`).
pub fn take_log_dirty() -> bool {
    LOG_DIRTY.swap(false, Ordering::AcqRel)
}

pub fn has_log_dirty() -> bool {
    LOG_DIRTY.load(Ordering::Acquire)
}

#[allow(dead_code)]
pub fn clear_history() {
    critical_section::with(|cs| {
        LOG_RING.borrow_ref_mut(cs).clear();
    });
    LOG_SEQ.fetch_add(1, Ordering::Release);
    LOG_DIRTY.store(true, Ordering::Release);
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
            let n = (ring.lens[src] as usize).min(LOG_LINE_LEN);
            snap.lines[i][..n].copy_from_slice(&ring.lines[src][..n]);
            snap.lens[i] = n as u8;
        }
    });
    snap
}

pub fn log(level: Level, slice: &str, args: Arguments<'_>) {
    let ms = crate::platform::system::uptime_ms();

    // Formatear el payload una sola vez en stack (evita doble formateo entre serial y LOG_RING)
    let mut msg = MsgBuf::new();
    let _ = msg.write_fmt(args);
    let text = msg.as_str();

    with_serial_lock(|| {
        esp_println::println!("[{:>8} ms][{}][{}] {}", ms, level.tag(), slice, text);
    });

    let mut line = LineBuf {
        buf: [0; LOG_LINE_LEN],
        len: 0,
    };
    let _ = write!(line, "[{}s][{}][{}] ", ms / 1000, level.short_tag(), slice);
    let _ = line.write_str(text);

    critical_section::with(|cs| {
        LOG_RING.borrow_ref_mut(cs).push(&line.buf, line.len);
    });
    LOG_SEQ.fetch_add(1, Ordering::Release);
    LOG_DIRTY.store(true, Ordering::Release);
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
    with_serial_lock(|| {
        esp_println::print!("{}", s);
    });
}
