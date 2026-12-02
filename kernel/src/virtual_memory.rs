//! Minimal low-half identity page tables for the current 4 GiB QEMU target.
use core::{
    arch::asm,
    mem::size_of,
    ptr,
    sync::atomic::{Ordering, compiler_fence},
};

use vibeos_kernel::BootInfo;

use crate::physical_memory::{self, PhysicalMemoryError};

const PAGE_SIZE: usize = 4096;
const LARGE_PAGE_SIZE: u64 = 2 * 1024 * 1024;
const MAPPED_BYTES: u64 = 1 << 32;
const PAGE_PRESENT: u64 = 1;
const PAGE_WRITABLE: u64 = 1 << 1;
const PAGE_SIZE_FLAG: u64 = 1 << 7;
const PAGE_TABLE_FRAMES: usize = 6; // PML4 + PDPT + four page directories.
const ENTRIES_PER_TABLE: usize = 512;

static mut INITIALIZED: bool = false;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VirtualMemoryError {
    InvalidBootInfo,
    UnsupportedAddressRange,
    PhysicalMemory(PhysicalMemoryError),
}

impl From<PhysicalMemoryError> for VirtualMemoryError {
    fn from(value: PhysicalMemoryError) -> Self {
        Self::PhysicalMemory(value)
    }
}

/// Replace the firmware page tables with a writable 0–4 GiB identity map.
///
/// # Safety
/// The physical allocator must be initialized and calls must remain serialized.
/// The current firmware page tables must identity-map the newly allocated page
/// table frames so they can be initialized before CR3 is changed. The caller,
/// stack, kernel image, IDT, TSS, BootInfo, memory map, and framebuffer must fit
/// in the first 4 GiB. All installed page tables remain reserved permanently.
pub unsafe fn initialize(info: *const BootInfo) -> Result<(), VirtualMemoryError> {
    if unsafe { ptr::addr_of!(INITIALIZED).read() } {
        return Err(VirtualMemoryError::InvalidBootInfo);
    }
    // SAFETY: guaranteed by the caller; null is checked before dereferencing.
    let info = unsafe { info.as_ref() }.ok_or(VirtualMemoryError::InvalidBootInfo)?;
    validate_live_ranges(info)?;

    let mut frames = [0u64; PAGE_TABLE_FRAMES];
    let mut allocated = 0;
    while allocated < frames.len() {
        match unsafe { physical_memory::allocate_frame() } {
            Ok(frame) => {
                frames[allocated] = frame;
                allocated += 1;
            }
            Err(error) => {
                for frame in frames[..allocated].iter().copied() {
                    // SAFETY: these frames were just allocated and are not installed.
                    let _ = unsafe { physical_memory::free_frame(frame) };
                }
                return Err(VirtualMemoryError::PhysicalMemory(error));
            }
        }
    }

    for frame in frames {
        // SAFETY: the physical allocator returns aligned conventional RAM below 4 GiB,
        // which the current firmware mapping identity-maps and permits the kernel to write.
        unsafe { ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE) };
    }

    let pml4 = frames[0] as *mut u64;
    let pdpt = frames[1] as *mut u64;
    // SAFETY: all page-table frames are page-aligned and large enough for 512 entries.
    unsafe {
        ptr::write_volatile(pml4, frames[1] | PAGE_PRESENT | PAGE_WRITABLE);
        for directory in 0..4 {
            ptr::write_volatile(
                pdpt.add(directory),
                frames[2 + directory] | PAGE_PRESENT | PAGE_WRITABLE,
            );
            let entries = frames[2 + directory] as *mut u64;
            for entry in 0..ENTRIES_PER_TABLE {
                let physical =
                    (directory as u64 * ENTRIES_PER_TABLE as u64 + entry as u64) * LARGE_PAGE_SIZE;
                ptr::write_volatile(
                    entries.add(entry),
                    physical | PAGE_PRESENT | PAGE_WRITABLE | PAGE_SIZE_FLAG,
                );
            }
        }
    }

    let root = frames[0];
    compiler_fence(Ordering::SeqCst);
    // MOV CR3 activates the new PML4 and invalidates the current TLB context.
    // SAFETY: root is a 4 KiB-aligned physical address of the initialized PML4.
    unsafe { asm!("mov cr3, {root}", root = in(reg) root, options(nostack, preserves_flags)) };
    // SAFETY: initialization is single-core and completes before any other access.
    unsafe { ptr::addr_of_mut!(INITIALIZED).write(true) };
    Ok(())
}

fn validate_live_ranges(info: &BootInfo) -> Result<(), VirtualMemoryError> {
    let info_start = info as *const BootInfo as u64;
    let info_end = info_start
        .checked_add(size_of::<BootInfo>() as u64)
        .ok_or(VirtualMemoryError::UnsupportedAddressRange)?;
    if info_start >= MAPPED_BYTES || info_end > MAPPED_BYTES {
        return Err(VirtualMemoryError::UnsupportedAddressRange);
    }

    let map_start = info.memory_map as u64;
    let map_end = map_start
        .checked_add(info.memory_map_size as u64)
        .ok_or(VirtualMemoryError::UnsupportedAddressRange)?;
    if map_start >= MAPPED_BYTES || map_end > MAPPED_BYTES {
        return Err(VirtualMemoryError::UnsupportedAddressRange);
    }

    let rsp: u64;
    // SAFETY: reading the current stack pointer does not mutate machine state.
    unsafe { asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack, preserves_flags)) };
    if rsp >= MAPPED_BYTES {
        return Err(VirtualMemoryError::UnsupportedAddressRange);
    }

    if info.framebuffer.valid()
        && info
            .framebuffer
            .base
            .checked_add(info.framebuffer.size as u64)
            .is_none_or(|end| end > MAPPED_BYTES)
    {
        return Err(VirtualMemoryError::UnsupportedAddressRange);
    }
    Ok(())
}

/// Return the active PML4 physical address for diagnostics and later VM work.
///
/// # Safety
/// Callers must serialize this read against page-table replacement.
pub unsafe fn current_root() -> Result<u64, VirtualMemoryError> {
    if !unsafe { ptr::addr_of!(INITIALIZED).read() } {
        return Err(VirtualMemoryError::InvalidBootInfo);
    }
    let root: u64;
    // SAFETY: CR3 is readable in ring 0 and the caller guarantees serialization.
    unsafe { asm!("mov {}, cr3", out(reg) root, options(nomem, nostack, preserves_flags)) };
    Ok(root)
}

const _: () = assert!(size_of::<u64>() == 8);
const _: () = assert!(PAGE_TABLE_FRAMES == 2 + 4);
const _: () = assert!(ENTRIES_PER_TABLE * LARGE_PAGE_SIZE as usize == 1 << 30);
