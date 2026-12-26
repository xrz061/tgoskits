#![cfg_attr(target_arch = "riscv32", no_std)]
#![cfg_attr(target_arch = "riscv32", no_main)]

#[cfg(target_arch = "riscv32")]
mod app_desc;
#[cfg(target_arch = "riscv32")]
mod firmware;

#[cfg(not(target_arch = "riscv32"))]
fn main() {}
