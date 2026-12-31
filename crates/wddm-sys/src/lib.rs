#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![allow(non_camel_case_types, non_snake_case, dead_code)]

//! Windows NT Kernel and WDDM 2.0 (`0x5023`) KMD + D3D11 UMD FFI bindings.
//!
//! All structure sizes and field offsets are verified at compile time and against
//! the official Microsoft WDK 10.0.26100 headers via `tools/verify-wddm-abi`.

pub mod d3d12_umd;
pub mod d3d9_umd;
pub mod kmd;
pub mod nt;
pub mod umd;
