use crate::kernel::{
    Event, EventBus, ExpanderCommand, I2cCommand, LedAction, LedColor, PsramCommand,
};
use crate::platform::{boot, console, system, timer};

pub(super) fn execute(line: &str, bus: &mut EventBus) {
    let mut parts = line.split_whitespace();
    let Some(cmd) = parts.next() else {
        return;
    };

    match cmd {
        "help" => {
            console::info!(
                "shell",
                "Comandos: help | info | mem | uptime | hb | led <color|on|off|toggle|status> | i2c <scan|whoami> | exp status | bl <on|off> | reboot | psram"
            );
        }
        "info" => {
            console::info!(
                "shell",
                "{} v{} (ESP32-P4 v1.3)",
                boot::project_name(),
                boot::version()
            );
        }
        "mem" => {
            bus.emit(Event::MemoryReportRequested);
        }
        "uptime" => {
            console::info!(
                "shell",
                "Uptime: {} ms ({} ticks)",
                system::uptime_ms(),
                timer::ticks()
            );
        }
        "hb" => {
            bus.emit(Event::ToggleHeartbeat);
        }
        "led" => match parts.next() {
            Some("off") => bus.emit(Event::Led(LedAction::Set(LedColor::Off))),
            Some("on") => bus.emit(Event::Led(LedAction::Set(LedColor::White))),
            Some("red") => bus.emit(Event::Led(LedAction::Set(LedColor::Red))),
            Some("green") => bus.emit(Event::Led(LedAction::Set(LedColor::Green))),
            Some("blue") => bus.emit(Event::Led(LedAction::Set(LedColor::Blue))),
            Some("yellow") => bus.emit(Event::Led(LedAction::Set(LedColor::Yellow))),
            Some("cyan") => bus.emit(Event::Led(LedAction::Set(LedColor::Cyan))),
            Some("magenta") => bus.emit(Event::Led(LedAction::Set(LedColor::Magenta))),
            Some("white") => bus.emit(Event::Led(LedAction::Set(LedColor::White))),
            Some("toggle") => bus.emit(Event::Led(LedAction::Toggle)),
            Some("status") => bus.emit(Event::Led(LedAction::Status)),
            _ => console::warn!(
                "shell",
                "Uso: led <on|off|red|green|blue|yellow|cyan|magenta|white|toggle|status>"
            ),
        },
        "i2c" => match parts.next() {
            Some("scan") => bus.emit(Event::I2c(I2cCommand::Scan)),
            Some("whoami") => bus.emit(Event::I2c(I2cCommand::WhoAmI)),
            _ => console::warn!("shell", "Uso: i2c <scan|whoami>"),
        },
        "exp" => match parts.next() {
            Some("status") => bus.emit(Event::Expander(ExpanderCommand::Status)),
            _ => console::warn!("shell", "Uso: exp status"),
        },
        "bl" => match parts.next() {
            Some("on") => bus.emit(Event::Expander(ExpanderCommand::Backlight(true))),
            Some("off") => bus.emit(Event::Expander(ExpanderCommand::Backlight(false))),
            _ => console::warn!("shell", "Uso: bl <on|off>"),
        },
        "psram" => match parts.next() {
            Some("info") => bus.emit(Event::Psram(PsramCommand::Info)),
            Some("test") => bus.emit(Event::Psram(PsramCommand::Test)),
            _ => console::warn!("shell", "Uso: psram <info|test>"),
        },
        "reboot" => {
            console::warn!("shell", "Reiniciando ESP32-P4 por software...");
            system::reboot();
        }
        _ => {
            console::warn!(
                "shell",
                "Comando desconocido: '{}' (escribi 'help')",
                cmd
            );
        }
    }
}
