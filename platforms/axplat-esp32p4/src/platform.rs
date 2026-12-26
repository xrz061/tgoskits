//! Platform identity for ESP32-P4.

use ax_plat::platform::PlatformInfoIf;

struct PlatformInfoIfImpl;

#[impl_plat_interface]
impl PlatformInfoIf for PlatformInfoIfImpl {
    fn platform_name() -> &'static str {
        "esp32p4"
    }
}
