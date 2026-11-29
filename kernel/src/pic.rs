//! Legacy dual 8259A interrupt controller support for the QEMU q35 machine.
use core::ptr;

const MASTER_COMMAND: u16 = 0x20;
const MASTER_DATA: u16 = 0x21;
const SLAVE_COMMAND: u16 = 0xa0;
const SLAVE_DATA: u16 = 0xa1;
const MASTER_VECTOR: u8 = 0x20;
const SLAVE_VECTOR: u8 = 0x28;
const ICW1_INIT: u8 = 0x11;
const ICW4_8086: u8 = 0x01;
const OCW2_EOI: u8 = 0x20;
const OCW3_READ_ISR: u8 = 0x0b;

static mut MASTER_MASK: u8 = 0xff;
static mut SLAVE_MASK: u8 = 0xff;
static mut INITIALIZED: bool = false;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PicError {
    AlreadyInitialized,
    AlreadyRegistered,
    NotInitialized,
    InvalidIrq,
}

/// Remap both 8259A PICs away from CPU exception vectors and mask all IRQ lines.
///
/// # Safety
/// Call once during single-core boot with IF cleared, before registering IRQs.
/// Ports 0x20/0x21 and 0xa0/0xa1 must be owned by the kernel.
pub unsafe fn initialize() -> Result<(), PicError> {
    if unsafe { ptr::addr_of!(INITIALIZED).read() } {
        return Err(PicError::AlreadyInitialized);
    }

    // ICW1: begin initialization, expect ICW4, cascade mode, edge-triggered inputs.
    unsafe {
        write_port(MASTER_COMMAND, ICW1_INIT);
        io_wait();
        write_port(SLAVE_COMMAND, ICW1_INIT);
        io_wait();
        // ICW2: assign vectors 0x20..0x27 and 0x28..0x2f.
        write_port(MASTER_DATA, MASTER_VECTOR);
        io_wait();
        write_port(SLAVE_DATA, SLAVE_VECTOR);
        io_wait();
        // ICW3: slave PIC is connected to master IRQ2; slave identity is 2.
        write_port(MASTER_DATA, 1 << 2);
        io_wait();
        write_port(SLAVE_DATA, 2);
        io_wait();
        // ICW4: 8086 mode, normal EOI (not automatic EOI).
        write_port(MASTER_DATA, ICW4_8086);
        io_wait();
        write_port(SLAVE_DATA, ICW4_8086);
        io_wait();
        // Mask all lines until an IDT handler is explicitly registered.
        write_port(MASTER_DATA, 0xff);
        write_port(SLAVE_DATA, 0xff);
    }
    // SAFETY: boot has IF clear and only this CPU can access the PIC state.
    unsafe {
        ptr::addr_of_mut!(MASTER_MASK).write(0xff);
        ptr::addr_of_mut!(SLAVE_MASK).write(0xff);
        ptr::addr_of_mut!(INITIALIZED).write(true);
    }
    Ok(())
}

/// Mask or unmask a line. Unmasking a slave line also enables the cascade IRQ2.
///
/// # Safety
/// Call only after initialization and serialize with IRQ registration/removal.
pub unsafe fn set_mask(irq: usize, masked: bool) -> Result<(), PicError> {
    if !unsafe { ptr::addr_of!(INITIALIZED).read() } {
        return Err(PicError::NotInitialized);
    }
    if irq >= 16 || irq == 2 {
        return Err(PicError::InvalidIrq);
    }
    // SAFETY: caller serializes updates; this kernel runs on one CPU at boot.
    unsafe {
        if irq < 8 {
            let mask = ptr::addr_of_mut!(MASTER_MASK);
            let mut value = mask.read();
            if masked {
                value |= 1 << irq;
            } else {
                value &= !(1 << irq);
            }
            mask.write(value);
            write_port(MASTER_DATA, value);
        } else {
            let mask = ptr::addr_of_mut!(SLAVE_MASK);
            let mut value = mask.read();
            let bit = irq - 8;
            if masked {
                value |= 1 << bit;
            } else {
                value &= !(1 << bit);
            }
            mask.write(value);
            write_port(SLAVE_DATA, value);

            let master_mask = ptr::addr_of_mut!(MASTER_MASK);
            let mut master = master_mask.read();
            if value == 0xff {
                master |= 1 << 2;
            } else {
                master &= !(1 << 2);
            }
            master_mask.write(master);
            write_port(MASTER_DATA, master);
        }
    }
    Ok(())
}

/// Acknowledge a serviced IRQ using the 8259A EOI command.
///
/// Spurious IRQ7 receives no EOI; spurious IRQ15 acknowledges only the master
/// cascade. The ISR checks follow the 8259A specification.
///
/// # Safety
/// Call from the matching registered IRQ handler path after PIC initialization.
pub unsafe fn end_of_interrupt(irq: usize) {
    if irq >= 16 {
        return;
    }
    // SAFETY: command/data port access is valid for the initialized legacy PIC.
    unsafe {
        if irq == 7 && read_isr(MASTER_COMMAND) & (1 << 7) == 0 {
            return;
        }
        if irq == 15 && read_isr(SLAVE_COMMAND) & (1 << 7) == 0 {
            write_port(MASTER_COMMAND, OCW2_EOI);
            return;
        }
        if irq >= 8 {
            write_port(SLAVE_COMMAND, OCW2_EOI);
        }
        write_port(MASTER_COMMAND, OCW2_EOI);
    }
}

unsafe fn read_isr(command_port: u16) -> u8 {
    // SAFETY: caller owns initialized PIC command ports.
    unsafe {
        write_port(command_port, OCW3_READ_ISR);
        read_port(command_port)
    }
}

unsafe fn io_wait() {
    // SAFETY: port 0x80 is the conventional PC I/O delay port.
    unsafe { write_port(0x80, 0) };
}

unsafe fn write_port(port: u16, value: u8) {
    // SAFETY: caller guarantees this is an owned, valid x86 I/O port.
    unsafe {
        core::arch::asm!(
            "out dx, al",
            in("dx") port,
            in("al") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

unsafe fn read_port(port: u16) -> u8 {
    let value: u8;
    // SAFETY: caller guarantees this is an owned, valid x86 I/O port.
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
