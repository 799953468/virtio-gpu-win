use virtio_gpu_proto::format::{
    DxgiFormat, PipeClearFlags, PipeFormat, PipePrimType, PipeShaderType,
};
use virtio_gpu_proto::gpu::{capset, VirtioGpuCtxCreate, VirtioGpuCtrlType};
use virtio_gpu_proto::venus::VenusRingLayout;
use virtio_gpu_proto::virgl::{
    VirglBlendState, VirglCmd, VirglDecoder, VirglDrawVbo, VirglDsaState, VirglEncoder,
    VirglObjectType, VirglRasterizerState, VirglScissor, VirglVertexBuffer, VirglVertexElement,
    VirglViewport,
};
use virtio_gpu_proto::virtqueue::{
    SgEntry, SplitVirtqueue, SplitVirtqueueLayout, VirtqUsedElem, VirtqueueError,
};

#[test]
fn test_split_virtqueue_push_pop_and_reclaim() {
    let qsize = 16u16;
    let layout = SplitVirtqueueLayout::compute(qsize).expect("valid queue size");
    let mut backing = vec![0u8; layout.total_size];
    let dma_va = backing.as_mut_ptr();
    let dma_pa = 0x1000_0000u64;

    let mut vq = unsafe { SplitVirtqueue::init(0, qsize, 0, dma_va, dma_pa) }.unwrap();
    assert_eq!(vq.num_free(), qsize);
    assert!(!vq.has_used());

    let head = vq
        .push_chain(
            &[
                SgEntry {
                    phys_addr: 0x2000_0000,
                    len: 64,
                },
                SgEntry {
                    phys_addr: 0x2000_1000,
                    len: 128,
                },
            ],
            &[SgEntry {
                phys_addr: 0x2000_2000,
                len: 24,
            }],
            42,
        )
        .unwrap();

    assert_eq!(head, 0);
    assert_eq!(vq.num_free(), qsize - 3);

    // Simulate device completing the chain into the used ring.
    unsafe {
        let used_base = dma_va.add(layout.used_offset);
        let ring_ptr = used_base.add(4) as *mut VirtqUsedElem;
        core::ptr::write_volatile(
            ring_ptr,
            VirtqUsedElem {
                id: head as u32,
                len: 24,
            },
        );
        let used_idx_ptr = used_base.add(2) as *mut u16;
        core::ptr::write_volatile(used_idx_ptr, 1);
    }

    assert!(vq.has_used());
    let done = vq.pop_used().expect("expected completed descriptor");
    assert_eq!(done.head_id, head);
    assert_eq!(done.bytes_written, 24);
    assert_eq!(done.token, 42);
    assert_eq!(vq.num_free(), qsize);
    assert!(!vq.has_used());
}

#[test]
fn test_split_virtqueue_ring_full_error() {
    let qsize = 4u16;
    let layout = SplitVirtqueueLayout::compute(qsize).unwrap();
    let mut backing = vec![0u8; layout.total_size];
    let mut vq =
        unsafe { SplitVirtqueue::init(0, qsize, 0, backing.as_mut_ptr(), 0x8000_0000) }.unwrap();

    let seg = [SgEntry {
        phys_addr: 0x1000,
        len: 32,
    }];
    let resp = [SgEntry {
        phys_addr: 0x2000,
        len: 24,
    }];

    vq.push_chain(&seg, &resp, 1).unwrap();
    vq.push_chain(&seg, &resp, 2).unwrap();
    let err = vq.push_chain(&seg, &resp, 3).unwrap_err();
    assert_eq!(err, VirtqueueError::RingFull);
}

#[test]
fn test_virgl_encoder_decoder_roundtrip() {
    let mut enc = VirglEncoder::new();
    enc.create_sub_ctx(1);
    enc.set_sub_ctx(1);
    enc.create_blend(10, &VirglBlendState::default());
    enc.create_rasterizer(11, &VirglRasterizerState::default());
    enc.create_dsa(12, &VirglDsaState::default());
    enc.create_shader(
        13,
        PipeShaderType::Vertex,
        "VERT\nDCL IN[0]\nDCL OUT[0], POSITION\nMOV OUT[0], IN[0]\nEND\n",
        16,
    );
    enc.create_vertex_elements(
        14,
        &[VirglVertexElement {
            src_offset: 0,
            instance_divisor: 0,
            vertex_buffer_index: 0,
            src_format: PipeFormat::R32G32B32A32Float,
        }],
    );
    enc.create_surface(15, 100, PipeFormat::B8G8R8A8Unorm, 0, 0, 0);
    enc.bind_object(VirglObjectType::Blend, 10);
    enc.bind_object(VirglObjectType::Rasterizer, 11);
    enc.bind_object(VirglObjectType::Dsa, 12);
    enc.bind_shader(13, PipeShaderType::Vertex);
    enc.bind_object(VirglObjectType::VertexElements, 14);
    enc.set_framebuffer_state(0, &[15]);
    enc.set_viewport_state(0, &[VirglViewport::from_d3d11(0.0, 0.0, 1280.0, 720.0, 0.0, 1.0)]);
    enc.set_scissor_state(
        0,
        &[VirglScissor {
            minx: 0,
            miny: 0,
            maxx: 1280,
            maxy: 720,
        }],
    );
    enc.set_vertex_buffers(&[VirglVertexBuffer {
        stride: 16,
        offset: 0,
        res_handle: 200,
    }]);
    enc.clear(PipeClearFlags::COLOR0, [0.1, 0.2, 0.3, 1.0], 1.0, 0);
    enc.draw_vbo(&VirglDrawVbo {
        start: 0,
        count: 3,
        mode: PipePrimType::Triangles,
        ..VirglDrawVbo::default()
    });
    enc.launch_grid([8, 8, 1], [16, 16, 1]);

    let mut dec = VirglDecoder::new(enc.as_dwords());
    let mut cmds = Vec::new();
    while let Some(res) = dec.next_packet() {
        let pkt = res.expect("valid virgl packet");
        cmds.push((pkt.cmd, pkt.obj));
    }

    assert_eq!(cmds.len(), 20);
    assert_eq!(cmds[0], (Some(VirglCmd::CreateSubCtx), Some(VirglObjectType::Null)));
    assert_eq!(cmds[2], (Some(VirglCmd::CreateObject), Some(VirglObjectType::Blend)));
    assert_eq!(cmds[5], (Some(VirglCmd::CreateObject), Some(VirglObjectType::Shader)));
    assert_eq!(cmds[18], (Some(VirglCmd::DrawVbo), Some(VirglObjectType::Null)));
    assert_eq!(cmds[19], (Some(VirglCmd::LaunchGrid), Some(VirglObjectType::Null)));
}

#[test]
fn test_ctx_create_and_dxgi_format_mapping() {
    let ctx = VirtioGpuCtxCreate::new(7, capset::VIRGL2, "viogpu3d-d3d11");
    assert_eq!(ctx.hdr.hdr_type, VirtioGpuCtrlType::CmdCtxCreate as u32);
    assert_eq!(ctx.hdr.ctx_id, 7);
    assert_eq!(ctx.context_init, capset::VIRGL2);
    assert_eq!(ctx.nlen, 14);
    assert_eq!(&ctx.debug_name[..14], b"viogpu3d-d3d11");

    assert_eq!(
        DxgiFormat::B8G8R8A8Unorm.to_pipe_format(),
        PipeFormat::B8G8R8A8Unorm
    );
    assert_eq!(
        DxgiFormat::R32G32B32A32Float.to_pipe_format().bytes_per_pixel(),
        16
    );
    let ring = VenusRingLayout::compute(65536, 4096).unwrap();
    assert_eq!(ring.buffer_offset, 4096);
    assert_eq!(ring.shmem_size, 4096 + 65536 + 4096);
}

#[test]
fn test_split_virtqueue_compact_stack_size_and_irq_masking() {
    // Regression guard against Windows Ring 0 24 KiB kernel stack overflow (BSOD 0x50 in __chkstk)
    assert!(
        core::mem::size_of::<SplitVirtqueue>() <= 128,
        "SplitVirtqueue grew too large for Ring 0 stack safety: {} bytes",
        core::mem::size_of::<SplitVirtqueue>()
    );

    let layout = SplitVirtqueueLayout::compute(16).unwrap();
    let mut backing = vec![0u8; layout.total_size];
    let mut vq = unsafe { SplitVirtqueue::init(0, 16, 0, backing.as_mut_ptr(), 0x1000_0000) }.unwrap();

    vq.set_interrupts_enabled(false);
    let flags_off = u16::from_le_bytes([backing[layout.avail_offset], backing[layout.avail_offset + 1]]);
    assert_eq!(flags_off, virtio_gpu_proto::virtqueue::avail_flags::NO_INTERRUPT);

    vq.set_interrupts_enabled(true);
    let flags_on = u16::from_le_bytes([backing[layout.avail_offset], backing[layout.avail_offset + 1]]);
    assert_eq!(flags_on, 0);
}
