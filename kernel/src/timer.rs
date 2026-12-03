//! Legacy PIT channel 0 clock, delivered through PIC IRQ0.
use core::sync::atomic::{AtomicU64, Ordering};

use crate::interrupts;

const PIT_COMMAND_PORT: u16 = 0x43;
const PIT_CHANNEL_0_PORT: u16 = 0x40;
const PIT_CHANNEL_0_MODE_3_LOHI_BINARY: u8 = 0x36;
const IRQ0_VECTOR_LINE: usize = 0;

static TICKS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimerError {
    InvalidFrequency,
    IrqRegistration(crate::pic::PicError),
}

/// Configure channel 0 for a periodic square wave and register its IRQ handler.
///
/// # Safety
/// The IDT and PIC must already be initialized. The caller must serialize device
/// initialization and must not enable interrupts until this function returns.
pub unsafe fn initialize(frequency_hz: u32) -> Result<(), TimerError> {
    let divisor = vibeos_kernel::pit_divisor_for_frequency(frequency_hz)
        .ok_or(TimerError::InvalidFrequency)?;

    // SAFETY: the kernel owns the legacy PIT programming ports on this machine.
    unsafe {
        core::arch::asm!(
            "out dx, al",
            in("dx") PIT_COMMAND_PORT,
            in("al") PIT_CHANNEL_0_MODE_3_LOHI_BINARY,
            options(nomem, nostack, preserves_flags)
        );
        core::arch::asm!(
            "out dx, al",
            in("dx") PIT_CHANNEL_0_PORT,
            in("al") divisor as u8,
            options(nomem, nostack, preserves_flags)
        );
        core::arch::asm!(
            "out dx, al",
            in("dx") PIT_CHANNEL_0_PORT,
            in("al") (divisor >> 8) as u8,
            options(nomem, nostack, preserves_flags)
        );
    }

    TICKS.store(0, Ordering::Relaxed);
    // SAFETY: the callback is a static, non-allocating, atomic-only IRQ handler.
    unsafe {
        interrupts::register_irq(IRQ0_VECTOR_LINE, pit_irq_handler)
            .map_err(TimerError::IrqRegistration)?;
        interrupts::register_irq_post_eoi(IRQ0_VECTOR_LINE, scheduler_irq_handler)
            .map_err(TimerError::IrqRegistration)?;
    }
    Ok(())
}

/// Turn on maskable CPU interrupts after device handlers are ready.
///
/// # Safety
/// Every enabled PIC source must have a valid handler and the IDT must be loaded.
pub unsafe fn enable_interrupts() {
    // SAFETY: guaranteed by the caller's initialization order and contract.
    unsafe { core::arch::asm!("sti") };
}

/// Wait until at least `target` PIT interrupts have arrived.
pub fn wait_for_ticks(target: u64) {
    while ticks() < target {
        // SAFETY: this call is only used after STI with the PIT IRQ0 handler installed.
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) };
    }
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

extern "C" fn pit_irq_handler() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

extern "C" fn scheduler_irq_handler() {
    // SAFETY: this hook runs after PIC EOI and switches only initialized kernel task contexts.
    unsafe { crate::tasking::schedule_on_timer_tick(ticks()) };
}
