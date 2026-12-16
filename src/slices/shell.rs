use alloc::string::String;
use core::cell::RefCell;

use critical_section::Mutex;
use esp_hal::{
    Blocking,
    handler,
    peripherals::USB_DEVICE,
    usb::usb_serial_jtag::UsbSerialJtag,
};

use crate::kernel::{Event, EventBus,ExpanderCommand ,I2cCommand, LedAction, LedColor, Slice};
use crate::slices::{boot, console, system, timer};

const RX_RING_SIZE: usize = 64;

const MAX_LINE_LEN: usize = 64;

struct RxRing {
    buf: [u8; RX_RING_SIZE],
    head: usize,
    tail: usize,
}

impl RxRing {
    const fn new() -> Self {
        Self {
            buf: [0; RX_RING_SIZE],
            head: 0,
            tail: 0,
        }
    }

    fn push(&mut self, byte: u8) {
        let next = (self.head + 1) % RX_RING_SIZE;
        if next != self.tail {
            self.buf[self.head] = byte;
            self.head = next;
        }
    }

    fn pop(&mut self) -> Option<u8> {
        if self.head == self.tail {
            return None;
        }
        let byte = self.buf[self.tail];
        self.tail = (self.tail + 1) % RX_RING_SIZE;
        Some(byte)
    }
}

static USB_SERIAL: Mutex<RefCell<Option<UsbSerialJtag<'static, Blocking>>>> =
    Mutex::new(RefCell::new(None));

static RX_RING: Mutex<RefCell<RxRing>> = Mutex::new(RefCell::new(RxRing::new()));

/// Toma ownership de `USB_DEVICE` y habilita la interrupción de recepción RX.
pub fn init(usb_device: USB_DEVICE<'static>) {
    let mut usb = UsbSerialJtag::new(usb_device);

    critical_section::with(|cs| {
        usb.set_interrupt_handler(on_usb_rx);
        usb.reset_rx_packet_recv_interrupt();
        usb.listen_rx_packet_recv_interrupt();
        USB_SERIAL.borrow_ref_mut(cs).replace(usb);
    });
}

pub fn take_byte() -> Option<u8> {
    critical_section::with(|cs| RX_RING.borrow_ref_mut(cs).pop())
}

#[handler]
fn on_usb_rx() {
    critical_section::with(|cs| {
        if let Some(usb) = USB_SERIAL.borrow_ref_mut(cs).as_mut() {
            let mut ring = RX_RING.borrow_ref_mut(cs);
            while let Ok(byte) = usb.read_byte() {
                ring.push(byte);
            }
            usb.reset_rx_packet_recv_interrupt();
        }
    });
}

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

    fn execute(&self, bus: &mut EventBus) {
        let mut parts = self.line.split_whitespace();
        let Some(cmd) = parts.next() else {
            return;
        };

        match cmd {
            "help" => {
                console::info!(
                    "shell",
                    "Comandos: help | info | mem | uptime | hb | led <on|off|toggle|status> | reboot"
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
            "reboot" => {
                console::warn!("shell", "Reiniciando ESP32-P4 por software...");
                system::reboot();
            }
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
            _ => {
                console::warn!(
                    "shell",
                    "Comando desconocido: '{}' (escribi 'help')",
                    cmd
                );
            }
        }
    }
}

impl Slice for Shell {
    fn name(&self) -> &'static str {
        "shell"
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
                if byte == b'\n' && self.last_was_cr {
                    self.last_was_cr = false;
                    return;
                }
                self.last_was_cr = byte == b'\r';

                match byte {
                    b'\r' | b'\n' => {
                        console::write_str("\n");
                        self.execute(bus);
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
            _ => {}
        }
    }
}