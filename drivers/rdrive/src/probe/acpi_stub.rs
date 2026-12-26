//! Stub ACPI discovery module for targets without 64-bit atomics (e.g., RV32 MCUs).

use alloc::{string::String, vec::Vec};
use core::marker::PhantomData;

pub use rdif_base::irq::{AcpiGsiRoute, AcpiIrqPolarity, AcpiIrqTrigger};

use super::OnProbeError;
use crate::{
    DeviceId, DriverGeneric, PlatformDevice, error::DriverError, register::DriverRegister,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiRoot {
    pub rsdp: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiId {
    pub hid: &'static str,
    pub cids: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiPciEcam {
    pub segment_group: u16,
    pub start_bus: u8,
    pub end_bus: u8,
    pub base_address: u64,
    pub dma_coherent: Option<bool>,
}

impl AcpiPciEcam {
    pub fn size(&self) -> usize {
        0
    }
}

#[derive(Debug, Clone, Default)]
pub struct AcpiRouting;

impl AcpiRouting {
    pub fn resolve_gsi(&self, _gsi: u32) -> Option<AcpiGsiRoute> {
        None
    }

    pub fn resolve_vector(&self, _vector: usize) -> Option<AcpiGsiRoute> {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiResourceRange {
    pub base: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpiSerialInterface {
    Ns16550,
    Other(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpiSerialAddressSpace {
    Memory,
    Io,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiSerialConsole {
    pub address_space: AcpiSerialAddressSpace,
    pub registers: AcpiResourceRange,
    pub baud_rate: Option<u32>,
    pub interface: AcpiSerialInterface,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpiResourceAddressSpace {
    SystemMemory,
    SystemIo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiResourceAddress {
    pub space: AcpiResourceAddressSpace,
    pub address: u64,
    pub access_size: u8,
    pub bit_width: u8,
    pub bit_offset: u8,
}

pub struct AcpiInfo<'a> {
    pub root: &'a System,
    pub path: &'a str,
    pub irq_route: Option<AcpiGsiRoute>,
    _marker: PhantomData<&'a ()>,
}

impl<'a> AcpiInfo<'a> {
    pub const fn irq_route(&self) -> Option<AcpiGsiRoute> {
        self.irq_route
    }

    pub fn hid(&self) -> Option<&str> {
        None
    }

    pub fn cids(&self) -> &[String] {
        &[]
    }

    pub fn memory_ranges(&self) -> &[AcpiResourceRange] {
        &[]
    }

    pub fn io_ranges(&self) -> &[AcpiResourceRange] {
        &[]
    }

    pub fn irq_routes(&self) -> &[AcpiGsiRoute] {
        &[]
    }

    pub fn dma_coherent(&self) -> Option<bool> {
        None
    }
}

pub struct ProbeAcpi<'a> {
    _marker: PhantomData<&'a ()>,
}

impl<'a> ProbeAcpi<'a> {
    pub fn info(&self) -> &AcpiInfo<'a> {
        unreachable!("ACPI is unsupported on this target")
    }

    pub fn device_id(&self) -> DeviceId {
        unreachable!("ACPI is unsupported on this target")
    }

    pub fn into_platform_device(self) -> PlatformDevice {
        unreachable!("ACPI is unsupported on this target")
    }

    pub fn into_parts(self) -> (AcpiInfo<'a>, PlatformDevice) {
        unreachable!("ACPI is unsupported on this target")
    }

    pub fn register_root_resource_device<T: DriverGeneric>(&self, _device: T) {
        unreachable!("ACPI is unsupported on this target")
    }
}

pub type FnOnProbe = for<'a> fn(ProbeAcpi<'a>) -> Result<(), OnProbeError>;

pub struct System;

impl System {
    pub fn pci_ecam_regions(&self) -> &[AcpiPciEcam] {
        &[]
    }

    pub fn routing(&self) -> &AcpiRouting {
        unreachable!("ACPI is unsupported on this target")
    }

    pub fn path_to_device_id(&self, _path: &str) -> Option<DeviceId> {
        None
    }

    pub fn resource_address_to_device_id(&self, _address: AcpiResourceAddress) -> Option<DeviceId> {
        None
    }

    pub fn pci_irq_for_endpoint<T>(
        &self,
        _info: T,
    ) -> Result<Option<crate::IrqConfig>, OnProbeError> {
        Ok(None)
    }

    pub fn serial_console(&self) -> Result<Option<AcpiSerialConsole>, DriverError> {
        Ok(None)
    }

    pub fn serial_console_irq(&self) -> Option<AcpiGsiRoute> {
        None
    }

    pub fn serial_clock_freq(&self, _path: &str) -> Option<u32> {
        None
    }
}

pub fn check_root(_root: AcpiRoot) -> Result<(), DriverError> {
    Err(DriverError::Unsupported("ACPI unsupported on this target"))
}

pub fn init(_root: AcpiRoot) -> Result<(), DriverError> {
    Err(DriverError::Unsupported("ACPI unsupported on this target"))
}

pub fn init_without_aml(_root: AcpiRoot) -> Result<(), DriverError> {
    Err(DriverError::Unsupported("ACPI unsupported on this target"))
}

pub fn try_probe_register(
    _register: &DriverRegister,
) -> Option<Result<Vec<Result<(), OnProbeError>>, super::ProbeError>> {
    None
}

pub fn try_system() -> Option<&'static System> {
    None
}

pub fn with_acpi<T>(_f: impl FnOnce(&System) -> T) -> Option<T> {
    None
}

pub fn spcr_console_device_id() -> Option<DeviceId> {
    None
}
