//! Ring 0 Windows PCI / MMIO / Contiguous DMA implementation of `VirtioHardwareBus`.

use virtio_gpu_device::{DmaAllocation, VirtioBusError, VirtioHardwareBus};
use wddm_sys::kmd::{DXGKRNL_INTERFACE, DXGK_DEVICE_INFO};
use wddm_sys::nt::{
    KeStallExecutionProcessor, MmAllocateContiguousMemorySpecifyCache, MmFreeContiguousMemory,
    MmGetPhysicalAddress, MmMapIoSpaceEx, MmUnmapIoSpace, CM_RESOURCE_TYPE_MEMORY,
    CM_RESOURCE_TYPE_MEMORY_LARGE, DXGK_WHICHSPACE_CONFIG, MM_NON_CACHED, PAGE_NOCACHE,
    PAGE_READWRITE, PAGE_WRITECOMBINE, PVOID, STATUS_SUCCESS,
};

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
    /// Initializes and maps all memory BARs discovered in `DXGK_DEVICE_INFO.TranslatedResourceList`.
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

        if dev_info.TranslatedResourceList.is_null() {
            return bus;
        }

        let list_count = (*dev_info.TranslatedResourceList).Count;
        if list_count == 0 {
            return bus;
        }

        let full_desc = &(*dev_info.TranslatedResourceList).List[0];
        let partial_count = full_desc.PartialResourceList.Count;
        let base_ptr = full_desc.PartialResourceList.PartialDescriptors.as_ptr();

        let mut bar_slot = 0usize;
        for i in 0..(partial_count as usize) {
            if bar_slot >= 6 {
                break;
            }
            let desc = core::ptr::read_unaligned(base_ptr.add(i));
            if desc.Type == CM_RESOURCE_TYPE_MEMORY || desc.Type == CM_RESOURCE_TYPE_MEMORY_LARGE {
                let mem = desc.u.Memory;
                let pa = mem.Start as u64;
                let len = mem.Length as u64;
                if len > 0 {
                    // Use write-combining for large framebuffer/SHM BARs (>= 16 MiB), uncached for MMIO registers
                    let protect = if len >= 16 * 1024 * 1024 {
                        PAGE_READWRITE | PAGE_WRITECOMBINE
                    } else {
                        PAGE_READWRITE | PAGE_NOCACHE
                    };
                    let va = MmMapIoSpaceEx(mem.Start, len as usize, protect);
                    if !va.is_null() {
                        bus.bars[bar_slot] = MappedBar {
                            phys_addr: pa,
                            virt_addr: va as *mut u8,
                            length: len,
                            mapped: true,
                        };
                    }
                    bar_slot += 1;
                }
            }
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
        let va = unsafe {
            MmAllocateContiguousMemorySpecifyCache(
                alloc_size,
                0,
                self.highest_physical_address,
                0,
                MM_NON_CACHED,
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
