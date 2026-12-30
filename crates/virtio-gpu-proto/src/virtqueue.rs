//! VirtIO 1.2 Split Virtqueue wire structures and lock-free ring state machine.

#[cfg(any(feature = "alloc", test))]
use alloc::boxed::Box;
#[cfg(any(feature = "alloc", test))]
use alloc::vec;
use core::mem::size_of;
use core::sync::atomic::{fence, Ordering};

/// Descriptor flags (`virtq_desc.flags`).
pub mod desc_flags {
    /// Descriptor continues via the `next` field.
    pub const NEXT: u16 = 1 << 0;
    /// Buffer is device-writable (otherwise device-readable).
    pub const WRITE: u16 = 1 << 1;
    /// Buffer contains a list of indirect descriptors.
    pub const INDIRECT: u16 = 1 << 2;
}

/// Available ring flags (`virtq_avail.flags`).
pub mod avail_flags {
    pub const NO_INTERRUPT: u16 = 1 << 0;
}

/// Used ring flags (`virtq_used.flags`).
pub mod used_flags {
    pub const NO_NOTIFY: u16 = 1 << 0;
}

/// Split Virtqueue Descriptor (`struct virtq_desc`, 16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtqDesc {
    /// Guest physical address of the buffer.
    pub addr: u64,
    /// Buffer length in bytes.
    pub len: u32,
    /// Combination of `desc_flags::*`.
    pub flags: u16,
    /// Next descriptor index if `desc_flags::NEXT` is set.
    pub next: u16,
}

/// Used ring element (`struct virtq_used_elem`, 8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtqUsedElem {
    /// Head descriptor index of the completed descriptor chain.
    pub id: u32,
    /// Total bytes written into the descriptor chain by the device.
    pub len: u32,
}

/// Memory layout offsets and total byte size for a split virtqueue of size `queue_size`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitVirtqueueLayout {
    pub queue_size: u16,
    pub desc_offset: usize,
    pub avail_offset: usize,
    pub used_offset: usize,
    pub total_size: usize,
}

impl SplitVirtqueueLayout {
    /// Computes VirtIO 1.2 compliant byte offsets (desc aligned to 16, avail to 2, used to 4).
    /// Also aligns the Used ring to a 4096-byte page boundary for maximum hypervisor compatibility.
    pub const fn compute(queue_size: u16) -> Option<Self> {
        if queue_size == 0 || (queue_size & (queue_size - 1)) != 0 {
            return None;
        }
        let q = queue_size as usize;
        let desc_offset = 0;
        let desc_bytes = q * size_of::<VirtqDesc>();
        let avail_offset = desc_bytes;
        // flags (2) + idx (2) + ring[q] (2*q) + used_event (2)
        let avail_bytes = 6 + q * 2;
        let used_offset = align_up(avail_offset + avail_bytes, 4096);
        // flags (2) + idx (2) + ring[q] (8*q) + avail_event (2)
        let used_bytes = 6 + q * size_of::<VirtqUsedElem>();
        let total_size = align_up(used_offset + used_bytes, 4096);

        Some(Self {
            queue_size,
            desc_offset,
            avail_offset,
            used_offset,
            total_size,
        })
    }
}

const fn align_up(value: usize, align: usize) -> usize {
    (value + (align - 1)) & !(align - 1)
}

/// Scatter-gather segment passed when submitting a VirtIO request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SgEntry {
    pub phys_addr: u64,
    pub len: u32,
}

/// Error returned by `SplitVirtqueue` operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtqueueError {
    InvalidQueueSize,
    RingFull,
    EmptyRequest,
    InvalidDescriptorIndex,
}

/// Completed descriptor chain retrieved from the Used ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsedCompletion {
    pub head_id: u16,
    pub bytes_written: u32,
    pub token: u64,
}

/// Maximum queue size supported statically without dynamic allocation in ring metadata.
pub const MAX_VIRTQUEUE_SIZE: usize = 512;

/// Per-descriptor driver-side metadata packed into a single cache-friendly 16-byte struct.
/// Combining all tracking arrays into one heap allocation cuts `SplitVirtqueue` stack size
/// and eliminates cross-array cache misses on `push_chain` / `pop_used`.
#[derive(Clone, Copy, Default)]
struct DescSlotMeta {
    token: u64,
    next_desc: u16,
    chain_tail: u16,
    chain_len: u16,
    in_flight: bool,
}

/// Driver-side Split Virtqueue manager operating over a contiguous DMA buffer.
///
/// Ring tracking metadata is packed into a single heap-allocated slice when `alloc` is enabled
/// so `size_of::<SplitVirtqueue>()` stays under 96 bytes and never overflows the 24 KiB
/// Windows kernel thread stack.
pub struct SplitVirtqueue {
    queue_size: u16,
    queue_mask: u16,
    queue_index: u16,
    notify_off: u16,
    layout: SplitVirtqueueLayout,
    dma_va: *mut u8,
    dma_pa: u64,
    free_head: u16,
    num_free: u16,
    avail_idx: u16,
    last_used_idx: u16,
    /// Per-descriptor metadata (token, free/chain links, chain tail/length, in-flight state).
    #[cfg(any(feature = "alloc", test))]
    meta: Box<[DescSlotMeta]>,
    #[cfg(not(any(feature = "alloc", test)))]
    meta: [DescSlotMeta; 32],
}

// Safety: `SplitVirtqueue` is synchronized externally by the driver's spinlock/mutex.
unsafe impl Send for SplitVirtqueue {}

impl SplitVirtqueue {
    /// Initializes a split virtqueue inside a zeroed DMA memory buffer.
    ///
    /// # Safety
    /// `dma_va` must point to at least `layout.total_size` bytes of read/write DMA-accessible
    /// memory corresponding to guest physical address `dma_pa`.
    pub unsafe fn init(
        queue_index: u16,
        queue_size: u16,
        notify_off: u16,
        dma_va: *mut u8,
        dma_pa: u64,
    ) -> Result<Self, VirtqueueError> {
        #[cfg(any(feature = "alloc", test))]
        let max_q = MAX_VIRTQUEUE_SIZE;
        #[cfg(not(any(feature = "alloc", test)))]
        let max_q = 32usize;

        if queue_size == 0
            || (queue_size as usize) > max_q
            || (queue_size & (queue_size - 1)) != 0
        {
            return Err(VirtqueueError::InvalidQueueSize);
        }

        let layout = match SplitVirtqueueLayout::compute(queue_size) {
            Some(l) => l,
            None => return Err(VirtqueueError::InvalidQueueSize),
        };

        // Zero entire ring DMA memory
        core::ptr::write_bytes(dma_va, 0, layout.total_size);

        // Initialize free descriptor list: desc[i].next = i + 1
        #[cfg(any(feature = "alloc", test))]
        let mut meta = vec![DescSlotMeta::default(); queue_size as usize].into_boxed_slice();
        #[cfg(not(any(feature = "alloc", test)))]
        let mut meta = [DescSlotMeta::default(); 32];

        let desc_ptr = dma_va.add(layout.desc_offset) as *mut VirtqDesc;
        for i in 0..queue_size {
            let next = if i + 1 < queue_size { i + 1 } else { 0 };
            meta[i as usize].next_desc = next;
            core::ptr::write_volatile(
                desc_ptr.add(i as usize),
                VirtqDesc {
                    addr: 0,
                    len: 0,
                    flags: 0,
                    next,
                },
            );
        }

        Ok(Self {
            queue_size,
            queue_mask: queue_size - 1,
            queue_index,
            notify_off,
            layout,
            dma_va,
            dma_pa,
            free_head: 0,
            num_free: queue_size,
            avail_idx: 0,
            last_used_idx: 0,
            meta,
        })
    }

    /// Enables or suppresses device interrupts for this virtqueue via `avail.flags`.
    pub fn set_interrupts_enabled(&mut self, enabled: bool) {
        unsafe {
            let flags_ptr = self.dma_va.add(self.layout.avail_offset) as *mut u16;
            let val = if enabled { 0 } else { avail_flags::NO_INTERRUPT };
            core::ptr::write_volatile(flags_ptr, val);
            fence(Ordering::SeqCst);
        }
    }

    pub fn queue_index(&self) -> u16 {
        self.queue_index
    }

    pub fn queue_size(&self) -> u16 {
        self.queue_size
    }

    pub fn notify_off(&self) -> u16 {
        self.notify_off
    }

    pub fn desc_pa(&self) -> u64 {
        self.dma_pa + self.layout.desc_offset as u64
    }

    pub fn avail_pa(&self) -> u64 {
        self.dma_pa + self.layout.avail_offset as u64
    }

    pub fn used_pa(&self) -> u64 {
        self.dma_pa + self.layout.used_offset as u64
    }

    pub fn num_free(&self) -> u16 {
        self.num_free
    }

    /// Pushes a scatter-gather descriptor chain (`readable` segments followed by `writable` segments)
    /// into the Available ring and returns the head descriptor index.
    pub fn push_chain(
        &mut self,
        readable: &[SgEntry],
        writable: &[SgEntry],
        token: u64,
    ) -> Result<u16, VirtqueueError> {
        let total = readable.len() + writable.len();
        if total == 0 {
            return Err(VirtqueueError::EmptyRequest);
        }
        if total > self.num_free as usize {
            return Err(VirtqueueError::RingFull);
        }

        let head = self.free_head;
        let mut curr = head;
        let mut tail = head;
        let mut remaining = total;

        unsafe {
            let desc_base = self.dma_va.add(self.layout.desc_offset) as *mut VirtqDesc;

            for seg in readable.iter() {
                remaining -= 1;
                tail = curr;
                let next_free = self.meta[curr as usize].next_desc;
                let flags = if remaining > 0 { desc_flags::NEXT } else { 0 };
                let next = if remaining > 0 { next_free } else { 0 };

                core::ptr::write_volatile(
                    desc_base.add(curr as usize),
                    VirtqDesc {
                        addr: seg.phys_addr,
                        len: seg.len,
                        flags,
                        next,
                    },
                );
                curr = next_free;
            }

            for seg in writable.iter() {
                remaining -= 1;
                tail = curr;
                let next_free = self.meta[curr as usize].next_desc;
                let mut flags = desc_flags::WRITE;
                if remaining > 0 {
                    flags |= desc_flags::NEXT;
                }
                let next = if remaining > 0 { next_free } else { 0 };

                core::ptr::write_volatile(
                    desc_base.add(curr as usize),
                    VirtqDesc {
                        addr: seg.phys_addr,
                        len: seg.len,
                        flags,
                        next,
                    },
                );
                curr = next_free;
            }

            self.free_head = curr;
            self.num_free -= total as u16;
            let head_meta = &mut self.meta[head as usize];
            head_meta.token = token;
            head_meta.in_flight = true;
            head_meta.chain_tail = tail;
            head_meta.chain_len = total as u16;

            // Write head index into avail.ring[avail_idx & queue_mask]
            let avail_base = self.dma_va.add(self.layout.avail_offset);
            let ring_ptr = avail_base.add(4) as *mut u16;
            let slot = (self.avail_idx & self.queue_mask) as usize;
            core::ptr::write_volatile(ring_ptr.add(slot), head);

            // Ensure descriptor and ring writes are visible before advancing avail.idx
            fence(Ordering::Release);

            self.avail_idx = self.avail_idx.wrapping_add(1);
            let idx_ptr = avail_base.add(2) as *mut u16;
            core::ptr::write_volatile(idx_ptr, self.avail_idx);

            // Ensure avail.idx is visible before doorbell write
            fence(Ordering::SeqCst);
        }

        Ok(head)
    }

    /// Returns `true` if the device has placed at least one new entry into the Used ring.
    pub fn has_used(&self) -> bool {
        let device_used_idx = self.read_device_used_idx();
        device_used_idx != self.last_used_idx
    }

    fn read_device_used_idx(&self) -> u16 {
        unsafe {
            let used_base = self.dma_va.add(self.layout.used_offset);
            let idx_ptr = used_base.add(2) as *const u16;
            let idx = core::ptr::read_volatile(idx_ptr);
            fence(Ordering::Acquire);
            idx
        }
    }

    /// Pops the next completed descriptor chain from the Used ring and reclaims its descriptors.
    pub fn pop_used(&mut self) -> Option<UsedCompletion> {
        let device_used_idx = self.read_device_used_idx();
        if device_used_idx == self.last_used_idx {
            return None;
        }

        let slot = (self.last_used_idx & self.queue_mask) as usize;
        let elem = unsafe {
            let used_base = self.dma_va.add(self.layout.used_offset);
            let ring_ptr = used_base.add(4) as *const VirtqUsedElem;
            core::ptr::read_volatile(ring_ptr.add(slot))
        };

        self.last_used_idx = self.last_used_idx.wrapping_add(1);

        let head = elem.id as u16;
        if head >= self.queue_size {
            return None;
        }

        let head_meta = &mut self.meta[head as usize];
        let token = head_meta.token;
        head_meta.in_flight = false;
        self.reclaim_chain(head);

        Some(UsedCompletion {
            head_id: head,
            bytes_written: elem.len,
            token,
        })
    }

    #[inline]
    fn reclaim_chain(&mut self, head: u16) {
        let count = self.meta[head as usize].chain_len;
        let tail = self.meta[head as usize].chain_tail;
        if count > 0 && tail < self.queue_size {
            self.meta[tail as usize].next_desc = self.free_head;
            self.free_head = head;
            self.num_free = self.num_free.saturating_add(count);
            self.meta[head as usize].chain_len = 0;
        }
    }
}

const _: () = {
    assert!(size_of::<VirtqDesc>() == 16);
    assert!(size_of::<VirtqUsedElem>() == 8);
};
