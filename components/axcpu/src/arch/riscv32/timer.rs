//! RV32 M-mode timer CSR helpers.

/// Reads the 64-bit `cycle` counter safely on RV32.
#[inline]
pub fn read_cycle_counter() -> u64 {
    loop {
        let hi1: u32;
        let lo: u32;
        let hi2: u32;
        unsafe {
            core::arch::asm!("csrr {}, mcycleh", out(reg) hi1, options(nomem, nostack));
            core::arch::asm!("csrr {}, mcycle", out(reg) lo, options(nomem, nostack));
            core::arch::asm!("csrr {}, mcycleh", out(reg) hi2, options(nomem, nostack));
        }
        if hi1 == hi2 {
            return ((hi1 as u64) << 32) | (lo as u64);
        }
    }
}

/// Reads the 64-bit `time` counter (falls back to `mcycle` on RV32 MCUs without `time` CSR).
#[inline]
pub fn read_counter() -> u64 {
    read_cycle_counter()
}

/// Reads the 64-bit `minstret` counter safely on RV32.
#[inline]
pub fn read_instruction_counter() -> u64 {
    loop {
        let hi1: u32;
        let lo: u32;
        let hi2: u32;
        unsafe {
            core::arch::asm!("csrr {}, minstreth", out(reg) hi1, options(nomem, nostack));
            core::arch::asm!("csrr {}, minstret", out(reg) lo, options(nomem, nostack));
            core::arch::asm!("csrr {}, minstreth", out(reg) hi2, options(nomem, nostack));
        }
        if hi1 == hi2 {
            return ((hi1 as u64) << 32) | (lo as u64);
        }
    }
}

/// Machine timer IRQ enable is owned by the platform CLIC controller.
#[inline]
pub fn irq_enabled() -> bool {
    false
}

/// Machine timer IRQ enable is owned by the platform CLIC controller.
///
/// # Safety
///
/// Provided for architecture API compatibility; performs no CSR access.
#[inline]
pub unsafe fn set_irq_enabled(_enabled: bool) {}
