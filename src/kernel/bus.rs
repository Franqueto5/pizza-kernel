use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::kernel::{Event, EventMask};
use crate::platform::console;

const MAX_QUEUE_LEN: usize = 64;

static BUS_CLAIMED: AtomicBool = AtomicBool::new(false);
static mut BUS_RING: [MaybeUninit<Event>; MAX_QUEUE_LEN] =
    [const { MaybeUninit::uninit() }; MAX_QUEUE_LEN];

pub trait Slice {
    fn name(&self) -> &'static str;
    fn interests(&self) -> EventMask {
        EventMask::ALL
    }
    fn on_event(&mut self, event: &Event, bus: &mut EventBus);
}

pub struct EventBus {
    head: usize,
    tail: usize,
    len: usize,
}

impl EventBus {
    pub(super) fn new() -> Self {
        assert!(
            !BUS_CLAIMED.swap(true, Ordering::AcqRel),
            "EventBus solo puede instanciarse una vez"
        );
        Self {
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    pub fn emit(&mut self, event: Event) {
        if self.len >= MAX_QUEUE_LEN {
            console::warn!("bus", "Cola llena ({}), descartando evento", MAX_QUEUE_LEN);
            return;
        }
        unsafe {
            let ring = &raw mut BUS_RING;
            (*ring)[self.tail].write(event);
        }
        self.tail = (self.tail + 1) % MAX_QUEUE_LEN;
        self.len += 1;
    }

    pub(super) fn pop(&mut self) -> Option<Event> {
        if self.len == 0 {
            return None;
        }
        let ev = unsafe {
            let ring = &raw mut BUS_RING;
            (*ring)[self.head].assume_init_read()
        };
        self.head = (self.head + 1) % MAX_QUEUE_LEN;
        self.len -= 1;
        Some(ev)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }
}
