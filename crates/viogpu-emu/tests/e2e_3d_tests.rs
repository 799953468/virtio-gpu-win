use viogpu_abi::{
    adapter_cap_flags, ViogpuDmaOpcode, ViogpuDmaPacketHeader, ViogpuEscapeMapBlob,
    ViogpuEscapeHeader, ViogpuEscapeOpcode, ViogpuStatus,
};
use viogpu_emu::{EmulatedKmdTransport, QemuVirtioGpuBus};
use viogpu3d_umd::d3d11_umd::{default_render_target_bind_flags, UmdDevice};
use viogpu3d_umd::dxbc_to_tgsi::{build_sample_color_ps_dxbc, build_sample_passthrough_vs_dxbc};
use viogpu3d_umd::transport::query_adapter_caps;
use virtio_gpu_device::VirtioGpuDevice;
use virtio_gpu_proto::format::{DxgiFormat, PipeBindFlags, PipeFormat};
use virtio_gpu_proto::gpu::{blob_flags, blob_mem, capset, VirtioGpuBox};
use virtio_gpu_proto::virgl::{
    VirglBlendState, VirglDsaState, VirglEncoder, VirglRasterizerState, VirglVertexBuffer,
    VirglVertexElement,
};

#[test]
fn test_full_e2e_d3d11_umd_to_kmd_to_qemu_virgl_triangle() {
    let (mut kmd_transport, emu_bus) = EmulatedKmdTransport::new();

    // 1. Query adapter caps through Escape ABI
    let caps = query_adapter_caps(&mut kmd_transport).expect("QueryAdapterCaps should succeed");
    assert_ne!(caps.cap_flags & adapter_cap_flags::VIRGL_3D, 0);
    assert_ne!(caps.cap_flags & adapter_cap_flags::EDID, 0);
    assert_ne!(caps.cap_flags & adapter_cap_flags::RESOURCE_BLOB, 0);
    assert_ne!(caps.cap_flags & adapter_cap_flags::CONTEXT_INIT, 0);
    assert_ne!(caps.cap_flags & adapter_cap_flags::VENUS_VULKAN, 0);
    assert_ne!(caps.cap_flags & adapter_cap_flags::HOST_VISIBLE_SHM, 0);
    assert_eq!(caps.active_scanout_width, 1920);
    assert_eq!(caps.active_scanout_height, 1080);
    assert_eq!(caps.num_capsets, 3);

    // 2. Create D3D11 UMD device -> creates VirGL2 3D context on emulated QEMU host
    let mut umd = UmdDevice::new(Box::new(kmd_transport)).expect("UmdDevice creation");

    // 3. Create 3D Render Target & Vertex Buffer (3 vertices: float4 pos + float4 color)
    let rt_res = umd
        .create_texture_2d(
            1280,
            720,
            DxgiFormat::B8G8R8A8Unorm,
            default_render_target_bind_flags(),
        )
        .expect("create RT");
    let rtv = umd.create_render_target_view(rt_res, DxgiFormat::B8G8R8A8Unorm);

    #[repr(C)]
    struct Vertex {
        pos: [f32; 4],
        color: [f32; 4],
    }
    let triangle = [
        Vertex {
            pos: [0.0, 0.5, 0.0, 1.0],
            color: [1.0, 0.0, 0.0, 1.0],
        },
        Vertex {
            pos: [0.5, -0.5, 0.0, 1.0],
            color: [0.0, 1.0, 0.0, 1.0],
        },
        Vertex {
            pos: [-0.5, -0.5, 0.0, 1.0],
            color: [0.0, 0.0, 1.0, 1.0],
        },
    ];
    let vb_bytes = unsafe {
        core::slice::from_raw_parts(
            triangle.as_ptr() as *const u8,
            core::mem::size_of_val(&triangle),
        )
    };
    let vb_res = umd
        .create_buffer(
            vb_bytes.len() as u32,
            PipeBindFlags::VERTEX_BUFFER,
            Some(vb_bytes),
        )
        .expect("create VB");

    // 4. Compile DXBC SM4.0 Vertex + Pixel shaders -> TGSI -> VirGL shader objects
    let vs = umd
        .create_shader_from_dxbc(&build_sample_passthrough_vs_dxbc())
        .expect("compile VS");
    let ps = umd
        .create_shader_from_dxbc(&build_sample_color_ps_dxbc())
        .expect("compile PS");

    // 5. Create & bind pipeline state objects
    let blend = umd.create_blend_state(&VirglBlendState::default());
    let rs = umd.create_rasterizer_state(&VirglRasterizerState::default());
    let dsa = umd.create_depth_stencil_state(&VirglDsaState::default());
    let layout = umd.create_input_layout(&[
        VirglVertexElement {
            src_offset: 0,
            instance_divisor: 0,
            vertex_buffer_index: 0,
            src_format: PipeFormat::R32G32B32A32Float,
        },
        VirglVertexElement {
            src_offset: 16,
            instance_divisor: 0,
            vertex_buffer_index: 0,
            src_format: PipeFormat::R32G32B32A32Float,
        },
    ]);

    umd.bind_pipeline_states(blend, rs, dsa, layout, vs, ps);
    umd.set_render_targets(&[rtv], 0);
    umd.set_viewport(0.0, 0.0, 1280.0, 720.0);
    umd.set_vertex_buffers(&[VirglVertexBuffer {
        stride: core::mem::size_of::<Vertex>() as u32,
        offset: 0,
        res_handle: vb_res,
    }]);
    umd.set_topology(4); // D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST

    // 6. Clear, Draw triangle, Dispatch compute, Flush & Wait for GPU fence
    umd.clear_render_target([0.05, 0.1, 0.2, 1.0]);
    umd.draw(3, 0);
    umd.dispatch(8, 8, 1);

    let signaled = umd.finish(1000).expect("GPU flush and fence wait");
    assert!(signaled, "GPU fence must signal completion");

    // 7. Verify what the emulated QEMU virtio-vga-gl VirGL host actually received & executed!
    let stats = emu_bus.stats();
    assert_eq!(stats.contexts_created, 1);
    assert_eq!(stats.resources_created_3d, 2);
    assert_eq!(stats.submit_3d_calls, 1);
    assert_eq!(stats.virgl_shaders_created.len(), 2);
    assert!(stats.virgl_shaders_created[0].starts_with("VERT\n"));
    assert!(stats.virgl_shaders_created[1].starts_with("FRAG\n"));
    assert_eq!(stats.virgl_clears.len(), 1);
    assert_eq!(stats.virgl_clears[0], [0.05, 0.1, 0.2, 1.0]);
    assert_eq!(stats.virgl_draws, 1);
    assert_eq!(stats.virgl_dispatches, 1);
    assert_eq!(stats.virgl_inline_writes, 1);
    assert!(stats.last_fence_completed >= 1);
}

#[test]
fn test_venus_blob_dma_transfer_and_wddm_submission_fence() {
    assert!(
        core::mem::size_of::<VirtioGpuDevice<QemuVirtioGpuBus>>() <= 1024,
        "VirtioGpuDevice must remain compact for Ring 0 stack safety: {} bytes",
        core::mem::size_of::<VirtioGpuDevice<QemuVirtioGpuBus>>()
    );
    let bus = QemuVirtioGpuBus::new();
    let bus_obs = bus.clone();
    let mut gpu = VirtioGpuDevice::init(bus).expect("device init");

    // Verify EDID checksum was retrieved from host
    assert_eq!(gpu.scanouts.len(), 1);
    assert_eq!(gpu.scanouts[0].edid.len(), 128);
    let checksum: u8 = gpu.scanouts[0]
        .edid
        .iter()
        .fold(0u8, |acc, &b| acc.wrapping_add(b));
    assert_eq!(checksum, 0);

    // Create Venus Vulkan context & map a host-visible blob into SHM BAR
    let venus_ctx = gpu.create_context(capset::VENUS, "venus-vk").expect("venus ctx");
    let blob_id = gpu
        .create_blob(
            venus_ctx,
            blob_mem::HOST3D,
            blob_flags::USE_MAPPABLE | blob_flags::USE_SHAREABLE,
            1,
            65536,
        )
        .expect("create blob");
    let (shm_off, cache) = gpu.map_blob(blob_id).expect("map blob");
    assert_eq!(shm_off, 0);
    assert_eq!(cache, virtio_gpu_proto::gpu::map_cache::WC);

    // Test 3D resource upload + download round-trip via TRANSFER_TO_HOST_3D / TRANSFER_FROM_HOST_3D
    let tex_id = gpu
        .create_resource_3d(
            venus_ctx,
            0, // Buffer
            PipeFormat::R8Unorm as u32,
            PipeBindFlags::STAGING,
            256,
            1,
            1,
            1,
            0,
            0,
            0,
        )
        .expect("create staging buf");
    let pattern: Vec<u8> = (0u8..64u8).map(|x| x.wrapping_mul(3)).collect();
    let box3d = VirtioGpuBox {
        x: 0,
        y: 0,
        z: 0,
        w: 64,
        h: 1,
        d: 1,
    };
    let tf = gpu
        .transfer_to_host_3d(venus_ctx, tex_id, box3d, 0, 0, 64, 0, Some(&pattern))
        .expect("upload");
    assert!(gpu.wait_fence(tf, 100));

    let mut readback = vec![0u8; 64];
    gpu.transfer_from_host_3d(venus_ctx, tex_id, box3d, 0, 0, 64, 0, Some(&mut readback))
        .expect("download");
    assert_eq!(readback, pattern);

    // Test WDDM DMA buffer submission with WDDM submission fence completion via DPC processing
    let mut enc = VirglEncoder::new();
    enc.push_nop();
    let payload = enc.to_bytes();
    let hdr = ViogpuDmaPacketHeader::new(
        ViogpuDmaOpcode::SubmitVirgl3d,
        venus_ctx,
        0,
        payload.len() as u32,
    );
    let mut dma_buf = Vec::new();
    unsafe {
        dma_buf.extend_from_slice(core::slice::from_raw_parts(
            (&hdr as *const ViogpuDmaPacketHeader) as *const u8,
            core::mem::size_of::<ViogpuDmaPacketHeader>(),
        ));
    }
    dma_buf.extend_from_slice(&payload);

    let f = gpu
        .execute_dma_buffer(venus_ctx, &dma_buf, 777)
        .expect("execute DMA buffer");
    assert!(f.is_some());
    let done = gpu.process_completed_queues();
    assert!(done.iter().any(|c| c.wddm_submission_fence == Some(777)));
    assert_eq!(gpu.last_completed_wddm_fence, 777);

    // Test Escape UnmapBlob path
    let mut unmap_req = ViogpuEscapeMapBlob {
        header: ViogpuEscapeHeader::new(
            ViogpuEscapeOpcode::UnmapBlob,
            core::mem::size_of::<ViogpuEscapeMapBlob>() as u32,
        ),
        res_id: blob_id,
        cache_type: 0,
        shm_offset: 0,
        mapped_size: 0,
    };
    let slice = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut unmap_req as *mut ViogpuEscapeMapBlob) as *mut u8,
            core::mem::size_of::<ViogpuEscapeMapBlob>(),
        )
    };
    assert_eq!(gpu.handle_escape(slice), ViogpuStatus::Ok);

    // Cursor move via cursorq
    gpu.move_or_update_cursor(false, 0, 0, 100, 200, 0, 0)
        .expect("cursor move");
    assert_eq!(bus_obs.stats().total_cursor_cmds, 1);
    assert_eq!(bus_obs.stats().blobs_mapped, 1);
}

#[test]
fn test_3d_boot_quirks_zero_runtime_sync_dma_and_async_scanout() {
    // 1. Default standard/primary WDDM allocation must default to 2D scanout-safe & nr_samples = 0
    let default_alloc = viogpu_abi::ViogpuAllocationPrivateData::default();
    assert_eq!(default_alloc.is_3d, 0);
    assert_eq!(default_alloc.sample_count, 0);
    assert_ne!(default_alloc.bind_flags, 0);

    // 2. Host with VIRGL-only (no VIRGL2), zero-size capset entry, version-0 fallback, and short 16-byte DEVICE_CFG
    let bus = QemuVirtioGpuBus::new_virgl_only_quirky();
    let bus_obs = bus.clone();
    let mut gpu = VirtioGpuDevice::init(bus).expect("quirky 3D host init must succeed");

    assert_eq!(gpu.config.blob_alignment, 4096);
    assert_eq!(gpu.capsets.len(), 2);
    assert_eq!(gpu.capsets[0].capset_id, capset::VIRGL);
    assert_eq!(gpu.capsets[0].data.len(), 64);
    assert_eq!(gpu.capsets[1].capset_id, capset::DRM);
    assert_eq!(gpu.capsets[1].data.len(), 0);
    assert_eq!(gpu.preferred_3d_capset(), capset::VIRGL);

    // 3. Snapshot DMA allocation counter after init: all normal sync commands + cursor must do ZERO dynamic DMA allocs!
    let allocs_after_init = bus_obs.stats().dma_alloc_count;

    // Requesting VIRGL2 on a VIRGL-only host falls back cleanly to VIRGL
    let ctx_id = gpu
        .create_context(capset::VIRGL2, "fallback-ctx")
        .expect("VIRGL2 request must fall back to advertised VIRGL capset");
    assert_eq!(gpu.contexts[&ctx_id].capset_id, capset::VIRGL);

    // Strict virglrenderer validation rejects nr_samples == 1 or bind == 0; create_resource_3d normalizes both
    let res_3d = gpu
        .create_resource_3d(
            ctx_id,
            2, // Texture2d
            PipeFormat::B8G8R8A8Unorm as u32,
            0, // bind = 0 -> normalized to SAMPLER_VIEW | RENDER_TARGET
            1280,
            720,
            1,
            1,
            0,
            1, // nr_samples = 1 -> normalized to 0
            0,
        )
        .expect("create_resource_3d must normalize nr_samples=1 and bind=0");
    assert_ne!(gpu.resources[&res_3d].bind, 0);

    let res_2d = gpu
        .create_resource_2d(1, 1280, 720)
        .expect("2D scanout resource");

    gpu.move_or_update_cursor(false, 0, 0, 64, 64, 0, 0)
        .expect("cursor move using pre-allocated DMA");

    assert_eq!(
        bus_obs.stats().dma_alloc_count,
        allocs_after_init,
        "Synchronous control & cursor commands must reuse pre-allocated DMA buffers with zero runtime allocations"
    );

    // 4. Non-blocking async scanout update (used by DPC after DIRQL SetVidPnSourceAddress)
    let rect = virtio_gpu_proto::gpu::VirtioGpuRect {
        x: 0,
        y: 0,
        width: 1280,
        height: 720,
    };
    let fence = gpu
        .set_scanout_async(0, res_2d, rect)
        .expect("async set_scanout must succeed");
    assert!(fence >= 1);
    let _ = gpu.process_completed_queues();
    assert!(bus_obs.stats().set_scanout_calls >= 1);

    // Skipping an already-destroyed resource ID in set_scanout_async must return NotFound cleanly
    assert!(gpu.set_scanout_async(0, 999_999, rect).is_err());

    // Cleanup
    gpu.destroy_resource(res_3d).expect("destroy 3d");
    gpu.destroy_resource(res_2d).expect("destroy 2d");
    gpu.destroy_context(ctx_id).expect("destroy ctx");
}

#[test]
fn test_cross_context_shared_3d_resource_attach_and_detach() {
    use viogpu3d_umd::transport::{
        escape_attach_resource, escape_create_context, escape_create_resource_3d,
        escape_destroy_context, escape_destroy_resource, escape_detach_resource,
        escape_transfer_from_host_3d, escape_transfer_to_host_3d, escape_wait_fence,
    };

    let (mut transport, _bus) = EmulatedKmdTransport::new();

    // Process A (app) and Process B (DWM/compositor) each create their own VirGL context
    let ctx_a = escape_create_context(&mut transport, capset::VIRGL2, "app-ctx").expect("ctx_a");
    let ctx_b = escape_create_context(&mut transport, capset::VIRGL2, "dwm-ctx").expect("ctx_b");
    assert_ne!(ctx_a, ctx_b);

    // Process A creates a 16x4 BGRA shared 3D texture and uploads known pixels
    let res_id = escape_create_resource_3d(
        &mut transport,
        ctx_a,
        2, // Texture2d
        PipeFormat::B8G8R8A8Unorm as u32,
        PipeBindFlags::RENDER_TARGET | PipeBindFlags::SAMPLER_VIEW | PipeBindFlags::SHARED,
        16,
        4,
        1,
    )
    .expect("create shared 3D texture");

    let mut pixels = vec![0u8; 16 * 4 * 4];
    for (i, b) in pixels.iter_mut().enumerate() {
        *b = ((i * 13 + 7) & 0xFF) as u8;
    }
    let box3d = VirtioGpuBox {
        x: 0,
        y: 0,
        z: 0,
        w: 16,
        h: 4,
        d: 1,
    };
    let fence = escape_transfer_to_host_3d(
        &mut transport,
        ctx_a,
        res_id,
        box3d,
        0,
        0,
        16 * 4,
        16 * 4 * 4,
        &pixels,
    )
    .expect("upload from ctx_a");
    assert!(escape_wait_fence(&mut transport, fence, 1000).expect("wait upload fence"));

    // Process B opens the shared resource -> attaches the same host_res_id to ctx_b
    escape_attach_resource(&mut transport, ctx_b, res_id).expect("attach to ctx_b");

    // Process A detaches (does NOT destroy while Process B holds its WDDM reference)
    escape_detach_resource(&mut transport, ctx_a, res_id).expect("detach from ctx_a");

    // Process B reads back the exact pixels rendered by Process A
    let mut readback = vec![0u8; 16 * 4 * 4];
    escape_transfer_from_host_3d(
        &mut transport,
        ctx_b,
        res_id,
        box3d,
        0,
        0,
        16 * 4,
        16 * 4 * 4,
        &mut readback,
    )
    .expect("readback from ctx_b");
    assert_eq!(readback, pixels);

    // Final release: Process B detaches and KMD destroys the shared host resource once
    escape_detach_resource(&mut transport, ctx_b, res_id).expect("detach from ctx_b");
    escape_destroy_resource(&mut transport, ctx_b, res_id).expect("destroy shared res");
    escape_destroy_context(&mut transport, ctx_b).expect("destroy ctx_b");
    escape_destroy_context(&mut transport, ctx_a).expect("destroy ctx_a");
}

#[test]
fn test_4k_scatter_gather_backing_and_chunked_strip_transfer() {
    use viogpu3d_umd::transport::{
        escape_create_context, escape_create_resource_3d, escape_destroy_context,
        escape_destroy_resource, escape_transfer_from_host_3d, escape_transfer_to_host_3d,
        escape_wait_fence,
    };

    // 1. Verify scatter-gather backing splits a 4K (3840x2160x4 = 33,177,600 B) texture into 256 KiB DMA chunks
    let bus = QemuVirtioGpuBus::new();
    let bus_obs = bus.clone();
    let mut gpu = VirtioGpuDevice::init(bus).expect("init device");
    let ctx = gpu.create_context(capset::VIRGL2, "rdp-4k").expect("ctx");
    let res_4k = gpu
        .create_resource_3d(
            ctx,
            2, // Texture2d
            PipeFormat::B8G8R8A8Unorm as u32,
            PipeBindFlags::RENDER_TARGET | PipeBindFlags::SAMPLER_VIEW | PipeBindFlags::SCANOUT,
            3840,
            2160,
            1,
            1,
            0,
            0,
            0,
        )
        .expect("create 4K texture");
    let allocs_before = bus_obs.stats().dma_alloc_count;
    let chunks = gpu.ensure_backing(res_4k).expect("scatter-gather 4K backing");
    let allocs_after = bus_obs.stats().dma_alloc_count;
    assert!(
        chunks.len() >= 16,
        "4K 33 MiB surface must use scatter-gather DMA chunks (got {})",
        chunks.len()
    );
    assert_eq!(allocs_after - allocs_before, chunks.len() as u64);
    let total_backing: usize = chunks.iter().map(|c| c.size).sum();
    assert!(total_backing >= 3840 * 2160 * 4);
    gpu.destroy_resource(res_4k).expect("destroy 4K");
    gpu.destroy_context(ctx).expect("destroy ctx");

    // 2. Verify chunked <= 1 MiB horizontal-strip upload & readback across a 4K texture via Escape ABI
    let (mut transport, _emu_bus) = EmulatedKmdTransport::new();
    let e_ctx = escape_create_context(&mut transport, capset::VIRGL2, "4k-strip").expect("e_ctx");
    let e_res = escape_create_resource_3d(
        &mut transport,
        e_ctx,
        2,
        PipeFormat::B8G8R8A8Unorm as u32,
        PipeBindFlags::RENDER_TARGET | PipeBindFlags::SAMPLER_VIEW,
        3840,
        2160,
        1,
    )
    .expect("create 4K escape texture");

    let row_pitch = 3840u32 * 4;
    let depth_pitch = row_pitch * 2160;
    // Test three distinct strips spanning start (y=0), middle (y=1080), and bottom (y=2156)
    for &(y, seed) in &[(0u32, 0x11u8), (1080u32, 0x5Au8), (2156u32, 0xC3u8)] {
        let strip_h = 4u32;
        let strip_bytes = (row_pitch * strip_h) as usize;
        let byte_off = (y as u64) * (row_pitch as u64);
        let pattern: Vec<u8> = (0..strip_bytes)
            .map(|i| seed.wrapping_add((i & 0xFF) as u8))
            .collect();
        let box3d = VirtioGpuBox {
            x: 0,
            y,
            z: 0,
            w: 3840,
            h: strip_h,
            d: 1,
        };
        let fence = escape_transfer_to_host_3d(
            &mut transport,
            e_ctx,
            e_res,
            box3d,
            byte_off,
            0,
            row_pitch,
            depth_pitch,
            &pattern,
        )
        .expect("upload 4K strip");
        assert!(escape_wait_fence(&mut transport, fence, 1000).expect("wait fence"));

        let mut readback = vec![0u8; strip_bytes];
        escape_transfer_from_host_3d(
            &mut transport,
            e_ctx,
            e_res,
            box3d,
            byte_off,
            0,
            row_pitch,
            depth_pitch,
            &mut readback,
        )
        .expect("download 4K strip");
        assert_eq!(readback, pattern, "4K strip at y={} must round-trip bit-exactly", y);
    }

    escape_destroy_resource(&mut transport, e_ctx, e_res).expect("destroy 4K escape tex");
    escape_destroy_context(&mut transport, e_ctx).expect("destroy e_ctx");
}

#[test]
fn test_virtqueue_auto_drain_prevents_ring_full_under_burst_load() {
    let bus = QemuVirtioGpuBus::new();
    let mut gpu = VirtioGpuDevice::init(bus).expect("init device");
    let res_id = gpu.create_resource_2d(1, 1280, 720).expect("create 2d");
    let rect = virtio_gpu_proto::gpu::VirtioGpuRect {
        x: 0,
        y: 0,
        width: 1280,
        height: 720,
    };

    // Submit 200 consecutive async flushes (> 128 max pairs in a 256-entry ring) without
    // manually calling `process_completed_queues()`: auto-drain before push must prevent RingFull.
    let mut last_fence = 0u64;
    for _ in 0..200 {
        last_fence = gpu
            .resource_flush(res_id, rect)
            .expect("burst resource_flush must auto-drain controlq");
    }
    assert!(gpu.wait_fence(last_fence, 100));

    // Also burst cursor moves (> 128) to confirm cursorq auto-drains cleanly.
    for i in 0..160u32 {
        gpu.move_or_update_cursor(false, 0, 0, i, i, 0, 0)
            .expect("burst cursor move must auto-drain cursorq");
    }

    gpu.destroy_resource(res_id).expect("destroy 2d");
}

#[test]
fn test_wddm2_submit_private_data_and_in_flight_fence_linking() {
    let bus = QemuVirtioGpuBus::new();
    let mut gpu = VirtioGpuDevice::init(bus).expect("init device");

    // Verify 0.6.0 driver version reported by QueryAdapterCaps
    let mut caps_buf = vec![0u8; core::mem::size_of::<viogpu_abi::ViogpuEscapeAdapterCaps>()];
    let hdr = viogpu_abi::ViogpuEscapeHeader::new(
        viogpu_abi::ViogpuEscapeOpcode::QueryAdapterCaps,
        caps_buf.len() as u32,
    );
    unsafe {
        core::ptr::write_unaligned(
            caps_buf.as_mut_ptr() as *mut viogpu_abi::ViogpuEscapeHeader,
            hdr,
        );
    }
    assert_eq!(gpu.handle_escape(&mut caps_buf), viogpu_abi::ViogpuStatus::Ok);
    let caps = unsafe {
        core::ptr::read_unaligned(caps_buf.as_ptr() as *const viogpu_abi::ViogpuEscapeAdapterCaps)
    };
    assert_eq!(
        (
            caps.driver_version_major,
            caps.driver_version_minor,
            caps.driver_version_patch
        ),
        (0, 7, 18)
    );

    // Verify Z24UnormS8Uint (19) normalization -> S8UintZ24Unorm (20) and idempotent destroy_resource
    let d24_res = gpu
        .create_resource_3d(
            0,
            virtio_gpu_proto::format::PipeTextureTarget::Texture2d as u32,
            PipeFormat::Z24UnormS8Uint as u32,
            PipeBindFlags::DEPTH_STENCIL,
            64,
            64,
            1,
            1,
            0,
            0,
            0,
        )
        .expect("create_resource_3d D24S8 failed");
    assert_eq!(
        gpu.resources.get(&d24_res).unwrap().format,
        PipeFormat::S8UintZ24Unorm as u32
    );
    gpu.destroy_resource(d24_res).expect("first destroy");
    gpu.destroy_resource(d24_res).expect("idempotent second destroy");

    // Verify ViogpuSubmitPrivateData constructors & attach_wddm_fence_to_in_flight
    let priv_data = viogpu_abi::ViogpuSubmitPrivateData::new(1, 128, 999);
    assert_eq!(priv_data.magic, viogpu_abi::VIOGPU_ABI_MAGIC);
    assert_eq!(priv_data.ctx_id, 1);
    assert_eq!(priv_data.cmd_bytes, 128);
    assert_eq!(priv_data.virtio_fence_id, 999);
    assert_eq!(priv_data.flags, 0);

    let inline_priv = viogpu_abi::ViogpuSubmitPrivateData::new_inline(2, 256);
    assert_eq!(inline_priv.magic, viogpu_abi::VIOGPU_ABI_MAGIC);
    assert_eq!(inline_priv.ctx_id, 2);
    assert_eq!(inline_priv.cmd_bytes, 256);
    assert_eq!(inline_priv.flags, viogpu_abi::submit_flags::INLINE_VIRGL_STREAM);
    assert!(!gpu.attach_wddm_fence_to_in_flight(0, 1));
    assert!(!gpu.attach_wddm_fence_to_in_flight(999, 1));
}

#[test]
fn test_zero_dma_and_shm_leaks_under_heavy_churn() {
    let bus = QemuVirtioGpuBus::new();
    let bus_obs = bus.clone();

    {
        let mut gpu = VirtioGpuDevice::init(bus).expect("init device");
        let ctx_id = gpu
            .create_context(capset::VIRGL2, "leak-stress")
            .expect("create ctx");

        // 1. Stress SHM free-list: map & unmap 128 x 1 MiB blobs (= 128 MiB > 64 MiB SHM BAR!)
        // Without SHM free-list reclamation, iteration 64 would fail with OutOfShmSpace.
        for i in 0..128u64 {
            let blob_id = gpu
                .create_blob(
                    ctx_id,
                    blob_mem::HOST3D,
                    blob_flags::USE_MAPPABLE,
                    i + 1,
                    1024 * 1024,
                )
                .expect("create blob");
            let (off, _) = gpu.map_blob(blob_id).expect("map blob must reuse SHM space");
            assert_eq!(off, 0, "SHM free-list must rewind cursor after unmap");
            gpu.unmap_blob(blob_id).expect("unmap blob");
            gpu.destroy_resource(blob_id).expect("destroy blob");
        }

        // 2. Stress 3D resource create + transfer + zero-copy prepared Submit3d + destroy churn.
        let mut enc = VirglEncoder::new();
        enc.push_nop();
        enc.clear(1, [0.1, 0.2, 0.3, 1.0], 1.0, 0);
        let submit_bytes = enc.to_bytes();
        let upload_data = [0x5Au8; 256];
        let box3d = VirtioGpuBox {
            x: 0,
            y: 0,
            z: 0,
            w: 256,
            h: 1,
            d: 1,
        };

        let mut last_fence = 0u64;
        for _ in 0..600 {
            let res_id = gpu
                .create_resource_3d(
                    ctx_id,
                    0,
                    PipeFormat::R8Unorm as u32,
                    PipeBindFlags::VERTEX_BUFFER,
                    256,
                    1,
                    1,
                    1,
                    0,
                    0,
                    0,
                )
                .expect("create 3d resource");
            let _ = gpu
                .transfer_to_host_3d(ctx_id, res_id, box3d, 0, 0, 256, 0, Some(&upload_data))
                .expect("transfer to host");

            // Exercise zero-copy pre-filled Submit3d path used by KMD `ddi_escape`.
            let dma = gpu
                .alloc_submit_3d_dma(submit_bytes.len())
                .expect("alloc submit dma");
            unsafe {
                core::ptr::copy_nonoverlapping(
                    submit_bytes.as_ptr(),
                    dma.va.add(virtio_gpu_device::SUBMIT_3D_HEADER_SIZE),
                    submit_bytes.len(),
                );
            }
            last_fence = gpu
                .submit_3d_prepared(ctx_id, dma, submit_bytes.len(), 0, None)
                .expect("submit_3d_prepared");

            gpu.destroy_resource(res_id).expect("destroy 3d resource");
        }
        assert!(gpu.wait_fence(last_fence, 200));
        let _ = gpu.drain_completed_queues();

        // Verify `attached_resources` has zero leaked entries after destroying all 600 resources.
        let ctx = gpu.contexts.get(&ctx_id).expect("context alive");
        assert!(
            ctx.attached_resources.is_empty(),
            "attached_resources leaked {} entries",
            ctx.attached_resources.len()
        );
        assert!(gpu.resources.is_empty(), "resources map leaked entries");

        gpu.destroy_context(ctx_id).expect("destroy ctx");
        assert!(gpu.contexts.is_empty(), "contexts map leaked entries");
    }

    // After VirtioGpuDevice::drop, every single DMA allocation MUST be freed (zero leak!).
    let stats = bus_obs.stats();
    assert_eq!(
        stats.dma_alloc_count, stats.dma_free_count,
        "DMA leak detected! alloc={} free={}",
        stats.dma_alloc_count, stats.dma_free_count
    );
    // Verify DMA command buffer pool kept total allocations tiny relative to 2,400+ commands.
    // (600 resource backings + ~15 pooled cmd/queue buffers << 3,000 unpooled allocations!)
    assert!(
        stats.dma_alloc_count < 700,
        "DMA command buffer pooling underperformed: dma_alloc_count={}",
        stats.dma_alloc_count
    );
}

#[test]
fn test_blob_validation_idempotent_unmap_and_large_guest_blob() {
    let bus = QemuVirtioGpuBus::new();
    let bus_obs = bus.clone();

    {
        let mut gpu = VirtioGpuDevice::init(bus).expect("init device");
        let ctx_id = gpu
            .create_context(capset::VIRGL2, "blob-guard")
            .expect("create ctx");

        // Non-blob resource must be rejected by map_blob before sending any host command.
        let res_3d = gpu
            .create_resource_3d(
                ctx_id,
                0,
                PipeFormat::R8Unorm as u32,
                PipeBindFlags::VERTEX_BUFFER,
                256,
                1,
                1,
                1,
                0,
                0,
                0,
            )
            .expect("create 3d resource");
        assert_eq!(
            gpu.map_blob(res_3d),
            Err(virtio_gpu_device::DeviceError::InvalidParameter)
        );
        gpu.destroy_resource(res_3d).expect("destroy 3d resource");

        // Unmapping an unmapped blob is an idempotent no-op.
        let guest_blob = gpu
            .create_blob(
                ctx_id,
                blob_mem::GUEST,
                blob_flags::USE_MAPPABLE,
                42,
                2 * 1024 * 1024 + 4096,
            )
            .expect("create large >1MiB guest blob");
        let chunk_count = gpu
            .resources
            .get(&guest_blob)
            .expect("blob tracked")
            .backing
            .len();
        assert!(
            chunk_count >= 3,
            "large guest blob should use chunked SG DMA (got {chunk_count})"
        );
        gpu.unmap_blob(guest_blob).expect("unmap of unmapped blob is ok");
        gpu.destroy_resource(guest_blob).expect("destroy guest blob");
        gpu.destroy_context(ctx_id).expect("destroy ctx");
    }

    let stats = bus_obs.stats();
    assert_eq!(
        stats.dma_alloc_count, stats.dma_free_count,
        "DMA leak detected! alloc={} free={}",
        stats.dma_alloc_count, stats.dma_free_count
    );
}

#[test]
fn test_wddm_in_flight_fence_tracking_and_preemption_detach_under_escape_traffic() {
    let bus = QemuVirtioGpuBus::new();
    let bus_obs = bus.clone();
    {
        let mut gpu = VirtioGpuDevice::init(bus).expect("init device");

        // Runtime create_context is async: controlq has an unlinked in-flight command,
        // NOT a WDDM-linked submission.
        let ctx_id = gpu
            .create_context(capset::VIRGL2, "preempt-test")
            .expect("async create_context");
        assert!(gpu.has_in_flight());
        assert!(!gpu.has_in_flight_wddm_fence());

        // Submit an unlinked Escape(Submit3d) and attach WDDM fence 42 to it.
        let dummy_stream = [0u8; 16];
        let v_fence1 = gpu
            .submit_3d(ctx_id, &dummy_stream, 0, None)
            .expect("submit 1");
        assert!(!gpu.has_in_flight_wddm_fence());
        // On the synchronous emulator bus, previous submissions already completed on doorbell;
        // verify direct WDDM-tagged submit_3d tracks and clears cleanly.
        let _ = gpu.drain_completed_queues();
        assert!(!gpu.has_in_flight());
        assert!(!gpu.has_in_flight_wddm_fence());
        assert!(gpu.last_completed_fence >= v_fence1);

        let v_fence2 = gpu
            .submit_3d(ctx_id, &dummy_stream, 0, Some(42))
            .expect("submit wddm 42");
        assert!(gpu.has_in_flight_wddm_fence());
        // Simulate preemption detaching pending WDDM fence 42 before drain.
        gpu.clear_in_flight_wddm_fences();
        assert!(!gpu.has_in_flight_wddm_fence());
        assert!(gpu.has_in_flight());
        let _ = gpu.drain_completed_queues();
        assert!(gpu.last_completed_fence >= v_fence2);
        assert_eq!(
            gpu.last_completed_wddm_fence, 0,
            "preempted WDDM fence 42 must never be reported completed late"
        );

        // Next non-preempted WDDM fence 43 completes normally.
        let _ = gpu
            .submit_3d(ctx_id, &dummy_stream, 0, Some(43))
            .expect("submit wddm 43");
        assert!(gpu.has_in_flight_wddm_fence());
        let _ = gpu.drain_completed_queues();
        assert!(!gpu.has_in_flight_wddm_fence());
        assert_eq!(gpu.last_completed_wddm_fence, 43);

        gpu.destroy_context(ctx_id).expect("async destroy_context");
        let _ = gpu.drain_completed_queues();
    }

    let stats = bus_obs.stats();
    assert_eq!(
        stats.dma_alloc_count, stats.dma_free_count,
        "DMA leak detected after async context & preemption test! alloc={} free={}",
        stats.dma_alloc_count, stats.dma_free_count
    );
}
