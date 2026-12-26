//! Local cache maintenance stubs for RV32.

pub use super::asm::flush_icache_all;

/// Completes data preparation prior to instruction cache synchronization.
///
/// # Safety
///
/// Caller must ensure `_range` describes valid memory when used on targets
/// that perform cache maintenance; on flat RV32 M-mode targets this is a no-op.
#[inline]
pub unsafe fn clean_dcache_range_to_pou(_range: crate::cache::CacheRange) {}
