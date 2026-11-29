#![no_std]
#![no_main]

use core::{arch::global_asm, panic::PanicInfo};

mod framebuffer;
mod logger;

global_asm!(
    ".section .bss.stack,\"aw\",@nobits",
    ".balign 16",
    "stack_bottom:",
    ".skip 65536",
    "stack_top:",
    ".section .text._start,\"ax\"",
    ".global _start",
    "_start:",
    "cli",
    "cld",
    "lea rsp, [rip + stack_top]",
    "call kernel_main",
    "2: hlt",
    "jmp 2b",
);

#[unsafe(no_mangle)]
extern "C" fn kernel_main(info: *const vibeos_kernel::BootInfo) -> ! {
    // The loader stack and map remain reserved until the kernel no longer needs them.
    if !info.is_null() {
        logger::info(format_args!("VibeOS kernel entered after ExitBootServices"));
        let fb = unsafe { (*info).framebuffer };
        if unsafe { framebuffer::render(fb) } {
            logger::info(format_args!("Framebuffer rendered"));
        } else {
            logger::error(format_args!("Framebuffer unavailable"));
        }
    } else {
        logger::error(format_args!("BootInfo pointer is null"));
    }
    loop {
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) };
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    logger::panic(format_args!("{info}"));
    loop {
        unsafe { core::arch::asm!("cli; hlt", options(nomem, nostack)) };
    }
}
