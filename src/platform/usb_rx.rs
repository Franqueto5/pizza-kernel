/// Recepción por interrupción de USB-Serial-JTAG (`USB_DEVICE`), desacoplada de `services/shell`.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use critical_section::Mutex;
use esp_hal::{
    Blocking,
    handler,
    peripherals::USB_DEVICE,
    usb::usb_serial_jtag::UsbSerialJtag,
};

const RX_RING_SIZE: usize = 2048;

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

const RESCUE_CTRL_C_COUNT: u8 = 5;

static RX_RING: Mutex<RefCell<RxRing>> = Mutex::new(RefCell::new(RxRing::new()));
static RX_PENDING: AtomicBool = AtomicBool::new(false);
static CTRL_C_STREAK: AtomicU8 = AtomicU8::new(0);
static RESCUE_PENDING: AtomicBool = AtomicBool::new(false);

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
    critical_section::with(|cs| {
        let mut ring = RX_RING.borrow_ref_mut(cs);
        let byte = ring.pop();
        RX_PENDING.store(ring.head != ring.tail, Ordering::Release);
        byte
    })
}

#[inline]
pub fn has_pending() -> bool {
    RX_PENDING.load(Ordering::Acquire) || RESCUE_PENDING.load(Ordering::Acquire)
}

#[inline]
pub fn is_rescue_pending() -> bool {
    RESCUE_PENDING.load(Ordering::Acquire)
}

#[inline]
pub fn take_rescue_pending() -> bool {
    RESCUE_PENDING.swap(false, Ordering::AcqRel)
}


/// Escribe bytes crudos por USB-Serial-JTAG en paquetes de hasta 64 B.
pub fn write_bytes(data: &[u8]) -> usize {
    if data.is_empty() {
        return 0;
    }
    let mut sent = 0usize;
    for chunk in data.chunks(64) {
        let ok = critical_section::with(|cs| {
            if let Some(usb) = USB_SERIAL.borrow_ref_mut(cs).as_mut() {
                usb.write(chunk).is_ok()
            } else {
                false
            }
        });
        if !ok {
            break;
        }
        sent += chunk.len();
    }
    sent
}

#[handler]
fn on_usb_rx() {
    critical_section::with(|cs| {
        if let Some(usb) = USB_SERIAL.borrow_ref_mut(cs).as_mut() {
            let mut ring = RX_RING.borrow_ref_mut(cs);
            let mut got_any = false;
            while let Ok(byte) = usb.read_byte() {
                if byte == 0x03 {
                    let s = CTRL_C_STREAK.load(Ordering::Relaxed).saturating_add(1);
                    if s >= RESCUE_CTRL_C_COUNT {
                        CTRL_C_STREAK.store(0, Ordering::Relaxed);
                        RESCUE_PENDING.store(true, Ordering::Release);
                    } else {
                        CTRL_C_STREAK.store(s, Ordering::Relaxed);
                    }
                } else {
                    CTRL_C_STREAK.store(0, Ordering::Relaxed);
                }
                ring.push(byte);
                got_any = true;
            }
            if got_any {
                RX_PENDING.store(true, Ordering::Release);
            }
            usb.reset_rx_packet_recv_interrupt();
        }
    });
}
