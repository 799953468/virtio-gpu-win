//! Direct3D 12 WDDM 2.0 User-Mode Display Driver (`OpenAdapter12`, `D3D12DDI_SUPPORTED_0003`).
//!
//! Modular layout:
//! - `types`: GPU state, VirGL context wrapper, resource/PSO/descriptor/command structures, and state mappers
//! - `adapter`: `OpenAdapter12`, adapter caps, `FillDDITable`, and device lifecycle
//! - `device`: PSOs, SM5.0/5.1 shaders, root signatures, descriptor heaps, views, queries, fences, and queues
//! - `resource`: committed/placed/shared heaps & resources, GPU VA mapping, residency, and CPU mapping
//! - `cmdlist`: lock-free command list recording, VirGL replay, `ExecuteIndirect`, queries, and deferred readback
//! - `dxgi`: `DXGI1_4_DDI_BASE_FUNCTIONS` callbacks

mod adapter;
mod cmdlist;
mod device;
mod dxgi;
mod resource;
mod types;

#[cfg(test)]
mod tests;

pub use adapter::open_adapter_12;
