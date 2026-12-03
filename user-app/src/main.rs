#![no_std]
#![no_main]

use core::arch::{asm, global_asm};

global_asm!(
    ".section .text.entry,\"ax\"",
    ".global _start",
    "_start:",
    "xor eax, eax",
    "int 0x80",
    "ud2",
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        // SAFETY: a user panic cannot return; UD2 transfers control to the kernel fault handler.
        unsafe { asm!("ud2", options(nomem, nostack)) };
    }
}
