use core::fmt::Arguments;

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
}

pub fn log(level: Level, slice: &str, args: Arguments<'_>) {
    let ms = crate::platform::system::uptime_ms();
    esp_println::println!("[{:>8} ms][{}][{}] {}", ms, level.tag(), slice, args);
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
