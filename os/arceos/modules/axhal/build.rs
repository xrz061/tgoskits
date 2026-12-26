use std::{env, fs, io::Result, path::PathBuf};

use quote::{format_ident, quote};

const SELECTED_PLATFORM_NAME: &str = "selected_platform.rs";
const BUILD_INFO_NAME: &str = "build_info.rs";
const PLATFORM_CRATE_ENV: &str = "AX_PLATFORM_CRATE";
const DEFAULT_PLATFORM_CRATE: &str = "axplat_dyn";

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let kernel_tls = std::env::var_os("CARGO_FEATURE_TLS").is_some()
        && std::env::var_os("CARGO_FEATURE_USPACE").is_none();
    println!("cargo::rustc-check-cfg=cfg(kernel_tls)");
    if kernel_tls {
        println!("cargo::rustc-cfg=kernel_tls");
    }

    println!("cargo:rerun-if-env-changed={PLATFORM_CRATE_ENV}");

    let config = ax_config::load_build_env()?;
    gen_selected_platform()?;
    gen_build_info(config.cpu_capacity)?;
    Ok(())
}

fn gen_selected_platform() -> Result<()> {
    let content = if let Ok(crate_name) = env::var(PLATFORM_CRATE_ENV) {
        selected_platform_source(&crate_name)
    } else if env::var_os("CARGO_FEATURE_DYN_PLAT").is_some() {
        selected_platform_source(DEFAULT_PLATFORM_CRATE)
    } else if env::var_os("CARGO_FEATURE_ESP32P4").is_some() {
        selected_platform_source("axplat_esp32p4")
    } else {
        selected_platform_stub_source()
    };
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    fs::write(out_dir.join(SELECTED_PLATFORM_NAME), content)
}

fn selected_platform_stub_source() -> String {
    quote! {
        pub mod selected {
            pub fn boot_stack_bounds(_cpu_id: usize) -> (ax_memory_addr::VirtAddr, usize) {
                (ax_memory_addr::VirtAddr::from_usize(0), 0)
            }
            pub fn has_dma_cache_maintenance() -> bool {
                false
            }
            pub fn try_init_epoch_offset(_epoch_time_nanos: u64) -> bool {
                false
            }
        }
    }
    .to_string()
}

fn selected_platform_source(crate_name: &str) -> String {
    let crate_ident = format_ident!("{crate_name}");
    quote! {
        pub extern crate #crate_ident as selected;
    }
    .to_string()
}

fn gen_build_info(cpu_capacity: usize) -> Result<()> {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    fs::write(
        out_dir.join(BUILD_INFO_NAME),
        build_info_source(cpu_capacity),
    )
}

fn build_info_source(cpu_capacity: usize) -> String {
    quote! {
        #[cfg(feature = "smp")]
        pub const CPU_CAPACITY: usize = #cpu_capacity;
    }
    .to_string()
}
