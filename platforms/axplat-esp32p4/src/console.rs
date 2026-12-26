//! USB-Serial-JTAG console backend for ESP32-P4.

use core::ptr::{read_volatile, write_volatile};

use ax_plat::console::{
    ConsoleDeviceIdError, ConsoleDeviceIdResult, ConsoleHandoffResult, ConsoleIf, ConsoleIrqEvent,
    SerialAddress,
};

const USJ_EP1_REG: usize = 0x500D_2000;
const USJ_EP1_CONF_REG: usize = 0x500D_2004;
const USJ_WR_DONE: u32 = 1 << 0;
const USJ_SERIAL_IN_EP_DATA_FREE: u32 = 1 << 1;
const USJ_SERIAL_OUT_EP_DATA_AVAIL: u32 = 1 << 2;
const TX_SPIN_LIMIT: u32 = 200_000;

fn write_byte_raw(b: u8) -> bool {
    let mut spins = 0u32;
    while unsafe { read_volatile(USJ_EP1_CONF_REG as *const u32) } & USJ_SERIAL_IN_EP_DATA_FREE == 0
    {
        spins = spins.wrapping_add(1);
        if spins >= TX_SPIN_LIMIT {
            return false;
        }
    }
    unsafe { write_volatile(USJ_EP1_REG as *mut u32, b as u32) };
    true
}

fn flush_tx() {
    unsafe { write_volatile(USJ_EP1_CONF_REG as *mut u32, USJ_WR_DONE) };
}

struct ConsoleIfImpl;

#[impl_plat_interface]
impl ConsoleIf for ConsoleIfImpl {
    fn write_bytes(bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut buffered = 0usize;
        for &b in bytes {
            if !write_byte_raw(b) {
                break;
            }
            buffered += 1;
            if b == b'\n' || buffered >= 64 {
                flush_tx();
                buffered = 0;
            }
        }
        if buffered > 0 {
            flush_tx();
        }
    }

    fn read_bytes(bytes: &mut [u8]) -> usize {
        let mut count = 0;
        for slot in bytes.iter_mut() {
            let conf = unsafe { read_volatile(USJ_EP1_CONF_REG as *const u32) };
            if conf & USJ_SERIAL_OUT_EP_DATA_AVAIL == 0 {
                break;
            }
            *slot = (unsafe { read_volatile(USJ_EP1_REG as *const u32) } & 0xFF) as u8;
            count += 1;
        }
        count
    }

    fn device_id() -> ConsoleDeviceIdResult {
        Err(ConsoleDeviceIdError::NotSpecified)
    }

    fn early_serial_address() -> Option<SerialAddress> {
        None
    }

    fn begin_runtime_handoff() -> ConsoleHandoffResult {
        Ok(())
    }

    fn commit_runtime_handoff() -> ConsoleHandoffResult {
        Ok(())
    }

    fn rollback_runtime_handoff() -> ConsoleHandoffResult {
        Ok(())
    }

    fn fail_runtime_handoff_closed() {}

    fn irq_num() -> Option<irq_framework::IrqId> {
        None
    }

    fn set_input_irq_enabled(_enabled: bool) {}

    fn handle_irq() -> ConsoleIrqEvent {
        ConsoleIrqEvent::empty()
    }
}
