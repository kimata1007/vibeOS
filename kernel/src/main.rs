#![no_std]
#![no_main]

extern crate alloc;

use alloc::{boxed::Box, vec::Vec};
use core::{arch::global_asm, panic::PanicInfo};
use vibeos_kernel::desktop::{DesktopAction, DesktopState};

mod ahci;
mod framebuffer;
mod gdt;
mod input_events;
mod interrupts;
mod keyboard;
mod logger;
mod mouse;
mod pci;
mod physical_memory;
mod pic;
mod tasking;
mod timer;
mod user_loader;
mod virtual_memory;

const KERNEL_HEAP_SIZE: usize = 1024 * 1024;

#[global_allocator]
static KERNEL_HEAP: vibeos_kernel::LockedHeap = vibeos_kernel::LockedHeap::new();

global_asm!(
    ".section .bss.stack,\"aw\",@nobits",
    ".balign 16",
    "stack_bottom:",
    ".skip 65536",
    ".global kernel_stack_top",
    "kernel_stack_top:",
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
    // SAFETY: this runs once on the boot CPU before interrupts are enabled.
    unsafe { gdt::initialize() };
    // SAFETY: GDT/TSS are live, and IDT is installed before interrupts are enabled.
    unsafe { interrupts::initialize() };
    // SAFETY: boot is single-core with IF cleared and PIC I/O ports are kernel-owned.
    match unsafe { pic::initialize() } {
        Ok(()) => logger::info(format_args!("Legacy PIC remapped and masked")),
        Err(error) => logger::error(format_args!("PIC initialization failed: {error:?}")),
    }
    // SAFETY: IDT and PIC are initialized; this uses a software IRQ with IF still clear.
    if unsafe { interrupts::dispatch_smoke_test() } {
        logger::info(format_args!("IRQ entry/return path verified"));
    } else {
        logger::error(format_args!("IRQ entry/return path failed"));
    }
    logger::info(format_args!("GDT, TSS, and IDT loaded"));

    if !info.is_null() {
        // SAFETY: BootInfo and its UEFI memory map remain reserved and mapped.
        match unsafe { physical_memory::initialize(info) } {
            Ok(frames) => {
                logger::info(format_args!("Physical frames available: {frames}"));
                // SAFETY: this single-core boot path is the only allocator user so far.
                match unsafe { physical_memory::allocate_frame() } {
                    Ok(frame) => {
                        logger::info(format_args!("Allocated physical frame: {frame:#x}"));
                        // SAFETY: the just-allocated frame has no other users.
                        if let Err(error) = unsafe { physical_memory::free_frame(frame) } {
                            logger::error(format_args!("Physical frame release failed: {error:?}"));
                        }
                    }
                    Err(error) => {
                        logger::error(format_args!("Physical frame allocation failed: {error:?}"))
                    }
                }
                // SAFETY: same single-core boot context; no concurrent allocator access exists.
                if let Ok(available) = unsafe { physical_memory::free_frame_count() } {
                    logger::info(format_args!(
                        "Physical frames after smoke check: {available}"
                    ));
                }
                // SAFETY: the conventional-memory allocator is ready and still single-core.
                match unsafe { virtual_memory::initialize(info) } {
                    Ok(()) => {
                        logger::info(format_args!("Identity-mapped first 4 GiB"));
                        if user_page_mapping_smoke_test() {
                            logger::info(format_args!(
                                "4 KiB user mapping isolated from supervisor pages"
                            ));
                        } else {
                            logger::error(format_args!(
                                "4 KiB user page mapping smoke test failed"
                            ));
                        }
                        // SAFETY: VM initialization completed and CR3 is stable during boot.
                        if let Ok(root) = unsafe { virtual_memory::current_root() } {
                            logger::info(format_args!("Active PML4 at {root:#x}"));
                        }
                        match unsafe {
                            physical_memory::allocate_contiguous_frames(KERNEL_HEAP_SIZE / 4096)
                        } {
                            Ok(heap_start) => {
                                // SAFETY: the contiguous frames are identity-mapped and reserved
                                // exclusively for the global heap for the rest of kernel lifetime.
                                match unsafe {
                                    KERNEL_HEAP.initialize(heap_start as *mut u8, KERNEL_HEAP_SIZE)
                                } {
                                    Ok(()) => {
                                        logger::info(format_args!(
                                            "Kernel heap initialized at {heap_start:#x} ({KERNEL_HEAP_SIZE} bytes)"
                                        ));
                                        let mut values = Vec::with_capacity(8);
                                        values.extend(1u64..=8);
                                        let total = Box::new(values.iter().sum::<u64>());
                                        logger::info(format_args!(
                                            "Heap allocation smoke check: {total}"
                                        ));
                                        drop(total);
                                        drop(values);
                                    }
                                    Err(error) => logger::error(format_args!(
                                        "Kernel heap initialization failed: {error:?}"
                                    )),
                                }
                            }
                            Err(error) => logger::error(format_args!(
                                "Kernel heap backing allocation failed: {error:?}"
                            )),
                        }
                    }
                    Err(error) => logger::error(format_args!(
                        "Virtual memory initialization failed: {error:?}"
                    )),
                }
            }
            Err(error) => logger::error(format_args!(
                "Physical memory initialization failed: {error:?}"
            )),
        }
    }

    // SAFETY: IDT and PIC are installed, and maskable CPU interrupts remain off.
    match unsafe { keyboard::initialize() } {
        Ok(()) => logger::info(format_args!("PS/2 keyboard initialized on IRQ1")),
        Err(error) => logger::error(format_args!(
            "PS/2 keyboard initialization failed: {error:?}"
        )),
    }

    // SAFETY: IDT and PIC are installed, and CPU interrupts remain disabled.
    match unsafe { mouse::initialize() } {
        Ok(()) => logger::info(format_args!("PS/2 mouse initialized on IRQ12")),
        Err(error) => logger::error(format_args!("PS/2 mouse initialization failed: {error:?}")),
    }

    // SAFETY: heap/page tables are initialized; no user or kernel tasks are active yet.
    if unsafe { tasking::context_switch_smoke_test() } {
        logger::info(format_args!("Cooperative task context switching verified"));
    } else {
        logger::error(format_args!(
            "Cooperative task context switching smoke test failed"
        ));
    }

    // Enable keyboard and timer IRQs before loading user programs so SYS_READ can
    // observe PS/2 input while ring 3 is running.
    // SAFETY: the IDT and PIC are active, the kernel owns the PIT ports, and
    // initialization completes before CPU interrupts are enabled.
    match unsafe { timer::initialize(100) } {
        Ok(()) => {
            let stop_tick = timer::ticks() + 10;
            // SAFETY: PIT callbacks are registered and IF remains clear during scheduler setup.
            if let Err(error) = unsafe { tasking::start_preemptive_smoke(stop_tick) } {
                logger::error(format_args!("Preemptive scheduler setup failed: {error:?}"));
            }
            // SAFETY: all registered handlers and task stacks are ready.
            unsafe { timer::enable_interrupts() };
            timer::wait_for_ticks(stop_tick);
            logger::info(format_args!(
                "PIT hardware IRQ0 verified: {} ticks",
                timer::ticks()
            ));
            if tasking::preemptive_smoke_passed() {
                logger::info(format_args!("PIT preemptive task scheduler verified"));
            } else {
                logger::error(format_args!(
                    "PIT preemptive task scheduler smoke test failed"
                ));
            }
            logger::info(format_args!(
                "Keyboard input queue ready: pending={}, dropped={}",
                keyboard::pending_scancodes(),
                keyboard::dropped_scancodes()
            ));
            logger::info(format_args!(
                "Mouse input bytes dropped: {}",
                mouse::dropped_bytes()
            ));
        }
        Err(error) => logger::error(format_args!("PIT initialization failed: {error:?}")),
    }

    let framebuffer = if !info.is_null() {
        // SAFETY: BootInfo remains mapped after paging initialization and owns the boot framebuffer.
        Some(unsafe { (*info).framebuffer })
    } else {
        None
    };
    let mut desktop = framebuffer.map(|fb| DesktopState::new(fb.width, fb.height));

    let mut active_disk = None;
    // SAFETY: boot is single-core; no other PCI configuration-space users exist yet.
    let (pci_count, ahci_controller) = unsafe { pci::enumerate_and_log() };
    logger::info(format_args!("PCI functions enumerated: {pci_count}"));
    if let Some(controller) = ahci_controller {
        // SAFETY: this is still the serialized single-core boot path; memory
        // management and the identity map are initialized before PCI probing.
        match unsafe { ahci::AhciDisk::initialize(controller) } {
            Ok(mut disk) => {
                let geometry = vibeos_kernel::BlockDevice::geometry(&disk);
                logger::info(format_args!(
                    "AHCI disk ready: {} blocks x {} bytes",
                    geometry.block_count(),
                    geometry.block_size()
                ));
                {
                    let mut registry = vibeos_kernel::BlockDeviceRegistry::<1>::new();
                    match registry.register(&mut disk) {
                        Ok(device_id) => match registry.get_mut(device_id) {
                            Ok(device) => inspect_fat16_root(device, geometry, desktop.as_mut()),
                            Err(error) => {
                                logger::error(format_args!("AHCI block lookup failed: {error:?}"))
                            }
                        },
                        Err(error) => {
                            logger::error(format_args!("AHCI block registration failed: {error:?}"))
                        }
                    }
                }
                active_disk = Some(disk);
            }
            Err(error) => logger::error(format_args!("AHCI initialization failed: {error:?}")),
        }
    } else {
        logger::error(format_args!("PCI AHCI controller not found"));
    }

    if ring3_syscall_smoke_test() {
        logger::info(format_args!("Ring-3 entry and exit syscall verified"));
    } else {
        logger::error(format_args!(
            "Ring-3 entry and exit syscall smoke test failed"
        ));
    }
    if user_loader::ring3_elf_smoke_test() {
        logger::info(format_args!(
            "ELF PT_LOAD, BSS, user stack, and ring-3 execution verified"
        ));
    } else {
        logger::error(format_args!("ELF user image loading smoke test failed"));
    }

    // The loader stack and map remain reserved until the kernel no longer needs them.
    if !info.is_null() {
        logger::info(format_args!("VibeOS kernel entered after ExitBootServices"));
    }
    if let Some(disk) = active_disk.as_mut() {
        desktop_event_loop(framebuffer, desktop.as_mut(), Some(disk));
    }
    desktop_event_loop(framebuffer, desktop.as_mut(), None);
}

fn desktop_event_loop(
    framebuffer: Option<vibeos_kernel::Framebuffer>,
    mut desktop: Option<&mut DesktopState>,
    mut disk: Option<&mut ahci::AhciDisk>,
) -> ! {
    if let (Some(fb), Some(state)) = (framebuffer, desktop.as_deref()) {
        // SAFETY: BootInfo still owns the identity-mapped framebuffer and the kernel is its only writer.
        if unsafe { framebuffer::render_desktop(fb, state) } {
            let (cursor_x, cursor_y) = state.cursor();
            logger::info(format_args!(
                "Framebuffer rendered; pointer cursor at x={}, y={}",
                cursor_x, cursor_y
            ));
        } else {
            logger::error(format_args!("Framebuffer unavailable"));
        }
    } else {
        logger::error(format_args!("BootInfo pointer is null"));
    }
    loop {
        if let Some(event) = input_events::pop_event()
            && let (Some(fb), Some(state)) = (framebuffer, desktop.as_deref_mut())
        {
            let action = state.handle_event(event);
            if matches!(
                action,
                DesktopAction::DirectoryRequested | DesktopAction::ParentDirectoryRequested
            ) {
                reload_desktop_directory(state, disk.as_deref_mut(), action);
            }
            if action == DesktopAction::FileRequested {
                reload_desktop_file(state, disk.as_deref_mut());
            }
            if action == DesktopAction::SaveRequested {
                save_desktop_file(state, disk.as_deref_mut());
            }
            match action {
                DesktopAction::TerminalOpened => {
                    logger::info(format_args!("Desktop terminal opened"))
                }
                DesktopAction::TerminalSubmitted => {
                    logger::info(format_args!("Desktop terminal command submitted"))
                }
                DesktopAction::TerminalClosed => {
                    logger::info(format_args!("Desktop terminal closed"))
                }
                DesktopAction::SearchSubmitted => {
                    logger::info(format_args!("Desktop search submitted"))
                }
                DesktopAction::SearchChanged => {
                    logger::info(format_args!("Desktop search field updated"))
                }
                DesktopAction::DirectoryRequested => {
                    logger::info(format_args!("Desktop directory open requested"))
                }
                DesktopAction::ParentDirectoryRequested => {
                    logger::info(format_args!("Desktop parent directory requested"))
                }
                DesktopAction::FileRequested => {
                    logger::info(format_args!("Desktop file open requested"))
                }
                DesktopAction::ViewerClosed => {
                    logger::info(format_args!("Desktop text viewer closed"))
                }
                DesktopAction::ViewerScrolled => {}
                DesktopAction::EditorStarted => {
                    logger::info(format_args!("Desktop text editor started"))
                }
                DesktopAction::EditorStopped => {
                    logger::info(format_args!("Desktop text editor returned to viewer"))
                }
                DesktopAction::SaveRequested => {
                    logger::info(format_args!("Desktop file save requested"))
                }
                DesktopAction::EditorChanged => {}
                DesktopAction::WindowClosed => logger::info(format_args!("Desktop window closed")),
                DesktopAction::None | DesktopAction::Redraw | DesktopAction::TerminalChanged => {}
            }
            if action != DesktopAction::None {
                // SAFETY: the boot framebuffer remains mapped and exclusively kernel-owned.
                if !unsafe { framebuffer::render_desktop(fb, state) } {
                    logger::error(format_args!("Desktop redraw failed"));
                }
            }
        }
        // Re-enable IRQs before halting so the idle loop remains wakeable after
        // ring-3/syscall smoke paths that may have returned with IF cleared.
        unsafe { core::arch::asm!("sti", "hlt", options(nomem, nostack)) };
    }
}

fn reload_desktop_directory(
    state: &mut DesktopState,
    disk: Option<&mut ahci::AhciDisk>,
    action: DesktopAction,
) {
    let Some(disk) = disk else {
        logger::error(format_args!("Directory navigation requires an AHCI disk"));
        return;
    };
    let mut candidate = [[0u8; 11]; 9];
    let current = state.directory_path();
    let mut candidate_len = current.len();
    candidate[..candidate_len].copy_from_slice(current);
    match action {
        DesktopAction::DirectoryRequested => {
            let Some(entry) = state.requested_directory() else {
                return;
            };
            if candidate_len == candidate.len() || !entry.is_directory() {
                return;
            }
            candidate[candidate_len] = entry.short_name;
            candidate_len += 1;
        }
        DesktopAction::ParentDirectoryRequested if candidate_len != 0 => candidate_len -= 1,
        _ => return,
    }
    let device: &mut dyn vibeos_kernel::BlockDevice = disk;
    let Ok(mut filesystem) = vibeos_kernel::Fat16::mount(device) else {
        logger::error(format_args!(
            "FAT16 remount failed during directory navigation"
        ));
        return;
    };
    let mut raw_entries = [vibeos_kernel::FatDirectoryEntry::default(); 16];
    let count = match filesystem.list_directory(&candidate[..candidate_len], &mut raw_entries) {
        Ok(count) => count,
        Err(error) => {
            logger::error(format_args!("FAT16 directory navigation failed: {error:?}"));
            return;
        }
    };
    let mut entries = [vibeos_kernel::desktop::DesktopFileEntry {
        short_name: [0; 11],
        attributes: 0,
        size: 0,
    }; 16];
    for (target, source) in entries.iter_mut().zip(&raw_entries[..count]) {
        *target = vibeos_kernel::desktop::DesktopFileEntry {
            short_name: source.short_name,
            attributes: source.attributes,
            size: source.file_size,
        };
    }
    if !state.set_directory(&candidate[..candidate_len], &entries[..count]) {
        logger::error(format_args!("Desktop directory capacity exceeded"));
    } else {
        logger::info(format_args!("Desktop directory loaded: entries={count}"));
    }
}

fn reload_desktop_file(state: &mut DesktopState, disk: Option<&mut ahci::AhciDisk>) {
    const VIEWER_CAPACITY: usize = 640;
    let Some(disk) = disk else {
        logger::error(format_args!("File viewing requires an AHCI disk"));
        return;
    };
    let Some(entry) = state.requested_file() else {
        return;
    };
    let mut path = [[0u8; 11]; 9];
    let parent = state.directory_path();
    let path_len = parent.len();
    if path_len == path.len() || entry.is_directory() {
        return;
    }
    path[..path_len].copy_from_slice(parent);
    path[path_len] = entry.short_name;
    let device: &mut dyn vibeos_kernel::BlockDevice = disk;
    let Ok(mut filesystem) = vibeos_kernel::Fat16::mount(device) else {
        logger::error(format_args!("FAT16 remount failed while opening file"));
        return;
    };
    let mut contents = [0u8; VIEWER_CAPACITY];
    let length = match filesystem.read_file(&path[..path_len + 1], &mut contents) {
        Ok(length) => length,
        Err(error) => {
            logger::error(format_args!("FAT16 file read failed: {error:?}"));
            return;
        }
    };
    if !state.set_file_viewer(entry, &contents[..length]) {
        logger::error(format_args!(
            "File is not bounded printable text or exceeds viewer capacity"
        ));
        return;
    }
    logger::info(format_args!("Desktop text file opened: bytes={length}"));
}

fn save_desktop_file(state: &mut DesktopState, disk: Option<&mut ahci::AhciDisk>) {
    let Some(disk) = disk else {
        logger::error(format_args!("File saving requires an AHCI disk"));
        return;
    };
    let mut path = [[0u8; 11]; 9];
    let parent = state.directory_path();
    let path_len = parent.len();
    if path_len == path.len() {
        return;
    }
    path[..path_len].copy_from_slice(parent);
    let short_name = state.viewer_file_name();
    path[path_len] = short_name;
    let mut contents = [0u8; 640];
    let length = state.editor_contents().len();
    contents[..length].copy_from_slice(state.editor_contents());
    let device: &mut dyn vibeos_kernel::BlockDevice = disk;
    let Ok(mut filesystem) = vibeos_kernel::Fat16::mount(device) else {
        logger::error(format_args!("FAT16 remount failed while saving file"));
        return;
    };
    if let Err(error) = filesystem.replace_file(&path[..path_len + 1], &contents[..length]) {
        logger::error(format_args!("FAT16 file replacement failed: {error:?}"));
        return;
    }
    let entry = vibeos_kernel::desktop::DesktopFileEntry {
        short_name,
        attributes: 0x20,
        size: length as u32,
    };
    if state.set_file_viewer(entry, &contents[..length]) {
        logger::info(format_args!("Desktop file saved: bytes={length}"));
    } else {
        logger::error(format_args!(
            "Saved file cannot be displayed in the text viewer"
        ));
    }
}

fn inspect_fat16_root(
    device: &mut (dyn vibeos_kernel::BlockDevice + '_),
    geometry: vibeos_kernel::BlockGeometry,
    mut desktop: Option<&mut DesktopState>,
) {
    if geometry.block_size() != 512 {
        logger::error(format_args!(
            "FAT16 mount requires 512-byte blocks, got {}",
            geometry.block_size()
        ));
        return;
    }
    let mut sector = [0u8; 512];
    if let Err(error) = device.read_blocks(0, &mut sector) {
        logger::error(format_args!("AHCI MBR read failed: {error:?}"));
        return;
    }
    if sector[510] != 0x55 || sector[511] != 0xaa {
        logger::error(format_args!("Disk has no valid MBR signature"));
        return;
    }
    let Some(partition) = vibeos_kernel::parse_mbr_partition(&sector, geometry.block_count())
    else {
        logger::error(format_args!("No in-range MBR partition found"));
        return;
    };
    logger::info(format_args!(
        "MBR partition: type={:#04x}, start={}, sectors={}",
        partition.partition_type(),
        partition.start_lba(),
        partition.sector_count()
    ));
    if let Err(error) = device.read_blocks(partition.start_lba() as u64, &mut sector) {
        logger::error(format_args!(
            "FAT volume boot-sector read failed: {error:?}"
        ));
        return;
    }
    let Some(volume) = vibeos_kernel::parse_fat16_bpb(&sector, partition, geometry.block_size())
    else {
        logger::error(format_args!(
            "MBR partition is not a supported FAT16 volume"
        ));
        return;
    };
    logger::info(format_args!(
        "FAT16 mounted read-only: {} sectors, cluster={} sectors, clusters={}, root_entries={}",
        volume.total_sectors(),
        volume.sectors_per_cluster(),
        volume.cluster_count(),
        volume.root_entry_count()
    ));

    let mut entries = 0usize;
    'root: for index in 0..volume.root_directory_sectors() {
        let lba = volume.root_directory_lba() + index as u64;
        if let Err(error) = device.read_blocks(lba, &mut sector) {
            logger::error(format_args!("FAT16 root-directory read failed: {error:?}"));
            return;
        }
        for entry in sector.as_chunks::<32>().0 {
            if entry[0] == 0 {
                break 'root;
            }
            if let Some(entry) = vibeos_kernel::parse_fat_directory_entry(entry) {
                if let Some(state) = desktop.as_deref_mut() {
                    let _ =
                        state.add_file_entry(entry.short_name, entry.attributes, entry.file_size);
                }
                logger::info(format_args!(
                    "FAT16 root entry: name={:?}, attributes={:#04x}, cluster={}, size={}",
                    entry.short_name, entry.attributes, entry.first_cluster, entry.file_size
                ));
                entries += 1;
            }
        }
    }
    logger::info(format_args!("FAT16 root entries listed: {entries}"));

    match vibeos_kernel::Fat16::mount(device) {
        Ok(mut filesystem) => {
            let path = [*b"EFI        ", *b"BOOT       ", *b"BOOTX64 EFI"];
            let mut file = alloc::vec![0; 256 * 1024];
            match filesystem.read_file(&path, &mut file) {
                Ok(length) => logger::info(format_args!(
                    "FAT16 file read: EFI/BOOT/BOOTX64.EFI bytes={length}, prefix={:02x}{:02x}{:02x}{:02x}",
                    file[0], file[1], file[2], file[3]
                )),
                Err(error) => {
                    logger::error(format_args!("FAT16 bootloader file read failed: {error:?}"))
                }
            }

            let user_path = [*b"USER       ", *b"INIT    ELF"];
            let mut user_file = alloc::vec![0; 128 * 1024];
            match filesystem.read_file(&user_path, &mut user_file) {
                Ok(length) => {
                    logger::info(format_args!(
                        "FAT16 user ELF read: USER/INIT.ELF bytes={length}"
                    ));
                    if user_loader::run_user_elf(&user_file[..length]) {
                        logger::info(format_args!("FAT16 user ELF entered ring 3 and exited"));
                    } else {
                        logger::error(format_args!("FAT16 user ELF load or execution failed"));
                    }
                }
                Err(error) => logger::error(format_args!("FAT16 user ELF read failed: {error:?}")),
            }
        }
        Err(error) => logger::error(format_args!("FAT16 filesystem remount failed: {error:?}")),
    }
}

fn user_page_mapping_smoke_test() -> bool {
    const USER_VIRTUAL_ADDRESS: u64 = 0x6000_0000;
    const MARKER: u64 = 0x5653_4f53_5553_4552;

    // SAFETY: the boot path is single-core and serializes allocator access.
    let frame = match unsafe { physical_memory::allocate_frame() } {
        Ok(frame) => frame,
        Err(_) => return false,
    };
    // SAFETY: the allocator returned this exclusively owned, writable frame.
    unsafe { core::ptr::write_volatile(frame as *mut u64, MARKER) };
    // SAFETY: the smoke test reserves USER_VIRTUAL_ADDRESS and keeps frame allocated.
    if unsafe { virtual_memory::map_user_page(USER_VIRTUAL_ADDRESS, frame, true) }.is_err() {
        // SAFETY: mapping failed before the frame became reachable through the user address.
        let _ = unsafe { physical_memory::free_frame(frame) };
        return false;
    }
    // SAFETY: the new leaf maps the allocated frame read/write at this virtual address.
    let alias = USER_VIRTUAL_ADDRESS as *mut u64;
    unsafe { core::ptr::write_volatile(alias, MARKER ^ u64::MAX) };
    // SAFETY: both addresses alias the same exclusively owned physical frame.
    unsafe { core::ptr::read_volatile(frame as *const u64) == MARKER ^ u64::MAX }
}

fn ring3_syscall_smoke_test() -> bool {
    const USER_CODE_VA: u64 = 0x6000_1000;
    const USER_STACK_VA: u64 = 0x6000_2000;
    const PAGE_SIZE: usize = 4096;
    const EXIT_SYSCALL: [u8; 9] = [0xb8, 0, 0, 0, 0, 0xcd, 0x80, 0x0f, 0x0b];

    // SAFETY: the boot path is single-core and serializes physical allocation.
    let code_frame = match unsafe { physical_memory::allocate_frame() } {
        Ok(frame) => frame,
        Err(_) => return false,
    };
    // SAFETY: the boot path is single-core and serializes physical allocation.
    let stack_frame = match unsafe { physical_memory::allocate_frame() } {
        Ok(frame) => frame,
        Err(_) => {
            // SAFETY: code_frame is still unmapped and exclusively owned.
            let _ = unsafe { physical_memory::free_frame(code_frame) };
            return false;
        }
    };

    // SAFETY: both frames are newly allocated and exclusively owned by the smoke test.
    unsafe {
        core::ptr::write_bytes(code_frame as *mut u8, 0, PAGE_SIZE);
        core::ptr::copy_nonoverlapping(
            EXIT_SYSCALL.as_ptr(),
            code_frame as *mut u8,
            EXIT_SYSCALL.len(),
        );
        core::ptr::write_bytes(stack_frame as *mut u8, 0, PAGE_SIZE);
    }
    // SAFETY: these fixed VAs are reserved for this one-shot test and both frames stay allocated.
    if unsafe { virtual_memory::map_user_page(USER_CODE_VA, code_frame, false) }.is_err() {
        // SAFETY: mapping failed before the code frame became reachable at USER_CODE_VA.
        let _ = unsafe { physical_memory::free_frame(code_frame) };
        // SAFETY: stack_frame was not mapped.
        let _ = unsafe { physical_memory::free_frame(stack_frame) };
        return false;
    }
    // SAFETY: the stack VA is reserved and stack_frame remains allocated.
    if unsafe { virtual_memory::map_user_page(USER_STACK_VA, stack_frame, true) }.is_err() {
        return false;
    }

    interrupts::reset_user_syscall_count();
    // SAFETY: GDT/IDT/TSS are initialized and both pages are user accessible.
    unsafe { interrupts::enter_user(USER_CODE_VA, USER_STACK_VA + PAGE_SIZE as u64) };
    interrupts::user_syscall_count() == 1
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    logger::panic(format_args!("{info}"));
    loop {
        unsafe { core::arch::asm!("cli; hlt", options(nomem, nostack)) };
    }
}
