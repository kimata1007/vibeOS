//! Minimal PS/2 auxiliary-port input using the i8042 and PIC IRQ12.
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::interrupts;

const DATA_PORT: u16 = 0x60;
const STATUS_COMMAND_PORT: u16 = 0x64;
const QUEUE_CAPACITY: usize = 64;
const POLL_LIMIT: usize = 100_000;

static mut BYTE_QUEUE: [u8; QUEUE_CAPACITY] = [0; QUEUE_CAPACITY];
static QUEUE_HEAD: AtomicUsize = AtomicUsize::new(0);
static QUEUE_TAIL: AtomicUsize = AtomicUsize::new(0);
static QUEUE_DROPPED: AtomicUsize = AtomicUsize::new(0);
static mut DECODER: vibeos_kernel::Ps2MouseDecoder = vibeos_kernel::Ps2MouseDecoder::new();

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MouseError {
    ControllerTimeout,
    MouseNotAcknowledging,
    IrqRegistration(crate::pic::PicError),
}

/// Initialize the i8042 auxiliary port and request three-byte mouse packets.
///
/// # Safety
/// The IDT and PIC must be initialized, IF must still be clear, and the kernel
/// must own the legacy PS/2 controller ports.
pub unsafe fn initialize() -> Result<(), MouseError> {
    // SAFETY: boot owns the controller ports and interrupts remain disabled.
    unsafe {
        controller_command(0xa7)?; // Disable auxiliary port while configuring it.
        flush_output();
        controller_command(0x20)?; // Read controller configuration byte.
        let mut config = read_data()?;
        let keyboard_irq_enabled = config & 0x01;
        config &= !(0x01 | 0x02); // Keep both IRQ sources masked during setup.
        config |= 0x20; // Disable auxiliary clock.
        write_config(config)?;

        controller_command(0xa8)?; // Enable auxiliary port clock.
        config &= !0x20;
        write_config(config)?;
        mouse_command(0xf6)?; // Set defaults (three-byte, 1:1 tracking).
        mouse_command(0xf4)?; // Enable data reporting.

        // Preserve IRQ1 configured by the keyboard driver while enabling IRQ12.
        config |= 0x02 | keyboard_irq_enabled;
        write_config(config)?;
    }

    // SAFETY: IRQ12 handler is installed before IF is enabled by PIT setup.
    unsafe {
        interrupts::register_irq(12, mouse_irq_handler).map_err(MouseError::IrqRegistration)?;
    }
    Ok(())
}

pub fn pop_packet() -> Option<vibeos_kernel::MousePacket> {
    loop {
        let tail = QUEUE_TAIL.load(Ordering::Relaxed);
        let head = QUEUE_HEAD.load(Ordering::Acquire);
        if tail == head {
            return None;
        }
        let queue = core::ptr::addr_of!(BYTE_QUEUE).cast::<u8>();
        // SAFETY: producer published the current tail byte before advancing HEAD.
        let byte = unsafe { queue.add(tail).read() };
        QUEUE_TAIL.store((tail + 1) % QUEUE_CAPACITY, Ordering::Release);

        let decoder = core::ptr::addr_of_mut!(DECODER);
        // SAFETY: syscall dispatch and the kernel idle loop are serialized consumers on one CPU;
        // the IRQ handler only appends bytes and never accesses the decoder.
        if let Some(packet) = unsafe { (&mut *decoder).feed(byte) } {
            return Some(packet);
        }
    }
}

pub fn dropped_bytes() -> usize {
    QUEUE_DROPPED.load(Ordering::Relaxed)
}

extern "C" fn mouse_irq_handler() {
    // SAFETY: IRQ12 means the controller may have an auxiliary byte ready.
    let status = unsafe { in_port(STATUS_COMMAND_PORT) };
    if status & 0x21 != 0x21 {
        return;
    }
    // SAFETY: status reports both output-buffer-full and auxiliary-source bits.
    let byte = unsafe { in_port(DATA_PORT) };
    let head = QUEUE_HEAD.load(Ordering::Relaxed);
    let next = (head + 1) % QUEUE_CAPACITY;
    let tail = QUEUE_TAIL.load(Ordering::Acquire);
    if next == tail {
        QUEUE_DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let queue = core::ptr::addr_of_mut!(BYTE_QUEUE).cast::<u8>();
    // SAFETY: IRQ12 is the sole producer and owns this head slot until publication.
    unsafe { queue.add(head).write(byte) };
    QUEUE_HEAD.store(next, Ordering::Release);
}

unsafe fn mouse_command(command: u8) -> Result<(), MouseError> {
    for _ in 0..3 {
        unsafe { controller_command(0xd4)? }; // Route next data byte to the mouse.
        unsafe { write_data(command)? };
        match unsafe { read_data()? } {
            0xfa => return Ok(()), // ACK
            0xfe => continue,      // RESEND
            _ => return Err(MouseError::MouseNotAcknowledging),
        }
    }
    Err(MouseError::MouseNotAcknowledging)
}

unsafe fn controller_command(command: u8) -> Result<(), MouseError> {
    unsafe { wait_input_empty()? };
    // SAFETY: caller owns the controller command port.
    unsafe { out_port(STATUS_COMMAND_PORT, command) };
    Ok(())
}

unsafe fn write_data(value: u8) -> Result<(), MouseError> {
    unsafe { wait_input_empty()? };
    // SAFETY: caller owns the controller data port.
    unsafe { out_port(DATA_PORT, value) };
    Ok(())
}

unsafe fn write_config(config: u8) -> Result<(), MouseError> {
    unsafe { controller_command(0x60)? };
    unsafe { write_data(config) }
}

unsafe fn read_data() -> Result<u8, MouseError> {
    if !unsafe { wait_output_full() } {
        return Err(MouseError::ControllerTimeout);
    }
    // SAFETY: wait_output_full confirmed a byte is present.
    Ok(unsafe { in_port(DATA_PORT) })
}

unsafe fn wait_input_empty() -> Result<(), MouseError> {
    for _ in 0..POLL_LIMIT {
        // SAFETY: status reads use the owned controller port.
        if unsafe { in_port(STATUS_COMMAND_PORT) } & 0x02 == 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(MouseError::ControllerTimeout)
}

unsafe fn wait_output_full() -> bool {
    for _ in 0..POLL_LIMIT {
        // SAFETY: status reads use the owned controller port.
        if unsafe { in_port(STATUS_COMMAND_PORT) } & 0x01 != 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

unsafe fn flush_output() {
    for _ in 0..QUEUE_CAPACITY {
        // SAFETY: status reads use the owned controller port.
        if unsafe { in_port(STATUS_COMMAND_PORT) } & 0x01 == 0 {
            break;
        }
        // SAFETY: output buffer is full as indicated by the status bit.
        let _ = unsafe { in_port(DATA_PORT) };
    }
}

unsafe fn out_port(port: u16, value: u8) {
    // SAFETY: caller verifies the x86 port belongs to the i8042 interface.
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
    // SAFETY: caller verifies the x86 port belongs to the i8042 interface.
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
