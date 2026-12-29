#![no_std]
#![no_main]
#![allow(clippy::missing_safety_doc)]

//! Windows WDDM 2.0 VirtIO-GPU 3D Kernel-Mode Display Miniport Driver (`viogpu3d.sys`).
//!
//! Entry point: `DriverEntry` registers our WDDM 2.0 `DRIVER_INITIALIZATION_DATA`
//! table with `dxgkrnl.sys` via `DxgkInitialize`.

extern crate alloc;

pub mod alloc_km;
pub mod bus;
pub mod ddi;

use wddm_sys::nt::{DRIVER_OBJECT, NTSTATUS, UNICODE_STRING};

/// Windows Kernel Driver entry point (`/ENTRY:DriverEntry`).
#[no_mangle]
pub unsafe extern "system" fn DriverEntry(
    driver_object: *mut DRIVER_OBJECT,
    registry_path: *mut UNICODE_STRING,
) -> NTSTATUS {
    ddi::driver_entry(driver_object, registry_path)
}
