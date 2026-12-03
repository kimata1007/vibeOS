//! One-shot ELF loader smoke test for the current single-address-space kernel.
use alloc::vec::Vec;

use vibeos_kernel::user_elf::{
    MAX_LOAD_PAGES, PAGE_SIZE, USER_IMAGE_MIN, USER_STACK_PAGE, USER_STACK_TOP, fill_load_page,
    parse_user_elf,
};

use crate::{interrupts, physical_memory, virtual_memory};

type UserMapping = (u64, u64);

/// Load a small in-memory ELF into user pages, enter ring 3, then reclaim its pages.
pub fn ring3_elf_smoke_test() -> bool {
    let file = synthetic_exit_elf();
    run_user_elf(&file)
}

/// Load and execute one validated ELF image in the shared, one-shot user mapping.
pub fn run_user_elf(file: &[u8]) -> bool {
    let Ok(image) = parse_user_elf(file) else {
        return false;
    };
    let mut mappings = Vec::with_capacity(MAX_LOAD_PAGES + 1);

    for segment in &image.segments[..image.segment_count] {
        let segment_end = segment.virtual_address + segment.memory_size as u64;
        let mut page_address = segment.virtual_address & !(PAGE_SIZE - 1);
        while page_address < segment_end {
            // SAFETY: this early single-core path serializes frame allocation.
            let frame = match unsafe { physical_memory::allocate_frame() } {
                Ok(frame) => frame,
                Err(_) => {
                    reclaim_mappings(&mut mappings);
                    return false;
                }
            };
            let page =
                unsafe { core::slice::from_raw_parts_mut(frame as *mut u8, PAGE_SIZE as usize) };
            if fill_load_page(file, segment, page_address, page).is_err() {
                // SAFETY: the frame is exclusively owned and remains unmapped.
                let _ = unsafe { physical_memory::free_frame(frame) };
                reclaim_mappings(&mut mappings);
                return false;
            }
            // SAFETY: ELF validation bounded and separated this user VA; the frame is owned.
            if unsafe {
                virtual_memory::map_user_page(page_address, frame, segment.flags & 0x2 != 0)
            }
            .is_err()
            {
                // SAFETY: failed map did not publish the requested leaf.
                let _ = unsafe { physical_memory::free_frame(frame) };
                reclaim_mappings(&mut mappings);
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
            reclaim_mappings(&mut mappings);
            return false;
        }
    };
    // SAFETY: stack_frame is a newly allocated, writable 4 KiB frame.
    unsafe { core::ptr::write_bytes(stack_frame as *mut u8, 0, PAGE_SIZE as usize) };
    // SAFETY: the ELF image range excludes the reserved initial stack page.
    if unsafe { virtual_memory::map_user_page(USER_STACK_PAGE, stack_frame, true) }.is_err() {
        // SAFETY: failed mapping leaves this new stack frame unreachable.
        let _ = unsafe { physical_memory::free_frame(stack_frame) };
        reclaim_mappings(&mut mappings);
        return false;
    }
    mappings.push((USER_STACK_PAGE, stack_frame));

    interrupts::reset_user_syscall_count();
    // SAFETY: parser and loader installed the entry and stack as user-accessible pages.
    unsafe { interrupts::enter_user(image.entry, USER_STACK_TOP) };
    let exited = interrupts::user_syscall_count() == 1;
    reclaim_mappings(&mut mappings);
    exited
}

fn reclaim_mappings(mappings: &mut Vec<UserMapping>) {
    while let Some((virtual_address, expected_frame)) = mappings.pop() {
        // SAFETY: user execution has returned (or loading failed) and this path is serialized.
        if let Ok(frame) = unsafe { virtual_memory::unmap_user_page(virtual_address) }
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
