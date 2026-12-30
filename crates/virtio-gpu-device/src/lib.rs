#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![allow(clippy::too_many_arguments)]

extern crate alloc;

pub mod bus;
pub mod device;
pub mod escape;

pub use bus::{DmaAllocation, VirtioBusError, VirtioHardwareBus};
pub use device::{
    CapsetEntry, CompletedFence, DeviceError, GpuContext, GpuResource, ScanoutState,
    VirtioGpuDevice, SUBMIT_3D_HEADER_SIZE,
};
