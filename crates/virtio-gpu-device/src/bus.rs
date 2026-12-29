//! Hardware abstraction trait separating VirtIO-GPU 3D driver logic from OS PCI/DMA primitives.

/// Contiguous DMA allocation returned by `VirtioHardwareBus::alloc_dma`.
#[derive(Debug, Clone, Copy)]
pub struct DmaAllocation {
    pub va: *mut u8,
    pub pa: u64,
    pub size: usize,
}

// Safety: Ownership of the DMA buffer follows the driver synchronization discipline.
unsafe impl Send for DmaAllocation {}

/// Error returned by the underlying hardware bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioBusError {
    PciConfigReadFailed,
    BarNotMapped(u8),
    OutOfBoundsAccess,
    DmaAllocationFailed,
}

/// Trait implemented by the Windows Ring 0 kernel bus (`viogpu3d-kmd`) and by the
/// software QEMU VirtIO-GPU emulator (`viogpu-emu`) for automated integration tests.
pub trait VirtioHardwareBus {
    /// Reads 1 byte from PCI configuration space at `offset`.
    fn pci_read_u8(&self, offset: u16) -> Result<u8, VirtioBusError>;

    /// Reads 2 bytes (little-endian) from PCI configuration space at `offset`.
    fn pci_read_u16(&self, offset: u16) -> Result<u16, VirtioBusError>;

    /// Reads 4 bytes (little-endian) from PCI configuration space at `offset`.
    fn pci_read_u32(&self, offset: u16) -> Result<u32, VirtioBusError>;

    /// Writes 2 bytes (little-endian) to PCI configuration space at `offset`.
    fn pci_write_u16(&self, _offset: u16, _val: u16) -> Result<(), VirtioBusError> {
        Ok(())
    }

    /// Reads 1 byte from mapped PCI BAR `bar` at byte `offset`.
    fn bar_read_u8(&self, bar: u8, offset: u64) -> Result<u8, VirtioBusError>;

    /// Reads 2 bytes from mapped PCI BAR `bar` at byte `offset`.
    fn bar_read_u16(&self, bar: u8, offset: u64) -> Result<u16, VirtioBusError>;

    /// Reads 4 bytes from mapped PCI BAR `bar` at byte `offset`.
    fn bar_read_u32(&self, bar: u8, offset: u64) -> Result<u32, VirtioBusError>;

    /// Writes 1 byte to mapped PCI BAR `bar` at byte `offset`.
    fn bar_write_u8(&self, bar: u8, offset: u64, val: u8) -> Result<(), VirtioBusError>;

    /// Writes 2 bytes to mapped PCI BAR `bar` at byte `offset`.
    fn bar_write_u16(&self, bar: u8, offset: u64, val: u16) -> Result<(), VirtioBusError>;

    /// Writes 4 bytes to mapped PCI BAR `bar` at byte `offset`.
    fn bar_write_u32(&self, bar: u8, offset: u64, val: u32) -> Result<(), VirtioBusError>;

    /// Allocates a physically contiguous, page-aligned, zeroed DMA buffer.
    fn alloc_dma(&mut self, size: usize) -> Result<DmaAllocation, VirtioBusError>;

    /// Frees a DMA buffer previously allocated by `alloc_dma`.
    fn free_dma(&mut self, alloc: DmaAllocation);

    /// Stalls/yields briefly while polling for a synchronous controlq response.
    fn stall_us(&self, us: u32);
}
