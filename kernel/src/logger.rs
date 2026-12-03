//! Allocation-free early kernel logging over the QEMU COM1 UART.
use core::fmt::{self, Write};

const COM1: u16 = 0x3f8;

pub fn info(args: fmt::Arguments<'_>) {
    log("INFO", args);
}

pub fn error(args: fmt::Arguments<'_>) {
    log("ERROR", args);
}

pub fn panic(args: fmt::Arguments<'_>) {
    log("PANIC", args);
}

/// Write user-provided bytes to COM1 after the syscall layer has validated and copied them.
pub fn write_bytes(bytes: &[u8]) {
    let mut serial = SerialWriter;
    serial.initialize();
    for byte in bytes {
        serial.write_byte(*byte);
    }
}

fn log(level: &str, args: fmt::Arguments<'_>) {
    let mut serial = SerialWriter;
    serial.initialize();
    let _ = writeln!(serial, "[{level}] {args}");
}

struct SerialWriter;

impl SerialWriter {
    fn initialize(&mut self) {
        // SAFETY: COM1 is the PC-compatible UART used by the QEMU machine.
        unsafe {
            write_port(COM1 + 1, 0x00); // Disable UART interrupts.
            write_port(COM1 + 3, 0x80); // Enable divisor latch.
            write_port(COM1, 0x03); // 38400 baud divisor.
            write_port(COM1 + 1, 0x00);
            write_port(COM1 + 3, 0x03); // 8 data bits, no parity, one stop bit.
            write_port(COM1 + 2, 0xc7); // Enable and clear FIFO.
            write_port(COM1 + 4, 0x0b); // Enable IRQs and set RTS/DSR.
        }
    }

    fn write_byte(&mut self, byte: u8) {
        // Bound the polling loop so a missing UART cannot hang panic reporting.
        for _ in 0..100_000 {
            // SAFETY: COM1 line-status register is at base + 5 on this UART.
            if unsafe { read_port(COM1 + 5) } & 0x20 != 0 {
                // SAFETY: COM1 transmit buffer is at the base I/O port.
                unsafe { write_port(COM1, byte) };
                return;
            }
            core::hint::spin_loop();
        }
    }
}

impl Write for SerialWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            self.write_byte(byte);
        }
        Ok(())
    }
}

/// Write one byte to an x86 I/O port.
///
/// # Safety
/// The caller must ensure the port is valid and that access is appropriate for
/// the active machine. The early logger is used on the configured x86-64 QEMU
/// PC-compatible machine before concurrent logging is possible.
unsafe fn write_port(port: u16, value: u8) {
    // SAFETY: upheld by this function's caller.
    unsafe {
        core::arch::asm!(
            "out dx, al",
            in("dx") port,
            in("al") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Read one byte from an x86 I/O port.
///
/// # Safety
/// The caller must ensure the port is valid and that access is appropriate for
/// the active machine. The early logger is used on the configured x86-64 QEMU
/// PC-compatible machine before concurrent logging is possible.
unsafe fn read_port(port: u16) -> u8 {
    let value: u8;
    // SAFETY: upheld by this function's caller.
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
