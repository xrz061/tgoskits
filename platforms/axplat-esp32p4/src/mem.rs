//! Flat HP L2MEM physical memory map for ESP32-P4 (no MMU).

use ax_lazyinit::LazyLock;
use ax_memory_addr::{PhysAddr, VirtAddr, VirtAddrRange};
use ax_plat::mem::{
    CpuSharedMemoryModel, DCacheOp, DEFAULT_RAM_FLAGS, IomapAttrs, IomapDecision, IomapError,
    MemIf, PhysMemRegion, StageOneTlbDomain, VirtualAddressSpaceError, VirtualAddressSpaceLayout,
};

unsafe extern "C" {
    fn _skernel();
    fn _ekernel();
    fn __heap_start();
    fn __heap_end();
}

static REGIONS: LazyLock<[PhysMemRegion; 6]> = LazyLock::new(|| {
    let hstart = __heap_start as *const () as usize;
    let hend = __heap_end as *const () as usize;
    let kstart = 0x4FF0_0000usize;
    let kend = hstart;
    let _ = (_skernel, _ekernel);
    [
        PhysMemRegion::new_mmio(0x2000_0000, 0x0002_0000, "clint"),
        PhysMemRegion::new_mmio(0x2080_0000, 0x0002_0000, "clic"),
        PhysMemRegion::new_reserved(kstart, kend.saturating_sub(kstart), "kernel"),
        PhysMemRegion {
            paddr: PhysAddr::from_usize(hstart),
            size: hend.saturating_sub(hstart),
            flags: DEFAULT_RAM_FLAGS,
            name: "hp_l2mem_heap",
        },
        PhysMemRegion::new_mmio(0x500C_2000, 0x0000_2000, "timg"),
        PhysMemRegion::new_mmio(0x500D_2000, 0x0001_1000, "usj_systimer"),
    ]
});

struct MemIfImpl;

#[impl_plat_interface]
impl MemIf for MemIfImpl {
    fn cpu_shared_memory_model() -> CpuSharedMemoryModel {
        CpuSharedMemoryModel::Coherent
    }

    fn stage_one_tlb_domain() -> StageOneTlbDomain {
        StageOneTlbDomain::Unavailable
    }

    fn phys_memory_regions() -> &'static [PhysMemRegion] {
        &*REGIONS
    }

    fn prepare_iomap(
        addr: PhysAddr,
        _size: usize,
        _attrs: IomapAttrs,
    ) -> Result<IomapDecision, IomapError> {
        Ok(IomapDecision::Mapped(VirtAddr::from_usize(addr.as_usize())))
    }

    fn phys_to_virt(paddr: PhysAddr) -> VirtAddr {
        VirtAddr::from_usize(paddr.as_usize())
    }

    fn virt_to_phys(vaddr: VirtAddr) -> PhysAddr {
        PhysAddr::from_usize(vaddr.as_usize())
    }

    fn virtual_address_space() -> Result<VirtualAddressSpaceLayout, VirtualAddressSpaceError> {
        VirtualAddressSpaceLayout::try_new(
            VirtAddrRange::from_start_size(VirtAddr::from_usize(0), 0),
            VirtAddrRange::from_start_size(VirtAddr::from_usize(0x4FF0_0000), 0x0008_0000),
        )
    }

    fn user_aspace_needs_kernel_mappings() -> bool {
        false
    }

    fn dcache_range(_op: DCacheOp, _addr: VirtAddr, _size: usize) {}
}
