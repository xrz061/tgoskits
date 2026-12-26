//! Minimal no-MMU paging metadata placeholder for RV32 M-mode targets.

use ax_memory_addr::{PAGE_SIZE_4K, PhysAddr};
use page_table_generic::PageTableEntry;

use crate::paging::MappingFlags;

pub(crate) const PAGE_SIZE: usize = PAGE_SIZE_4K;
pub(crate) const LEVEL_BITS: &[usize] = &[10, 10];
pub(crate) const MAX_BLOCK_LEVEL: usize = 2;

bitflags::bitflags! {
    /// Placeholder descriptor flags for no-MMU RV32 targets.
    #[derive(Clone, Copy, Debug)]
    pub struct DescriptorFlags: u32 {
        /// Valid flag.
        const V = 1 << 0;
    }
}

/// Placeholder page-table entry for no-MMU RV32 targets.
#[derive(Clone, Copy, Debug, Default)]
#[repr(transparent)]
pub struct Rv32Pte(u32);

/// Native stage-one page-table descriptor type.
pub type Pte = Rv32Pte;

impl PageTableEntry for Rv32Pte {
    type PteConfig = MappingFlags;

    fn new_page(paddr: PhysAddr, config: Self::PteConfig, _is_huge: bool) -> Self {
        let _ = config;
        Self(paddr.as_usize() as u32)
    }

    fn new_table(paddr: PhysAddr) -> Self {
        Self(paddr.as_usize() as u32)
    }

    fn paddr(&self, _is_dir: bool) -> PhysAddr {
        PhysAddr::from_usize((self.0 & !0xfff) as usize)
    }

    fn config(&self, _is_dir: bool) -> Self::PteConfig {
        MappingFlags::empty()
    }

    fn present(&self) -> bool {
        false
    }

    fn huge(&self, _is_dir: bool) -> bool {
        false
    }

    fn unused(&self) -> bool {
        self.0 == 0
    }

    fn clear(&mut self) {
        self.0 = 0;
    }
}
