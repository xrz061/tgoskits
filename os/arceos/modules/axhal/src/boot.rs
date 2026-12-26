//! Boot-time metadata exposed through boot-protocol-agnostic accessors.

/// Returns kernel boot arguments when the active boot path provides them.
///
/// The facade keeps runtime users independent from whether the arguments came
/// from FDT, UEFI load options, ACPI-related firmware data, or another future
/// boot protocol. The current implementation falls back to FDT
/// `/chosen/bootargs`.
pub fn bootargs() -> Option<&'static str> {
    #[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
    if let Some(bootargs) = axplat_dyn::bootargs() {
        return Some(bootargs);
    }

    crate::dtb::get_chosen_bootargs()
}

/// Reports whether the boot CPU retired the initial wide boot page table as the
/// root for later CPU startup.
///
/// AArch64 replaces every reachable secondary boot root with a minimal
/// transition root. A single-hart T-Head MAE build has no secondary startup
/// and checks that the primary switched roots. Host builds return false.
///
/// The value proves that no later CPU startup loads the wide boot root. It says
/// nothing about TLB invalidation on CPUs that already run.
#[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
pub fn initial_wb_root_retired() -> bool {
    axplat_dyn::initial_wb_root_retired()
}

/// Returns false in test, host-test, and static-platform builds, which have no
/// dynamic boot CPU startup root to retire.
#[cfg(not(all(feature = "dyn-plat", not(any(test, feature = "host-test")))))]
pub fn initial_wb_root_retired() -> bool {
    false
}

/// The validated, reserved physical range of the host archive, if provided.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InitramfsRange {
    /// Physical start address of the reserved boot archive, inclusive.
    pub start: usize,
    /// Physical end address of the reserved boot archive, exclusive.
    pub end: usize,
    /// Whether complete archive pages may be released to the general allocator
    /// after the archive has been consumed.
    pub reclaimable: bool,
}

/// Returns the reserved physical range of the boot host archive, if provided.
///
/// This accessor only inspects the published boot metadata and does not claim
/// archive ownership.
#[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
pub fn initramfs_range() -> Option<InitramfsRange> {
    axplat_dyn::initramfs_range().map(|range| InitramfsRange {
        start: range.start,
        end: range.end,
        reclaimable: range.reclaimable,
    })
}

/// Returns `None` in test, host-test, and static-platform builds, which have no
/// dynamic boot host archive.
#[cfg(not(all(feature = "dyn-plat", not(any(test, feature = "host-test")))))]
pub fn initramfs_range() -> Option<InitramfsRange> {
    None
}

/// Claims the reserved external archive for unpacking and eventual reclamation.
pub fn take_initramfs_range() -> Option<Initramfs> {
    #[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
    {
        axplat_dyn::take_initramfs_range().map(|inner| Initramfs { inner })
    }
    #[cfg(not(all(feature = "dyn-plat", not(any(test, feature = "host-test")))))]
    {
        None
    }
}
/// Unique archive ownership, with the platform lifetime kept inside the HAL.
#[derive(Debug)]
pub struct Initramfs {
    #[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
    inner: axplat_dyn::Initramfs,
    #[cfg(not(all(feature = "dyn-plat", not(any(test, feature = "host-test")))))]
    unavailable: core::convert::Infallible,
}
impl Initramfs {
    /// Borrows the complete immutable archive contents.
    ///
    /// The returned slice remains valid only while this unique archive owner
    /// is alive.
    pub fn bytes(&self) -> &[u8] {
        cfg_select! {
            all(feature = "dyn-plat", not(any(test, feature = "host-test"))) => self.inner.bytes(),
            _ => match self.unavailable {},
        }
    }
    /// Consumes the archive owner and reports complete pages eligible for
    /// transfer to the general allocator.
    ///
    /// Returns `None` when the archive is not reclaimable or does not contain
    /// any complete interior pages. Transfer and confirmation remain the
    /// caller's responsibility.
    pub fn finish(self) -> Option<InitramfsReclaim> {
        cfg_select! {
            all(feature = "dyn-plat", not(any(test, feature = "host-test"))) => {
                self.inner.finish().map(|inner| InitramfsReclaim { inner })
            }
            _ => match self.unavailable {},
        }
    }
}
/// Failure while committing an accepted initramfs transfer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum InitramfsReclaimError {
    /// The inherited resource-pool allocation could not be retired.
    #[error("inherited archive allocation could not be retired from the boot resource pool")]
    ResourcePoolRetirement,
}

/// One-shot transfer of complete archive pages to the general allocator.
///
/// The value is the unique pending credential. Call [`Self::complete`] once
/// the allocator accepts the range, or [`Self::retain`] when the allocator
/// declines it. The boot stage does not retry a retained transfer.
#[must_use = "call complete() after allocator acceptance or retain() to record terminal retention"]
#[derive(Debug)]
pub struct InitramfsReclaim {
    #[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
    inner: axplat_dyn::InitramfsReclaim,
    #[cfg(not(all(feature = "dyn-plat", not(any(test, feature = "host-test")))))]
    unavailable: core::convert::Infallible,
}
impl InitramfsReclaim {
    /// Returns the page-aligned physical range ready to transfer into the
    /// general allocator.
    pub fn range(&self) -> ax_memory_addr::PhysAddrRange {
        cfg_select! {
            all(feature = "dyn-plat", not(any(test, feature = "host-test"))) => {
                let range = self.inner.range();
                ax_memory_addr::PhysAddrRange::from_start_size(
                    (range.start as usize).into(),
                    range.len as usize,
                )
            }
            _ => match self.unavailable {},
        }
    }
    /// Commits an accepted archive transfer to the ordinary allocator.
    ///
    /// Returns an error without publishing a terminal receipt if retiring the
    /// inherited resource-pool allocation fails. That failure is an
    /// unrecoverable internal invariant violation and the caller must not
    /// continue boot with ambiguous ownership.
    ///
    /// # Safety
    /// The allocator must have accepted the entire range and returned `managed`
    /// bytes of capacity for it, excluding any in-range metadata and padding.
    pub unsafe fn complete(
        self,
        managed: core::num::NonZeroUsize,
    ) -> Result<(), InitramfsReclaimError> {
        cfg_select! {
            all(feature = "dyn-plat", not(any(test, feature = "host-test"))) => {
                // SAFETY: forwarded from the caller's successful transfer proof.
                unsafe { self.inner.complete(managed) }
                    .map_err(|_| InitramfsReclaimError::ResourcePoolRetirement)
            }
            _ => {
                let _ = managed;
                match self.unavailable {}
            }
        }
    }
    /// Consumes the pending credential after the allocator declined the range.
    ///
    /// Any inherited resource-pool allocation stays live as an ownership
    /// record rather than a retry credential, and this boot stage does not
    /// retry the transfer. The terminal retained state is recorded with no
    /// public reclaimed receipt.
    pub fn retain(self) {
        cfg_select! {
            all(feature = "dyn-plat", not(any(test, feature = "host-test"))) => self.inner.retain(),
            _ => match self.unavailable {},
        }
    }
}

/// Returns the trusted firmware seed captured during early boot.
pub fn boot_entropy() -> Option<[u8; 32]> {
    #[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
    {
        axplat_dyn::boot_entropy()
    }

    #[cfg(not(all(feature = "dyn-plat", not(any(test, feature = "host-test")))))]
    {
        None
    }
}

/// Returns any deferred boot console failure on static platforms (always `None`).
#[cfg(all(not(feature = "dyn-plat"), not(any(test, feature = "host-test"))))]
#[doc(hidden)]
pub fn deferred_boot_console_failure() -> Option<&'static str> {
    None
}

#[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
pub use axplat_dyn::boot_resources;
#[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
#[doc(hidden)]
pub use axplat_dyn::deferred_boot_console_failure;
/// Reports host archive pages transferred to the general allocator.
#[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
pub use axplat_dyn::reclaimed_initramfs;
#[cfg(all(feature = "dyn-plat", not(any(test, feature = "host-test"))))]
pub use axplat_dyn::{ExecutionSnapshot, HandoffError, PhysicalRange};
