//! IDT setup and fatal CPU exception reporting.
use core::{
    arch::global_asm,
    mem::size_of,
    ptr,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::{gdt, logger, pic};

const EXCEPTION_COUNT: usize = 32;
const IRQ_COUNT: usize = 16;
const IRQ_VECTOR_BASE: usize = 32;
const KERNEL_CODE_SELECTOR: u16 = 0x08;
const DOUBLE_FAULT_IST: u8 = 1;

type IrqHandler = extern "C" fn();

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
static mut IRQ_HANDLERS: [Option<IrqHandler>; IRQ_COUNT] = [None; IRQ_COUNT];
static IRQ_SMOKE_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" {
    static vibeos_exception_stub_table: [usize; EXCEPTION_COUNT];
    static vibeos_irq_stub_table: [usize; IRQ_COUNT];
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
    ".macro IRQ_STUB irq vector",
    ".global vibeos_irq_stub_\\irq",
    "vibeos_irq_stub_\\irq:",
    "push 0",
    "push \\vector",
    "jmp vibeos_irq_common",
    ".endm",
    "IRQ_STUB 0, 32",
    "IRQ_STUB 1, 33",
    "IRQ_STUB 2, 34",
    "IRQ_STUB 3, 35",
    "IRQ_STUB 4, 36",
    "IRQ_STUB 5, 37",
    "IRQ_STUB 6, 38",
    "IRQ_STUB 7, 39",
    "IRQ_STUB 8, 40",
    "IRQ_STUB 9, 41",
    "IRQ_STUB 10, 42",
    "IRQ_STUB 11, 43",
    "IRQ_STUB 12, 44",
    "IRQ_STUB 13, 45",
    "IRQ_STUB 14, 46",
    "IRQ_STUB 15, 47",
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
    ".global vibeos_irq_common",
    "vibeos_irq_common:",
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
    "mov r12, rsp",
    "mov rdi, rsp",
    "and rsp, -16",
    "call vibeos_irq_dispatcher",
    "mov rsp, r12",
    "pop rax",
    "pop rbx",
    "pop rcx",
    "pop rdx",
    "pop rbp",
    "pop rsi",
    "pop rdi",
    "pop r8",
    "pop r9",
    "pop r10",
    "pop r11",
    "pop r12",
    "pop r13",
    "pop r14",
    "pop r15",
    "add rsp, 16",
    "iretq",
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
    ".balign 8",
    ".global vibeos_irq_stub_table",
    "vibeos_irq_stub_table:",
    ".quad vibeos_irq_stub_0, vibeos_irq_stub_1, vibeos_irq_stub_2, vibeos_irq_stub_3",
    ".quad vibeos_irq_stub_4, vibeos_irq_stub_5, vibeos_irq_stub_6, vibeos_irq_stub_7",
    ".quad vibeos_irq_stub_8, vibeos_irq_stub_9, vibeos_irq_stub_10, vibeos_irq_stub_11",
    ".quad vibeos_irq_stub_12, vibeos_irq_stub_13, vibeos_irq_stub_14, vibeos_irq_stub_15",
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
    let irq_handlers = ptr::addr_of!(vibeos_irq_stub_table).cast::<usize>();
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
    for irq in 0..IRQ_COUNT {
        // SAFETY: the assembly table has exactly 16 entries, one per PIC IRQ.
        let handler = unsafe { ptr::read(irq_handlers.add(irq)) } as u64;
        // SAFETY: IDT is still being initialized before LIDT.
        unsafe {
            idt.add(IRQ_VECTOR_BASE + irq)
                .write(IdtEntry::interrupt_gate(handler, 0))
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

/// Register a handler and unmask its PIC IRQ line.
///
/// # Safety
/// The handler must follow the C ABI, return promptly, avoid panic, and avoid
/// allocation or code that can deadlock while running in interrupt context.
/// Call after IDT and PIC initialization. The caller must serialize updates.
pub unsafe fn register_irq(irq: usize, handler: IrqHandler) -> Result<(), pic::PicError> {
    if irq >= IRQ_COUNT || irq == 2 {
        return Err(pic::PicError::InvalidIrq);
    }
    let handlers = ptr::addr_of_mut!(IRQ_HANDLERS).cast::<Option<IrqHandler>>();
    // SAFETY: IRQ number is in range and updates are serialized by the caller.
    if unsafe { ptr::read(handlers.add(irq)) }.is_some() {
        return Err(pic::PicError::AlreadyRegistered);
    }
    // Mask first; this also checks that the PIC has been initialized.
    unsafe { pic::set_mask(irq, true)? };
    // SAFETY: the handler is stored before the PIC line is unmasked.
    unsafe { handlers.add(irq).write(Some(handler)) };
    // SAFETY: the handler is installed before the PIC line is unmasked.
    if let Err(error) = unsafe { pic::set_mask(irq, false) } {
        // SAFETY: the caller serializes registration and this line remains masked on failure.
        unsafe { handlers.add(irq).write(None) };
        return Err(error);
    }
    Ok(())
}

/// Exercise the IRQ entry/return path with a software INT while IF stays clear.
///
/// # Safety
/// The IDT and PIC must already be initialized during single-core boot.
pub unsafe fn dispatch_smoke_test() -> bool {
    IRQ_SMOKE_COUNT.store(0, Ordering::Relaxed);
    // SAFETY: test callback is a static non-allocating interrupt-safe function.
    if let Err(error) = unsafe { register_irq(0, irq_smoke_handler) } {
        logger::error(format_args!("IRQ smoke registration failed: {error:?}"));
        return false;
    }
    // SAFETY: vector 0x20 is the installed ring-0 IRQ0 gate; IF remains cleared.
    unsafe { core::arch::asm!("int 0x20") };
    // SAFETY: the software interrupt has returned and no handler is running.
    let _ = unsafe { unregister_irq(0) };
    IRQ_SMOKE_COUNT.load(Ordering::Relaxed) == 1
}

extern "C" fn irq_smoke_handler() {
    IRQ_SMOKE_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Mask an IRQ line and remove its handler.
///
/// # Safety
/// Callers must serialize updates and ensure no handler is currently executing.
pub unsafe fn unregister_irq(irq: usize) -> Result<(), pic::PicError> {
    if irq >= IRQ_COUNT || irq == 2 {
        return Err(pic::PicError::InvalidIrq);
    }
    // SAFETY: the line is masked before its callback is removed.
    unsafe { pic::set_mask(irq, true)? };
    let handlers = ptr::addr_of_mut!(IRQ_HANDLERS).cast::<Option<IrqHandler>>();
    // SAFETY: IRQ number is in range and the caller serializes updates.
    unsafe { handlers.add(irq).write(None) };
    Ok(())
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

#[unsafe(no_mangle)]
extern "C" fn vibeos_irq_dispatcher(frame: *const ExceptionFrame) {
    // SAFETY: the IRQ assembly stub passes a pointer to its saved register frame.
    let vector = unsafe { (*frame).vector as usize };
    if !(IRQ_VECTOR_BASE..IRQ_VECTOR_BASE + IRQ_COUNT).contains(&vector) {
        return;
    }
    let irq = vector - IRQ_VECTOR_BASE;
    let handlers = ptr::addr_of!(IRQ_HANDLERS).cast::<Option<IrqHandler>>();
    // SAFETY: irq was range-checked and IRQ_HANDLERS is initialized statically.
    if let Some(handler) = unsafe { ptr::read(handlers.add(irq)) } {
        handler();
    }
    // SAFETY: this vector was produced by a remapped PIC IRQ stub.
    unsafe { pic::end_of_interrupt(irq) };
}

const _: () = assert!(size_of::<IdtEntry>() == 16);
const _: () = assert!(size_of::<ExceptionFrame>() == 20 * size_of::<u64>());
