#![no_std]
#![no_main]

use core::arch::{asm, global_asm};

global_asm!(
    ".section .text.entry,\"ax\"",
    ".global _start",
    "_start:",
    "lea rdi, [rip + vibeos_hello]",
    "mov esi, 19",
    "mov eax, 1",
    "int 0x80",
    "mov ecx, 25000000",
    "2:",
    "pause",
    "dec ecx",
    "jnz 2b",
    "xor edi, edi",
    "xor eax, eax",
    "int 0x80",
    "ud2",
    ".section .rodata",
    "vibeos_hello:",
    ".ascii \"Hello from VibeOS!\\n\"",
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        // SAFETY: a user panic cannot return; UD2 transfers control to the kernel fault handler.
        unsafe { asm!("ud2", options(nomem, nostack)) };
    }
}
