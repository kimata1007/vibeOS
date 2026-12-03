//! Minimal low-half identity page tables for the current 4 GiB QEMU target.
use alloc::vec::Vec;
use core::{
    arch::asm,
    mem::size_of,
    ptr,
    sync::atomic::{Ordering, compiler_fence},
};

use crate::physical_memory::{self, PhysicalMemoryError};
use vibeos_kernel::{BootInfo, page_table::split_large_page_entry, syscall::validate_user_range};

const PAGE_SIZE: usize = 4096;
const LARGE_PAGE_SIZE: u64 = 2 * 1024 * 1024;
const MAPPED_BYTES: u64 = 1 << 32;
const PAGE_PRESENT: u64 = 1;
const PAGE_WRITABLE: u64 = 1 << 1;
const PAGE_USER: u64 = 1 << 2;
const PAGE_SIZE_FLAG: u64 = 1 << 7;
const PAGE_ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;
const PAGE_TABLE_FRAMES: usize = 6; // PML4 + PDPT + four page directories.
const ENTRIES_PER_TABLE: usize = 512;

static mut INITIALIZED: bool = false;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VirtualMemoryError {
    InvalidBootInfo,
    UnsupportedAddressRange,
    InvalidPageTable,
    InvalidUserRange,
    PhysicalMemory(PhysicalMemoryError),
}

/// Page-table pages privately owned by one user address space.
pub struct UserAddressSpace {
    root: u64,
    owned_table_frames: Vec<u64>,
}

impl UserAddressSpace {
    pub fn root(&self) -> u64 {
        self.root
    }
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

/// Clone the kernel root and make the 1–2 GiB page-table path private.
///
/// This is the reserved low-half region containing the current ELF image and
/// stack. Other low-half kernel mappings remain shared and supervisor-only.
///
/// # Safety
/// The physical allocator and current identity map must be initialized. Calls
/// must be serialized, and no other CPU may use or modify the returned root.
pub unsafe fn create_user_address_space() -> Result<UserAddressSpace, VirtualMemoryError> {
    const USER_PDPT_INDEX: usize = 1;
    let kernel_root = unsafe { current_root()? } & PAGE_ADDRESS_MASK;
    let mut owned = Vec::new();

    let result = (|| {
        // Copy PML4 and PDPT, then privately copy the page directory for 1–2 GiB.
        let new_root = allocate_table(&mut owned)?;
        let new_pdpt = allocate_table(&mut owned)?;
        let new_directory = allocate_table(&mut owned)?;
        unsafe {
            ptr::copy_nonoverlapping(
                kernel_root as *const u64,
                new_root as *mut u64,
                ENTRIES_PER_TABLE,
            );
            let root_entries = new_root as *mut u64;
            let old_pml4_entry = ptr::read_volatile(root_entries);
            if old_pml4_entry & PAGE_PRESENT == 0 {
                return Err(VirtualMemoryError::InvalidPageTable);
            }
            ptr::copy_nonoverlapping(
                (old_pml4_entry & PAGE_ADDRESS_MASK) as *const u64,
                new_pdpt as *mut u64,
                ENTRIES_PER_TABLE,
            );
            let pdpt_entries = new_pdpt as *mut u64;
            let old_pdpt_entry = ptr::read_volatile(pdpt_entries.add(USER_PDPT_INDEX));
            if old_pdpt_entry & PAGE_PRESENT == 0 || old_pdpt_entry & PAGE_SIZE_FLAG != 0 {
                return Err(VirtualMemoryError::InvalidPageTable);
            }
            ptr::copy_nonoverlapping(
                (old_pdpt_entry & PAGE_ADDRESS_MASK) as *const u64,
                new_directory as *mut u64,
                ENTRIES_PER_TABLE,
            );

            let directory = new_directory as *mut u64;
            for pd_index in 0..ENTRIES_PER_TABLE {
                let entry = ptr::read_volatile(directory.add(pd_index));
                if entry & PAGE_PRESENT == 0 || entry & PAGE_SIZE_FLAG != 0 {
                    continue;
                }
                let private_table = allocate_table(&mut owned)?;
                let old_table = (entry & PAGE_ADDRESS_MASK) as *const u64;
                let leaves = private_table as *mut u64;
                for pt_index in 0..ENTRIES_PER_TABLE {
                    let va = (1u64 << 30) | ((pd_index as u64) << 21) | ((pt_index as u64) << 12);
                    let old_leaf = ptr::read_volatile(old_table.add(pt_index));
                    if old_leaf & PAGE_PRESENT != 0 {
                        // The kernel identity map is the only mapping copied here.
                        // Rebuild it as supervisor writable identity leaves so no
                        // previous user mapping or user permission can leak in.
                        ptr::write_volatile(
                            leaves.add(pt_index),
                            va | PAGE_PRESENT | PAGE_WRITABLE,
                        );
                    }
                }
                ptr::write_volatile(
                    directory.add(pd_index),
                    private_table | PAGE_PRESENT | PAGE_WRITABLE,
                );
            }
            ptr::write_volatile(
                root_entries,
                new_pdpt | (old_pml4_entry & !PAGE_ADDRESS_MASK),
            );
            ptr::write_volatile(
                pdpt_entries.add(USER_PDPT_INDEX),
                new_directory | (old_pdpt_entry & !PAGE_ADDRESS_MASK),
            );
        }
        compiler_fence(Ordering::SeqCst);
        Ok(new_root)
    })();

    match result {
        Ok(root) => Ok(UserAddressSpace {
            root,
            owned_table_frames: owned,
        }),
        Err(error) => {
            for frame in owned.into_iter().rev() {
                // SAFETY: failed construction never activated or published this root.
                let _ = unsafe { physical_memory::free_frame(frame) };
            }
            Err(error)
        }
    }
}

/// Release the page-table frames owned by an inactive user address space.
///
/// # Safety
/// The address space must not be active on any CPU and all user mappings must
/// have been removed or their data frames otherwise reclaimed by the caller.
pub unsafe fn destroy_user_address_space(
    mut address_space: UserAddressSpace,
) -> Result<(), VirtualMemoryError> {
    let active = unsafe { current_root()? } & PAGE_ADDRESS_MASK;
    if active == address_space.root {
        return Err(VirtualMemoryError::InvalidPageTable);
    }
    for frame in address_space.owned_table_frames.drain(..).rev() {
        // SAFETY: ownership was recorded at allocation and root is inactive.
        unsafe { physical_memory::free_frame(frame)? };
    }
    Ok(())
}

/// Switch CR3 to a page-table root allocated below 4 GiB.
///
/// # Safety
/// `root` must name a valid PML4 whose active mappings keep the current kernel,
/// stack, IDT, and all data used by the caller mapped supervisor-accessibly.
/// Calls must be serialized on this single-core implementation.
pub unsafe fn activate_root(root: u64) -> Result<u64, VirtualMemoryError> {
    if root >= MAPPED_BYTES || !root.is_multiple_of(PAGE_SIZE as u64) {
        return Err(VirtualMemoryError::UnsupportedAddressRange);
    }
    let previous = unsafe { current_root()? } & PAGE_ADDRESS_MASK;
    compiler_fence(Ordering::SeqCst);
    // SAFETY: caller guarantees that root is an initialized valid page table.
    unsafe { asm!("mov cr3, {root}", root = in(reg) root, options(nostack, preserves_flags)) };
    Ok(previous)
}

fn allocate_table(owned: &mut Vec<u64>) -> Result<u64, VirtualMemoryError> {
    let frame = unsafe { physical_memory::allocate_frame()? };
    // SAFETY: freshly allocated, aligned frame below 4 GiB, identity mapped.
    unsafe { ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE) };
    owned.push(frame);
    Ok(frame)
}

/// Map a caller-owned physical page at a user-accessible virtual address.
///
/// If the address is inside an existing 2 MiB identity mapping, that mapping is
/// split into supervisor-only 4 KiB leaves before the requested leaf is marked
/// user accessible. Other pages keep their supervisor permission.
///
/// # Safety
/// The caller must serialize page-table changes, own and reserve the physical
/// frame, reserve the virtual address, and keep the frame alive while mapped.
/// Both addresses must be page-aligned and below 4 GiB. The caller is
/// responsible for installing only pages that may be exposed to user code.
pub unsafe fn map_user_page(
    virtual_address: u64,
    physical_address: u64,
    writable: bool,
) -> Result<(), VirtualMemoryError> {
    let root = unsafe { current_root()? } & PAGE_ADDRESS_MASK;
    unsafe { map_user_page_in_root(root, virtual_address, physical_address, writable) }
}

/// Map a page into the specified address space.
///
/// # Safety
/// The root must be a valid, privately mutable address space; the caller owns
/// the physical frame and reserves the virtual address. Calls are serialized.
pub unsafe fn map_user_page_in_root(
    root: u64,
    virtual_address: u64,
    physical_address: u64,
    writable: bool,
) -> Result<(), VirtualMemoryError> {
    const PAGE_SIZE: u64 = 4096;
    if virtual_address >= MAPPED_BYTES
        || physical_address >= MAPPED_BYTES
        || !virtual_address.is_multiple_of(PAGE_SIZE)
        || !physical_address.is_multiple_of(PAGE_SIZE)
    {
        return Err(VirtualMemoryError::UnsupportedAddressRange);
    }
    if !unsafe { ptr::addr_of!(INITIALIZED).read() } {
        return Err(VirtualMemoryError::InvalidBootInfo);
    }

    if root >= MAPPED_BYTES || !root.is_multiple_of(PAGE_SIZE) {
        return Err(VirtualMemoryError::UnsupportedAddressRange);
    }
    // SAFETY: caller guarantees this initialized root and all table frames are identity mapped.
    let pml4 = root as *mut u64;
    let pml4_index = ((virtual_address >> 39) & 0x1ff) as usize;
    let pdpt_index = ((virtual_address >> 30) & 0x1ff) as usize;
    let pd_index = ((virtual_address >> 21) & 0x1ff) as usize;
    let pt_index = ((virtual_address >> 12) & 0x1ff) as usize;

    // SAFETY: the root is the active 4 KiB-aligned PML4 and the index is bounded.
    let pml4_entry = unsafe { ptr::read_volatile(pml4.add(pml4_index)) };
    if pml4_entry & PAGE_PRESENT == 0 {
        return Err(VirtualMemoryError::InvalidPageTable);
    }
    let pdpt = (pml4_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present PML4 entry points to a resident page-table frame.
    let pdpt_entry = unsafe { ptr::read_volatile(pdpt.add(pdpt_index)) };
    if pdpt_entry & PAGE_PRESENT == 0 {
        return Err(VirtualMemoryError::InvalidPageTable);
    }
    let directory = (pdpt_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present PDPT entry points to a resident page-directory frame.
    let directory_entry = unsafe { ptr::read_volatile(directory.add(pd_index)) };
    if directory_entry & PAGE_PRESENT == 0 {
        return Err(VirtualMemoryError::InvalidPageTable);
    }

    let table = if directory_entry & PAGE_SIZE_FLAG != 0 {
        let frame = unsafe { physical_memory::allocate_frame()? };
        // SAFETY: the frame is newly allocated, aligned, and identity mapped.
        unsafe { ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE as usize) };
        let entries = frame as *mut u64;
        for index in 0..ENTRIES_PER_TABLE {
            let Some(entry) = split_large_page_entry(directory_entry, index) else {
                // SAFETY: the new table is not installed if its source is invalid.
                let _ = unsafe { physical_memory::free_frame(frame) };
                return Err(VirtualMemoryError::InvalidPageTable);
            };
            // SAFETY: index is bounded to the 512 entries of this allocated table.
            unsafe { ptr::write_volatile(entries.add(index), entry) };
        }
        compiler_fence(Ordering::SeqCst);
        // SAFETY: the new table is complete before publishing its PDE.
        unsafe {
            ptr::write_volatile(
                directory.add(pd_index),
                frame | PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER,
            )
        };
        entries
    } else {
        (directory_entry & PAGE_ADDRESS_MASK) as *mut u64
    };

    // SAFETY: the present PDE points to a resident page table and the index is bounded.
    let old_leaf = unsafe { ptr::read_volatile(table.add(pt_index)) };
    if old_leaf & PAGE_PRESENT == 0 {
        return Err(VirtualMemoryError::InvalidPageTable);
    }
    let mut leaf = (physical_address & PAGE_ADDRESS_MASK) | PAGE_PRESENT | PAGE_USER;
    if writable {
        leaf |= PAGE_WRITABLE;
    }
    // SAFETY: the caller reserved this user virtual address and owns the physical frame.
    unsafe { ptr::write_volatile(table.add(pt_index), leaf) };
    // User permission is enabled only along this page's path; sibling PTEs remain supervisor-only.
    // SAFETY: all three table entries are active and resident.
    unsafe {
        ptr::write_volatile(pml4.add(pml4_index), pml4_entry | PAGE_USER);
        ptr::write_volatile(pdpt.add(pdpt_index), pdpt_entry | PAGE_USER);
        let current_directory_entry = ptr::read_volatile(directory.add(pd_index));
        ptr::write_volatile(directory.add(pd_index), current_directory_entry | PAGE_USER);
    }
    // SAFETY: this invalidates the changed leaf translation on the current CPU.
    if (unsafe { current_root()? } & PAGE_ADDRESS_MASK) == root {
        // SAFETY: this invalidates the changed leaf translation on the current CPU.
        unsafe { asm!("invlpg [{}]", in(reg) virtual_address, options(nostack, preserves_flags)) };
    }
    Ok(())
}

/// Map a page and retain ownership of any page table allocated while splitting
/// a large-page entry in this address space.
///
/// # Safety
/// Same mapping requirements as [`map_user_page_in_root`]; `address_space`
/// must be inactive or otherwise exclusively owned by the caller.
pub unsafe fn map_user_page_in_space(
    address_space: &mut UserAddressSpace,
    virtual_address: u64,
    physical_address: u64,
    writable: bool,
) -> Result<(), VirtualMemoryError> {
    // Reserve a potentially required split table in the address-space owner
    // before the generic mapper publishes its PDE.
    let pdpt_index = ((virtual_address >> 30) & 0x1ff) as usize;
    let pd_index = ((virtual_address >> 21) & 0x1ff) as usize;
    let root_entries = address_space.root as *mut u64;
    // SAFETY: root and indices are bounded; frames are identity mapped.
    let pml4_entry = unsafe { ptr::read_volatile(root_entries) };
    if pml4_entry & PAGE_PRESENT == 0 {
        return Err(VirtualMemoryError::InvalidPageTable);
    }
    let pdpt = (pml4_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: present PML4 entry points to a resident PDPT.
    let pdpt_entry = unsafe { ptr::read_volatile(pdpt.add(pdpt_index)) };
    if pdpt_entry & PAGE_PRESENT == 0 {
        return Err(VirtualMemoryError::InvalidPageTable);
    }
    let directory = (pdpt_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: present PDPT entry points to a resident page directory.
    let directory_entry = unsafe { ptr::read_volatile(directory.add(pd_index)) };
    if directory_entry & PAGE_PRESENT != 0 && directory_entry & PAGE_SIZE_FLAG != 0 {
        let frame = allocate_table(&mut address_space.owned_table_frames)?;
        let entries = frame as *mut u64;
        for index in 0..ENTRIES_PER_TABLE {
            let Some(entry) = split_large_page_entry(directory_entry, index) else {
                return Err(VirtualMemoryError::InvalidPageTable);
            };
            // SAFETY: allocated page table has 512 entries.
            unsafe { ptr::write_volatile(entries.add(index), entry & !PAGE_USER) };
        }
        compiler_fence(Ordering::SeqCst);
        // SAFETY: complete private table replaces this address space's large PDE.
        unsafe {
            ptr::write_volatile(
                directory.add(pd_index),
                frame | PAGE_PRESENT | PAGE_WRITABLE,
            )
        };
    }
    unsafe {
        map_user_page_in_root(
            address_space.root,
            virtual_address,
            physical_address,
            writable,
        )
    }
}

/// Restore the supervisor identity leaf in an arbitrary address space.
///
/// # Safety
/// The root must be valid and privately mutable. The page must no longer be
/// executing or accessed by user code; calls must be serialized.
pub unsafe fn unmap_user_page_in_root(
    root: u64,
    virtual_address: u64,
) -> Result<u64, VirtualMemoryError> {
    if virtual_address >= MAPPED_BYTES || !virtual_address.is_multiple_of(PAGE_SIZE as u64) {
        return Err(VirtualMemoryError::UnsupportedAddressRange);
    }
    if !unsafe { ptr::addr_of!(INITIALIZED).read() } {
        return Err(VirtualMemoryError::InvalidBootInfo);
    }

    if root >= MAPPED_BYTES || !root.is_multiple_of(PAGE_SIZE as u64) {
        return Err(VirtualMemoryError::UnsupportedAddressRange);
    }
    // SAFETY: caller guarantees this initialized root and all table frames are identity mapped.
    let pml4 = root as *mut u64;
    let pml4_index = ((virtual_address >> 39) & 0x1ff) as usize;
    let pdpt_index = ((virtual_address >> 30) & 0x1ff) as usize;
    let pd_index = ((virtual_address >> 21) & 0x1ff) as usize;
    let pt_index = ((virtual_address >> 12) & 0x1ff) as usize;

    // SAFETY: indices are bounded and each present entry points to a resident table.
    let pml4_entry = unsafe { ptr::read_volatile(pml4.add(pml4_index)) };
    if pml4_entry & PAGE_PRESENT == 0 {
        return Err(VirtualMemoryError::InvalidPageTable);
    }
    let pdpt = (pml4_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present PML4 entry points to a page-directory-pointer table.
    let pdpt_entry = unsafe { ptr::read_volatile(pdpt.add(pdpt_index)) };
    if pdpt_entry & PAGE_PRESENT == 0 {
        return Err(VirtualMemoryError::InvalidPageTable);
    }
    let directory = (pdpt_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present PDPT entry points to a page directory.
    let directory_entry = unsafe { ptr::read_volatile(directory.add(pd_index)) };
    if directory_entry & PAGE_PRESENT == 0 || directory_entry & PAGE_SIZE_FLAG != 0 {
        return Err(VirtualMemoryError::InvalidPageTable);
    }
    let table = (directory_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present PDE points to a resident page table.
    let leaf = unsafe { ptr::read_volatile(table.add(pt_index)) };
    if leaf & (PAGE_PRESENT | PAGE_USER) != (PAGE_PRESENT | PAGE_USER) {
        return Err(VirtualMemoryError::InvalidPageTable);
    }

    let mapped_frame = leaf & PAGE_ADDRESS_MASK;
    let identity_entry = virtual_address | PAGE_PRESENT | PAGE_WRITABLE;
    // SAFETY: restore the original supervisor writable identity mapping.
    unsafe { ptr::write_volatile(table.add(pt_index), identity_entry) };
    if (unsafe { current_root()? } & PAGE_ADDRESS_MASK) == root {
        // SAFETY: invalidate the stale translation for this page on the current CPU.
        unsafe { asm!("invlpg [{}]", in(reg) virtual_address, options(nostack, preserves_flags)) };
    }
    Ok(mapped_frame)
}

/// Copy bytes from user memory after checking the complete mapping path and range.
///
/// # Safety
/// Call with interrupts disabled on this single-core implementation so another
/// execution context cannot unmap the verified pages before they are copied.
pub unsafe fn copy_from_user(
    source: u64,
    destination: &mut [u8],
) -> Result<(), VirtualMemoryError> {
    if destination.is_empty() {
        return Ok(());
    }
    validate_user_range(source, destination.len())
        .map_err(|_| VirtualMemoryError::InvalidUserRange)?;
    let end = source
        .checked_add(destination.len() as u64)
        .ok_or(VirtualMemoryError::InvalidUserRange)?;
    let mut page_address = source & !((PAGE_SIZE as u64) - 1);
    let last_page = (end - 1) & !((PAGE_SIZE as u64) - 1);
    loop {
        // SAFETY: helper bounds table indices and verifies present user-accessible entries.
        if !unsafe { is_user_page_mapped(page_address)? } {
            return Err(VirtualMemoryError::InvalidUserRange);
        }
        if page_address == last_page {
            break;
        }
        page_address = page_address
            .checked_add(PAGE_SIZE as u64)
            .ok_or(VirtualMemoryError::InvalidUserRange)?;
    }

    // SAFETY: every page touched was verified present and user accessible; caller prevents
    // concurrent unmapping while IF is clear.
    unsafe {
        ptr::copy_nonoverlapping(
            source as *const u8,
            destination.as_mut_ptr(),
            destination.len(),
        )
    };
    Ok(())
}

/// Copy bytes to user memory only when every touched page is user-writable.
///
/// # Safety
/// Call with interrupts disabled on this single-core implementation so another
/// execution context cannot unmap the verified pages before they are copied.
pub unsafe fn copy_to_user(destination: u64, source: &[u8]) -> Result<(), VirtualMemoryError> {
    validate_user_write_range(destination, source.len())?;
    if source.is_empty() {
        return Ok(());
    }

    // SAFETY: every destination page was verified user-writable; caller prevents
    // concurrent unmapping while IF is clear and source is kernel-owned.
    unsafe { ptr::copy_nonoverlapping(source.as_ptr(), destination as *mut u8, source.len()) };
    Ok(())
}

/// Validate a destination range before consuming input intended for user memory.
pub fn validate_user_write_range(
    destination: u64,
    length: usize,
) -> Result<(), VirtualMemoryError> {
    if length == 0 {
        return Ok(());
    }
    validate_user_range(destination, length).map_err(|_| VirtualMemoryError::InvalidUserRange)?;
    let end = destination
        .checked_add(length as u64)
        .ok_or(VirtualMemoryError::InvalidUserRange)?;
    let mut page_address = destination & !((PAGE_SIZE as u64) - 1);
    let last_page = (end - 1) & !((PAGE_SIZE as u64) - 1);
    loop {
        // SAFETY: helper bounds table indices and verifies user-writable entries.
        if !unsafe { is_user_page_writable(page_address)? } {
            return Err(VirtualMemoryError::InvalidUserRange);
        }
        if page_address == last_page {
            break;
        }
        page_address = page_address
            .checked_add(PAGE_SIZE as u64)
            .ok_or(VirtualMemoryError::InvalidUserRange)?;
    }
    Ok(())
}

/// Verify the active address space grants user write permission to this page.
unsafe fn is_user_page_writable(virtual_address: u64) -> Result<bool, VirtualMemoryError> {
    if virtual_address >= MAPPED_BYTES
        || !virtual_address.is_multiple_of(PAGE_SIZE as u64)
        || !unsafe { ptr::addr_of!(INITIALIZED).read() }
    {
        return Ok(false);
    }
    // SAFETY: active page tables reside in the identity map and indices are bounded.
    let root = unsafe { current_root()? } & PAGE_ADDRESS_MASK;
    let pml4 = root as *mut u64;
    let pml4_index = ((virtual_address >> 39) & 0x1ff) as usize;
    let pdpt_index = ((virtual_address >> 30) & 0x1ff) as usize;
    let pd_index = ((virtual_address >> 21) & 0x1ff) as usize;
    let pt_index = ((virtual_address >> 12) & 0x1ff) as usize;

    // SAFETY: index is bounded and the present entry points to a resident table.
    let pml4_entry = unsafe { ptr::read_volatile(pml4.add(pml4_index)) };
    if pml4_entry & (PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER)
        != (PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER)
    {
        return Ok(false);
    }
    let pdpt = (pml4_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present user PML4 entry points to a resident PDPT.
    let pdpt_entry = unsafe { ptr::read_volatile(pdpt.add(pdpt_index)) };
    if pdpt_entry & (PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER)
        != (PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER)
    {
        return Ok(false);
    }
    let directory = (pdpt_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present user PDPT entry points to a resident page directory.
    let directory_entry = unsafe { ptr::read_volatile(directory.add(pd_index)) };
    if directory_entry & (PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER)
        != (PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER)
        || directory_entry & PAGE_SIZE_FLAG != 0
    {
        return Ok(false);
    }
    let table = (directory_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present PDE points to a resident page table.
    let leaf = unsafe { ptr::read_volatile(table.add(pt_index)) };
    Ok(leaf & (PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER)
        == (PAGE_PRESENT | PAGE_WRITABLE | PAGE_USER))
}

unsafe fn is_user_page_mapped(virtual_address: u64) -> Result<bool, VirtualMemoryError> {
    if virtual_address >= MAPPED_BYTES
        || !virtual_address.is_multiple_of(PAGE_SIZE as u64)
        || !unsafe { ptr::addr_of!(INITIALIZED).read() }
    {
        return Ok(false);
    }
    // SAFETY: active page tables reside in the identity map and indices are bounded.
    let root = unsafe { current_root()? } & PAGE_ADDRESS_MASK;
    let pml4 = root as *mut u64;
    let pml4_index = ((virtual_address >> 39) & 0x1ff) as usize;
    let pdpt_index = ((virtual_address >> 30) & 0x1ff) as usize;
    let pd_index = ((virtual_address >> 21) & 0x1ff) as usize;
    let pt_index = ((virtual_address >> 12) & 0x1ff) as usize;

    // SAFETY: index is bounded and a present entry points to an identity-mapped table.
    let pml4_entry = unsafe { ptr::read_volatile(pml4.add(pml4_index)) };
    if pml4_entry & (PAGE_PRESENT | PAGE_USER) != (PAGE_PRESENT | PAGE_USER) {
        return Ok(false);
    }
    let pdpt = (pml4_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present user PML4 entry points to a resident PDPT.
    let pdpt_entry = unsafe { ptr::read_volatile(pdpt.add(pdpt_index)) };
    if pdpt_entry & (PAGE_PRESENT | PAGE_USER) != (PAGE_PRESENT | PAGE_USER) {
        return Ok(false);
    }
    let directory = (pdpt_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present user PDPT entry points to a resident page directory.
    let directory_entry = unsafe { ptr::read_volatile(directory.add(pd_index)) };
    if directory_entry & (PAGE_PRESENT | PAGE_USER) != (PAGE_PRESENT | PAGE_USER)
        || directory_entry & PAGE_SIZE_FLAG != 0
    {
        return Ok(false);
    }
    let table = (directory_entry & PAGE_ADDRESS_MASK) as *mut u64;
    // SAFETY: the present PDE points to a resident page table.
    let leaf = unsafe { ptr::read_volatile(table.add(pt_index)) };
    Ok(leaf & (PAGE_PRESENT | PAGE_USER) == (PAGE_PRESENT | PAGE_USER))
}

const _: () = assert!(size_of::<u64>() == 8);
const _: () = assert!(PAGE_TABLE_FRAMES == 2 + 4);
const _: () = assert!(ENTRIES_PER_TABLE * LARGE_PAGE_SIZE as usize == 1 << 30);
