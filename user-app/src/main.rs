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
    // Poll the typed input-event syscall and echo one pressed ASCII key.
    "mov ecx, 1000000",
    "3:",
    "lea rdi, [rip + vibeos_input_event]",
    "mov eax, 4",
    "int 0x80",
    "test rax, rax",
    "jz 7f",
    "cmp rax, 1",
    "jne 8f",
    "cmp dword ptr [rip + vibeos_input_event], 1",
    "jne 9f",
    "test dword ptr [rip + vibeos_input_event + 16], 1",
    "jz 7f",
    "cmp dword ptr [rip + vibeos_input_event + 20], 0",
    "je 7f",
    "lea rdi, [rip + vibeos_input_event + 20]",
    "mov esi, 1",
    "mov eax, 1",
    "int 0x80",
    "jmp 7f",
    "9:",
    "cmp dword ptr [rip + vibeos_input_event], 2",
    "jne 7f",
    "lea rdi, [rip + vibeos_mouse_event]",
    "mov esi, 12",
    "mov eax, 1",
    "int 0x80",
    "7:",
    "dec ecx",
    "jnz 3b",
    "xor edi, edi",
    "xor eax, eax",
    "int 0x80",
    "8:",
    "mov edi, 1",
    "xor eax, eax",
    "int 0x80",
    "ud2",
    ".section .rodata",
    "vibeos_hello:",
    ".ascii \"Hello from VibeOS!\\n\"",
    "vibeos_mouse_event:",
    ".ascii \"mouse event\\n\"",
    ".section .bss",
    ".balign 8",
    "vibeos_input_event:",
    ".skip 24",
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        // SAFETY: a user panic cannot return; UD2 transfers control to the kernel fault handler.
        unsafe { asm!("ud2", options(nomem, nostack)) };
    }
}
