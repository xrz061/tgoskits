//! RV32 M-mode bootstrap helpers.

/// Installs the runtime machine-mode trap vector.
pub fn init_trap() {
    unsafe extern "C" {
        fn trap_vector_base();
    }
    unsafe {
        crate::asm::write_trap_vector_base(trap_vector_base as *const () as usize);
    }
}

/// Transfers to a boot entry on a fresh stack with one argument in `a0`.
///
/// # Safety
///
/// `stack` must point to the aligned top of a valid, exclusively owned stack
/// region, and `entry` must be a valid executable address matching the
/// `extern "C" fn(usize) -> !` calling convention.
#[unsafe(naked)]
pub unsafe extern "C" fn jump_to(
    _argument: usize,
    _stack: crate::VirtAddr,
    _entry: crate::VirtAddr,
) -> ! {
    core::arch::naked_asm!("mv sp, a1", "jr a2");
}
