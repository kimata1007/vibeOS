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
    // Poll the nonblocking keyboard read briefly and echo one typed ASCII byte.
    "mov ecx, 1000000",
    "3:",
    "lea rdi, [rip + vibeos_input]",
    "mov esi, 1",
    "mov eax, 3",
    "int 0x80",
    "cmp rax, 1",
    "je 4f",
    "test rax, rax",
    "jnz 6f",
    "dec ecx",
    "jnz 3b",
    "jmp 5f",
    "4:",
    "lea rdi, [rip + vibeos_input]",
    "mov esi, 1",
    "mov eax, 1",
    "int 0x80",
    "5:",
    "xor edi, edi",
    "xor eax, eax",
    "int 0x80",
    "6:",
    "mov edi, 1",
    "xor eax, eax",
    "int 0x80",
    "ud2",
    ".section .rodata",
    "vibeos_hello:",
    ".ascii \"Hello from VibeOS!\\n\"",
    ".section .bss",
    ".balign 8",
    "vibeos_input:",
    ".skip 1",
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        // SAFETY: a user panic cannot return; UD2 transfers control to the kernel fault handler.
        unsafe { asm!("ud2", options(nomem, nostack)) };
    }
}
