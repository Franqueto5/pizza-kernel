use alloc::collections::VecDeque;

use crate::kernel::Event;
use crate::platform::console;

const MAX_QUEUE_LEN: usize = 64;

pub trait Slice {
    fn name(&self) -> &'static str;
    fn on_event(&mut self, event: &Event, bus: &mut EventBus);
}

pub struct EventBus {
    queue: VecDeque<Event>,
}

impl EventBus {
    pub(super) fn new() -> Self {
        Self {
            queue: VecDeque::with_capacity(16),
        }
    }

    pub fn emit(&mut self, event: Event) {
        if self.queue.len() >= MAX_QUEUE_LEN {
            console::warn!("bus", "Cola llena ({}), descartando evento", MAX_QUEUE_LEN);
            return;
        }
        self.queue.push_back(event);
    }

    pub(super) fn pop(&mut self) -> Option<Event> {
        self.queue.pop_front()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}
