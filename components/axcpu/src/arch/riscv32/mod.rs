//! RV32 M-mode architecture backend for flat-memory microcontrollers (e.g., ESP32-P4).

pub mod asm;
pub(crate) mod barrier;
pub(crate) mod boot;
pub(crate) mod cache;
pub(crate) mod capability;
pub(crate) mod context;
pub(crate) mod interrupt;
mod local_state;
pub(crate) mod mmu;
pub(crate) mod paging;
pub(crate) mod registers;
pub(crate) mod timer;
pub(crate) mod trap;

pub(crate) const TLB_RANGE_PAGE_LIMIT: usize = 64;
