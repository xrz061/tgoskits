//! Portable 64-bit atomic types.
//!
//! On targets with native 64-bit atomics, this crate re-exports
//! `core::sync::atomic::{AtomicI64, AtomicU64}` directly with zero overhead.
//! On 32-bit targets without native 64-bit atomics (such as `riscv32`), it
//! wraps `portable_atomic::{AtomicI64, AtomicU64}` and provides `try_update`.

#![no_std]

#[cfg(target_has_atomic = "64")]
pub use core::sync::atomic::{AtomicI64, AtomicU64};

#[cfg(not(target_has_atomic = "64"))]
mod fallback {
    use core::{fmt, sync::atomic::Ordering};

    #[cfg(all(target_arch = "riscv32", target_os = "none"))]
    struct IrqGuard(usize);

    #[cfg(all(target_arch = "riscv32", target_os = "none"))]
    impl IrqGuard {
        #[inline]
        fn enter() -> Self {
            let prev: usize;
            // SAFETY: bare-metal RV32 M-mode kernel; atomically clears and
            // captures `mstatus.MIE` (bit 3) so neither a local IRQ nor
            // preemption can re-enter `portable-atomic`'s internal SeqLock.
            unsafe {
                core::arch::asm!(
                    "csrrci {prev}, mstatus, 8",
                    prev = out(reg) prev,
                    options(nomem, nostack),
                );
            }
            Self(prev & 8)
        }
    }

    #[cfg(all(target_arch = "riscv32", target_os = "none"))]
    impl Drop for IrqGuard {
        #[inline]
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: restores the prior `mstatus.MIE` bit saved by `enter()`.
                unsafe {
                    core::arch::asm!("csrsi mstatus, 8", options(nomem, nostack));
                }
            }
        }
    }

    #[cfg(not(all(target_arch = "riscv32", target_os = "none")))]
    struct IrqGuard;

    #[cfg(not(all(target_arch = "riscv32", target_os = "none")))]
    impl IrqGuard {
        #[inline]
        fn enter() -> Self {
            Self
        }
    }

    /// Portable 64-bit unsigned atomic integer.
    #[repr(transparent)]
    pub struct AtomicU64(portable_atomic::AtomicU64);

    impl AtomicU64 {
        #[inline]
        pub const fn new(v: u64) -> Self {
            Self(portable_atomic::AtomicU64::new(v))
        }

        #[inline]
        pub fn get_mut(&mut self) -> &mut u64 {
            self.0.get_mut()
        }

        #[inline]
        pub fn into_inner(self) -> u64 {
            self.0.into_inner()
        }

        #[inline]
        pub fn load(&self, order: Ordering) -> u64 {
            let _irq = IrqGuard::enter();
            self.0.load(order)
        }

        #[inline]
        pub fn store(&self, val: u64, order: Ordering) {
            let _irq = IrqGuard::enter();
            self.0.store(val, order);
        }

        #[inline]
        pub fn swap(&self, val: u64, order: Ordering) -> u64 {
            let _irq = IrqGuard::enter();
            self.0.swap(val, order)
        }

        #[inline]
        pub fn compare_exchange(
            &self,
            current: u64,
            new: u64,
            success: Ordering,
            failure: Ordering,
        ) -> Result<u64, u64> {
            let _irq = IrqGuard::enter();
            self.0.compare_exchange(current, new, success, failure)
        }

        #[inline]
        pub fn compare_exchange_weak(
            &self,
            current: u64,
            new: u64,
            success: Ordering,
            failure: Ordering,
        ) -> Result<u64, u64> {
            let _irq = IrqGuard::enter();
            self.0.compare_exchange_weak(current, new, success, failure)
        }

        #[inline]
        pub fn fetch_add(&self, val: u64, order: Ordering) -> u64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_add(val, order)
        }

        #[inline]
        pub fn fetch_sub(&self, val: u64, order: Ordering) -> u64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_sub(val, order)
        }

        #[inline]
        pub fn fetch_and(&self, val: u64, order: Ordering) -> u64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_and(val, order)
        }

        #[inline]
        pub fn fetch_or(&self, val: u64, order: Ordering) -> u64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_or(val, order)
        }

        #[inline]
        pub fn fetch_xor(&self, val: u64, order: Ordering) -> u64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_xor(val, order)
        }

        #[inline]
        pub fn fetch_nand(&self, val: u64, order: Ordering) -> u64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_nand(val, order)
        }

        #[inline]
        pub fn fetch_max(&self, val: u64, order: Ordering) -> u64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_max(val, order)
        }

        #[inline]
        pub fn fetch_min(&self, val: u64, order: Ordering) -> u64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_min(val, order)
        }

        #[inline]
        pub fn fetch_update<F>(
            &self,
            set_order: Ordering,
            fetch_order: Ordering,
            f: F,
        ) -> Result<u64, u64>
        where
            F: FnMut(u64) -> Option<u64>,
        {
            let _irq = IrqGuard::enter();
            self.0.fetch_update(set_order, fetch_order, f)
        }

        #[inline]
        pub fn try_update<F>(
            &self,
            set_order: Ordering,
            fetch_order: Ordering,
            f: F,
        ) -> Result<u64, u64>
        where
            F: FnMut(u64) -> Option<u64>,
        {
            let _irq = IrqGuard::enter();
            self.0.fetch_update(set_order, fetch_order, f)
        }

        #[inline]
        pub const fn as_ptr(&self) -> *mut u64 {
            self.0.as_ptr()
        }

        /// Creates a shared atomic reference from a raw aligned pointer.
        ///
        /// # Safety
        ///
        /// `ptr` must be non-null, properly aligned for `Self`, valid for reads and
        /// writes for lifetime `'a`, and not concurrently accessed through
        /// non-atomic references.
        #[inline]
        pub unsafe fn from_ptr<'a>(ptr: *mut u64) -> &'a Self {
            unsafe { &*(ptr.cast::<Self>()) }
        }
    }

    impl Default for AtomicU64 {
        #[inline]
        fn default() -> Self {
            Self::new(0)
        }
    }

    impl From<u64> for AtomicU64 {
        #[inline]
        fn from(v: u64) -> Self {
            Self::new(v)
        }
    }

    impl fmt::Debug for AtomicU64 {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt::Debug::fmt(&self.load(Ordering::Relaxed), f)
        }
    }

    /// Portable 64-bit signed atomic integer.
    #[repr(transparent)]
    pub struct AtomicI64(portable_atomic::AtomicI64);

    impl AtomicI64 {
        #[inline]
        pub const fn new(v: i64) -> Self {
            Self(portable_atomic::AtomicI64::new(v))
        }

        #[inline]
        pub fn get_mut(&mut self) -> &mut i64 {
            self.0.get_mut()
        }

        #[inline]
        pub fn into_inner(self) -> i64 {
            self.0.into_inner()
        }

        #[inline]
        pub fn load(&self, order: Ordering) -> i64 {
            let _irq = IrqGuard::enter();
            self.0.load(order)
        }

        #[inline]
        pub fn store(&self, val: i64, order: Ordering) {
            let _irq = IrqGuard::enter();
            self.0.store(val, order);
        }

        #[inline]
        pub fn swap(&self, val: i64, order: Ordering) -> i64 {
            let _irq = IrqGuard::enter();
            self.0.swap(val, order)
        }

        #[inline]
        pub fn compare_exchange(
            &self,
            current: i64,
            new: i64,
            success: Ordering,
            failure: Ordering,
        ) -> Result<i64, i64> {
            let _irq = IrqGuard::enter();
            self.0.compare_exchange(current, new, success, failure)
        }

        #[inline]
        pub fn compare_exchange_weak(
            &self,
            current: i64,
            new: i64,
            success: Ordering,
            failure: Ordering,
        ) -> Result<i64, i64> {
            let _irq = IrqGuard::enter();
            self.0.compare_exchange_weak(current, new, success, failure)
        }

        #[inline]
        pub fn fetch_add(&self, val: i64, order: Ordering) -> i64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_add(val, order)
        }

        #[inline]
        pub fn fetch_sub(&self, val: i64, order: Ordering) -> i64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_sub(val, order)
        }

        #[inline]
        pub fn fetch_and(&self, val: i64, order: Ordering) -> i64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_and(val, order)
        }

        #[inline]
        pub fn fetch_or(&self, val: i64, order: Ordering) -> i64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_or(val, order)
        }

        #[inline]
        pub fn fetch_xor(&self, val: i64, order: Ordering) -> i64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_xor(val, order)
        }

        #[inline]
        pub fn fetch_nand(&self, val: i64, order: Ordering) -> i64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_nand(val, order)
        }

        #[inline]
        pub fn fetch_max(&self, val: i64, order: Ordering) -> i64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_max(val, order)
        }

        #[inline]
        pub fn fetch_min(&self, val: i64, order: Ordering) -> i64 {
            let _irq = IrqGuard::enter();
            self.0.fetch_min(val, order)
        }

        #[inline]
        pub fn fetch_update<F>(
            &self,
            set_order: Ordering,
            fetch_order: Ordering,
            f: F,
        ) -> Result<i64, i64>
        where
            F: FnMut(i64) -> Option<i64>,
        {
            let _irq = IrqGuard::enter();
            self.0.fetch_update(set_order, fetch_order, f)
        }

        #[inline]
        pub fn try_update<F>(
            &self,
            set_order: Ordering,
            fetch_order: Ordering,
            f: F,
        ) -> Result<i64, i64>
        where
            F: FnMut(i64) -> Option<i64>,
        {
            let _irq = IrqGuard::enter();
            self.0.fetch_update(set_order, fetch_order, f)
        }

        #[inline]
        pub const fn as_ptr(&self) -> *mut i64 {
            self.0.as_ptr()
        }

        /// Creates a shared atomic reference from a raw aligned pointer.
        ///
        /// # Safety
        ///
        /// `ptr` must be non-null, properly aligned for `Self`, valid for reads and
        /// writes for lifetime `'a`, and not concurrently accessed through
        /// non-atomic references.
        #[inline]
        pub unsafe fn from_ptr<'a>(ptr: *mut i64) -> &'a Self {
            unsafe { &*(ptr.cast::<Self>()) }
        }
    }

    impl Default for AtomicI64 {
        #[inline]
        fn default() -> Self {
            Self::new(0)
        }
    }

    impl From<i64> for AtomicI64 {
        #[inline]
        fn from(v: i64) -> Self {
            Self::new(v)
        }
    }

    impl fmt::Debug for AtomicI64 {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt::Debug::fmt(&self.load(Ordering::Relaxed), f)
        }
    }
}

#[cfg(not(target_has_atomic = "64"))]
pub use fallback::{AtomicI64, AtomicU64};
