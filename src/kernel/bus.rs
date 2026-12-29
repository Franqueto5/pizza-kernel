use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::kernel::{Event, EventMask};
use crate::platform::console;

const MAX_QUEUE_LEN: usize = 64;

static BUS_CLAIMED: AtomicBool = AtomicBool::new(false);
static DROPPED_EVENTS: AtomicU32 = AtomicU32::new(0);
static mut BUS_RING: [MaybeUninit<Event>; MAX_QUEUE_LEN] =
    [const { MaybeUninit::uninit() }; MAX_QUEUE_LEN];

/// Total de eventos descartados por cola `EventBus` llena desde el arranque.
pub fn dropped_events() -> u32 {
    DROPPED_EVENTS.load(Ordering::Relaxed)
}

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
            let dropped = DROPPED_EVENTS.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            console::warn!(
                "bus",
                "Cola llena ({}), descartando evento (total={})",
                MAX_QUEUE_LEN,
                dropped
            );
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
