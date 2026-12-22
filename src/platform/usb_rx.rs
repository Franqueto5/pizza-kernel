/// Recepción por interrupción de USB-Serial-JTAG (`USB_DEVICE`), desacoplada de `services/shell`.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering};

use critical_section::Mutex;
use esp_hal::{
    Blocking,
    handler,
    peripherals::USB_DEVICE,
    usb::usb_serial_jtag::UsbSerialJtag,
};

const RX_RING_SIZE: usize = 64;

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
static RX_PENDING: AtomicBool = AtomicBool::new(false);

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
    RX_PENDING.load(Ordering::Acquire)
}

#[handler]
fn on_usb_rx() {
    critical_section::with(|cs| {
        if let Some(usb) = USB_SERIAL.borrow_ref_mut(cs).as_mut() {
            let mut ring = RX_RING.borrow_ref_mut(cs);
            let mut got_any = false;
            while let Ok(byte) = usb.read_byte() {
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
