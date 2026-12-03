//! Bounded, host-testable event buffering for keyboard and pointer input.

use crate::{KeyEvent, MousePacket};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputEvent {
    Key(KeyEvent),
    Mouse(MousePacket),
}

/// Fixed-capacity FIFO shared by input producers and the event consumer.
pub struct InputEventQueue<const CAPACITY: usize> {
    entries: [Option<InputEvent>; CAPACITY],
    head: usize,
    tail: usize,
    len: usize,
}

impl<const CAPACITY: usize> InputEventQueue<CAPACITY> {
    pub const fn new() -> Self {
        Self {
            entries: [None; CAPACITY],
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    pub fn push(&mut self, event: InputEvent) -> Result<(), InputEvent> {
        if self.len == CAPACITY {
            return Err(event);
        }
        self.entries[self.head] = Some(event);
        self.head = (self.head + 1) % CAPACITY;
        self.len += 1;
        Ok(())
    }

    pub fn pop(&mut self) -> Option<InputEvent> {
        if self.len == 0 {
            return None;
        }
        let event = self.entries[self.tail].take();
        self.tail = (self.tail + 1) % CAPACITY;
        self.len -= 1;
        event
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl<const CAPACITY: usize> Default for InputEventQueue<CAPACITY> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{InputEvent, InputEventQueue};
    use crate::{KeyEvent, MousePacket};

    fn key(code: u8) -> InputEvent {
        InputEvent::Key(KeyEvent {
            code,
            pressed: true,
            extended: false,
            ascii: Some(b'a'),
        })
    }

    #[test]
    fn preserves_fifo_order_across_wraparound() {
        let mut queue = InputEventQueue::<2>::new();
        let first = key(1);
        let second = InputEvent::Mouse(MousePacket {
            buttons: 1,
            delta_x: -2,
            delta_y: 3,
            overflow: false,
        });
        let third = key(3);

        assert_eq!(queue.pop(), None);
        assert_eq!(queue.push(first), Ok(()));
        assert_eq!(queue.push(second), Ok(()));
        assert_eq!(queue.pop(), Some(first));
        assert_eq!(queue.push(third), Ok(()));
        assert_eq!(queue.pop(), Some(second));
        assert_eq!(queue.pop(), Some(third));
        assert!(queue.is_empty());
    }

    #[test]
    fn full_queue_returns_the_unqueued_event() {
        let mut queue = InputEventQueue::<1>::new();
        let first = key(1);
        let overflow = key(2);
        assert_eq!(queue.push(first), Ok(()));
        assert_eq!(queue.push(overflow), Err(overflow));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.pop(), Some(first));
    }
}
