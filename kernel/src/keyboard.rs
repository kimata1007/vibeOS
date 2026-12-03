//! Minimal PS/2 keyboard input using the first i8042 port and PIC IRQ1.
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::interrupts;

const DATA_PORT: u16 = 0x60;
const STATUS_COMMAND_PORT: u16 = 0x64;
const QUEUE_CAPACITY: usize = 64;
const POLL_LIMIT: usize = 100_000;

static mut SCANCODE_QUEUE: [u8; QUEUE_CAPACITY] = [0; QUEUE_CAPACITY];
static mut KEY_DECODER: Option<vibeos_kernel::Set1Decoder> = None;
static QUEUE_HEAD: AtomicUsize = AtomicUsize::new(0);
static QUEUE_TAIL: AtomicUsize = AtomicUsize::new(0);
static QUEUE_DROPPED: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyboardError {
    ControllerTimeout,
    KeyboardNotAcknowledging,
    IrqRegistration(crate::pic::PicError),
}

/// Initialize the first i8042 port, enable scan-code set 1 translation, and IRQ1.
///
/// # Safety
/// The IDT and PIC must be initialized, IF must still be clear, and the kernel
/// must own the legacy PS/2 controller ports.
pub unsafe fn initialize() -> Result<(), KeyboardError> {
    // SAFETY: boot owns the controller ports and IRQs are still disabled.
    unsafe {
        controller_command(0xad)?; // Disable first port.
        controller_command(0xa7)?; // Disable second port while it is unused.
        flush_output();

        controller_command(0x20)?; // Read controller configuration byte.
        let mut config = read_data()?;
        config &= !(0x01 | 0x02); // IRQs off while the device is configured.
        config |= 0x10 | 0x40; // Port 1 disabled; translate device set 2 codes to set 1.
        write_config(config)?;

        controller_command(0xae)?; // Enable first port.
        config &= !0x10;
        write_config(config)?;
        keyboard_command(0xf4)?; // Enable keyboard scan-code reporting.

        // Leave the controller interrupt disabled until the device has ACKed.
        config |= 0x01;
        write_config(config)?;
    }

    // SAFETY: IRQ1 is registered before IF is enabled by the timer bring-up.
    unsafe {
        interrupts::register_irq(1, keyboard_irq_handler)
            .map_err(KeyboardError::IrqRegistration)?;
    }
    Ok(())
}

pub fn pop_scancode() -> Option<u8> {
    let tail = QUEUE_TAIL.load(Ordering::Relaxed);
    let head = QUEUE_HEAD.load(Ordering::Acquire);
    if tail == head {
        return None;
    }
    let base = core::ptr::addr_of!(SCANCODE_QUEUE).cast::<u8>();
    // SAFETY: the producer publishes initialized entries before advancing HEAD;
    // this consumer reads the current tail slot before publishing the new TAIL.
    let byte = unsafe { base.add(tail).read() };
    QUEUE_TAIL.store((tail + 1) % QUEUE_CAPACITY, Ordering::Release);
    Some(byte)
}

/// Return the next decoded key transition, including releases and non-text keys.
pub fn pop_key_event() -> Option<vibeos_kernel::KeyEvent> {
    while let Some(scancode) = pop_scancode() {
        // SAFETY: syscall dispatch is serialized with interrupts disabled on the single CPU.
        let decoder = unsafe { &mut *core::ptr::addr_of_mut!(KEY_DECODER) };
        if let Some(event) = decoder
            .get_or_insert_with(vibeos_kernel::Set1Decoder::default)
            .feed(scancode)
        {
            return Some(event);
        }
    }
    None
}

/// Return the next printable ASCII key press, ignoring releases and non-text keys.
pub fn pop_ascii_byte() -> Option<u8> {
    while let Some(event) = pop_key_event() {
        if let Some(byte) = event.ascii {
            return Some(byte);
        }
    }
    None
}

pub fn dropped_scancodes() -> usize {
    QUEUE_DROPPED.load(Ordering::Relaxed)
}

pub fn pending_scancodes() -> usize {
    let head = QUEUE_HEAD.load(Ordering::Acquire);
    let tail = QUEUE_TAIL.load(Ordering::Acquire);
    (head + QUEUE_CAPACITY - tail) % QUEUE_CAPACITY
}

extern "C" fn keyboard_irq_handler() {
    // SAFETY: IRQ1 signals a byte in the i8042 output buffer; this reads it once.
    let status = unsafe { in_port(STATUS_COMMAND_PORT) };
    if status & 0x01 == 0 {
        return;
    }
    // SAFETY: output buffer was reported full above.
    let scancode = unsafe { in_port(DATA_PORT) };
    let head = QUEUE_HEAD.load(Ordering::Relaxed);
    let next = (head + 1) % QUEUE_CAPACITY;
    let tail = QUEUE_TAIL.load(Ordering::Acquire);
    if next == tail {
        QUEUE_DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let queue = core::ptr::addr_of_mut!(SCANCODE_QUEUE).cast::<u8>();
    // SAFETY: the single IRQ1 producer owns the current head slot until HEAD is published.
    unsafe { queue.add(head).write(scancode) };
    QUEUE_HEAD.store(next, Ordering::Release);
}

unsafe fn controller_command(command: u8) -> Result<(), KeyboardError> {
    unsafe { wait_input_empty()? };
    // SAFETY: caller owns the i8042 command port and waited for its input buffer.
    unsafe { out_port(STATUS_COMMAND_PORT, command) };
    Ok(())
}

unsafe fn write_data(value: u8) -> Result<(), KeyboardError> {
    unsafe { wait_input_empty()? };
    // SAFETY: caller owns the i8042 data port and waited for its input buffer.
    unsafe { out_port(DATA_PORT, value) };
    Ok(())
}

unsafe fn write_config(config: u8) -> Result<(), KeyboardError> {
    unsafe { controller_command(0x60)? };
    unsafe { write_data(config) }
}

unsafe fn read_data() -> Result<u8, KeyboardError> {
    if !unsafe { wait_output_full() } {
        return Err(KeyboardError::ControllerTimeout);
    }
    // SAFETY: wait_output_full confirmed a byte is present.
    Ok(unsafe { in_port(DATA_PORT) })
}

unsafe fn keyboard_command(command: u8) -> Result<(), KeyboardError> {
    for _ in 0..3 {
        unsafe { write_data(command)? };
        match unsafe { read_data()? } {
            0xfa => return Ok(()), // ACK
            0xfe => continue,      // RESEND
            _ => return Err(KeyboardError::KeyboardNotAcknowledging),
        }
    }
    Err(KeyboardError::KeyboardNotAcknowledging)
}

unsafe fn wait_input_empty() -> Result<(), KeyboardError> {
    for _ in 0..POLL_LIMIT {
        // SAFETY: status reads use the owned controller status port.
        if unsafe { in_port(STATUS_COMMAND_PORT) } & 0x02 == 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(KeyboardError::ControllerTimeout)
}

unsafe fn wait_output_full() -> bool {
    for _ in 0..POLL_LIMIT {
        // SAFETY: status reads use the owned controller status port.
        if unsafe { in_port(STATUS_COMMAND_PORT) } & 0x01 != 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

unsafe fn flush_output() {
    for _ in 0..QUEUE_CAPACITY {
        // SAFETY: status reads use the owned controller status port.
        if unsafe { in_port(STATUS_COMMAND_PORT) } & 0x01 == 0 {
            break;
        }
        // SAFETY: output buffer is full as indicated by the status bit.
        let _ = unsafe { in_port(DATA_PORT) };
    }
}

unsafe fn out_port(port: u16, value: u8) {
    // SAFETY: caller verifies that the x86 I/O port belongs to the i8042 interface.
    unsafe {
        core::arch::asm!(
            "out dx, al",
            in("dx") port,
            in("al") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

unsafe fn in_port(port: u16) -> u8 {
    let value: u8;
    // SAFETY: caller verifies that the x86 I/O port belongs to the i8042 interface.
    unsafe {
        core::arch::asm!(
            "in al, dx",
            in("dx") port,
            out("al") value,
            options(nomem, nostack, preserves_flags)
        );
    }
    value
}
