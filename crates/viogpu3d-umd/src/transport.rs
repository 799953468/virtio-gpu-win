//! Transport abstraction bridging UMD / Vulkan ICD / CLI tools to `viogpu3d.sys`
//! via WDDM `pfnEscapeCb`, Windows `gdi32.dll` `D3DKMTEscape`, or an in-process test backend.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::OnceLock;

/// Maximum per-thread TLS scratch buffer capacity retained across calls (2 MiB).
/// Full-frame 4K transfers use `*_inplace` directly on `ShadowBuffer` and bypass TLS scratch,
/// so capping retention at 2 MiB prevents worker threads from hoarding 33+ MiB indefinitely.
const MAX_RETAINED_TLS_SCRATCH: usize = 2 * 1024 * 1024;

thread_local! {
    /// Reusable per-thread escape transfer bounce buffer avoiding `VirtualAlloc` / `VirtualFree`
    /// churn on repeated `Submit3d`, `TransferFromHost3d`, and `TransferToHost3d` calls.
    static TRANSFER_SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Ensures `buf` has length `needed` without zero-filling newly exposed bytes that the caller
/// is about to overwrite completely.
#[inline]
unsafe fn resize_scratch_uninit(buf: &mut Vec<u8>, needed: usize) {
    if buf.capacity() < needed {
        let extra = needed.saturating_sub(buf.len());
        buf.reserve(extra);
    }
    buf.set_len(needed);
}

#[inline]
fn trim_tls_scratch(buf: &mut Vec<u8>) {
    if buf.capacity() > MAX_RETAINED_TLS_SCRATCH {
        buf.clear();
        buf.shrink_to_fit();
    }
}

use viogpu_abi::{
    ViogpuEscapeAdapterCaps, ViogpuEscapeCreateContext, ViogpuEscapeCreateResource3d,
    ViogpuEscapeDestroyContext, ViogpuEscapeFence, ViogpuEscapeFlushScanout, ViogpuEscapeGetCapset,
    ViogpuEscapeHeader, ViogpuEscapeOpcode, ViogpuEscapeResourceOp, ViogpuEscapeSubmit3d,
    ViogpuEscapeTransfer3d, ViogpuEscapeUmdDiag, ViogpuEscapeUmdLog, ViogpuStatus,
};
use virtio_gpu_proto::gpu::{VirtioGpuBox, VirtioGpuRect};
use wddm_sys::nt::{HANDLE, HRESULT, LUID, NTSTATUS, PVOID, STATUS_SUCCESS, S_OK};
use wddm_sys::umd::{
    D3DDDICB_ESCAPE, D3DDDI_DEVICECALLBACKS, D3DKMT_ADAPTERINFO, D3DKMT_CLOSEADAPTER,
    D3DKMT_ENUMADAPTERS2, D3DKMT_ESCAPE, D3DKMT_HANDLE, D3DKMT_OPENADAPTERFROMLUID,
};

/// Abstract transport channel capable of dispatching `viogpu-abi` escape buffers to KMD.
pub trait EscapeTransport: Send {
    fn escape(&mut self, data: &mut [u8]) -> Result<(), ViogpuStatus>;
}

/// WDDM Runtime callback transport using `D3DDDI_DEVICECALLBACKS::pfnEscapeCb`,
/// with automatic fallback to `D3dkmtTransport` when invoked outside a full thunk context.
pub struct WddmCallbackTransport {
    h_rt_adapter: HANDLE,
    h_rt_device: HANDLE,
    pfn_escape_cb: Option<unsafe extern "system" fn(HANDLE, *const D3DDDICB_ESCAPE) -> HRESULT>,
    fallback: Option<D3dkmtTransport>,
}

unsafe impl Send for WddmCallbackTransport {}

impl WddmCallbackTransport {
    pub fn new(
        h_rt_adapter: HANDLE,
        h_rt_device: HANDLE,
        callbacks: *const D3DDDI_DEVICECALLBACKS,
    ) -> Self {
        let pfn_escape_cb = if callbacks.is_null() {
            None
        } else {
            unsafe { (*callbacks).pfnEscapeCb }
        };
        Self {
            h_rt_adapter,
            h_rt_device,
            pfn_escape_cb,
            fallback: None,
        }
    }
}

impl EscapeTransport for WddmCallbackTransport {
    fn escape(&mut self, data: &mut [u8]) -> Result<(), ViogpuStatus> {
        if let Some(esc_fn) = self.pfn_escape_cb {
            if !self.h_rt_adapter.is_null() {
                let args = D3DDDICB_ESCAPE {
                    hDevice: self.h_rt_device,
                    Flags: 0,
                    pPrivateDriverData: data.as_mut_ptr() as PVOID,
                    PrivateDriverDataSize: data.len() as u32,
                    hContext: core::ptr::null_mut(),
                };
                // Per WDK d3dumddi.h: PFND3DDDI_ESCAPECB takes `hAdapter` (NOT `hDevice`) as parameter 1.
                // Never fall back to `D3dkmtTransport::open_first_viogpu()` when `pfnEscapeCb` is
                // wired up: if KMD already returned an error/timeout/device-removed status,
                // re-opening a fresh `hDevice=0` adapter handle would duplicate commands, leak
                // device-owned resources, and stall AppContainer processes enumerating adapters.
                let hr: HRESULT = unsafe { esc_fn(self.h_rt_adapter, &args) };
                if hr == S_OK {
                    return check_escape_header_status(data);
                }
                return Err(read_escape_header_error(data));
            }
        }
        if self.fallback.is_none() {
            if let Some((tr, _)) = D3dkmtTransport::open_first_viogpu() {
                self.fallback = Some(tr);
            }
        }
        match self.fallback.as_mut() {
            Some(tr) => tr.escape(data),
            None => Err(ViogpuStatus::DeviceError),
        }
    }
}

/// Dynamic loader for `gdi32.dll` `D3DKMT*` functions (used by Vulkan ICD & `viogpu-ctl.exe`).
pub struct D3dkmtTransport {
    h_adapter: D3DKMT_HANDLE,
    pfn_escape: unsafe extern "system" fn(*const D3DKMT_ESCAPE) -> NTSTATUS,
    pfn_close: unsafe extern "system" fn(*const D3DKMT_CLOSEADAPTER) -> NTSTATUS,
}

unsafe impl Send for D3dkmtTransport {}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleA(lp_module_name: *const u8) -> *mut c_void;
    fn LoadLibraryA(lp_lib_file_name: *const u8) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
}

#[derive(Clone, Copy)]
struct Gdi32D3dkmtFns {
    enum_adapters2: unsafe extern "system" fn(*mut D3DKMT_ENUMADAPTERS2) -> NTSTATUS,
    open_from_luid: unsafe extern "system" fn(*mut D3DKMT_OPENADAPTERFROMLUID) -> NTSTATUS,
    escape: unsafe extern "system" fn(*const D3DKMT_ESCAPE) -> NTSTATUS,
    close_adapter: unsafe extern "system" fn(*const D3DKMT_CLOSEADAPTER) -> NTSTATUS,
}

static GDI32_D3DKMT: OnceLock<Option<Gdi32D3dkmtFns>> = OnceLock::new();

fn resolve_gdi32_d3dkmt() -> Option<Gdi32D3dkmtFns> {
    *GDI32_D3DKMT.get_or_init(|| unsafe {
        let mut gdi = GetModuleHandleA(b"gdi32.dll\0".as_ptr());
        if gdi.is_null() {
            gdi = LoadLibraryA(b"gdi32.dll\0".as_ptr());
        }
        if gdi.is_null() {
            return None;
        }
        let p_enum = GetProcAddress(gdi, b"D3DKMTEnumAdapters2\0".as_ptr());
        let p_open = GetProcAddress(gdi, b"D3DKMTOpenAdapterFromLuid\0".as_ptr());
        let p_esc = GetProcAddress(gdi, b"D3DKMTEscape\0".as_ptr());
        let p_close = GetProcAddress(gdi, b"D3DKMTCloseAdapter\0".as_ptr());
        if p_enum.is_null() || p_open.is_null() || p_esc.is_null() || p_close.is_null() {
            return None;
        }
        Some(Gdi32D3dkmtFns {
            enum_adapters2: core::mem::transmute(p_enum),
            open_from_luid: core::mem::transmute(p_open),
            escape: core::mem::transmute(p_esc),
            close_adapter: core::mem::transmute(p_close),
        })
    })
}

impl D3dkmtTransport {
    /// Enumerates all WDDM display adapters visible on the current Windows machine.
    pub fn enum_adapters() -> Vec<D3DKMT_ADAPTERINFO> {
        let Some(fns) = resolve_gdi32_d3dkmt() else {
            return Vec::new();
        };
        unsafe {
            let mut query = D3DKMT_ENUMADAPTERS2 {
                NumAdapters: 0,
                pAdapters: core::ptr::null_mut(),
            };
            if (fns.enum_adapters2)(&mut query) != STATUS_SUCCESS || query.NumAdapters == 0 {
                return Vec::new();
            }
            let mut list = vec![D3DKMT_ADAPTERINFO::default(); query.NumAdapters as usize];
            query.pAdapters = list.as_mut_ptr();
            if (fns.enum_adapters2)(&mut query) != STATUS_SUCCESS {
                return Vec::new();
            }
            list.truncate(query.NumAdapters as usize);
            list
        }
    }

    /// Opens a specific WDDM adapter by LUID for direct `D3DKMTEscape` calls.
    pub fn open_by_luid(luid: LUID) -> Option<Self> {
        let fns = resolve_gdi32_d3dkmt()?;
        unsafe {
            let mut req = D3DKMT_OPENADAPTERFROMLUID {
                AdapterLuid: luid,
                hAdapter: 0,
            };
            if (fns.open_from_luid)(&mut req) != STATUS_SUCCESS || req.hAdapter == 0 {
                return None;
            }
            Some(Self {
                h_adapter: req.hAdapter,
                pfn_escape: fns.escape,
                pfn_close: fns.close_adapter,
            })
        }
    }

    /// Searches all WDDM adapters and opens the first one responding to `ViogpuEscapeOpcode::QueryAdapterCaps`.
    pub fn open_first_viogpu() -> Option<(Self, ViogpuEscapeAdapterCaps)> {
        for info in Self::enum_adapters() {
            if let Some(mut tr) = Self::open_by_luid(info.AdapterLuid) {
                if let Ok(caps) = query_adapter_caps(&mut tr) {
                    return Some((tr, caps));
                }
            }
        }
        None
    }
}

impl Drop for D3dkmtTransport {
    fn drop(&mut self) {
        let close = D3DKMT_CLOSEADAPTER {
            hAdapter: self.h_adapter,
        };
        unsafe {
            let _ = (self.pfn_close)(&close);
        }
    }
}

impl EscapeTransport for D3dkmtTransport {
    fn escape(&mut self, data: &mut [u8]) -> Result<(), ViogpuStatus> {
        let esc = D3DKMT_ESCAPE {
            hAdapter: self.h_adapter,
            hDevice: 0,
            Type: 0, // D3DKMT_ESCAPE_DRIVERPRIVATE
            Flags: 0,
            pPrivateDriverData: data.as_mut_ptr() as PVOID,
            PrivateDriverDataSize: data.len() as u32,
            hContext: 0,
        };
        let status = unsafe { (self.pfn_escape)(&esc) };
        if status != STATUS_SUCCESS {
            return Err(ViogpuStatus::DeviceError);
        }
        check_escape_header_status(data)
    }
}

fn map_raw_escape_status(raw: i32) -> ViogpuStatus {
    match raw {
        0 => ViogpuStatus::Ok,
        -1 => ViogpuStatus::InvalidMagic,
        -2 => ViogpuStatus::UnsupportedVersion,
        -3 => ViogpuStatus::InvalidOpcode,
        -4 => ViogpuStatus::InvalidParameter,
        -5 => ViogpuStatus::BufferTooSmall,
        -6 => ViogpuStatus::NotSupported,
        -7 => ViogpuStatus::OutOfMemory,
        -8 => ViogpuStatus::NotFound,
        -9 => ViogpuStatus::Timeout,
        _ => ViogpuStatus::DeviceError,
    }
}

fn check_escape_header_status(data: &[u8]) -> Result<(), ViogpuStatus> {
    if data.len() < size_of::<ViogpuEscapeHeader>() {
        return Err(ViogpuStatus::BufferTooSmall);
    }
    let hdr = unsafe { core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeHeader) };
    if hdr.status == ViogpuStatus::Ok as i32 {
        Ok(())
    } else {
        Err(map_raw_escape_status(hdr.status))
    }
}

fn read_escape_header_error(data: &[u8]) -> ViogpuStatus {
    if data.len() < size_of::<ViogpuEscapeHeader>() {
        return ViogpuStatus::DeviceError;
    }
    let hdr = unsafe { core::ptr::read_unaligned(data.as_ptr() as *const ViogpuEscapeHeader) };
    if hdr.status != ViogpuStatus::Ok as i32 {
        map_raw_escape_status(hdr.status)
    } else {
        ViogpuStatus::DeviceError
    }
}

// High-level typed Escape helpers usable by both D3D11 UMD, Vulkan ICD, and `viogpu-ctl`.

pub fn query_adapter_caps(
    transport: &mut dyn EscapeTransport,
) -> Result<ViogpuEscapeAdapterCaps, ViogpuStatus> {
    let mut header = ViogpuEscapeHeader::new(
        ViogpuEscapeOpcode::QueryAdapterCaps,
        size_of::<ViogpuEscapeAdapterCaps>() as u32,
    );
    // Pre-seed sentinel error status so non-VirtIO adapters (e.g., BasicDisplay/WARP) that
    // ignore unknown private escapes without modifying the buffer are cleanly rejected.
    header.status = ViogpuStatus::NotSupported as i32;
    let mut req = ViogpuEscapeAdapterCaps {
        header,
        ..ViogpuEscapeAdapterCaps::default()
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeAdapterCaps) as *mut u8,
            size_of::<ViogpuEscapeAdapterCaps>(),
        )
    };
    transport.escape(slice)?;
    if req.driver_version_major == 0 && req.driver_version_minor == 0 && req.driver_version_patch == 0
    {
        return Err(ViogpuStatus::NotSupported);
    }
    Ok(req)
}

/// Queries the host VirGL capset (`VIRGL` / `VIRGL2`) for `virgl_caps_v1.max_samples`
/// (byte offset 284 in the capset payload) and clamps it to the largest supported power of two
/// in `{1, 2, 4, 8}`. Falls back to `4` (mandatory D3D11 FL11 MSAA) when the capset is unavailable.
pub fn escape_query_virgl_max_samples(transport: &mut dyn EscapeTransport) -> u32 {
    const VIRGL_CAPS_V1_MAX_SAMPLES_OFF: usize = 284;
    let hdr_sz = size_of::<ViogpuEscapeGetCapset>();
    let mut buf = vec![0u8; hdr_sz + 512];
    for idx in 0..4u32 {
        let mut req = ViogpuEscapeGetCapset {
            header: ViogpuEscapeHeader::new(ViogpuEscapeOpcode::GetCapset, buf.len() as u32),
            capset_index: idx,
            capset_id: 0,
            capset_version: 0,
            capset_size: 512,
        };
        req.header.status = ViogpuStatus::NotSupported as i32;
        unsafe {
            core::ptr::write_unaligned(buf.as_mut_ptr() as *mut ViogpuEscapeGetCapset, req);
        }
        if transport.escape(&mut buf).is_err() {
            continue;
        }
        let resp =
            unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ViogpuEscapeGetCapset) };
        if (resp.capset_id == 1 || resp.capset_id == 2)
            && (resp.capset_size as usize) >= VIRGL_CAPS_V1_MAX_SAMPLES_OFF + 4
        {
            let off = hdr_sz + VIRGL_CAPS_V1_MAX_SAMPLES_OFF;
            let raw = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
            return match raw {
                8.. => 8,
                4..=7 => 4,
                2..=3 => 2,
                1 => 1,
                0 => 4,
            };
        }
    }
    4
}

pub fn escape_create_context(
    transport: &mut dyn EscapeTransport,
    capset_id: u32,
    name: &str,
) -> Result<u32, ViogpuStatus> {
    let mut req = ViogpuEscapeCreateContext {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::CreateContext,
            size_of::<ViogpuEscapeCreateContext>() as u32,
        ),
        capset_id,
        out_ctx_id: 0,
        name_len: 0,
        flags: 0,
        debug_name: [0; 64],
    };
    let bytes = name.as_bytes();
    let len = bytes.len().min(64);
    req.debug_name[..len].copy_from_slice(&bytes[..len]);
    req.name_len = len as u32;

    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeCreateContext) as *mut u8,
            size_of::<ViogpuEscapeCreateContext>(),
        )
    };
    transport.escape(slice)?;
    Ok(req.out_ctx_id)
}

pub fn escape_destroy_context(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
) -> Result<(), ViogpuStatus> {
    let mut req = ViogpuEscapeDestroyContext {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::DestroyContext,
            size_of::<ViogpuEscapeDestroyContext>() as u32,
        ),
        ctx_id,
        reserved: 0,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeDestroyContext) as *mut u8,
            size_of::<ViogpuEscapeDestroyContext>(),
        )
    };
    transport.escape(slice)
}

pub fn escape_create_resource_3d(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    target: u32,
    format: u32,
    bind: u32,
    width: u32,
    height: u32,
    depth: u32,
) -> Result<u32, ViogpuStatus> {
    escape_create_resource_3d_ex(
        transport, ctx_id, target, format, bind, width, height, depth, 1, 0, 0,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn escape_create_resource_3d_ex(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    target: u32,
    format: u32,
    bind: u32,
    width: u32,
    height: u32,
    depth: u32,
    array_size: u32,
    last_level: u32,
    nr_samples: u32,
) -> Result<u32, ViogpuStatus> {
    let mut req = ViogpuEscapeCreateResource3d {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::CreateResource3d,
            size_of::<ViogpuEscapeCreateResource3d>() as u32,
        ),
        ctx_id,
        target,
        format,
        bind,
        width,
        height,
        depth,
        array_size: array_size.max(1),
        last_level,
        nr_samples: if nr_samples <= 1 { 0 } else { nr_samples },
        flags: 0,
        out_res_id: 0,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeCreateResource3d) as *mut u8,
            size_of::<ViogpuEscapeCreateResource3d>(),
        )
    };
    transport.escape(slice)?;
    Ok(req.out_res_id)
}

pub fn escape_destroy_resource(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    res_id: u32,
) -> Result<(), ViogpuStatus> {
    let mut req = ViogpuEscapeResourceOp {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::DestroyResource,
            size_of::<ViogpuEscapeResourceOp>() as u32,
        ),
        ctx_id,
        res_id,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeResourceOp) as *mut u8,
            size_of::<ViogpuEscapeResourceOp>(),
        )
    };
    transport.escape(slice)
}

pub fn escape_attach_resource(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    res_id: u32,
) -> Result<(), ViogpuStatus> {
    let mut req = ViogpuEscapeResourceOp {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::AttachResource,
            size_of::<ViogpuEscapeResourceOp>() as u32,
        ),
        ctx_id,
        res_id,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeResourceOp) as *mut u8,
            size_of::<ViogpuEscapeResourceOp>(),
        )
    };
    transport.escape(slice)
}

pub fn escape_detach_resource(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    res_id: u32,
) -> Result<(), ViogpuStatus> {
    let mut req = ViogpuEscapeResourceOp {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::DetachResource,
            size_of::<ViogpuEscapeResourceOp>() as u32,
        ),
        ctx_id,
        res_id,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeResourceOp) as *mut u8,
            size_of::<ViogpuEscapeResourceOp>(),
        )
    };
    transport.escape(slice)
}

pub fn escape_submit_3d(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    cmd_bytes: &[u8],
) -> Result<u64, ViogpuStatus> {
    let hdr_sz = size_of::<ViogpuEscapeSubmit3d>();
    let total_len = hdr_sz + cmd_bytes.len();
    TRANSFER_SCRATCH.with(|cell| {
        let mut buf = cell.borrow_mut();
        unsafe {
            resize_scratch_uninit(&mut buf, total_len);
        }
        let slice = &mut buf[..total_len];
        let req = ViogpuEscapeSubmit3d {
            header: ViogpuEscapeHeader::new(ViogpuEscapeOpcode::Submit3d, total_len as u32),
            ctx_id,
            cmd_size: cmd_bytes.len() as u32,
            ring_idx: 0,
            request_fence: 1,
            reserved: [0; 2],
            pad: 0,
            out_fence_id: 0,
        };
        unsafe {
            core::ptr::write_unaligned(slice.as_mut_ptr() as *mut ViogpuEscapeSubmit3d, req);
        }
        slice[hdr_sz..total_len].copy_from_slice(cmd_bytes);
        let res = transport.escape(slice);
        let resp = unsafe { core::ptr::read_unaligned(slice.as_ptr() as *const ViogpuEscapeSubmit3d) };
        trim_tls_scratch(&mut buf);
        res?;
        Ok(resp.out_fence_id)
    })
}

/// Zero-allocation variant of `escape_submit_3d` for a little-endian VirGL DWORD slice.
pub fn escape_submit_3d_dwords(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    cmd_dwords: &[u32],
) -> Result<u64, ViogpuStatus> {
    let bytes = unsafe {
        core::slice::from_raw_parts(cmd_dwords.as_ptr() as *const u8, cmd_dwords.len() * 4)
    };
    escape_submit_3d(transport, ctx_id, bytes)
}

pub fn escape_wait_fence(
    transport: &mut dyn EscapeTransport,
    fence_id: u64,
    timeout_ms: u32,
) -> Result<bool, ViogpuStatus> {
    let mut req = ViogpuEscapeFence {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::WaitFence,
            size_of::<ViogpuEscapeFence>() as u32,
        ),
        fence_id,
        timeout_ms,
        signaled: 0,
        last_completed_fence: 0,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeFence) as *mut u8,
            size_of::<ViogpuEscapeFence>(),
        )
    };
    match transport.escape(slice) {
        Ok(()) => Ok(req.signaled != 0),
        Err(ViogpuStatus::Timeout) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Non-blocking fence completion poll (`PollFence`) returning `(signaled, last_completed_fence)`.
pub fn escape_poll_fence(
    transport: &mut dyn EscapeTransport,
    fence_id: u64,
) -> Result<(bool, u64), ViogpuStatus> {
    let mut req = ViogpuEscapeFence {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::PollFence,
            size_of::<ViogpuEscapeFence>() as u32,
        ),
        fence_id,
        timeout_ms: 0,
        signaled: 0,
        last_completed_fence: 0,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeFence) as *mut u8,
            size_of::<ViogpuEscapeFence>(),
        )
    };
    transport.escape(slice)?;
    Ok((req.signaled != 0, req.last_completed_fence))
}

/// Uploads guest pixel/buffer bytes into a host 3D VirGL resource via `TransferToHost3d`.
pub fn escape_transfer_to_host_3d(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    res_id: u32,
    box3d: VirtioGpuBox,
    offset: u64,
    level: u32,
    stride: u32,
    layer_stride: u32,
    data: &[u8],
) -> Result<u64, ViogpuStatus> {
    let hdr_sz = size_of::<ViogpuEscapeTransfer3d>();
    let total_len = hdr_sz + data.len();
    TRANSFER_SCRATCH.with(|cell| {
        let mut buf = cell.borrow_mut();
        unsafe {
            resize_scratch_uninit(&mut buf, total_len);
        }
        let slice = &mut buf[..total_len];
        let req = ViogpuEscapeTransfer3d {
            header: ViogpuEscapeHeader::new(ViogpuEscapeOpcode::TransferToHost3d, total_len as u32),
            ctx_id,
            res_id,
            box3d,
            offset,
            level,
            stride,
            layer_stride,
            data_size: data.len() as u32,
            out_fence_id: 0,
        };
        unsafe {
            core::ptr::write_unaligned(slice.as_mut_ptr() as *mut ViogpuEscapeTransfer3d, req);
        }
        if !data.is_empty() {
            slice[hdr_sz..total_len].copy_from_slice(data);
        }
        let res = transport.escape(slice);
        let resp =
            unsafe { core::ptr::read_unaligned(slice.as_ptr() as *const ViogpuEscapeTransfer3d) };
        trim_tls_scratch(&mut buf);
        res?;
        Ok(resp.out_fence_id)
    })
}

/// Zero-copy `TransferToHost3d` operating directly on a caller-owned buffer whose first
/// `size_of::<ViogpuEscapeTransfer3d>()` bytes are reserved for the escape header and whose
/// remaining `data_len` bytes already contain the payload.
#[allow(clippy::too_many_arguments)]
pub fn escape_transfer_to_host_3d_inplace(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    res_id: u32,
    box3d: VirtioGpuBox,
    offset: u64,
    level: u32,
    stride: u32,
    layer_stride: u32,
    hdr_plus_data: &mut [u8],
) -> Result<u64, ViogpuStatus> {
    let hdr_sz = size_of::<ViogpuEscapeTransfer3d>();
    if hdr_plus_data.len() < hdr_sz {
        return Err(ViogpuStatus::BufferTooSmall);
    }
    let data_len = hdr_plus_data.len() - hdr_sz;
    let req = ViogpuEscapeTransfer3d {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::TransferToHost3d,
            hdr_plus_data.len() as u32,
        ),
        ctx_id,
        res_id,
        box3d,
        offset,
        level,
        stride,
        layer_stride,
        data_size: data_len as u32,
        out_fence_id: 0,
    };
    unsafe {
        core::ptr::write_unaligned(hdr_plus_data.as_mut_ptr() as *mut ViogpuEscapeTransfer3d, req);
    }
    transport.escape(hdr_plus_data)?;
    let resp =
        unsafe { core::ptr::read_unaligned(hdr_plus_data.as_ptr() as *const ViogpuEscapeTransfer3d) };
    Ok(resp.out_fence_id)
}

/// Zero-copy `TransferFromHost3d` operating directly on a caller-owned buffer whose first
/// `size_of::<ViogpuEscapeTransfer3d>()` bytes are reserved for the escape header so `dxgkrnl`
/// writes downloaded pixels straight into the resource shadow buffer with zero extra copy.
#[allow(clippy::too_many_arguments)]
pub fn escape_transfer_from_host_3d_inplace(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    res_id: u32,
    box3d: VirtioGpuBox,
    offset: u64,
    level: u32,
    stride: u32,
    layer_stride: u32,
    hdr_plus_out_data: &mut [u8],
) -> Result<(), ViogpuStatus> {
    let hdr_sz = size_of::<ViogpuEscapeTransfer3d>();
    if hdr_plus_out_data.len() < hdr_sz {
        return Err(ViogpuStatus::BufferTooSmall);
    }
    let data_len = hdr_plus_out_data.len() - hdr_sz;
    let req = ViogpuEscapeTransfer3d {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::TransferFromHost3d,
            hdr_plus_out_data.len() as u32,
        ),
        ctx_id,
        res_id,
        box3d,
        offset,
        level,
        stride,
        layer_stride,
        data_size: data_len as u32,
        out_fence_id: 0,
    };
    unsafe {
        core::ptr::write_unaligned(
            hdr_plus_out_data.as_mut_ptr() as *mut ViogpuEscapeTransfer3d,
            req,
        );
    }
    transport.escape(hdr_plus_out_data)
}

/// Downloads rendered host 3D resource contents back to guest memory via `TransferFromHost3d`.
pub fn escape_transfer_from_host_3d(
    transport: &mut dyn EscapeTransport,
    ctx_id: u32,
    res_id: u32,
    box3d: VirtioGpuBox,
    offset: u64,
    level: u32,
    stride: u32,
    layer_stride: u32,
    out_data: &mut [u8],
) -> Result<(), ViogpuStatus> {
    let hdr_sz = size_of::<ViogpuEscapeTransfer3d>();
    let total_len = hdr_sz + out_data.len();
    TRANSFER_SCRATCH.with(|cell| {
        let mut buf = cell.borrow_mut();
        unsafe {
            resize_scratch_uninit(&mut buf, total_len);
        }
        let slice = &mut buf[..total_len];
        let req = ViogpuEscapeTransfer3d {
            header: ViogpuEscapeHeader::new(
                ViogpuEscapeOpcode::TransferFromHost3d,
                total_len as u32,
            ),
            ctx_id,
            res_id,
            box3d,
            offset,
            level,
            stride,
            layer_stride,
            data_size: out_data.len() as u32,
            out_fence_id: 0,
        };
        unsafe {
            core::ptr::write_unaligned(slice.as_mut_ptr() as *mut ViogpuEscapeTransfer3d, req);
        }
        let res = transport.escape(slice);
        if res.is_ok() && !out_data.is_empty() {
            out_data.copy_from_slice(&slice[hdr_sz..total_len]);
        }
        trim_tls_scratch(&mut buf);
        res
    })
}

/// Flushes a scanout rectangle to the host display via `FlushScanout`.
pub fn escape_flush_scanout(
    transport: &mut dyn EscapeTransport,
    scanout_id: u32,
    res_id: u32,
    rect: VirtioGpuRect,
) -> Result<(), ViogpuStatus> {
    let mut req = ViogpuEscapeFlushScanout {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::FlushScanout,
            size_of::<ViogpuEscapeFlushScanout>() as u32,
        ),
        scanout_id,
        res_id,
        rect,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeFlushScanout) as *mut u8,
            size_of::<ViogpuEscapeFlushScanout>(),
        )
    };
    transport.escape(slice)
}

/// Reports lightweight UMD runtime telemetry (`DiagUmd*`) to `viogpu3d.sys` so sandboxed
/// processes (`dwm.exe`, `WUDFHost.exe`/`RdpIdd.dll`, `LogonUI.exe`) persist diagnostic bits
/// in `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d`.
pub fn escape_report_umd_diag(
    transport: &mut dyn EscapeTransport,
    flags_or: u32,
    last_err: u32,
    proc_tag: u32,
    event_kind: u32,
) -> Result<(), ViogpuStatus> {
    let mut req = ViogpuEscapeUmdDiag {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::ReportUmdDiag,
            size_of::<ViogpuEscapeUmdDiag>() as u32,
        ),
        flags_or,
        last_err,
        proc_tag,
        event_kind,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeUmdDiag) as *mut u8,
            size_of::<ViogpuEscapeUmdDiag>(),
        )
    };
    transport.escape(slice)
}

/// Appends a single ASCII diagnostic trace line to KMD `HKLM\...\viogpu3d\DiagLog` (`REG_SZ`).
pub fn escape_report_umd_log(
    transport: &mut dyn EscapeTransport,
    msg: &str,
) -> Result<(), ViogpuStatus> {
    let bytes = msg.as_bytes();
    let copy_len = bytes.len().min(224);
    let mut buf = [0u8; 224];
    buf[..copy_len].copy_from_slice(&bytes[..copy_len]);
    let mut req = ViogpuEscapeUmdLog {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::ReportUmdLog,
            size_of::<ViogpuEscapeUmdLog>() as u32,
        ),
        len: copy_len as u32,
        msg: buf,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut req as *mut ViogpuEscapeUmdLog) as *mut u8,
            size_of::<ViogpuEscapeUmdLog>(),
        )
    };
    transport.escape(slice)
}
