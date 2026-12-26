//! RV32 trap state embedded in CPU-local reserves.

use core::mem::offset_of;

/// CPU-owned state used by trap entry.
#[repr(C)]
#[derive(Default)]
pub struct CpuEntryState {
    kernel_stack_pointer: usize,
    user_trap_frame: usize,
    entry_scratch0: usize,
    entry_scratch1: usize,
}

/// Task-owned scratch used while recovering CPU state from `tp`.
#[repr(C)]
#[derive(Default)]
pub struct TaskEntryState {
    scratch0: usize,
    scratch1: usize,
}

#[allow(dead_code)]
pub(super) const THREAD_SCRATCH0_OFFSET: usize = offset_of!(TaskEntryState, scratch0);
#[allow(dead_code)]
pub(super) const THREAD_SCRATCH1_OFFSET: usize = offset_of!(TaskEntryState, scratch1);
