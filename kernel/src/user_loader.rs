//! One-shot ELF loader and process lifecycle smoke path.
use alloc::vec::Vec;
use core::{
    ptr,
    sync::atomic::{AtomicUsize, Ordering},
};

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
const USER_PROCESS_COUNT: usize = 2;

static mut PROCESS_TABLE: ProcessTable<PROCESS_CAPACITY> = ProcessTable::new();
static mut CURRENT_PROCESS_ID: Option<ProcessId> = None;
static mut ACTIVE_USER_PROCESSES: *mut UserProcess = ptr::null_mut();
static mut ACTIVE_USER_PROCESS_COUNT: usize = 0;
static USER_TIMER_PREEMPTIONS: AtomicUsize = AtomicUsize::new(0);

struct UserProcess {
    id: Option<ProcessId>,
    address_space: Option<virtual_memory::UserAddressSpace>,
    mappings: Vec<UserMapping>,
    entry: u64,
    stack: u64,
    context: Option<interrupts::UserSyscallFrame>,
    exit_status: Option<i32>,
}

pub(crate) enum UserScheduleAction {
    Switched,
    Finished,
    Unmanaged,
}

/// Load a small in-memory ELF into user pages, enter ring 3, then reclaim its pages.
pub fn ring3_elf_smoke_test() -> bool {
    let file = synthetic_exit_elf();
    run_user_elf(&file)
}

/// Load two copies of one ELF and cooperatively alternate between their user contexts.
pub fn run_user_elf(file: &[u8]) -> bool {
    let Ok(image) = parse_user_elf(file) else {
        return false;
    };
    let preemptions_before = user_timer_preemption_count();
    let mut processes = Vec::with_capacity(USER_PROCESS_COUNT);
    for _ in 0..USER_PROCESS_COUNT {
        let Some(process) = prepare_user_process(file, &image) else {
            cleanup_processes(&mut processes);
            return false;
        };
        processes.push(process);
    }

    for process in &mut processes {
        // SAFETY: all process records are created serially before user execution begins.
        let table = unsafe { &mut *ptr::addr_of_mut!(PROCESS_TABLE) };
        let Ok(id) = table.create(None) else {
            cleanup_processes(&mut processes);
            return false;
        };
        process.id = Some(id);
    }
    // SAFETY: this loader is the sole process-table user on the boot CPU.
    let first_process = match unsafe { &mut *ptr::addr_of_mut!(PROCESS_TABLE) }.dispatch_next() {
        Ok(id) => id,
        Err(error) => {
            logger::error(format_args!("Initial process dispatch failed: {error:?}"));
            cleanup_processes(&mut processes);
            return false;
        }
    };
    let Some(first_index) = processes
        .iter()
        .position(|process| process.id == Some(first_process))
    else {
        cleanup_processes(&mut processes);
        return false;
    };
    let first_root = process_root(&processes[first_index]);
    // SAFETY: publish the stable Vec allocation only while the loader is suspended in ring 3.
    unsafe {
        ptr::addr_of_mut!(ACTIVE_USER_PROCESSES).write(processes.as_mut_ptr());
        ptr::addr_of_mut!(ACTIVE_USER_PROCESS_COUNT).write(processes.len());
        ptr::addr_of_mut!(CURRENT_PROCESS_ID).write(Some(first_process));
    }
    // SAFETY: each root retains kernel mappings and has its own validated ELF and stack pages.
    let Ok(kernel_root) = (unsafe { virtual_memory::activate_root(first_root) }) else {
        clear_active_processes();
        cleanup_processes(&mut processes);
        return false;
    };
    logger::info(format_args!(
        "Private user process scheduler started: processes={}, first_root={first_root:#x}, kernel={kernel_root:#x}",
        processes.len()
    ));
    interrupts::reset_user_syscall_count();
    // SAFETY: parser and loader installed the first process entry and stack in its private root.
    unsafe { interrupts::enter_user(processes[first_index].entry, processes[first_index].stack) };
    // SAFETY: ring-3 execution returned to the kernel and the saved root is valid.
    if unsafe { virtual_memory::activate_root(kernel_root) }.is_err() {
        clear_active_processes();
        return false;
    }
    clear_active_processes();
    let mut all_succeeded = interrupts::user_syscall_count() == USER_PROCESS_COUNT;
    for process in &mut processes {
        let process_id = process.id.expect("registered process has an id");
        let status = match reap_process(process_id) {
            Ok(status) => status,
            Err(error) => {
                logger::error(format_args!("Process reap failed: {error:?}"));
                None
            }
        };
        process.exit_status = status;
        logger::info(format_args!(
            "Process exited: pid={}, status={status:?}",
            process_id.get()
        ));
        all_succeeded &= status == Some(0);
    }
    let preemptions = user_timer_preemption_count() - preemptions_before;
    logger::info(format_args!("User timer preemptions: {preemptions}"));
    all_succeeded &= preemptions != 0;
    all_succeeded && cleanup_processes(&mut processes)
}

fn prepare_user_process(
    file: &[u8],
    image: &vibeos_kernel::user_elf::UserElfImage,
) -> Option<UserProcess> {
    // SAFETY: loader runs serialized on the single boot CPU after VM initialization.
    let Ok(mut address_space) = (unsafe { virtual_memory::create_user_address_space() }) else {
        logger::error(format_args!("User address-space creation failed"));
        return None;
    };
    let root = address_space.root();
    let mut mappings = Vec::with_capacity(MAX_LOAD_PAGES + 1);

    for segment in &image.segments[..image.segment_count] {
        let segment_end = segment.virtual_address + segment.memory_size as u64;
        let mut page_address = segment.virtual_address & !(PAGE_SIZE - 1);
        while page_address < segment_end {
            let frame = match unsafe { physical_memory::allocate_frame() } {
                Ok(frame) => frame,
                Err(_) => {
                    logger::error(format_args!("User ELF frame allocation failed"));
                    reclaim_mappings(root, &mut mappings);
                    let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
                    return None;
                }
            };
            // SAFETY: the allocator returned an exclusively owned, identity-mapped frame.
            let page =
                unsafe { core::slice::from_raw_parts_mut(frame as *mut u8, PAGE_SIZE as usize) };
            if fill_load_page(file, segment, page_address, page).is_err()
                || unsafe {
                    virtual_memory::map_user_page_in_space(
                        &mut address_space,
                        page_address,
                        frame,
                        segment.flags & 0x2 != 0,
                    )
                }
                .is_err()
            {
                let _ = unsafe { physical_memory::free_frame(frame) };
                reclaim_mappings(root, &mut mappings);
                let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
                return None;
            }
            mappings.push((page_address, frame));
            page_address += PAGE_SIZE;
        }
    }

    let stack_frame = match unsafe { physical_memory::allocate_frame() } {
        Ok(frame) => frame,
        Err(_) => {
            reclaim_mappings(root, &mut mappings);
            let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
            return None;
        }
    };
    unsafe { ptr::write_bytes(stack_frame as *mut u8, 0, PAGE_SIZE as usize) };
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
        let _ = unsafe { physical_memory::free_frame(stack_frame) };
        reclaim_mappings(root, &mut mappings);
        let _ = unsafe { virtual_memory::destroy_user_address_space(address_space) };
        return None;
    }
    mappings.push((USER_STACK_PAGE, stack_frame));
    Some(UserProcess {
        id: None,
        address_space: Some(address_space),
        mappings,
        entry: image.entry,
        stack: USER_STACK_TOP,
        context: Some(interrupts::initial_user_syscall_frame(
            image.entry,
            USER_STACK_TOP,
        )),
        exit_status: None,
    })
}

pub(crate) fn yield_user_process(frame: &mut interrupts::UserSyscallFrame) -> bool {
    let Some(current) = (unsafe { ptr::addr_of!(CURRENT_PROCESS_ID).read() }) else {
        return false;
    };
    let Some(process) = active_process_mut(current) else {
        return false;
    };
    process.context = Some(*frame);
    // SAFETY: syscall entry serializes ProcessTable access with interrupts disabled.
    let Ok(next) = unsafe { &mut *ptr::addr_of_mut!(PROCESS_TABLE) }.yield_current() else {
        return false;
    };
    switch_to_process(next, frame)
}

pub(crate) fn preempt_user_process(frame: &mut interrupts::UserInterruptFrame) -> bool {
    let Some(current) = (unsafe { ptr::addr_of!(CURRENT_PROCESS_ID).read() }) else {
        return false;
    };
    let Some(process) = active_process_mut(current) else {
        return false;
    };
    process.context = Some(syscall_context_from_interrupt(frame));
    // SAFETY: IRQ dispatcher calls this after EOI with interrupts disabled.
    let Ok(next) = unsafe { &mut *ptr::addr_of_mut!(PROCESS_TABLE) }.yield_current() else {
        return false;
    };
    if switch_to_interrupt_process(next, frame) {
        USER_TIMER_PREEMPTIONS.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        false
    }
}

pub fn user_timer_preemption_count() -> usize {
    USER_TIMER_PREEMPTIONS.load(Ordering::Relaxed)
}

pub(crate) fn exit_or_schedule_user_process(
    status: i32,
    frame: &mut interrupts::UserSyscallFrame,
) -> UserScheduleAction {
    let Some(current) = (unsafe { ptr::addr_of!(CURRENT_PROCESS_ID).read() }) else {
        return UserScheduleAction::Unmanaged;
    };
    let Some(process) = active_process_mut(current) else {
        return UserScheduleAction::Unmanaged;
    };
    process.exit_status = Some(status);
    // SAFETY: syscall entry serializes ProcessTable access with interrupts disabled.
    let table = unsafe { &mut *ptr::addr_of_mut!(PROCESS_TABLE) };
    if table.exit_current(status).is_err() {
        return UserScheduleAction::Finished;
    }
    match table.dispatch_next() {
        Ok(next) if switch_to_process(next, frame) => UserScheduleAction::Switched,
        Ok(_) | Err(_) => {
            // SAFETY: no user process remains current after the last exit.
            unsafe { ptr::addr_of_mut!(CURRENT_PROCESS_ID).write(None) };
            UserScheduleAction::Finished
        }
    }
}

fn switch_to_process(id: ProcessId, frame: &mut interrupts::UserSyscallFrame) -> bool {
    let Some(process) = active_process_mut(id) else {
        return false;
    };
    let Some(context) = process.context.take() else {
        return false;
    };
    let root = process_root(process);
    // SAFETY: every process root contains supervisor kernel mappings and a private user image.
    if unsafe { virtual_memory::activate_root(root) }.is_err() {
        return false;
    }
    *frame = context;
    frame.rax = 0;
    // SAFETY: syscall dispatch is the only writer while a user process is active.
    unsafe { ptr::addr_of_mut!(CURRENT_PROCESS_ID).write(Some(id)) };
    logger::info(format_args!(
        "User process scheduled: pid={}, cr3={root:#x}",
        id.get()
    ));
    true
}

fn switch_to_interrupt_process(id: ProcessId, frame: &mut interrupts::UserInterruptFrame) -> bool {
    let Some(process) = active_process_mut(id) else {
        return false;
    };
    let Some(context) = process.context.take() else {
        return false;
    };
    let root = process_root(process);
    // SAFETY: every process root retains supervisor mappings for the IRQ stack and handlers.
    if unsafe { virtual_memory::activate_root(root) }.is_err() {
        return false;
    }
    write_interrupt_frame(context, frame);
    // SAFETY: IRQ dispatch is the only writer while the CPU is returning to user mode.
    unsafe { ptr::addr_of_mut!(CURRENT_PROCESS_ID).write(Some(id)) };
    true
}

fn syscall_context_from_interrupt(
    frame: &interrupts::UserInterruptFrame,
) -> interrupts::UserSyscallFrame {
    interrupts::UserSyscallFrame {
        rax: frame.rax,
        rbx: frame.rbx,
        rcx: frame.rcx,
        rdx: frame.rdx,
        rbp: frame.rbp,
        rsi: frame.rsi,
        rdi: frame.rdi,
        _r8: frame.r8,
        _r9: frame.r9,
        _r10: frame.r10,
        _r11: frame.r11,
        _r12: frame.r12,
        _r13: frame.r13,
        _r14: frame.r14,
        _r15: frame.r15,
        rip: frame.rip,
        cs: frame.cs,
        rflags: frame.rflags,
        rsp: frame.rsp,
        ss: frame.ss,
    }
}

fn write_interrupt_frame(
    context: interrupts::UserSyscallFrame,
    frame: &mut interrupts::UserInterruptFrame,
) {
    frame.rax = context.rax;
    frame.rbx = context.rbx;
    frame.rcx = context.rcx;
    frame.rdx = context.rdx;
    frame.rbp = context.rbp;
    frame.rsi = context.rsi;
    frame.rdi = context.rdi;
    frame.r8 = context._r8;
    frame.r9 = context._r9;
    frame.r10 = context._r10;
    frame.r11 = context._r11;
    frame.r12 = context._r12;
    frame.r13 = context._r13;
    frame.r14 = context._r14;
    frame.r15 = context._r15;
    frame.vector = 0;
    frame.error_code = 0;
    frame.rip = context.rip;
    frame.cs = context.cs;
    frame.rflags = context.rflags;
    frame.rsp = context.rsp;
    frame.ss = context.ss;
}

fn active_process_mut(id: ProcessId) -> Option<&'static mut UserProcess> {
    // SAFETY: the active vector is published before ring-3 entry and remains stable
    // until the last process exits back to the loader; syscall dispatch is serialized.
    let (pointer, length) = unsafe {
        (
            ptr::addr_of!(ACTIVE_USER_PROCESSES).read(),
            ptr::addr_of!(ACTIVE_USER_PROCESS_COUNT).read(),
        )
    };
    if pointer.is_null() {
        return None;
    }
    // SAFETY: pointer and length describe the live Vec allocation established by run_user_elf.
    unsafe { core::slice::from_raw_parts_mut(pointer, length) }
        .iter_mut()
        .find(|process| process.id == Some(id))
}

fn process_root(process: &UserProcess) -> u64 {
    process
        .address_space
        .as_ref()
        .expect("live user process has an address space")
        .root()
}

fn clear_active_processes() {
    // SAFETY: called only after returning to the kernel loader and before Vec drop.
    unsafe {
        ptr::addr_of_mut!(ACTIVE_USER_PROCESSES).write(ptr::null_mut());
        ptr::addr_of_mut!(ACTIVE_USER_PROCESS_COUNT).write(0);
        ptr::addr_of_mut!(CURRENT_PROCESS_ID).write(None);
    }
}

fn reap_process(id: ProcessId) -> Result<Option<i32>, ProcessError> {
    // SAFETY: one process runs at a time on this single-core smoke path.
    unsafe { &mut *ptr::addr_of_mut!(PROCESS_TABLE) }.wait(None, id)
}

fn cleanup_processes(processes: &mut [UserProcess]) -> bool {
    let mut cleaned = true;
    for process in processes.iter_mut() {
        if let Some(root) = process.address_space.as_ref().map(|space| space.root()) {
            let address_space = process.address_space.take().expect("root was present");
            reclaim_mappings(root, &mut process.mappings);
            // SAFETY: process root is inactive and owned data frames were unmapped above.
            cleaned &= unsafe { virtual_memory::destroy_user_address_space(address_space) }.is_ok();
        }
    }
    cleaned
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
    const EXIT_CODE: [u8; 20] = [
        0xb9, 0x80, 0x96, 0x98, 0x00, // mov ecx, 10_000_000
        0xf3, 0x90, // pause
        0xff, 0xc9, // dec ecx
        0x75, 0xfa, // jnz back to pause
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, SYS_EXIT
        0xcd, 0x80, 0x0f, 0x0b,
    ];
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
