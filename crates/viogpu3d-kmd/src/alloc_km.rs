//! Ring 0 non-paged pool global allocator, panic handler, and MSVC kernel runtime glue.

use core::alloc::{GlobalAlloc, Layout};
use core::panic::PanicInfo;

use wddm_sys::nt::{
    DbgPrintEx, ExAllocatePoolWithTag, ExFreePoolWithTag, DPFLTR_ERROR_LEVEL, DPFLTR_IHVVIDEO_ID,
    NON_PAGED_POOL_NX,
};

/// 4-byte NT pool tag `"VGPU"` (little-endian `'UPGV'`).
const POOL_TAG_VGPU: u32 = u32::from_le_bytes(*b"VGPU");

/// Required by MSVC linker when floating-point types appear in kernel-mode code.
#[no_mangle]
pub static _fltused: i32 = 0;

/// Stub C++ exception handler symbol sometimes referenced by `core` on MSVC targets.
#[no_mangle]
pub extern "C" fn __CxxFrameHandler3() -> i32 {
    0
}

pub struct KernelPoolAllocator;

unsafe impl GlobalAlloc for KernelPoolAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size().max(1);
        // Use `ExAllocatePoolWithTag(NonPagedPoolNx)` instead of `ExAllocatePool2` (Win10 2004+ only)
        // so one `viogpu3d.sys` binary loads on Windows 10 1709–22H2, Windows 11, and Server 2019–2025.
        let ptr = ExAllocatePoolWithTag(NON_PAGED_POOL_NX, size, POOL_TAG_VGPU);
        ptr as *mut u8
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        if !ptr.is_null() {
            ExFreePoolWithTag(ptr as *mut core::ffi::c_void, POOL_TAG_VGPU);
        }
    }
}

#[global_allocator]
static GLOBAL_ALLOC: KernelPoolAllocator = KernelPoolAllocator;

#[panic_handler]
fn kernel_panic(_info: &PanicInfo) -> ! {
    unsafe {
        DbgPrintEx(
            DPFLTR_IHVVIDEO_ID,
            DPFLTR_ERROR_LEVEL,
            b"[viogpu3d] FATAL PANIC in kernel-mode display driver\n\0".as_ptr(),
        );
    }
    loop {
        core::hint::spin_loop();
    }
}

/// Logs an informational message to WinDbg / kernel debugger.
#[inline]
pub fn klog_info(msg_nul: &[u8]) {
    unsafe {
        DbgPrintEx(
            DPFLTR_IHVVIDEO_ID,
            wddm_sys::nt::DPFLTR_INFO_LEVEL,
            msg_nul.as_ptr(),
        );
    }
}

/// Logs an error message to WinDbg / kernel debugger.
#[inline]
pub fn klog_err(msg_nul: &[u8]) {
    unsafe {
        DbgPrintEx(DPFLTR_IHVVIDEO_ID, DPFLTR_ERROR_LEVEL, msg_nul.as_ptr());
    }
}
