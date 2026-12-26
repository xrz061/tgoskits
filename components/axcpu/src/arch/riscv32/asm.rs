//! Low-level RV32 M-mode instruction wrappers.

use ax_memory_addr::{PhysAddr, VirtAddr};

#[cfg(kernel_tls)]
use crate::KernelTlsBase;

const MSTATUS_MIE: usize = 1 << 3;

/// Returns 1 because M-mode flat targets have no hardware ASID/MMU.
#[inline]
pub fn address_space_tag_capacity() -> u32 {
    1
}

/// Enables machine-mode external/local interrupts (`mstatus.MIE = 1`).
#[inline]
pub fn enable_irqs() {
    unsafe { core::arch::asm!("csrs mstatus, {}", in(reg) MSTATUS_MIE, options(nomem, nostack)) };
}

/// Disables machine-mode interrupts (`mstatus.MIE = 0`).
#[inline]
pub fn disable_irqs() {
    unsafe { core::arch::asm!("csrc mstatus, {}", in(reg) MSTATUS_MIE, options(nomem, nostack)) };
}

/// Returns whether machine-mode interrupts are currently enabled.
#[inline]
pub fn irqs_enabled() -> bool {
    let mstatus: usize;
    unsafe { core::arch::asm!("csrr {}, mstatus", out(reg) mstatus, options(nomem, nostack)) };
    (mstatus & MSTATUS_MIE) != 0
}

/// Relaxes the current hart until an interrupt arrives.
#[inline]
pub fn wait_for_irqs() {
    unsafe { core::arch::asm!("wfi", options(nomem, nostack)) };
}

/// Waits for an interrupt with `mstatus.MIE` cleared, then re-enables IRQs.
#[inline]
pub fn wait_for_irqs_disabled() {
    debug_assert!(!irqs_enabled());
    unsafe { core::arch::asm!("wfi", options(nomem, nostack)) };
    enable_irqs();
}

/// Halts the current hart with interrupts disabled.
#[inline]
pub fn halt() {
    disable_irqs();
    unsafe { core::arch::asm!("wfi", options(nomem, nostack)) };
}

/// Flat physical memory has no page-table root register.
#[inline]
pub fn read_user_page_table() -> PhysAddr {
    pa!(0)
}

/// Flat physical memory has no page-table root register.
#[inline]
pub fn read_kernel_page_table() -> PhysAddr {
    pa!(0)
}

/// No-op on targets without an MMU.
///
/// # Safety
///
/// Provided for architecture API compatibility; performs no memory or CSR access.
#[inline]
pub unsafe fn write_user_page_table(_root_paddr: PhysAddr) {}

/// No-op on targets without an MMU.
///
/// # Safety
///
/// Provided for architecture API compatibility; performs no memory or CSR access.
#[inline]
pub unsafe fn write_kernel_page_table(_root_paddr: PhysAddr) {}

/// Flushes the instruction pipeline/cache via `fence.i`.
#[inline]
pub fn flush_icache_all() {
    unsafe { core::arch::asm!("fence.i", options(nostack)) };
}

/// No-op on targets without a TLB.
#[inline]
pub fn flush_tlb(_vaddr: Option<VirtAddr>) {}

/// No-op on targets without a TLB.
#[inline]
pub fn update_mmu_cache(_vaddr: VirtAddr) {}

/// Installs the machine-mode trap vector (`mtvec`) in CLIC mode (`MODE = 0x3`).
///
/// The vector base must be 64-byte aligned.
#[inline]
pub unsafe fn write_trap_vector_base(mtvec_base: usize) {
    let val = (mtvec_base & !0x3f) | 0x3;
    unsafe { core::arch::asm!("csrw mtvec, {}", in(reg) val, options(nomem, nostack)) };
}

#[inline]
#[cfg(kernel_tls)]
pub fn read_thread_pointer() -> KernelTlsBase {
    KernelTlsBase::new(super::registers::read_tp())
}

#[inline]
#[cfg(kernel_tls)]
pub unsafe fn write_thread_pointer(tls_base: KernelTlsBase) {
    unsafe { super::registers::write_tp(tls_base.as_usize()) }
}
