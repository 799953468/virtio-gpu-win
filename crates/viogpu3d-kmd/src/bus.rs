//! Ring 0 Windows PCI / MMIO / Contiguous DMA implementation of `VirtioHardwareBus`.

use virtio_gpu_device::{DmaAllocation, VirtioBusError, VirtioHardwareBus};
use virtio_gpu_proto::pci::PCI_CFG_BAR0;
use wddm_sys::kmd::{DXGKRNL_INTERFACE, DXGK_DEVICE_INFO};
use wddm_sys::nt::{
    KeStallExecutionProcessor, MmAllocateContiguousMemorySpecifyCache, MmFreeContiguousMemory,
    MmGetPhysicalAddress, MmMapIoSpaceEx, MmUnmapIoSpace, CM_RESOURCE_MEMORY_LARGE_40,
    CM_RESOURCE_MEMORY_LARGE_48, CM_RESOURCE_MEMORY_LARGE_64, CM_RESOURCE_TYPE_MEMORY,
    CM_RESOURCE_TYPE_MEMORY_LARGE, DXGK_WHICHSPACE_CONFIG, MM_CACHED, PAGE_NOCACHE,
    PAGE_READWRITE, PVOID, STATUS_SUCCESS,
};

/// Maximum BAR size mapped directly into kernel virtual memory via `MmMapIoSpaceEx` (16 MiB).
/// Larger host-visible VRAM / SHM BARs are recorded by physical address without exhausting kernel PTEs.
const MAX_KERNEL_MAPPED_BAR_BYTES: u64 = 16 * 1024 * 1024;

/// Mapped PCI Base Address Register (BAR) tracking entry.
#[derive(Debug, Clone, Copy)]
pub struct MappedBar {
    pub phys_addr: u64,
    pub virt_addr: *mut u8,
    pub length: u64,
    pub mapped: bool,
}

impl Default for MappedBar {
    fn default() -> Self {
        Self {
            phys_addr: 0,
            virt_addr: core::ptr::null_mut(),
            length: 0,
            mapped: false,
        }
    }
}

/// Ring 0 PCI/MMIO/DMA hardware bus backed by `DXGKRNL_INTERFACE` and NT kernel MM APIs.
pub struct KernelPciBus {
    pub dxgk_interface: DXGKRNL_INTERFACE,
    pub bars: [MappedBar; 6],
    pub highest_physical_address: i64,
}

unsafe impl Send for KernelPciBus {}

impl KernelPciBus {
    /// Returns the mapped kernel virtual address of `(bar, offset)` if mapped (used for lock-free DIRQL ISR).
    pub fn mapped_va(&self, bar: u8, offset: u64) -> Option<*mut u8> {
        let idx = bar as usize;
        if idx < self.bars.len() && self.bars[idx].mapped && offset < self.bars[idx].length {
            Some(unsafe { self.bars[idx].virt_addr.add(offset as usize) })
        } else {
            None
        }
    }

    /// Initializes and matches all memory BARs from `DXGK_DEVICE_INFO.TranslatedResourceList`
    /// against the device's real PCI BAR0..BAR5 config registers (supporting 32-bit and 64-bit BARs).
    pub unsafe fn from_device_info(
        dxgk_interface: DXGKRNL_INTERFACE,
        dev_info: &DXGK_DEVICE_INFO,
    ) -> Self {
        let mut bus = Self {
            dxgk_interface,
            bars: [MappedBar::default(); 6],
            highest_physical_address: if dev_info.HighestPhysicalAddress > 0 {
                dev_info.HighestPhysicalAddress
            } else {
                0x0000_FFFF_FFFF_FFFFi64
            },
        };

        // Read actual PCI BAR0..BAR5 base addresses from PCI config space so each translated
        // memory resource lands in its true PCI BAR slot (e.g., 64-bit BAR4 -> bus.bars[4]).
        let mut pci_bar_bases: [Option<u64>; 6] = [None; 6];
        let mut b = 0usize;
        while b < 6 {
            let off = PCI_CFG_BAR0 + (b as u16) * 4;
            if let Ok(lo) = bus.pci_read_u32(off) {
                let is_io = (lo & 0x1) != 0;
                let mem_type = (lo >> 1) & 0x3;
                if !is_io && (lo & !0xFu32) != 0 {
                    if mem_type == 2 && b + 1 < 6 {
                        let hi = bus.pci_read_u32(off + 4).unwrap_or(0) as u64;
                        let addr64 = ((lo & !0xFu32) as u64) | (hi << 32);
                        pci_bar_bases[b] = Some(addr64);
                        b += 2;
                        continue;
                    } else {
                        pci_bar_bases[b] = Some((lo & !0xFu32) as u64);
                    }
                } else if !is_io && mem_type == 2 && b + 1 < 6 {
                    let hi = bus.pci_read_u32(off + 4).unwrap_or(0) as u64;
                    if hi != 0 {
                        pci_bar_bases[b] = Some(hi << 32);
                    }
                    b += 2;
                    continue;
                }
            }
            b += 1;
        }

        if dev_info.TranslatedResourceList.is_null() {
            return bus;
        }

        let list_count = (*dev_info.TranslatedResourceList).Count;
        if list_count == 0 {
            return bus;
        }

        let mut full_desc_ptr =
            (*dev_info.TranslatedResourceList).List.as_ptr() as *const u8;
        let mut fallback_slot = 0usize;

        for _ in 0..(list_count as usize) {
            let full_desc =
                &*(full_desc_ptr as *const wddm_sys::nt::CM_FULL_RESOURCE_DESCRIPTOR);
            let partial_count = full_desc.PartialResourceList.Count as usize;
            let base_ptr = full_desc.PartialResourceList.PartialDescriptors.as_ptr();

            for i in 0..partial_count {
                let desc = core::ptr::read_unaligned(base_ptr.add(i));
                if desc.Type != CM_RESOURCE_TYPE_MEMORY && desc.Type != CM_RESOURCE_TYPE_MEMORY_LARGE
                {
                    continue;
                }

                let mem = desc.u.Memory;
                let pa = mem.Start as u64;
                let len: u64 = if desc.Type == CM_RESOURCE_TYPE_MEMORY_LARGE {
                    if (desc.Flags & CM_RESOURCE_MEMORY_LARGE_40) != 0 {
                        (mem.Length as u64) << 8
                    } else if (desc.Flags & CM_RESOURCE_MEMORY_LARGE_48) != 0 {
                        (mem.Length as u64) << 16
                    } else if (desc.Flags & CM_RESOURCE_MEMORY_LARGE_64) != 0 {
                        (mem.Length as u64) << 32
                    } else {
                        mem.Length as u64
                    }
                } else {
                    mem.Length as u64
                };

                if len == 0 {
                    continue;
                }

                // Match translated physical start address to its exact PCI BAR index (0..5)
                let mut target_bar = None;
                for (slot, maybe_base) in pci_bar_bases.iter().enumerate() {
                    if *maybe_base == Some(pa) && bus.bars[slot].length == 0 {
                        target_bar = Some(slot);
                        break;
                    }
                }
                let slot = match target_bar {
                    Some(s) => s,
                    None => {
                        while fallback_slot < 6 && bus.bars[fallback_slot].length != 0 {
                            fallback_slot += 1;
                        }
                        if fallback_slot >= 6 {
                            continue;
                        }
                        let s = fallback_slot;
                        fallback_slot += 1;
                        s
                    }
                };

                // Map small register MMIO BARs directly; record large VRAM/SHM BARs without PTE pressure
                if len <= MAX_KERNEL_MAPPED_BAR_BYTES {
                    let va = MmMapIoSpaceEx(mem.Start, len as usize, PAGE_READWRITE | PAGE_NOCACHE);
                    bus.bars[slot] = MappedBar {
                        phys_addr: pa,
                        virt_addr: va as *mut u8,
                        length: len,
                        mapped: !va.is_null(),
                    };
                } else {
                    bus.bars[slot] = MappedBar {
                        phys_addr: pa,
                        virt_addr: core::ptr::null_mut(),
                        length: len,
                        mapped: false,
                    };
                }
            }

            // Advance to next variable-length CM_FULL_RESOURCE_DESCRIPTOR (16-byte header + N * 20-byte partials)
            full_desc_ptr = full_desc_ptr
                .add(16 + partial_count * core::mem::size_of::<wddm_sys::nt::CM_PARTIAL_RESOURCE_DESCRIPTOR>());
        }

        bus
    }

    fn read_pci_bytes(&self, offset: u16, out: &mut [u8]) -> Result<(), VirtioBusError> {
        let read_fn = self
            .dxgk_interface
            .DxgkCbReadDeviceSpace
            .ok_or(VirtioBusError::PciConfigReadFailed)?;
        let mut bytes_read = 0u32;
        let status = unsafe {
            read_fn(
                self.dxgk_interface.DeviceHandle,
                DXGK_WHICHSPACE_CONFIG,
                out.as_mut_ptr() as PVOID,
                offset as u32,
                out.len() as u32,
                &mut bytes_read,
            )
        };
        if status != STATUS_SUCCESS || (bytes_read as usize) != out.len() {
            return Err(VirtioBusError::PciConfigReadFailed);
        }
        Ok(())
    }

    fn write_pci_bytes(&self, offset: u16, data: &[u8]) -> Result<(), VirtioBusError> {
        let write_fn = self
            .dxgk_interface
            .DxgkCbWriteDeviceSpace
            .ok_or(VirtioBusError::PciConfigReadFailed)?;
        let mut bytes_written = 0u32;
        let mut buf = [0u8; 4];
        let len = data.len().min(buf.len());
        buf[..len].copy_from_slice(&data[..len]);
        let status = unsafe {
            write_fn(
                self.dxgk_interface.DeviceHandle,
                DXGK_WHICHSPACE_CONFIG,
                buf.as_mut_ptr() as PVOID,
                offset as u32,
                len as u32,
                &mut bytes_written,
            )
        };
        if status != STATUS_SUCCESS || (bytes_written as usize) != len {
            return Err(VirtioBusError::PciConfigReadFailed);
        }
        Ok(())
    }

    fn bar_ptr(&self, bar: u8, offset: u64, access_len: u64) -> Result<*mut u8, VirtioBusError> {
        let idx = bar as usize;
        if idx >= self.bars.len() || !self.bars[idx].mapped {
            return Err(VirtioBusError::BarNotMapped(bar));
        }
        let region = self.bars[idx];
        if offset.saturating_add(access_len) > region.length {
            return Err(VirtioBusError::OutOfBoundsAccess);
        }
        Ok(unsafe { region.virt_addr.add(offset as usize) })
    }
}

impl Drop for KernelPciBus {
    fn drop(&mut self) {
        for bar in &mut self.bars {
            if bar.mapped && !bar.virt_addr.is_null() {
                unsafe {
                    MmUnmapIoSpace(bar.virt_addr as PVOID, bar.length as usize);
                }
                bar.mapped = false;
                bar.virt_addr = core::ptr::null_mut();
            }
        }
    }
}

impl VirtioHardwareBus for KernelPciBus {
    fn pci_read_u8(&self, offset: u16) -> Result<u8, VirtioBusError> {
        let mut buf = [0u8; 1];
        self.read_pci_bytes(offset, &mut buf)?;
        Ok(buf[0])
    }

    fn pci_read_u16(&self, offset: u16) -> Result<u16, VirtioBusError> {
        let mut buf = [0u8; 2];
        self.read_pci_bytes(offset, &mut buf)?;
        Ok(u16::from_le_bytes(buf))
    }

    fn pci_read_u32(&self, offset: u16) -> Result<u32, VirtioBusError> {
        let mut buf = [0u8; 4];
        self.read_pci_bytes(offset, &mut buf)?;
        Ok(u32::from_le_bytes(buf))
    }

    fn pci_write_u16(&self, offset: u16, val: u16) -> Result<(), VirtioBusError> {
        let buf = val.to_le_bytes();
        self.write_pci_bytes(offset, &buf)
    }

    fn bar_read_u8(&self, bar: u8, offset: u64) -> Result<u8, VirtioBusError> {
        let ptr = self.bar_ptr(bar, offset, 1)?;
        Ok(unsafe { core::ptr::read_volatile(ptr) })
    }

    fn bar_read_u16(&self, bar: u8, offset: u64) -> Result<u16, VirtioBusError> {
        let ptr = self.bar_ptr(bar, offset, 2)? as *const u16;
        Ok(unsafe { core::ptr::read_volatile(ptr) })
    }

    fn bar_read_u32(&self, bar: u8, offset: u64) -> Result<u32, VirtioBusError> {
        let ptr = self.bar_ptr(bar, offset, 4)? as *const u32;
        Ok(unsafe { core::ptr::read_volatile(ptr) })
    }

    fn bar_write_u8(&self, bar: u8, offset: u64, val: u8) -> Result<(), VirtioBusError> {
        let ptr = self.bar_ptr(bar, offset, 1)?;
        unsafe {
            core::ptr::write_volatile(ptr, val);
        }
        Ok(())
    }

    fn bar_write_u16(&self, bar: u8, offset: u64, val: u16) -> Result<(), VirtioBusError> {
        let ptr = self.bar_ptr(bar, offset, 2)? as *mut u16;
        unsafe {
            core::ptr::write_volatile(ptr, val);
        }
        Ok(())
    }

    fn bar_write_u32(&self, bar: u8, offset: u64, val: u32) -> Result<(), VirtioBusError> {
        let ptr = self.bar_ptr(bar, offset, 4)? as *mut u32;
        unsafe {
            core::ptr::write_volatile(ptr, val);
        }
        Ok(())
    }

    fn alloc_dma(&mut self, size: usize) -> Result<DmaAllocation, VirtioBusError> {
        let alloc_size = (size.max(4096) + 4095) & !4095;
        // PCIe / VirtIO DMA on x86_64/KVM is hardware cache-coherent; allocating DMA backing
        // as write-back cached (`MM_CACHED`) avoids uncacheable (UC) ~58 MB/s CPU readback
        // stalls on 4K RDP frames and staging transfers.
        let va = unsafe {
            MmAllocateContiguousMemorySpecifyCache(
                alloc_size,
                0,
                self.highest_physical_address,
                0,
                MM_CACHED,
            )
        };
        if va.is_null() {
            return Err(VirtioBusError::DmaAllocationFailed);
        }
        unsafe {
            core::ptr::write_bytes(va as *mut u8, 0, alloc_size);
        }
        let pa = unsafe { MmGetPhysicalAddress(va) } as u64;
        Ok(DmaAllocation {
            va: va as *mut u8,
            pa,
            size: alloc_size,
        })
    }

    fn free_dma(&mut self, alloc: DmaAllocation) {
        if !alloc.va.is_null() {
            unsafe {
                MmFreeContiguousMemory(alloc.va as PVOID);
            }
        }
    }

    fn stall_us(&self, us: u32) {
        unsafe {
            KeStallExecutionProcessor(us);
        }
    }
}
