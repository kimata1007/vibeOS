//! IDT setup and fatal CPU exception reporting.
use core::{arch::global_asm, mem::size_of, ptr};

use crate::{gdt, logger};

const EXCEPTION_COUNT: usize = 32;
const KERNEL_CODE_SELECTOR: u16 = 0x08;
const DOUBLE_FAULT_IST: u8 = 1;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    attributes: u8,
    offset_middle: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    const MISSING: Self = Self {
        offset_low: 0,
        selector: 0,
        ist: 0,
        attributes: 0,
        offset_middle: 0,
        offset_high: 0,
        reserved: 0,
    };

    fn interrupt_gate(handler: u64, ist: u8) -> Self {
        Self {
            offset_low: handler as u16,
            selector: KERNEL_CODE_SELECTOR,
            ist: ist & 0x07,
            attributes: 0x8e, // Present, DPL 0, interrupt gate.
            offset_middle: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        }
    }
}

#[repr(C, packed)]
struct IdtPointer {
    limit: u16,
    base: u64,
}

#[repr(C)]
struct ExceptionFrame {
    rax: u64,
    rbx: u64,
    rcx: u64,
    rdx: u64,
    rbp: u64,
    rsi: u64,
    rdi: u64,
    r8: u64,
    r9: u64,
    r10: u64,
    r11: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
    vector: u64,
    error_code: u64,
    rip: u64,
    _cs: u64,
    _rflags: u64,
}

#[repr(align(16))]
struct DoubleFaultStack([u8; 16 * 1024]);

static mut IDT: [IdtEntry; 256] = [IdtEntry::MISSING; 256];
static mut DOUBLE_FAULT_STACK: DoubleFaultStack = DoubleFaultStack([0; 16 * 1024]);

unsafe extern "C" {
    static vibeos_exception_stub_table: [usize; EXCEPTION_COUNT];
}

global_asm!(
    ".section .text",
    ".macro EXCEPTION_NO_ERROR number",
    ".global vibeos_exception_stub_\\number",
    "vibeos_exception_stub_\\number:",
    "push 0",
    "push \\number",
    "jmp vibeos_exception_common",
    ".endm",
    ".macro EXCEPTION_ERROR number",
    ".global vibeos_exception_stub_\\number",
    "vibeos_exception_stub_\\number:",
    "push \\number",
    "jmp vibeos_exception_common",
    ".endm",
    "EXCEPTION_NO_ERROR 0",
    "EXCEPTION_NO_ERROR 1",
    "EXCEPTION_NO_ERROR 2",
    "EXCEPTION_NO_ERROR 3",
    "EXCEPTION_NO_ERROR 4",
    "EXCEPTION_NO_ERROR 5",
    "EXCEPTION_NO_ERROR 6",
    "EXCEPTION_NO_ERROR 7",
    "EXCEPTION_ERROR 8",
    "EXCEPTION_NO_ERROR 9",
    "EXCEPTION_ERROR 10",
    "EXCEPTION_ERROR 11",
    "EXCEPTION_ERROR 12",
    "EXCEPTION_ERROR 13",
    "EXCEPTION_ERROR 14",
    "EXCEPTION_NO_ERROR 15",
    "EXCEPTION_NO_ERROR 16",
    "EXCEPTION_ERROR 17",
    "EXCEPTION_NO_ERROR 18",
    "EXCEPTION_NO_ERROR 19",
    "EXCEPTION_NO_ERROR 20",
    "EXCEPTION_ERROR 21",
    "EXCEPTION_NO_ERROR 22",
    "EXCEPTION_NO_ERROR 23",
    "EXCEPTION_NO_ERROR 24",
    "EXCEPTION_NO_ERROR 25",
    "EXCEPTION_NO_ERROR 26",
    "EXCEPTION_NO_ERROR 27",
    "EXCEPTION_NO_ERROR 28",
    "EXCEPTION_ERROR 29",
    "EXCEPTION_ERROR 30",
    "EXCEPTION_NO_ERROR 31",
    ".global vibeos_exception_common",
    "vibeos_exception_common:",
    "push r15",
    "push r14",
    "push r13",
    "push r12",
    "push r11",
    "push r10",
    "push r9",
    "push r8",
    "push rdi",
    "push rsi",
    "push rbp",
    "push rdx",
    "push rcx",
    "push rbx",
    "push rax",
    "mov rdi, rsp",
    "and rsp, -16",
    "call vibeos_exception_handler",
    "cli",
    "2:",
    "hlt",
    "jmp 2b",
    ".section .rodata",
    ".balign 8",
    ".global vibeos_exception_stub_table",
    "vibeos_exception_stub_table:",
    ".quad vibeos_exception_stub_0, vibeos_exception_stub_1, vibeos_exception_stub_2, vibeos_exception_stub_3",
    ".quad vibeos_exception_stub_4, vibeos_exception_stub_5, vibeos_exception_stub_6, vibeos_exception_stub_7",
    ".quad vibeos_exception_stub_8, vibeos_exception_stub_9, vibeos_exception_stub_10, vibeos_exception_stub_11",
    ".quad vibeos_exception_stub_12, vibeos_exception_stub_13, vibeos_exception_stub_14, vibeos_exception_stub_15",
    ".quad vibeos_exception_stub_16, vibeos_exception_stub_17, vibeos_exception_stub_18, vibeos_exception_stub_19",
    ".quad vibeos_exception_stub_20, vibeos_exception_stub_21, vibeos_exception_stub_22, vibeos_exception_stub_23",
    ".quad vibeos_exception_stub_24, vibeos_exception_stub_25, vibeos_exception_stub_26, vibeos_exception_stub_27",
    ".quad vibeos_exception_stub_28, vibeos_exception_stub_29, vibeos_exception_stub_30, vibeos_exception_stub_31",
);

/// Install gates for the first 32 architectural exception vectors.
///
/// # Safety
/// The GDT/TSS must be loaded, this must run once before enabling interrupts,
/// and the IDT plus its handler code and double-fault stack must stay mapped.
pub unsafe fn initialize() {
    // SAFETY: initialization is single-core and this static is dedicated to IST1.
    let stack = unsafe { ptr::addr_of_mut!(DOUBLE_FAULT_STACK.0).cast::<u8>() };
    // SAFETY: the stack is a resident static object and its top is 16-byte aligned.
    let double_fault_stack_top = unsafe { stack.add(size_of::<DoubleFaultStack>()) as u64 };
    // SAFETY: the TSS is already loaded, and this sets IST1 before its IDT gate is active.
    unsafe { gdt::set_ist1(double_fault_stack_top) };

    let handlers = ptr::addr_of!(vibeos_exception_stub_table).cast::<usize>();
    let idt = ptr::addr_of_mut!(IDT).cast::<IdtEntry>();
    for vector in 0..EXCEPTION_COUNT {
        // SAFETY: the assembly table has exactly 32 entries, one per vector.
        let handler = unsafe { ptr::read(handlers.add(vector)) } as u64;
        let ist = if vector == 8 { DOUBLE_FAULT_IST } else { 0 };
        // SAFETY: IDT is written once before LIDT and vector is below 32 < 256.
        unsafe {
            idt.add(vector)
                .write(IdtEntry::interrupt_gate(handler, ist))
        };
    }

    let pointer = IdtPointer {
        limit: (size_of::<[IdtEntry; 256]>() - 1) as u16,
        base: ptr::addr_of!(IDT) as u64,
    };
    // SAFETY: pointer describes the initialized, resident IDT.
    unsafe {
        core::arch::asm!(
            "lidt [{pointer}]",
            pointer = in(reg) &pointer,
            options(readonly, nostack, preserves_flags)
        );
    }
}

#[unsafe(no_mangle)]
extern "C" fn vibeos_exception_handler(frame: *const ExceptionFrame) -> ! {
    // SAFETY: the common assembly stub passes a pointer to its saved register frame.
    let frame = unsafe { &*frame };
    logger::panic(format_args!(
        "CPU exception vector={} error={:#x} rip={:#x}",
        frame.vector, frame.error_code, frame.rip
    ));
    loop {
        // SAFETY: exceptions are fatal; halt with interrupts disabled and never return.
        unsafe { core::arch::asm!("cli; hlt", options(nomem, nostack)) };
    }
}

const _: () = assert!(size_of::<IdtEntry>() == 16);
const _: () = assert!(size_of::<ExceptionFrame>() == 20 * size_of::<u64>());
