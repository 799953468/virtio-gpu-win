//! Shared WDDM 2.0 KMT paging queue, GPU virtual address, residency, and virtual submission helpers.
//!
//! Centralizes the WDDM 2.0 `STATUS_PENDING` / `E_PENDING` return-code semantics for
//! `pfnMapGpuVirtualAddressCb`, `pfnMakeResidentCb`, `pfnAllocateCb` (`D3DDDI_ALLOCATIONINFO2`),
//! and `pfnSubmitCommandCb` with VirtIO fence telemetry.

use core::mem::size_of;
use wddm_sys::nt::{HANDLE, HRESULT, PVOID, S_OK, UINT};
use wddm_sys::umd::{
    D3DDDICB_CREATEPAGINGQUEUE, D3DDDICB_DEALLOCATE2, D3DDDICB_FREEGPUVIRTUALADDRESS,
    D3DDDICB_SUBMITCOMMAND, D3DDDI_DESTROYPAGINGQUEUE, D3DDDI_DEVICECALLBACKS,
    D3DDDI_MAKERESIDENT, D3DDDI_MAPGPUVIRTUALADDRESS, D3DKMT_HANDLE,
};

const STATUS_PENDING_HR: HRESULT = 0x0000_0103;
const E_PENDING_HR: HRESULT = 0x8000_000Au32 as i32;

/// Returns `true` if a WDDM 2.0 paging/GPU-VA callback succeeded synchronously or asynchronously.
#[inline]
pub fn is_wddm2_ok_or_pending(hr: HRESULT) -> bool {
    hr == S_OK || hr == STATUS_PENDING_HR || hr == E_PENDING_HR
}

/// Creates a WDDM 2.0 paging queue on `h_rt_device`, returning `(hPagingQueue, hSyncObject)`.
pub unsafe fn create_paging_queue(
    kt: *const D3DDDI_DEVICECALLBACKS,
    h_rt_device: HANDLE,
) -> (D3DKMT_HANDLE, D3DKMT_HANDLE) {
    if kt.is_null() || h_rt_device.is_null() {
        return (0, 0);
    }
    if let Some(create_pq) = (*kt).pfnCreatePagingQueueCb {
        let mut pq: D3DDDICB_CREATEPAGINGQUEUE = core::mem::zeroed();
        pq.Priority = 0;
        pq.PhysicalAdapterIndex = 0;
        if create_pq(h_rt_device, &mut pq) == S_OK && pq.hPagingQueue != 0 {
            return (pq.hPagingQueue, pq.hSyncObject);
        }
    }
    (0, 0)
}

/// Destroys a WDDM 2.0 paging queue created via `create_paging_queue`.
pub unsafe fn destroy_paging_queue(
    kt: *const D3DDDI_DEVICECALLBACKS,
    h_rt_device: HANDLE,
    h_paging_queue: D3DKMT_HANDLE,
) {
    if kt.is_null() || h_rt_device.is_null() || h_paging_queue == 0 {
        return;
    }
    if let Some(destroy_pq) = (*kt).pfnDestroyPagingQueueCb {
        let req = D3DDDI_DESTROYPAGINGQUEUE {
            hPagingQueue: h_paging_queue,
        };
        let _ = destroy_pq(h_rt_device, &req);
    }
}

/// Maps a WDDM 2.0 allocation into the device GPU virtual address space and makes it resident.
/// Handles `S_OK`, `STATUS_PENDING` (`0x103`), and `E_PENDING` (`0x8000000A`).
pub unsafe fn map_gpu_va_and_make_resident(
    kt: *const D3DDDI_DEVICECALLBACKS,
    h_rt_device: HANDLE,
    h_paging_queue: D3DKMT_HANDLE,
    h_allocation: D3DKMT_HANDLE,
    byte_size: u64,
) -> u64 {
    if kt.is_null() || h_rt_device.is_null() || h_paging_queue == 0 || h_allocation == 0 {
        return 0;
    }
    let mut gpu_va = 0u64;
    if let Some(map_va) = (*kt).pfnMapGpuVirtualAddressCb {
        let pages = ((byte_size.max(4096) + 4095) & !4095) / 4096;
        let mut map_req: D3DDDI_MAPGPUVIRTUALADDRESS = core::mem::zeroed();
        map_req.hPagingQueue = h_paging_queue;
        map_req.hAllocation = h_allocation;
        map_req.SizeInPages = pages.max(1);
        map_req.Protection = 1; // Read + Write
        let mhr = map_va(h_rt_device, &mut map_req);
        if is_wddm2_ok_or_pending(mhr) && map_req.VirtualAddress != 0 {
            gpu_va = map_req.VirtualAddress;
        }
    }
    if let Some(make_res) = (*kt).pfnMakeResidentCb {
        let list = [h_allocation];
        let mut mr: D3DDDI_MAKERESIDENT = core::mem::zeroed();
        mr.hPagingQueue = h_paging_queue;
        mr.NumAllocations = 1;
        mr.AllocationList = list.as_ptr();
        let _ = make_res(h_rt_device, &mut mr);
    }
    gpu_va
}

/// Frees a GPU virtual address range previously mapped via `map_gpu_va_and_make_resident`.
pub unsafe fn free_gpu_va(
    kt: *const D3DDDI_DEVICECALLBACKS,
    h_rt_device: HANDLE,
    base_address: u64,
    size_bytes: u64,
) {
    if kt.is_null() || h_rt_device.is_null() || base_address == 0 {
        return;
    }
    if let Some(free_fn) = (*kt).pfnFreeGpuVirtualAddressCb {
        let req = D3DDDICB_FREEGPUVIRTUALADDRESS {
            BaseAddress: base_address,
            Size: (size_bytes.max(4096) + 4095) & !4095,
        };
        let _ = free_fn(h_rt_device, &req);
    }
}

/// Deallocates a single WDDM 2.0 KMT allocation handle via `pfnDeallocate2Cb`.
pub unsafe fn deallocate_kmt_handle(
    kt: *const D3DDDI_DEVICECALLBACKS,
    h_rt_device: HANDLE,
    h_allocation: D3DKMT_HANDLE,
) {
    if kt.is_null() || h_rt_device.is_null() || h_allocation == 0 {
        return;
    }
    if let Some(dealloc2) = (*kt).pfnDeallocate2Cb {
        let req = D3DDDICB_DEALLOCATE2 {
            hResource: core::ptr::null_mut(),
            NumAllocations: 1,
            HandleList: &h_allocation,
            Flags: 0,
        };
        let _ = dealloc2(h_rt_device, &req);
    }
}

/// Submits a WDDM 2.0 virtual command packet to `dxgkrnl`/`viogpu3d.sys`, optionally linking
/// a VirtIO hardware fence ID so Windows `VidSch` tracks real host GPU utilization.
pub unsafe fn submit_virtual_command_with_fence(
    kt: *const D3DDDI_DEVICECALLBACKS,
    h_rt_device: HANDLE,
    cmd_buf_gpu_va: u64,
    h_context: HANDLE,
    written_primary: D3DKMT_HANDLE,
    ctx_id: u32,
    virtio_fence_id: u64,
) {
    if h_context.is_null() || cmd_buf_gpu_va == 0 || kt.is_null() || h_rt_device.is_null() {
        return;
    }
    if let Some(submit_cb) = (*kt).pfnSubmitCommandCb {
        let mut sub: D3DDDICB_SUBMITCOMMAND = core::mem::zeroed();
        let mut priv_data = viogpu_abi::ViogpuSubmitPrivateData::new(ctx_id, 0, virtio_fence_id);
        sub.Commands = cmd_buf_gpu_va;
        sub.CommandLength = 64;
        sub.BroadcastContextCount = 1;
        sub.BroadcastContext[0] = h_context;
        if virtio_fence_id != 0 {
            sub.pPrivateDriverData =
                (&mut priv_data as *mut viogpu_abi::ViogpuSubmitPrivateData) as PVOID;
            sub.PrivateDriverDataSize = size_of::<viogpu_abi::ViogpuSubmitPrivateData>() as UINT;
        }
        if written_primary != 0 {
            sub.NumPrimaries = 1;
            sub.WrittenPrimaries[0] = written_primary;
        }
        let _ = submit_cb(h_rt_device, &sub);
    }
}
