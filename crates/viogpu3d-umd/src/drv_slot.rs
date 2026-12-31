//! Safe-ish zero-cost wrapper helpers around WDDM `pDrvPrivate` (`*mut *mut T`) object slots.
//!
//! Centralizes null checks, typed pointer reads, and nullifying drops to prevent
//! double-free and accidental unaligned/raw double-pointer casts across D3D9/D3D11/D3D12 UMDs.

use wddm_sys::nt::PVOID;

/// Stores a heap-allocated `Box<T>` inside a runtime-provided `pDrvPrivate` pointer slot.
#[inline]
pub unsafe fn write_box<T>(slot: PVOID, val: Box<T>) -> *mut T {
    let raw = Box::into_raw(val);
    if !slot.is_null() {
        *(slot as *mut *mut T) = raw;
    }
    raw
}

/// Reads the stored `*mut T` from a `pDrvPrivate` slot (returns null if slot or stored ptr is null).
#[inline]
pub unsafe fn read_ptr<T>(slot: PVOID) -> *mut T {
    if slot.is_null() {
        core::ptr::null_mut()
    } else {
        *(slot as *const *mut T)
    }
}

/// Borrows `&T` from a `pDrvPrivate` slot if non-null.
#[inline]
pub unsafe fn get_ref<'a, T>(slot: PVOID) -> Option<&'a T> {
    let ptr = read_ptr::<T>(slot);
    if ptr.is_null() {
        None
    } else {
        Some(&*ptr)
    }
}

/// Borrows `&mut T` from a `pDrvPrivate` slot if non-null.
#[inline]
pub unsafe fn get_mut<'a, T>(slot: PVOID) -> Option<&'a mut T> {
    let ptr = read_ptr::<T>(slot);
    if ptr.is_null() {
        None
    } else {
        Some(&mut *ptr)
    }
}

/// Takes ownership of the stored `Box<T>` and zeroes the slot to guard against double-free.
#[inline]
pub unsafe fn take_box<T>(slot: PVOID) -> Option<Box<T>> {
    if slot.is_null() {
        return None;
    }
    let cell = slot as *mut *mut T;
    let ptr = *cell;
    if ptr.is_null() {
        return None;
    }
    *cell = core::ptr::null_mut();
    Some(Box::from_raw(ptr))
}
