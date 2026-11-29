#![no_std]
#![no_main]

extern crate alloc;

use alloc::{boxed::Box, vec::Vec};
use core::{arch::global_asm, panic::PanicInfo};

mod ahci;
mod framebuffer;
mod gdt;
mod interrupts;
mod keyboard;
mod logger;
mod mouse;
mod pci;
mod physical_memory;
mod pic;
mod timer;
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
                let mut registry = vibeos_kernel::BlockDeviceRegistry::<1>::new();
                match registry.register(&mut disk) {
                    Ok(device_id) => {
                        let mut sector = [0u8; 4096];
                        let length = geometry.block_size() as usize;
                        match registry
                            .get_mut(device_id)
                            .and_then(|device| device.read_blocks(0, &mut sector[..length]))
                        {
                            Ok(()) if sector[510] == 0x55 && sector[511] == 0xaa => {
                                logger::info(format_args!(
                                    "AHCI LBA0 read verified: prefix={:02x}{:02x}, boot_signature={:02x}{:02x}",
                                    sector[0], sector[1], sector[511], sector[510]
                                ));
                            }
                            Ok(()) => logger::error(format_args!(
                                "AHCI LBA0 unexpected data: prefix={:02x}{:02x}, signature={:02x}{:02x}",
                                sector[0], sector[1], sector[511], sector[510]
                            )),
                            Err(error) => {
                                logger::error(format_args!("AHCI LBA0 read failed: {error:?}"))
                            }
                        }
                    }
                    Err(error) => {
                        logger::error(format_args!("AHCI block registration failed: {error:?}"))
                    }
                }
            }
            Err(error) => logger::error(format_args!("AHCI initialization failed: {error:?}")),
        }
    } else {
        logger::error(format_args!("PCI AHCI controller not found"));
    }

    // SAFETY: the IDT and PIC are active, the kernel owns the PIT ports, and
    // the IRQ0 callback only updates an atomic counter.
    match unsafe { timer::initialize(100) } {
        Ok(()) => {
            // SAFETY: the registered IRQ0 callback is interrupt-safe and does not allocate.
            unsafe { timer::enable_interrupts() };
            timer::wait_for_ticks(10);
            logger::info(format_args!(
                "PIT hardware IRQ0 verified: {} ticks",
                timer::ticks()
            ));
            let pending = keyboard::pop_scancode().is_some();
            logger::info(format_args!(
                "Keyboard queue status: pending={pending}, dropped={}",
                keyboard::dropped_scancodes()
            ));
            logger::info(format_args!(
                "Mouse input bytes dropped: {}",
                mouse::dropped_bytes()
            ));
        }
        Err(error) => logger::error(format_args!("PIT initialization failed: {error:?}")),
    }

    // The loader stack and map remain reserved until the kernel no longer needs them.
    if !info.is_null() {
        logger::info(format_args!("VibeOS kernel entered after ExitBootServices"));
        let fb = unsafe { (*info).framebuffer };
        if unsafe { framebuffer::render(fb) } {
            logger::info(format_args!("Framebuffer rendered"));
        } else {
            logger::error(format_args!("Framebuffer unavailable"));
        }
    } else {
        logger::error(format_args!("BootInfo pointer is null"));
    }
    loop {
        if let Some(scancode) = keyboard::pop_scancode() {
            logger::info(format_args!("PS/2 keyboard scancode: {scancode:#04x}"));
        }
        if let Some(packet) = mouse::pop_packet() {
            logger::info(format_args!(
                "PS/2 mouse packet: dx={} dy={} buttons={:#05b} overflow={}",
                packet.delta_x, packet.delta_y, packet.buttons, packet.overflow
            ));
        }
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) };
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    logger::panic(format_args!("{info}"));
    loop {
        unsafe { core::arch::asm!("cli; hlt", options(nomem, nostack)) };
    }
}
