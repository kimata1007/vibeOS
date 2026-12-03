//! Cooperative kernel task contexts for the early single-core scheduler.
use core::{
    arch::global_asm,
    mem::size_of,
    sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};

use vibeos_kernel::task::{TaskState, TaskTable};

const TASK_COUNT: usize = 2;
const STACK_SIZE: usize = 16 * 1024;

#[repr(C, align(16))]
struct TaskStack([u8; STACK_SIZE]);

static mut TASK_STACKS: [TaskStack; TASK_COUNT] =
    [const { TaskStack([0; STACK_SIZE]) }; TASK_COUNT];
static mut CONTEXT_RSP: [u64; TASK_COUNT + 1] = [0; TASK_COUNT + 1];
static mut TASK_TABLE: TaskTable<TASK_COUNT> = TaskTable::new();
static TASK_STARTS: [AtomicUsize; TASK_COUNT] = [const { AtomicUsize::new(0) }; TASK_COUNT];
static TASK_RESUMES: [AtomicUsize; TASK_COUNT] = [const { AtomicUsize::new(0) }; TASK_COUNT];
static TASK_PROGRESS: [AtomicU64; TASK_COUNT] = [const { AtomicU64::new(0) }; TASK_COUNT];
static PREEMPTIVE_TASKS: AtomicBool = AtomicBool::new(false);
static SCHEDULER_ENABLED: AtomicBool = AtomicBool::new(false);
static SCHEDULER_STOP_TICK: AtomicU64 = AtomicU64::new(0);

global_asm!(
    ".section .text",
    ".global vibeos_context_switch",
    "vibeos_context_switch:",
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "mov [rdi], rsp",
    "mov rsp, [rsi]",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
    ".global vibeos_task_bootstrap",
    "vibeos_task_bootstrap:",
    "mov rdi, r12",
    "and rsp, -16",
    "call vibeos_task_entry",
    "ud2",
);

unsafe extern "C" {
    fn vibeos_context_switch(old_rsp: *mut u64, new_rsp: *const u64);
    fn vibeos_task_bootstrap();
}

/// Exercise two task stacks, cooperative yields, and saved-context restoration.
///
/// # Safety
/// Invoke once on the boot CPU with interrupts disabled and the global kernel
/// allocator initialized. The fixed task stacks and state table are exclusive
/// to this bring-up test and are not reentrant.
pub unsafe fn context_switch_smoke_test() -> bool {
    let table = unsafe { task_table_mut() };
    table.reset();
    if table.create().is_err() || table.create().is_err() {
        return false;
    }
    for counter in &TASK_STARTS {
        counter.store(0, Ordering::Relaxed);
    }
    for counter in &TASK_RESUMES {
        counter.store(0, Ordering::Relaxed);
    }

    for task in 0..TASK_COUNT {
        // SAFETY: task index is bounded and this test has exclusive access to each static stack.
        unsafe { initialize_task_stack(task) };
    }

    let first = match table.dispatch_next() {
        Ok(task) => task,
        Err(_) => return false,
    };
    // SAFETY: boot and task stack slots are initialized and the switch assembly saves/restores
    // all SysV x86-64 callee-saved registers while running on one CPU with interrupts disabled.
    unsafe { vibeos_context_switch(context_rsp(0), context_rsp(first.index() + 1)) };

    loop {
        let table = unsafe { task_table_mut() };
        let next = match table.current() {
            Some(task) => Some(task),
            None => table.dispatch_next().ok(),
        };
        let Some(task) = next else {
            break;
        };
        // SAFETY: the selected task has a prepared stack and the boot context was saved above.
        unsafe { vibeos_context_switch(context_rsp(0), context_rsp(task.index() + 1)) };
    }

    let table = unsafe { task_table_mut() };
    (0..TASK_COUNT).all(|task| {
        TASK_STARTS[task].load(Ordering::Relaxed) == 1
            && TASK_RESUMES[task].load(Ordering::Relaxed) == 1
            && table.state_from_index(task) == Ok(TaskState::Exited)
    })
}

#[unsafe(no_mangle)]
extern "C" fn vibeos_task_entry(task: usize) {
    if task >= TASK_COUNT {
        halt_forever();
    }
    TASK_STARTS[task].fetch_add(1, Ordering::Relaxed);
    if PREEMPTIVE_TASKS.load(Ordering::Relaxed) {
        // SAFETY: the new task was entered from a timer interrupt with IF clear;
        // its dedicated stack and scheduler state are initialized.
        unsafe { core::arch::asm!("sti", options(nomem, nostack)) };
        loop {
            TASK_PROGRESS[task].fetch_add(1, Ordering::Relaxed);
            core::hint::spin_loop();
        }
    }
    if unsafe { task_table_mut() }.yield_current().is_err() {
        halt_forever();
    }
    // SAFETY: this task owns its saved stack slot and the boot context is active when it resumes.
    unsafe { vibeos_context_switch(context_rsp(task + 1), context_rsp(0)) };

    TASK_RESUMES[task].fetch_add(1, Ordering::Relaxed);
    if unsafe { task_table_mut() }.exit_current().is_err() {
        halt_forever();
    }
    // SAFETY: exit_current removed this task from the ready table; returning to the boot context
    // lets the boot code dispatch the next task or complete the smoke test.
    unsafe { vibeos_context_switch(context_rsp(task + 1), context_rsp(0)) };
    halt_forever();
}

/// Prepare two busy kernel tasks for timer-driven preemption until the target tick.
///
/// # Safety
/// Call once before enabling interrupts, after tasking globals are idle and the PIT callback is installed.
pub unsafe fn start_preemptive_smoke(stop_tick: u64) -> Result<(), vibeos_kernel::task::TaskError> {
    let table = unsafe { task_table_mut() };
    table.reset();
    table.create()?;
    table.create()?;
    for task in 0..TASK_COUNT {
        // SAFETY: boot code serializes setup and task indices are bounded.
        unsafe { initialize_task_stack(task) };
        TASK_PROGRESS[task].store(0, Ordering::Relaxed);
        TASK_STARTS[task].store(0, Ordering::Relaxed);
    }
    PREEMPTIVE_TASKS.store(true, Ordering::Relaxed);
    SCHEDULER_STOP_TICK.store(stop_tick, Ordering::Relaxed);
    SCHEDULER_ENABLED.store(true, Ordering::Release);
    Ok(())
}

/// Switch to the next ready task from a post-EOI PIT callback.
///
/// # Safety
/// Called on the single boot CPU after PIC EOI, with IF clear and initialized task stacks.
pub unsafe fn schedule_on_timer_tick(tick: u64) {
    if !SCHEDULER_ENABLED.load(Ordering::Acquire) {
        return;
    }
    let (previous, next, stop) = {
        let table = unsafe { task_table_mut() };
        let previous = table.current();
        if tick >= SCHEDULER_STOP_TICK.load(Ordering::Relaxed) {
            table.reset();
            (previous, None, true)
        } else {
            let next = match previous {
                Some(_) => table.preempt_current(),
                None => table.dispatch_next(),
            };
            (previous, next.ok(), false)
        }
    };

    if stop {
        SCHEDULER_ENABLED.store(false, Ordering::Release);
        PREEMPTIVE_TASKS.store(false, Ordering::Relaxed);
        let old_context = previous.map_or(0, |task| task.index() + 1);
        // SAFETY: context zero is the boot IRQ frame saved on the first timer switch.
        unsafe { vibeos_context_switch(context_rsp(old_context), context_rsp(0)) };
        return;
    }
    let Some(next) = next else {
        SCHEDULER_ENABLED.store(false, Ordering::Release);
        return;
    };
    let old_context = previous.map_or(0, |task| task.index() + 1);
    // SAFETY: PIC EOI was sent, IF is clear, and both context slots are valid.
    unsafe { vibeos_context_switch(context_rsp(old_context), context_rsp(next.index() + 1)) };
}

pub fn preemptive_smoke_passed() -> bool {
    TASK_PROGRESS
        .iter()
        .all(|counter| counter.load(Ordering::Relaxed) != 0)
}

fn halt_forever() -> ! {
    loop {
        // SAFETY: this path indicates a broken bring-up invariant; halt without returning.
        unsafe { core::arch::asm!("cli; hlt", options(nomem, nostack)) };
    }
}

unsafe fn initialize_task_stack(task: usize) {
    // SAFETY: caller checks task bounds and serializes initialization.
    let stack = unsafe {
        core::ptr::addr_of_mut!(TASK_STACKS)
            .cast::<TaskStack>()
            .add(task)
    };
    // SAFETY: the pointer names the bounded static task stack object.
    let top = unsafe { (*stack).0.as_mut_ptr().add(STACK_SIZE) } as usize & !0xf;
    let initial = (top - 7 * size_of::<u64>()) as *mut u64;
    // Context switch pops r15, r14, r13, r12, rbx, rbp, then returns to bootstrap.
    // SAFETY: seven u64 values fit below the aligned top of the 16 KiB stack.
    unsafe {
        initial.add(0).write(0);
        initial.add(1).write(0);
        initial.add(2).write(0);
        initial.add(3).write(task as u64);
        initial.add(4).write(0);
        initial.add(5).write(0);
        initial
            .add(6)
            .write(vibeos_task_bootstrap as *const () as u64);
        context_rsp(task + 1).write(initial as u64);
    }
}

fn context_rsp(index: usize) -> *mut u64 {
    // SAFETY: all call sites use indices 0..=TASK_COUNT into this fixed array.
    unsafe {
        core::ptr::addr_of_mut!(CONTEXT_RSP)
            .cast::<u64>()
            .add(index)
    }
}

unsafe fn task_table_mut() -> &'static mut TaskTable<TASK_COUNT> {
    // SAFETY: caller serializes single-core access and never keeps this reference over a switch.
    unsafe { &mut *core::ptr::addr_of_mut!(TASK_TABLE) }
}

const _: () = assert!(STACK_SIZE.is_multiple_of(16));
const _: () = assert!(size_of::<u64>() == 8);
