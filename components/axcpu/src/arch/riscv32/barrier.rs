//! Memory barriers for RV32.

/// No-op on flat targets without page tables.
#[inline]
pub fn synchronize_page_table_writes() {
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
}

/// Orders preceding and subsequent memory accesses.
#[inline]
pub fn data_fence() {
    unsafe { core::arch::asm!("fence rw, rw", options(nostack)) };
}
