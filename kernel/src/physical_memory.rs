//! Early physical page-frame allocator backed by the UEFI memory map.
use core::{ptr, slice};

use vibeos_kernel::{
    BootInfo, EfiMemoryDescriptor, FrameTable, FrameTableError, parse_efi_memory_descriptor,
};

const PAGE_SIZE: u64 = 4096;
const LOW_MEMORY_RESERVED: u64 = 1 << 20;
const MAX_PHYSICAL_ADDRESS: u64 = 1 << 32;
const FRAME_COUNT: usize = (MAX_PHYSICAL_ADDRESS / PAGE_SIZE) as usize;
const EFI_CONVENTIONAL_MEMORY: u32 = 7;

static mut FRAME_TABLE: FrameTable<FRAME_COUNT> = FrameTable::new();
static mut INITIALIZED: bool = false;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PhysicalMemoryError {
    InvalidBootInfo,
    InvalidMemoryMap,
    AlreadyInitialized,
    OutOfFrames,
    Table(FrameTableError),
}

impl From<FrameTableError> for PhysicalMemoryError {
    fn from(value: FrameTableError) -> Self {
        Self::Table(value)
    }
}

/// Parse the UEFI map and expose conventional pages below 4 GiB for allocation.
///
/// # Safety
/// `info` and its memory map must remain readable and reserved. Call once on
/// the boot CPU before concurrent allocation is possible. Only UEFI
/// conventional memory is marked free; loader, kernel, framebuffer, and all
/// other descriptor types remain reserved.
pub unsafe fn initialize(info: *const BootInfo) -> Result<usize, PhysicalMemoryError> {
    if unsafe { ptr::addr_of!(INITIALIZED).read() } {
        return Err(PhysicalMemoryError::AlreadyInitialized);
    }
    // SAFETY: guaranteed by the caller; null is handled before dereferencing.
    let info = unsafe { info.as_ref() }.ok_or(PhysicalMemoryError::InvalidBootInfo)?;
    if info.memory_map.is_null()
        || info.memory_map_size == 0
        || info.memory_map_size > isize::MAX as usize
        || info.descriptor_size < 40
        || !info.memory_map_size.is_multiple_of(info.descriptor_size)
        || info.descriptor_version == 0
    {
        return Err(PhysicalMemoryError::InvalidMemoryMap);
    }

    // SAFETY: BootInfo promises a live UEFI-owned map buffer of this validated size.
    let memory_map = unsafe { slice::from_raw_parts(info.memory_map, info.memory_map_size) };
    let descriptor_count = info.memory_map_size / info.descriptor_size;
    // SAFETY: initialization runs once on the boot CPU before allocation or interrupts.
    let table = unsafe { &mut *ptr::addr_of_mut!(FRAME_TABLE) };
    table.reset();

    for index in 0..descriptor_count {
        let descriptor = parse_efi_memory_descriptor(memory_map, info.descriptor_size, index)
            .ok_or(PhysicalMemoryError::InvalidMemoryMap)?;
        if descriptor.memory_type != EFI_CONVENTIONAL_MEMORY {
            continue;
        }
        mark_descriptor_available(table, descriptor)?;
    }

    let free_count = table.free_count();
    // SAFETY: single-core initialization is complete before callers can allocate.
    unsafe { ptr::addr_of_mut!(INITIALIZED).write(true) };
    Ok(free_count)
}

fn mark_descriptor_available(
    table: &mut FrameTable<FRAME_COUNT>,
    descriptor: EfiMemoryDescriptor,
) -> Result<(), PhysicalMemoryError> {
    if !descriptor.physical_start.is_multiple_of(PAGE_SIZE) {
        return Err(PhysicalMemoryError::InvalidMemoryMap);
    }
    let byte_size = descriptor
        .number_of_pages
        .checked_mul(PAGE_SIZE)
        .ok_or(PhysicalMemoryError::InvalidMemoryMap)?;
    let end = descriptor
        .physical_start
        .checked_add(byte_size)
        .ok_or(PhysicalMemoryError::InvalidMemoryMap)?;
    // Keep the real-mode interrupt vectors and BIOS data area below 1 MiB reserved,
    // even if firmware describes any part of that range as conventional memory.
    let start_frame = (descriptor.physical_start / PAGE_SIZE).max(LOW_MEMORY_RESERVED / PAGE_SIZE);
    let end_frame = (end.min(MAX_PHYSICAL_ADDRESS) / PAGE_SIZE).min(FRAME_COUNT as u64);
    if start_frame >= FRAME_COUNT as u64 || end_frame <= start_frame {
        return Ok(());
    }
    table.mark_available(start_frame as usize, (end_frame - start_frame) as usize)?;
    Ok(())
}

/// Allocate one physical 4 KiB frame.
///
/// # Safety
/// Callers must serialize this operation against every other allocator call.
/// The returned physical address is below 4 GiB and is not mapped by this
/// allocator; the current kernel relies on the firmware identity mapping.
pub unsafe fn allocate_frame() -> Result<u64, PhysicalMemoryError> {
    if !unsafe { ptr::addr_of!(INITIALIZED).read() } {
        return Err(PhysicalMemoryError::InvalidMemoryMap);
    }
    // SAFETY: caller serializes access to the allocator state.
    let table = unsafe { &mut *ptr::addr_of_mut!(FRAME_TABLE) };
    let frame = table.allocate().ok_or(PhysicalMemoryError::OutOfFrames)?;
    Ok((frame as u64) * PAGE_SIZE)
}

/// Allocate a physically contiguous run of 4 KiB frames and return its base.
///
/// # Safety
/// Callers must serialize this operation against every other allocator call.
pub unsafe fn allocate_contiguous_frames(count: usize) -> Result<u64, PhysicalMemoryError> {
    if !unsafe { ptr::addr_of!(INITIALIZED).read() } {
        return Err(PhysicalMemoryError::InvalidMemoryMap);
    }
    // SAFETY: caller serializes access to the allocator state.
    let table = unsafe { &mut *ptr::addr_of_mut!(FRAME_TABLE) };
    let first = table
        .allocate_contiguous(count)
        .ok_or(PhysicalMemoryError::OutOfFrames)?;
    Ok((first as u64) * PAGE_SIZE)
}

/// Return a previously allocated physical frame to the allocator.
///
/// # Safety
/// Callers must serialize this operation and ensure no user of the frame
/// remains. Only addresses previously returned by `allocate_frame` are valid.
pub unsafe fn free_frame(address: u64) -> Result<(), PhysicalMemoryError> {
    if !unsafe { ptr::addr_of!(INITIALIZED).read() } || !address.is_multiple_of(PAGE_SIZE) {
        return Err(PhysicalMemoryError::InvalidMemoryMap);
    }
    let index =
        usize::try_from(address / PAGE_SIZE).map_err(|_| PhysicalMemoryError::InvalidMemoryMap)?;
    // SAFETY: caller serializes access to the allocator state.
    let table = unsafe { &mut *ptr::addr_of_mut!(FRAME_TABLE) };
    table.release(index)?;
    Ok(())
}

/// Return the number of currently free frames.
///
/// # Safety
/// Callers must serialize this read against every allocator mutation.
pub unsafe fn free_frame_count() -> Result<usize, PhysicalMemoryError> {
    if !unsafe { ptr::addr_of!(INITIALIZED).read() } {
        return Err(PhysicalMemoryError::InvalidMemoryMap);
    }
    // SAFETY: caller serializes access to the allocator state.
    let table = unsafe { &*ptr::addr_of!(FRAME_TABLE) };
    Ok(table.free_count())
}
