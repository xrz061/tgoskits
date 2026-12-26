//! RV32 M-mode register images and CSR helpers.

#[cfg(kernel_tls)]
pub use super::asm::{read_thread_pointer, write_thread_pointer};
pub use super::local_state::{CpuEntryState, TaskEntryState};

/// Saved `mstatus` value for RV32 M-mode.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Mstatus(usize);

impl Mstatus {
    /// Constructs a wrapper from raw `mstatus` bits.
    pub const fn from_bits(bits: usize) -> Self {
        Self(bits)
    }

    /// Returns raw `mstatus` bits.
    pub const fn bits(self) -> usize {
        self.0
    }

    /// Returns whether `MPIE` (bit 7) is set.
    pub const fn mpie(self) -> bool {
        (self.0 & (1 << 7)) != 0
    }
}

/// General-purpose integer register image for RV32.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct GeneralRegisters {
    /// Architectural x0 (zero).
    pub zero: usize,
    /// x1 (ra).
    pub ra: usize,
    /// x2 (sp).
    pub sp: usize,
    /// x3 (gp).
    pub gp: usize,
    /// x4 (tp).
    pub tp: usize,
    /// x5 (t0).
    pub t0: usize,
    /// x6 (t1).
    pub t1: usize,
    /// x7 (t2).
    pub t2: usize,
    /// x8 (s0 / fp).
    pub s0: usize,
    /// x9 (s1).
    pub s1: usize,
    /// x10 (a0).
    pub a0: usize,
    /// x11 (a1).
    pub a1: usize,
    /// x12 (a2).
    pub a2: usize,
    /// x13 (a3).
    pub a3: usize,
    /// x14 (a4).
    pub a4: usize,
    /// x15 (a5).
    pub a5: usize,
    /// x16 (a6).
    pub a6: usize,
    /// x17 (a7).
    pub a7: usize,
    /// x18 (s2).
    pub s2: usize,
    /// x19 (s3).
    pub s3: usize,
    /// x20 (s4).
    pub s4: usize,
    /// x21 (s5).
    pub s5: usize,
    /// x22 (s6).
    pub s6: usize,
    /// x23 (s7).
    pub s7: usize,
    /// x24 (s8).
    pub s8: usize,
    /// x25 (s9).
    pub s9: usize,
    /// x26 (s10).
    pub s10: usize,
    /// x27 (s11).
    pub s11: usize,
    /// x28 (t3).
    pub t3: usize,
    /// x29 (t4).
    pub t4: usize,
    /// x30 (t5).
    pub t5: usize,
    /// x31 (t6).
    pub t6: usize,
}

/// Reads the raw `tp` register.
#[inline]
pub fn read_tp() -> usize {
    let value;
    unsafe { core::arch::asm!("mv {}, tp", out(reg) value, options(nostack)) };
    value
}

/// Writes the raw `tp` register.
///
/// # Safety
///
/// `value` must point to a valid, initialized CPU-local area or task anchor
/// matching the runtime's `tp` ABI.
#[inline]
pub unsafe fn write_tp(value: usize) {
    unsafe { core::arch::asm!("mv tp, {}", in(reg) value, options(nostack)) };
}

/// Reads the machine-mode scratch CSR (`mscratch`).
#[inline]
pub fn read_mscratch() -> usize {
    let value;
    unsafe { core::arch::asm!("csrr {}, mscratch", out(reg) value, options(nostack)) };
    value
}

/// Writes the machine-mode scratch CSR (`mscratch`).
///
/// # Safety
///
/// Caller must execute in machine mode and supply a value matching the active
/// trap-entry convention.
#[inline]
pub unsafe fn write_mscratch(value: usize) {
    unsafe { core::arch::asm!("csrw mscratch, {}", in(reg) value, options(nostack)) };
}
