//! One-shot ELF loader and process lifecycle smoke path.
use alloc::vec::Vec;
use core::ptr;

use vibeos_kernel::{
    process::{ProcessError, ProcessId, ProcessTable},
    user_elf::{
        MAX_LOAD_PAGES, PAGE_SIZE, USER_IMAGE_MIN, USER_STACK_PAGE, USER_STACK_TOP, fill_load_page,
        parse_user_elf,
    },
};

use crate::{interrupts, logger, physical_memory, virtual_memory};

type UserMapping = (u64, u64);
const PROCESS_CAPACITY: usize = 8;

static mut PROCESS_TABLE: ProcessTable<PROCESS_CAPACITY> = ProcessTable::new();
static mut CURRENT_PROCESS_ID: Option<ProcessId> = None;

/// Load a small in-memory ELF into user pages, enter ring 3, then reclaim its pages.
pub fn ring3_elf_smoke_test() -> bool {
    let file = synthetic_exit_elf();
    run_user_elf(&file)
}

/// Load and execute one validated ELF image in a private one-shot address space.
pub fn run_user_elf(file: &[u8]) -> bool {
    let Ok(image) = parse_user_elf(file) else {
        return false;
    };
    // SAFETY: loader runs serialized on the single boot CPU after VM initialization.
    let Ok(mut address_space) = (unsafe { virtual_memory::create_user_address_space() }) else {
        logger::error(format_args!("User address-space creation failed"));
        return false;
    };
    let root = address_space.root();
    let mut mappings = Vec::with_capacity(MAX_LOAD_PAGES + 1);

    for segment in &image.segments[..image.segment_count] {
        let segment_end = segment.virtual_address + segment.memory_size as u64;
        let mut page_address = segment.virtual_address & !(PAGE_SIZE - 1);
        while page_address < segment_end {
            // SAFETY: this early single-core path serializes frame allocation.
            let frame = match unsafe { physical_memory::allocate_frame() } {
                Ok(frame) => frame,
                Err(_) => {
                    logger::error(format_args!("User ELF frame allocation failed"));
                    reclaim_mappings(root, &mut mappings);
                    // SAFETY: the new root was never activated on this failure path.
                    let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
                    return false;
                }
            };
            let page =
                unsafe { core::slice::from_raw_parts_mut(frame as *mut u8, PAGE_SIZE as usize) };
            if fill_load_page(file, segment, page_address, page).is_err() {
                logger::error(format_args!("User ELF page population failed"));
                // SAFETY: the frame is exclusively owned and remains unmapped.
                let _ = unsafe { physical_memory::free_frame(frame) };
                reclaim_mappings(root, &mut mappings);
                // SAFETY: the new root was never activated on this failure path.
                let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
                return false;
            }
            // SAFETY: ELF validation bounded and separated this user VA; the frame is owned.
            if let Err(error) = unsafe {
                virtual_memory::map_user_page_in_space(
                    &mut address_space,
                    page_address,
                    frame,
                    segment.flags & 0x2 != 0,
                )
            } {
                logger::error(format_args!(
                    "User ELF page mapping failed at {page_address:#x}: {error:?}"
                ));
                // SAFETY: failed map did not publish the requested leaf.
                let _ = unsafe { physical_memory::free_frame(frame) };
                reclaim_mappings(root, &mut mappings);
                // SAFETY: the new root was never activated on this failure path.
                let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
                return false;
            }
            mappings.push((page_address, frame));
            page_address += PAGE_SIZE;
        }
    }

    // SAFETY: allocate and clear a dedicated stack frame for this one-shot process.
    let stack_frame = match unsafe { physical_memory::allocate_frame() } {
        Ok(frame) => frame,
        Err(_) => {
            logger::error(format_args!("User stack allocation failed"));
            reclaim_mappings(root, &mut mappings);
            // SAFETY: the new root was never activated on this failure path.
            let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
            return false;
        }
    };
    // SAFETY: stack_frame is a newly allocated, writable 4 KiB frame.
    unsafe { core::ptr::write_bytes(stack_frame as *mut u8, 0, PAGE_SIZE as usize) };
    // SAFETY: the ELF image range excludes the reserved initial stack page.
    if unsafe {
        virtual_memory::map_user_page_in_space(
            &mut address_space,
            USER_STACK_PAGE,
            stack_frame,
            true,
        )
    }
    .is_err()
    {
        logger::error(format_args!("User stack mapping failed"));
        // SAFETY: failed mapping leaves this new stack frame unreachable.
        let _ = unsafe { physical_memory::free_frame(stack_frame) };
        reclaim_mappings(root, &mut mappings);
        // SAFETY: the new root was never activated on this failure path.
        let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
        return false;
    }
    mappings.push((USER_STACK_PAGE, stack_frame));

    // SAFETY: private root retains the kernel's supervisor mappings and adds only
    // the validated user ELF and dedicated stack pages.
    let Ok(kernel_root) = (unsafe { virtual_memory::activate_root(root) }) else {
        logger::error(format_args!("User address-space activation failed"));
        reclaim_mappings(root, &mut mappings);
        // SAFETY: activation failed before changing CR3.
        let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
        return false;
    };
    if unsafe { virtual_memory::current_root() }
        .is_ok_and(|active| active & 0x000f_ffff_ffff_f000 == root)
    {
        logger::info(format_args!(
            "Private user address space activated: root={root:#x}, kernel={kernel_root:#x}"
        ));
    }
    let process_id = match begin_process() {
        Ok(id) => id,
        Err(error) => {
            logger::error(format_args!("Process creation failed: {error:?}"));
            // SAFETY: user root is active but no user code has entered it yet.
            let _ = unsafe { virtual_memory::activate_root(kernel_root) };
            reclaim_mappings(root, &mut mappings);
            // SAFETY: root is now inactive and its user mappings are reclaimed.
            let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
            return false;
        }
    };
    interrupts::reset_user_syscall_count();
    // SAFETY: parser and loader installed the entry and stack as user-accessible pages.
    unsafe { interrupts::enter_user(image.entry, USER_STACK_TOP) };
    let exited = interrupts::user_syscall_count() == 1;
    // SAFETY: ring-3 execution returned to the kernel and the saved root is valid.
    if unsafe { virtual_memory::activate_root(kernel_root) }.is_err() {
        return false;
    }
    let exit_status = match reap_process(process_id) {
        Ok(status) => status,
        Err(error) => {
            logger::error(format_args!("Process reap failed: {error:?}"));
            None
        }
    };
    if let Some(status) = exit_status {
        logger::info(format_args!(
            "Process exited: pid={}, status={status}",
            process_id.get()
        ));
    }
    reclaim_mappings(root, &mut mappings);
    // SAFETY: this root is now inactive and all image/stack frames were unmapped.
    let destroyed = unsafe { virtual_memory::destroy_user_address_space(address_space) }.is_ok();
    exited && exit_status == Some(0) && destroyed
}

fn begin_process() -> Result<ProcessId, ProcessError> {
    // SAFETY: single-core kernel code is the only creator; syscall exit runs with IF clear.
    let table = unsafe { &mut *ptr::addr_of_mut!(PROCESS_TABLE) };
    let id = table.create(None)?;
    if let Err(error) = table.mark_running(id) {
        let _ = table.wait(None, id);
        return Err(error);
    }
    // SAFETY: process lifecycle calls are serialized on the boot CPU.
    unsafe { ptr::addr_of_mut!(CURRENT_PROCESS_ID).write(Some(id)) };
    Ok(id)
}

/// Record the signed status supplied in the exit syscall's RDI register.
pub fn record_current_process_exit(status: i32) -> bool {
    // SAFETY: only the active user process exits, through an interrupt gate with IF clear.
    let current = unsafe { ptr::addr_of!(CURRENT_PROCESS_ID).read() };
    let Some(id) = current else {
        return false;
    };
    // SAFETY: syscall dispatch is serialized and this table is not accessed by IRQ handlers.
    unsafe { &mut *ptr::addr_of_mut!(PROCESS_TABLE) }
        .exit(id, status)
        .is_ok()
}

fn reap_process(id: ProcessId) -> Result<Option<i32>, ProcessError> {
    // SAFETY: one process runs at a time on this single-core smoke path.
    let result = unsafe { &mut *ptr::addr_of_mut!(PROCESS_TABLE) }.wait(None, id);
    // SAFETY: process execution has returned to the kernel caller.
    unsafe { ptr::addr_of_mut!(CURRENT_PROCESS_ID).write(None) };
    result
}

fn reclaim_mappings(root: u64, mappings: &mut Vec<UserMapping>) {
    while let Some((virtual_address, expected_frame)) = mappings.pop() {
        // SAFETY: user execution has returned (or loading failed) and this path is serialized.
        if let Ok(frame) = unsafe { virtual_memory::unmap_user_page_in_root(root, virtual_address) }
            && frame == expected_frame
        {
            // SAFETY: the page is unmapped and the allocator-owned frame is no longer used.
            let _ = unsafe { physical_memory::free_frame(frame) };
        }
    }
}

fn synthetic_exit_elf() -> Vec<u8> {
    const ELF_HEADER_SIZE: usize = 64;
    const PROGRAM_HEADER_SIZE: usize = 56;
    const CODE_OFFSET: usize = 4096;
    const EXIT_CODE: [u8; 9] = [0xb8, 0, 0, 0, 0, 0xcd, 0x80, 0x0f, 0x0b];
    let mut bytes = alloc::vec![0; CODE_OFFSET + EXIT_CODE.len()];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    put16(&mut bytes, 16, 2); // ET_EXEC
    put16(&mut bytes, 18, 62); // EM_X86_64
    put32(&mut bytes, 20, 1);
    put64(&mut bytes, 24, USER_IMAGE_MIN);
    put64(&mut bytes, 32, ELF_HEADER_SIZE as u64);
    put16(&mut bytes, 52, ELF_HEADER_SIZE as u16);
    put16(&mut bytes, 54, PROGRAM_HEADER_SIZE as u16);
    put16(&mut bytes, 56, 1);
    put32(&mut bytes, ELF_HEADER_SIZE, 1); // PT_LOAD
    put32(&mut bytes, ELF_HEADER_SIZE + 4, 5); // PF_R | PF_X
    put64(&mut bytes, ELF_HEADER_SIZE + 8, CODE_OFFSET as u64);
    put64(&mut bytes, ELF_HEADER_SIZE + 16, USER_IMAGE_MIN);
    put64(&mut bytes, ELF_HEADER_SIZE + 24, USER_IMAGE_MIN);
    put64(&mut bytes, ELF_HEADER_SIZE + 32, EXIT_CODE.len() as u64);
    put64(&mut bytes, ELF_HEADER_SIZE + 40, PAGE_SIZE);
    put64(&mut bytes, ELF_HEADER_SIZE + 48, PAGE_SIZE);
    bytes[CODE_OFFSET..].copy_from_slice(&EXIT_CODE);
    bytes
}

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
