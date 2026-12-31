//! `viogpu-ctl`: Diagnostic, shader translation, VirGL disassembly, and 3D acceleration test tool.

mod d3d11_live;
mod d3d12_live;

use std::env;
use std::fs;
use std::process::ExitCode;

use viogpu_abi::adapter_cap_flags;
use viogpu_emu::EmulatedKmdTransport;
use viogpu3d_umd::d3d11_umd::{default_render_target_bind_flags, UmdDevice};
use viogpu3d_umd::dxbc_to_tgsi::{
    build_sample_color_ps_dxbc, build_sample_passthrough_vs_dxbc, translate_dxbc_to_tgsi,
};
use viogpu3d_umd::transport::{query_adapter_caps, D3dkmtTransport};
use virtio_gpu_proto::format::{DxgiFormat, PipeBindFlags, PipeClearFlags, PipeFormat, PipePrimType};
use virtio_gpu_proto::virgl::{
    VirglBlendState, VirglDecoder, VirglDrawVbo, VirglDsaState, VirglEncoder,
    VirglRasterizerState, VirglVertexBuffer, VirglVertexElement, VirglViewport,
};

fn print_usage() {
    println!("virtio-gpu-win control & diagnostic utility (viogpu-ctl)");
    println!();
    println!("USAGE:");
    println!("  viogpu-ctl info [--emu]               Query live WDDM VirtIO-GPU 3D adapter (or emulator)");
    println!("  viogpu-ctl test-3d [--emu]            Run end-to-end 3D VirGL triangle + compute test");
    println!("  viogpu-ctl test-d3d11                 Run real Windows D3D11CreateDevice live hardware test");
    println!("  viogpu-ctl test-d3d12                 Run real Windows D3D12CreateDevice live hardware test");
    println!("  viogpu-ctl test-render                Compile & draw real SM5 HLSL D2D/glyph pipeline on live GPU");
    println!("  viogpu-ctl bench-3d [seconds]         Sustain 64 MiB Dedicated VRAM + VirGL 3D load for Task Manager");
    println!("  viogpu-ctl dxbc-to-tgsi [file|sample] Translate DXBC SM4/SM5 bytecode to Gallium TGSI");
    println!("  viogpu-ctl disasm-virgl               Encode and disassemble a sample VirGL 3D stream");
}

fn cmd_info(use_emu: bool) -> ExitCode {
    if use_emu {
        let (mut tr, _) = EmulatedKmdTransport::new();
        match query_adapter_caps(&mut tr) {
            Ok(caps) => {
                print_caps("Emulated QEMU virtio-vga-gl", &caps);
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("Emulator query failed: {e:?}");
                return ExitCode::FAILURE;
            }
        }
    }

    let adapters = D3dkmtTransport::enum_adapters();
    println!("Detected {} Windows WDDM adapter(s).", adapters.len());
    if let Some((_tr, caps)) = D3dkmtTransport::open_first_viogpu() {
        print_caps("Live viogpu3d.sys WDDM Adapter", &caps);
        ExitCode::SUCCESS
    } else {
        println!("No live viogpu3d.sys VirtIO-GPU 3D adapter found on this host.");
        println!("Tip: Run `viogpu-ctl info --emu` to verify against the built-in QEMU VirtIO-GPU emulator.");
        ExitCode::SUCCESS
    }
}

fn print_caps(label: &str, caps: &viogpu_abi::ViogpuEscapeAdapterCaps) {
    println!("=== {label} ===");
    println!(
        "  Driver Version   : {}.{}.{}",
        caps.driver_version_major, caps.driver_version_minor, caps.driver_version_patch
    );
    println!("  Features Mask    : 0x{:016X}", caps.negotiated_features);
    println!(
        "  3D VirGL         : {}",
        (caps.cap_flags & adapter_cap_flags::VIRGL_3D) != 0
    );
    println!(
        "  Venus Vulkan     : {}",
        (caps.cap_flags & adapter_cap_flags::VENUS_VULKAN) != 0
    );
    println!(
        "  Resource Blobs   : {} (alignment={} B)",
        (caps.cap_flags & adapter_cap_flags::RESOURCE_BLOB) != 0,
        caps.blob_alignment
    );
    println!("  Host SHM BAR     : {} MiB", caps.shm_bar_size / (1024 * 1024));
    println!(
        "  Scanouts         : {} (active {}x{})",
        caps.num_scanouts, caps.active_scanout_width, caps.active_scanout_height
    );
    println!("  Capsets          : {}", caps.num_capsets);
    println!("  Completed Fence  : {}", caps.last_completed_fence);
}

fn cmd_test_3d(use_emu: bool) -> ExitCode {
    let (mut umd, emu_bus) = if use_emu {
        let (tr, bus) = EmulatedKmdTransport::new();
        match UmdDevice::new(Box::new(tr)) {
            Ok(d) => (d, Some(bus)),
            Err(e) => {
                eprintln!("Failed to initialize emulated UmdDevice: {e:?}");
                return ExitCode::FAILURE;
            }
        }
    } else if let Some((tr, _caps)) = D3dkmtTransport::open_first_viogpu() {
        match UmdDevice::new(Box::new(tr)) {
            Ok(d) => (d, None),
            Err(e) => {
                eprintln!("Failed to initialize live UmdDevice: {e:?}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        println!("No live viogpu3d.sys adapter found; falling back to --emu mode.");
        let (tr, bus) = EmulatedKmdTransport::new();
        match UmdDevice::new(Box::new(tr)) {
            Ok(d) => (d, Some(bus)),
            Err(e) => {
                eprintln!("Failed to initialize emulated UmdDevice: {e:?}");
                return ExitCode::FAILURE;
            }
        }
    };

    let rt = match umd.create_texture_2d(
        1280,
        720,
        DxgiFormat::B8G8R8A8Unorm,
        default_render_target_bind_flags(),
    ) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("create_texture_2d failed: {e:?}");
            return ExitCode::FAILURE;
        }
    };
    let rtv = umd.create_render_target_view(rt, DxgiFormat::B8G8R8A8Unorm);

    let verts: [f32; 24] = [
        0.0, 0.5, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0,
        0.5, -0.5, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0,
        -0.5, -0.5, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0,
    ];
    let vb_bytes = unsafe {
        core::slice::from_raw_parts(verts.as_ptr() as *const u8, core::mem::size_of_val(&verts))
    };
    let vb = match umd.create_buffer(vb_bytes.len() as u32, PipeBindFlags::VERTEX_BUFFER, Some(vb_bytes)) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("create_buffer failed: {e:?}");
            return ExitCode::FAILURE;
        }
    };

    let vs = umd
        .create_shader_from_dxbc(&build_sample_passthrough_vs_dxbc())
        .expect("VS translate");
    let ps = umd
        .create_shader_from_dxbc(&build_sample_color_ps_dxbc())
        .expect("PS translate");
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
        stride: 32,
        offset: 0,
        res_handle: vb,
    }]);
    umd.clear_render_target([0.1, 0.15, 0.25, 1.0]);
    umd.draw(3, 0);
    umd.dispatch(4, 4, 1);

    match umd.finish(2000) {
        Ok(true) => {
            println!("PASS: 3D VirGL pipeline submitted and GPU fence signaled!");
            if let Some(bus) = emu_bus {
                let st = bus.stats();
                println!(
                    "  Host stats: control_cmds={}, packets_decoded={}, shaders={}, draws={}, dispatches={}, fence={}",
                    st.total_control_cmds,
                    st.virgl_packets_decoded,
                    st.virgl_shaders_created.len(),
                    st.virgl_draws,
                    st.virgl_dispatches,
                    st.last_fence_completed
                );
            }
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("FAIL: GPU submission/fence wait returned {other:?}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_dxbc_to_tgsi(arg: Option<&str>) -> ExitCode {
    match arg {
        None | Some("sample") => {
            let vs = translate_dxbc_to_tgsi(&build_sample_passthrough_vs_dxbc()).unwrap();
            let ps = translate_dxbc_to_tgsi(&build_sample_color_ps_dxbc()).unwrap();
            println!("=== Sample SM4.0 Vertex Shader -> TGSI ===");
            println!("{}", vs.tgsi_text);
            println!("=== Sample SM4.0 Pixel Shader -> TGSI ===");
            println!("{}", ps.tgsi_text);
            ExitCode::SUCCESS
        }
        Some(path) => match fs::read(path) {
            Ok(bytes) => match translate_dxbc_to_tgsi(&bytes) {
                Ok(sh) => {
                    println!("; Stage={:?} SM{}.{}", sh.stage, sh.major_version, sh.minor_version);
                    println!("{}", sh.tgsi_text);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("DXBC translation failed: {e:?}");
                    ExitCode::FAILURE
                }
            },
            Err(e) => {
                eprintln!("Failed to read {path}: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn cmd_disasm_virgl() -> ExitCode {
    let mut enc = VirglEncoder::new();
    enc.create_sub_ctx(1);
    enc.set_sub_ctx(1);
    enc.set_viewport_state(0, &[VirglViewport::from_d3d11(0.0, 0.0, 1920.0, 1080.0, 0.0, 1.0)]);
    enc.clear(PipeClearFlags::COLOR0, [0.2, 0.4, 0.8, 1.0], 1.0, 0);
    enc.draw_vbo(&VirglDrawVbo {
        start: 0,
        count: 3,
        mode: PipePrimType::Triangles,
        ..VirglDrawVbo::default()
    });

    println!(
        "=== VirGL Command Stream Disassembly ({} DWORDs / {} bytes) ===",
        enc.len_dwords(),
        enc.len_bytes()
    );
    let mut dec = VirglDecoder::new(enc.as_dwords());
    let mut idx = 0usize;
    while let Some(res) = dec.next_packet() {
        match res {
            Ok(pkt) => {
                println!(
                    "  [{idx:02}] cmd={:?} ({}) obj={:?} ({}) payload_dwords={}",
                    pkt.cmd,
                    pkt.cmd_raw,
                    pkt.obj,
                    pkt.obj_raw,
                    pkt.payload.len()
                );
                idx += 1;
            }
            Err(e) => {
                eprintln!("Decode error: {e:?}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let use_emu = args.iter().any(|a| a == "--emu");
    match args[1].as_str() {
        "info" => cmd_info(use_emu),
        "test-3d" => cmd_test_3d(use_emu),
        "test-d3d11" => d3d11_live::run_live_d3d11_test(),
        "test-d3d12" => d3d12_live::run_live_d3d12_test(),
        "test-render" => d3d11_live::run_live_d3d11_render_test(),
        "bench-3d" => {
            let secs = args
                .get(2)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(5);
            d3d11_live::run_live_d3d11_bench(secs)
        }
        "dxbc-to-tgsi" => cmd_dxbc_to_tgsi(args.get(2).map(|s| s.as_str())),
        "disasm-virgl" => cmd_disasm_virgl(),
        _ => {
            print_usage();
            ExitCode::FAILURE
        }
    }
}
