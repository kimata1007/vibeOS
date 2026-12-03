//! IDT setup and fatal CPU exception reporting.
use core::{
    arch::global_asm,
    mem::size_of,
    ptr,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::{gdt, keyboard, logger, pic, user_loader, virtual_memory};
use vibeos_kernel::syscall::{
    MAX_READ_BYTES, MAX_WRITE_BYTES, SYS_EXIT, SYS_INPUT_EVENT, SYS_READ, SYS_WRITE, SYS_YIELD,
    USER_INPUT_EVENT_SIZE, UserInputEvent,
};

const EXCEPTION_COUNT: usize = 32;
const IRQ_COUNT: usize = 16;
const IRQ_VECTOR_BASE: usize = 32;
const SYSCALL_VECTOR: usize = 0x80;
const KERNEL_CODE_SELECTOR: u16 = 0x08;
const DOUBLE_FAULT_IST: u8 = 1;
const SYSCALL_KERNEL_STACK_SIZE: usize = 16 * 1024;
const USER_CODE_SELECTOR: u64 = 0x23;
const USER_DATA_SELECTOR: u64 = 0x1b;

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

    fn user_interrupt_gate(handler: u64) -> Self {
        let mut entry = Self::interrupt_gate(handler, 0);
        entry.attributes = 0xee; // Present, DPL 3, 64-bit interrupt gate.
        entry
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

#[repr(align(16))]
struct SyscallKernelStack([u8; SYSCALL_KERNEL_STACK_SIZE]);

static mut IDT: [IdtEntry; 256] = [IdtEntry::MISSING; 256];
static mut DOUBLE_FAULT_STACK: DoubleFaultStack = DoubleFaultStack([0; 16 * 1024]);
static mut SYSCALL_KERNEL_STACK: SyscallKernelStack =
    SyscallKernelStack([0; SYSCALL_KERNEL_STACK_SIZE]);
static mut IRQ_HANDLERS: [Option<IrqHandler>; IRQ_COUNT] = [None; IRQ_COUNT];
static mut IRQ_POST_EOI_HANDLERS: [Option<IrqHandler>; IRQ_COUNT] = [None; IRQ_COUNT];
static IRQ_SMOKE_COUNT: AtomicUsize = AtomicUsize::new(0);
static USER_SYSCALL_COUNT: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
static mut vibeos_user_resume_rsp: u64 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct UserSyscallFrame {
    pub(crate) rax: u64,
    pub(crate) rbx: u64,
    pub(crate) rcx: u64,
    pub(crate) rdx: u64,
    pub(crate) rbp: u64,
    pub(crate) rsi: u64,
    pub(crate) rdi: u64,
    pub(crate) _r8: u64,
    pub(crate) _r9: u64,
    pub(crate) _r10: u64,
    pub(crate) _r11: u64,
    pub(crate) _r12: u64,
    pub(crate) _r13: u64,
    pub(crate) _r14: u64,
    pub(crate) _r15: u64,
    pub(crate) rip: u64,
    pub(crate) cs: u64,
    pub(crate) rflags: u64,
    pub(crate) rsp: u64,
    pub(crate) ss: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct UserInterruptFrame {
    pub(crate) rax: u64,
    pub(crate) rbx: u64,
    pub(crate) rcx: u64,
    pub(crate) rdx: u64,
    pub(crate) rbp: u64,
    pub(crate) rsi: u64,
    pub(crate) rdi: u64,
    pub(crate) r8: u64,
    pub(crate) r9: u64,
    pub(crate) r10: u64,
    pub(crate) r11: u64,
    pub(crate) r12: u64,
    pub(crate) r13: u64,
    pub(crate) r14: u64,
    pub(crate) r15: u64,
    pub(crate) vector: u64,
    pub(crate) error_code: u64,
    pub(crate) rip: u64,
    pub(crate) cs: u64,
    pub(crate) rflags: u64,
    pub(crate) rsp: u64,
    pub(crate) ss: u64,
}

unsafe extern "C" {
    static vibeos_exception_stub_table: [usize; EXCEPTION_COUNT];
    static vibeos_irq_stub_table: [usize; IRQ_COUNT];
    fn vibeos_syscall_entry();
    fn vibeos_enter_user(entry: u64, stack: u64);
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
    ".global vibeos_enter_user",
    "vibeos_enter_user:",
    "pushfq",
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
    "mov [rip + vibeos_user_resume_rsp], rsp",
    "push {user_data_selector}",
    "push rsi",
    "push 0x202",
    "push {user_code_selector}",
    "push rdi",
    "xor eax, eax",
    "xor ebx, ebx",
    "xor ecx, ecx",
    "xor edx, edx",
    "xor ebp, ebp",
    "xor esi, esi",
    "xor edi, edi",
    "xor r8d, r8d",
    "xor r9d, r9d",
    "xor r10d, r10d",
    "xor r11d, r11d",
    "xor r12d, r12d",
    "xor r13d, r13d",
    "xor r14d, r14d",
    "xor r15d, r15d",
    "iretq",
    ".global vibeos_syscall_entry",
    "vibeos_syscall_entry:",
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
    "call vibeos_syscall_dispatcher",
    "test rax, rax",
    "jnz 3f",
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
    "iretq",
    "3:",
    "mov rsp, [rip + vibeos_user_resume_rsp]",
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
    "popfq",
    "ret",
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
    user_code_selector = const USER_CODE_SELECTOR,
    user_data_selector = const USER_DATA_SELECTOR,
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
    // SAFETY: this stack is reserved for ring-3 entries for the CPU lifetime.
    let syscall_stack = unsafe { ptr::addr_of_mut!(SYSCALL_KERNEL_STACK.0).cast::<u8>() };
    // SAFETY: the stack is aligned, resident, and paired with the active TSS.
    unsafe { gdt::set_rsp0(syscall_stack.add(SYSCALL_KERNEL_STACK_SIZE) as u64) };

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
    let syscall_handler = vibeos_syscall_entry as *const () as usize as u64;
    // SAFETY: the dedicated assembly entry is resident and vector 0x80 is in range.
    unsafe {
        idt.add(SYSCALL_VECTOR)
            .write(IdtEntry::user_interrupt_gate(syscall_handler))
    };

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

/// Enter ring 3 and return to the saved kernel call site when user code exits.
///
/// # Safety
/// `entry` and `stack` must refer to mapped, user-accessible memory. The GDT,
/// IDT, TSS and dedicated syscall stack must be initialized. This single-core
/// prototype supports one active user transition at a time.
pub unsafe fn enter_user(entry: u64, stack: u64) {
    // SAFETY: caller establishes valid ring-3 mappings and initialize() installed the gate.
    unsafe { vibeos_enter_user(entry, stack) };
}

pub(crate) fn initial_user_syscall_frame(entry: u64, stack: u64) -> UserSyscallFrame {
    UserSyscallFrame {
        rax: 0,
        rbx: 0,
        rcx: 0,
        rdx: 0,
        rbp: 0,
        rsi: 0,
        rdi: 0,
        _r8: 0,
        _r9: 0,
        _r10: 0,
        _r11: 0,
        _r12: 0,
        _r13: 0,
        _r14: 0,
        _r15: 0,
        rip: entry,
        cs: USER_CODE_SELECTOR,
        rflags: 0x202,
        rsp: stack,
        ss: USER_DATA_SELECTOR,
    }
}

pub fn reset_user_syscall_count() {
    USER_SYSCALL_COUNT.store(0, Ordering::Relaxed);
}

pub fn user_syscall_count() -> usize {
    USER_SYSCALL_COUNT.load(Ordering::Relaxed)
}

#[unsafe(no_mangle)]
extern "C" fn vibeos_syscall_dispatcher(frame: *mut UserSyscallFrame) -> u64 {
    if frame.is_null() {
        return 1;
    }
    // SAFETY: the assembly stub passes the saved register and hardware frame.
    let frame = unsafe { &mut *frame };
    match frame.rax {
        SYS_EXIT => {
            let status = frame.rdi as u32 as i32;
            USER_SYSCALL_COUNT.fetch_add(1, Ordering::Relaxed);
            match user_loader::exit_or_schedule_user_process(status, frame) {
                user_loader::UserScheduleAction::Switched => 0,
                user_loader::UserScheduleAction::Finished
                | user_loader::UserScheduleAction::Unmanaged => 1,
            }
        }
        SYS_WRITE => {
            let Ok(length) = usize::try_from(frame.rsi) else {
                frame.rax = u64::MAX;
                return 0;
            };
            if length > MAX_WRITE_BYTES {
                frame.rax = u64::MAX;
                return 0;
            }
            let mut bytes = [0u8; MAX_WRITE_BYTES];
            // SAFETY: syscall entry uses an interrupt gate (IF clear); copy_from_user verifies
            // every page in the bounded user range before reading it from the shared address space.
            if unsafe { virtual_memory::copy_from_user(frame.rdi, &mut bytes[..length]) }.is_err() {
                frame.rax = u64::MAX;
                return 0;
            }
            logger::write_bytes(&bytes[..length]);
            frame.rax = length as u64;
            0
        }
        SYS_YIELD => {
            if user_loader::yield_user_process(frame) {
                frame.rax = 0;
            } else {
                frame.rax = u64::MAX;
            }
            0
        }
        SYS_READ => {
            let Ok(length) = usize::try_from(frame.rsi) else {
                frame.rax = u64::MAX;
                return 0;
            };
            if length > MAX_READ_BYTES
                || virtual_memory::validate_user_write_range(frame.rdi, length).is_err()
            {
                frame.rax = u64::MAX;
                return 0;
            }
            let mut bytes = [0u8; MAX_READ_BYTES];
            let mut count = 0;
            while count < length {
                let Some(byte) = keyboard::pop_ascii_byte() else {
                    break;
                };
                bytes[count] = byte;
                count += 1;
            }
            // SAFETY: the complete writable user range was checked before consuming keyboard input.
            if unsafe { virtual_memory::copy_to_user(frame.rdi, &bytes[..count]) }.is_err() {
                frame.rax = u64::MAX;
                return 0;
            }
            frame.rax = count as u64;
            0
        }
        SYS_INPUT_EVENT => {
            if virtual_memory::validate_user_write_range(frame.rdi, USER_INPUT_EVENT_SIZE).is_err()
            {
                frame.rax = u64::MAX;
                return 0;
            }
            let Some(event) = crate::input_events::pop_event() else {
                frame.rax = 0;
                return 0;
            };
            let bytes = UserInputEvent::from(event).to_bytes();
            // SAFETY: validate_user_write_range checks the complete fixed ABI record
            // before an event is removed from the input queues.
            if unsafe { virtual_memory::copy_to_user(frame.rdi, &bytes) }.is_err() {
                frame.rax = u64::MAX;
            } else {
                frame.rax = 1;
            }
            0
        }
        _ => {
            frame.rax = u64::MAX;
            0 // Unknown calls return an error to user mode.
        }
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
    let post_handlers = ptr::addr_of_mut!(IRQ_POST_EOI_HANDLERS).cast::<Option<IrqHandler>>();
    // SAFETY: IRQ number is in range and the caller serializes updates.
    unsafe { post_handlers.add(irq).write(None) };
    Ok(())
}

/// Register an IRQ callback that runs after the controller end-of-interrupt signal.
///
/// # Safety
/// The primary IRQ handler must already be registered. The callback must be safe
/// with interrupts disabled and may switch task contexts. Registration must be serialized.
pub unsafe fn register_irq_post_eoi(irq: usize, handler: IrqHandler) -> Result<(), pic::PicError> {
    if irq >= IRQ_COUNT || irq == 2 {
        return Err(pic::PicError::InvalidIrq);
    }
    let handlers = ptr::addr_of!(IRQ_HANDLERS).cast::<Option<IrqHandler>>();
    // SAFETY: IRQ number is bounded and registration is serialized.
    if unsafe { ptr::read(handlers.add(irq)) }.is_none() {
        return Err(pic::PicError::NotInitialized);
    }
    let post_handlers = ptr::addr_of_mut!(IRQ_POST_EOI_HANDLERS).cast::<Option<IrqHandler>>();
    // SAFETY: IRQ number is bounded and registration is serialized.
    if unsafe { ptr::read(post_handlers.add(irq)) }.is_some() {
        return Err(pic::PicError::AlreadyRegistered);
    }
    // SAFETY: caller serializes updates and the callback runs only after the primary handler.
    unsafe { post_handlers.add(irq).write(Some(handler)) };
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
    let post_handlers = ptr::addr_of!(IRQ_POST_EOI_HANDLERS).cast::<Option<IrqHandler>>();
    // SAFETY: irq was range-checked and registration is immutable while interrupts run.
    if let Some(handler) = unsafe { ptr::read(post_handlers.add(irq)) } {
        handler();
    }
    // Ring-3 IRQ frames include the user RSP and SS after RFLAGS. The user
    // process scheduler copies the complete frame before IRETQ returns to user.
    // SAFETY: a privilege transition from ring 3 guarantees the longer hardware frame.
    if irq == 0 && unsafe { (*frame)._cs & 3 == 3 } {
        // SAFETY: ring-3 interrupt frames match UserInterruptFrame, including RSP/SS.
        let user_frame = unsafe { &mut *(frame as *mut UserInterruptFrame) };
        let _ = user_loader::preempt_user_process(user_frame);
    }
}

const _: () = assert!(size_of::<IdtEntry>() == 16);
const _: () = assert!(size_of::<ExceptionFrame>() == 20 * size_of::<u64>());
