pub mod commands;

use alloc::string::String;

use crate::kernel::{Event, EventBus, EventMask, Slice, runtime};
use crate::platform::{console, system};

const MAX_LINE_LEN: usize = 224;

pub struct Shell {
    line: String,
    last_was_cr: bool,
}

impl Shell {
    pub fn new() -> Self {
        Self {
            line: String::with_capacity(MAX_LINE_LEN),
            last_was_cr: false,
        }
    }
}

impl Slice for Shell {
    fn name(&self) -> &'static str {
        "shell"
    }

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE
            .union(EventMask::SERIAL_BYTE)
            .union(EventMask::RUN_COMMAND)
            .union(EventMask::FAST_TICK)
    }

    fn on_event(&mut self, event: &Event, bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                console::info!(
                    "shell",
                    "Consola interactiva lista (escribi 'help' + Enter)"
                );
            }
            &Event::SerialByte(byte) => {
                if runtime::exec::is_active() || runtime::display::is_app_active() {
                    return;
                }
                if byte == b'\n' && self.last_was_cr {
                    self.last_was_cr = false;
                    return;
                }
                self.last_was_cr = byte == b'\r';

                match byte {
                    b'\r' | b'\n' => {
                        console::write_str("\n");
                        commands::execute(&self.line, bus);
                        self.line.clear();
                    }
                    0x08 | 0x7F => {
                        if self.line.pop().is_some() {
                            console::write_str("\x08 \x08");
                        }
                    }
                    0x20..=0x7E => {
                        if self.line.len() < MAX_LINE_LEN {
                            self.line.push(byte as char);
                            let buf = [byte];
                            if let Ok(s) = core::str::from_utf8(&buf) {
                                console::write_str(s);
                            }
                        }
                    }
                    _ => {}
                }
            }
            &Event::RunCommand(cmd) => {
                if runtime::exec::is_active() {
                    return;
                }
                let line = cmd.as_str();
                console::info!("shell", "> {}", line);
                commands::execute(line, bus);
            }
            Event::FastTick => {
                if !runtime::exec::is_active()
                    && !runtime::display::is_app_active()
                    && runtime::init_rc::is_active()
                {
                    let now = system::uptime_ms();
                    let mut buf = [0u8; runtime::init_rc::MAX_CMD_LEN];
                    if let Some(len) = runtime::init_rc::next_line(now, &mut buf) {
                        if let Ok(cmd) = core::str::from_utf8(&buf[..len]) {
                            console::info!("init", "> {}", cmd);
                            commands::execute(cmd, bus);
                            if !cmd.starts_with("sleep") {
                                let pace_ms = if cmd.starts_with("c6 init") { 900 } else { 150 };
                                runtime::init_rc::delay_ms(pace_ms, system::uptime_ms());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        
    }
}
