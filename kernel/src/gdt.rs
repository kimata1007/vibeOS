//! Kernel Global Descriptor Table and x86-64 Task State Segment.
use core::{arch::global_asm, mem::size_of, ptr};

const KERNEL_CODE_SELECTOR: u16 = 0x08;
const KERNEL_DATA_SELECTOR: u16 = 0x10;
const TSS_SELECTOR: u16 = 0x28;

#[repr(C, packed)]
struct TaskStateSegment {
    reserved0: u32,
    rsp: [u64; 3],
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

impl TaskStateSegment {
    const ZEROED: Self = Self {
        reserved0: 0,
        rsp: [0; 3],
        reserved1: 0,
        ist: [0; 7],
        reserved2: 0,
        reserved3: 0,
        iomap_base: size_of::<Self>() as u16,
    };
}

#[repr(C, packed)]
struct GdtPointer {
    limit: u16,
    base: u64,
}

static mut GDT: [u64; 7] = [0; 7];
static mut TSS: TaskStateSegment = TaskStateSegment::ZEROED;

global_asm!(
    ".section .text",
    ".global vibeos_load_gdt",
    "vibeos_load_gdt:",
    "lgdt [rdi]",
    // A far return reloads CS from the new GDT.
    "push 0x08",
    "lea rax, [rip + 1f]",
    "push rax",
    "retfq",
    "1:",
    "mov ax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    "ret",
);

unsafe extern "C" {
    fn vibeos_load_gdt(pointer: *const GdtPointer);
    static kernel_stack_top: u8;
}

/// Install flat kernel segments and load a TSS with the current kernel stack.
///
/// # Safety
/// Call exactly once during single-core boot, before enabling interrupts or
/// entering user mode. The current code, stack, GDT, and TSS must be mapped and
/// remain resident for as long as this CPU uses them.
pub unsafe fn initialize() {
    // SAFETY: the boot path calls this once before enabling interrupts/SMP.
    let tss = ptr::addr_of_mut!(TSS);
    let stack_top = ptr::addr_of!(kernel_stack_top) as u64;
    // TSS is packed and rsp[0] is not naturally aligned, so use an unaligned write.
    unsafe { ptr::addr_of_mut!((*tss).rsp[0]).write_unaligned(stack_top) };

    let gdt = [
        0,
        0x00af_9a00_0000_ffff, // 64-bit ring-0 code
        0x00cf_9200_0000_ffff, // ring-0 data
        0x00cf_f200_0000_ffff, // ring-3 data
        0x00af_fa00_0000_ffff, // 64-bit ring-3 code
        tss_descriptor_low(tss as u64),
        (tss as u64) >> 32,
    ];
    // SAFETY: this is the single initialization of the active GDT at boot.
    unsafe { ptr::addr_of_mut!(GDT).write(gdt) };

    let pointer = GdtPointer {
        limit: (size_of::<[u64; 7]>() - 1) as u16,
        base: ptr::addr_of!(GDT) as u64,
    };
    // SAFETY: pointer references the initialized, resident GDT above.
    unsafe { vibeos_load_gdt(&pointer) };

    // SAFETY: selector 0x28 identifies the present 64-bit TSS descriptor above.
    unsafe {
        core::arch::asm!(
            "ltr ax",
            in("ax") TSS_SELECTOR,
            options(nostack, preserves_flags)
        );
    }
}

/// Set IST1 before the IDT routes double faults to it.
///
/// # Safety
/// The stack must be mapped, writable, at least 16-byte aligned at its top, and
/// remain reserved while this TSS is active. Call only after `initialize` and
/// before enabling exceptions or interrupts.
pub unsafe fn set_ist1(stack_top: u64) {
    // SAFETY: caller upholds the lifetime and initialization requirements.
    let tss = ptr::addr_of_mut!(TSS);
    // TSS is packed; IST[0] may not be aligned for a normal u64 store.
    unsafe { ptr::addr_of_mut!((*tss).ist[0]).write_unaligned(stack_top) };
}

/// Select the kernel stack used when an interrupt arrives from ring 3.
///
/// # Safety
/// The stack must be mapped, writable, aligned, and reserved for privileged
/// entry. Call only after `initialize` and before entering user mode.
pub unsafe fn set_rsp0(stack_top: u64) {
    // SAFETY: caller guarantees TSS initialization and the stack lifetime.
    let tss = ptr::addr_of_mut!(TSS);
    // SAFETY: TSS is packed, so rsp[0] must be written unaligned.
    unsafe { ptr::addr_of_mut!((*tss).rsp[0]).write_unaligned(stack_top) };
}

fn tss_descriptor_low(base: u64) -> u64 {
    let limit = (size_of::<TaskStateSegment>() - 1) as u64;
    (limit & 0xffff)
        | ((base & 0x00ff_ffff) << 16)
        | (0x89 << 40) // Present, ring 0, available 64-bit TSS.
        | ((limit & 0x000f_0000) << 32)
        | ((base & 0xff00_0000) << 32)
}

const _: () = assert!(size_of::<TaskStateSegment>() == 104);
const _: () = assert!(KERNEL_CODE_SELECTOR == 0x08);
const _: () = assert!(KERNEL_DATA_SELECTOR == 0x10);
