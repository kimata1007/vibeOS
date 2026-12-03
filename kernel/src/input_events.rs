//! Single-CPU bridge from hardware queues to the user input-event syscall.

use vibeos_kernel::input::{InputEvent, InputEventQueue};

static mut EVENT_QUEUE: InputEventQueue<64> = InputEventQueue::new();

/// Return one queued event, collecting pending keyboard and mouse input first.
///
/// Syscall entry runs with IF clear, so this state and the PS/2 queue consumers
/// are serialized on the current single-CPU kernel.
pub fn pop_event() -> Option<InputEvent> {
    // SAFETY: syscall interrupt gate clears IF; the single CPU is the only caller.
    let queue = unsafe { &mut *core::ptr::addr_of_mut!(EVENT_QUEUE) };
    if let Some(event) = queue.pop() {
        return Some(event);
    }

    if let Some(event) = crate::keyboard::pop_key_event() {
        let event = InputEvent::Key(event);
        if let Err(event) = queue.push(event) {
            return Some(event);
        }
    }
    if let Some(packet) = crate::mouse::pop_packet() {
        let event = InputEvent::Mouse(packet);
        if let Err(event) = queue.push(event) {
            return Some(event);
        }
    }
    queue.pop()
}
