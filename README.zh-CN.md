# virtio-gpu-win

[![Build & ABI Check](https://github.com/799953468/virtio-gpu-win/actions/workflows/ci.yml/badge.svg)](https://github.com/799953468/virtio-gpu-win/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2021%20(no__std%20KMD)-orange?logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D6?logo=windows)](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/)
[![License](https://img.shields.io/badge/License-%E4%B8%8D%E5%8F%AF%E5%95%86%E7%94%A8%20%7C%20%E4%BA%8C%E6%AC%A1%E5%BC%80%E5%8F%91%E9%9C%80%E6%A0%87%E6%B3%A8-red)](LICENSE)

[English](README.md) | **简体中文**

一个纯 Rust 编写的 Windows **WDDM VirtIO-GPU 3D 图形加速驱动栈**（`viogpu3d.sys` + `viogpu3d_umd.dll` + `viogpu-ctl.exe`），面向 QEMU `virtio-vga-gl` / `virtio-gpu-gl-pci` 设备（`PCI\VEN_1AF4&DEV_1050`），支持 **VirGL**、**Venus (Vulkan)**、**零拷贝 Resource Blob** 以及 **EDID** 协议。

> [!WARNING]
> **实验性内核驱动 — 请仅在隔离虚拟机中测试**
>
> `viogpu3d.sys` 运行在 Windows **Ring 0** 内核态，安装测试需开启 `bcdedit /set testsigning on`（并关闭 Secure Boot）。虽然当前工程已通过 WDK ABI 二进制布局校验、`__chkstk` 内核栈安全审计以及仿真端到端 3D 管线测试，但真机/真实虚拟机上的 3D Bring-up 仍在持续迭代中。请务必在带快照的虚拟机中测试，切勿部署到生产主机。

---

## 核心特性

- **纯 Rust Ring 0 WDDM 内核态显示小端口驱动（`viogpu3d.sys`）**：`#![no_std]` 原生 Windows 内核镜像（`/SUBSYSTEM:NATIVE /ENTRY:DriverEntry`），直接链接官方 Microsoft WDK 10.0.26100（`displib.lib`、`ntoskrnl.lib`、`hal.lib`、`BufferOverflowFastFailK.lib`），构建脚本自动审计 PE 导入表，杜绝用户态 DLL 依赖及 `__chkstk` 内核栈溢出风险。
- **逐字节对齐的 WDK ABI 校验**：通过 `tools/verify-wddm-abi/` 中的 C 校验程序直接编译对照 WDK 10.0.26100 头文件（`dispmprt.h`、`d3dkmddi.h`、`d3d10umddi.h`），保证 Rust `wddm-sys` 结构体大小和字段偏移与 Windows 二进制 ABI 严格一致。
- **D3D11 UMD + DXBC→TGSI 着色器翻译器 + Venus Vulkan ICD（`viogpu3d_umd.dll`）**：导出 `OpenAdapter10_2`、`OpenAdapter` 以及 Khronos Vulkan ICD 入口函数（`vk_icdNegotiateLoaderICDInterfaceVersion`、`vk_icdGetInstanceProcAddr`、`vk_icdGetPhysicalDeviceProcAddr`），内置 Rust 实现的 DXBC SM4/SM5 → Gallium TGSI 翻译器与 VirGL 命令编码器。
- **内置 QEMU `virtio-vga-gl` 软件仿真器（`viogpu-emu`）**：完整仿真 PCI 配置空间、Split Virtqueue 以及 VirGL/Venus/Blob/EDID 响应，无需启动虚拟机即可在普通 Windows x64 开发机上运行端到端 3D 渲染管线测试。
- **免管理员权限的一键 WDK 拉取**：`scripts/setup-wdk.ps1` 自动从 NuGet 下载官方 `Microsoft.Windows.WDK.x64` 到本地 `.wdk/` 目录，支持无系统级 WDK 安装环境下完成编译、`InfVerif`、`Inf2Cat` 与测试签名。
- **Ring 0 启动遥测诊断**：驱动在 `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d` 下写入结构化启动阶段与错误码（`DiagStage`、`DiagBarMask`、`DiagInitErr`、`DiagFeatLo/Hi`、`DiagCaps`、`DiagQai`），无需外接内核调试器即可定位 Bring-up 问题。

---

## 系统架构

```text
  [ Windows 应用: Direct3D 11 / Vulkan / viogpu-ctl ]
                         │
        ┌────────────────┴────────────────┐
        ▼                                 ▼
[ viogpu3d_umd.dll (D3D11 UMD) ]   [ viogpu3d_umd.dll (Vulkan ICD) ]
  • OpenAdapter10_2                  • vk_icdNegotiateLoaderICDInterfaceVersion
  • DXBC SM4/SM5 -> Gallium TGSI     • Venus-over-VirtIO 上下文与 Blob 封包
  • VirGL 3D 命令流编码              • D3DKMTEscape 内核通信桥
        │                                 │
        └────────────────┬────────────────┘
                         ▼ (viogpu-abi: 19 个 Escape 操作码 + DMA 数据包)
         [ viogpu3d.sys (Ring 0 WDDM 显示小端口驱动) ]
           • DriverEntry -> DxgkInitialize (WDDM 1.3 Bring-up / WDDM 2.0 ABI)
           • 多引擎拓扑 (Node 0: 3D, Node 1: Copy)
           • Aperture + 宿主可见 SHM BAR 显存段
           • Split Virtqueue (controlq + cursorq) 与 DIRQL 安全的 Fence ISR/DPC
                         │
                         ▼ (VirtIO 1.2 Modern PCI MMIO + DMA)
     [ QEMU virtio-vga-gl (virglrenderer / Venus) 或 viogpu-emu ]
```

更多架构细节（DDI 生命周期、Escape 通信协议、内核栈安全约束以及注册表诊断码说明）请查阅 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

---

## 当前实现状态

| 模块 | 状态 | 说明 |
|---|---|---|
| VirtIO 1.2 Modern PCI + Split Virtqueue (`controlq` / `cursorq`) | 已实现 | 64 位 BAR 映射、特性协商、Fence 中断 ISR/DPC |
| VirtIO-GPU 2D/3D/Blob/EDID/Cursor 协议层 | 已实现 | `no_std` 线协议定义、VirGL 编解码、Venus 协议封装 |
| WDDM 内核驱动 (`viogpu3d.sys`) | Bring-up 调试中 | 当前以 WDDM 1.3 (`0x4002`) 注册并兼容 WDDM 2.0 ABI；无 `__chkstk` 栈溢出、DIRQL 延迟 Scanout 更新、支持 Ring 0 注册表遥测 |
| D3D11 用户态驱动 (`viogpu3d_umd.dll`) | 实验性 | `OpenAdapter10_2`、DXBC SM4/SM5 → TGSI 翻译与 VirGL 命令提交 |
| Venus Vulkan ICD (`virtio_icd.json`) | 实验性 | Khronos ICD 版本协商、基于 Venus 上下文的物理设备枚举 |
| QEMU 软件仿真器与 E2E 测试 (`viogpu-emu`) | 全部通过 | 覆盖 UMD → DXBC → TGSI → VirGL → KMD → VirtQueue → Fence 全链路 |
| WDK 打包与测试签名 (`viogpu3d.inf` / `.cat`) | 全部通过 | 通过 `InfVerif`、`Inf2Cat` 与 `signtool` 校验 |

---

## 工程目录结构

```text
virtio-gpu-win/
├── crates/
│   ├── virtio-gpu-proto/   # no_std VirtIO 1.2 PCI、Split Virtqueue、VirtIO-GPU 2D/3D/Blob/EDID、VirGL 与 Venus 协议定义
│   ├── viogpu-abi/         # no_std KMD <-> UMD 共享二进制 ABI（19 个 Escape 操作码、PrivateDriverData、DMA 包头）
│   ├── wddm-sys/           # no_std Windows NT 内核与 WDDM KMD / D3D11 UMD FFI 绑定（对照 WDK 10.0.26100 校验）
│   ├── virtio-gpu-device/  # no_std 硬件无关的 VirtIO-GPU 3D 驱动核心引擎（PCI 能力发现、Capset、资源、Fence 管理）
│   ├── viogpu3d-kmd/       # Ring 0 Windows WDDM 显示小端口内核驱动（viogpu3d.sys）
│   ├── viogpu3d-umd/       # Windows 用户态显示驱动（D3D11 UMD + DXBC→TGSI + Venus Vulkan ICD -> viogpu3d_umd.dll）
│   ├── viogpu-emu/         # 软件 QEMU virtio-vga-gl 仿真器与自动化 E2E 测试
│   └── viogpu-ctl/         # 诊断、着色器翻译、VirGL 反汇编与 3D 加速测试命令行工具（viogpu-ctl.exe）
├── packaging/
│   ├── viogpu3d.inf        # Windows 10/11 x64 显示驱动安装 INF
│   └── virtio_icd.json     # Khronos Vulkan ICD 清单
├── scripts/
│   ├── setup-wdk.ps1       # 自动下载 WDK 10.0.26100 NuGet 至本地 .wdk/
│   ├── verify-abi.ps1      # 编译并运行对照 WDK 头文件的 C ABI 布局校验
│   ├── build-driver.ps1    # 执行测试、编译 KMD/UMD/CLI 并审计 PE 头、导入表、导出表与栈安全
│   ├── package-driver.ps1  # 运行 InfVerif、Inf2Cat 并进行 SHA-256 测试签名输出到 dist\viogpu3d\
│   ├── install-local-test.ps1 # 虚拟机内测试签名准备、驱动安装、遥测读取与卸载回滚脚本
│   └── run-qemu.ps1        # QEMU virtio-vga-gl 虚拟机启动参考脚本
├── tools/
│   └── verify-wddm-abi/    # C 语言 WDDM ABI 校验源码（verify_kmd_abi.c、verify_umd_abi.c）
└── docs/
    └── ARCHITECTURE.md     # 详细架构设计与 Ring 0 诊断码说明
```

---

## 环境准备与快速开始

### 前置依赖

- **操作系统**：Windows 10 / 11 x64
- **Rust 工具链**：`stable-x86_64-pc-windows-msvc`
- **编译工具**：Visual Studio 2022（或 Build Tools）含 MSVC x64 C++ 生成工具及 Windows 11 SDK (`10.0.26100`)
- **WDK**：官方 Microsoft WDK `10.0.26100.6584`（由脚本通过 NuGet 自动下载，无需管理员权限）

### 1. 初始化 WDK 并验证 ABI

```powershell
.\scripts\setup-wdk.ps1
.\scripts\verify-abi.ps1
```

### 2. 运行单元测试与仿真端到端测试

```powershell
cargo test --workspace
```

### 3. 构建、审计并打包驱动

```powershell
# 编译 viogpu3d.sys、viogpu3d_umd.dll、viogpu-ctl.exe 并审计 PE 头、内核导入表、导出符号及栈安全
.\scripts\build-driver.ps1

# 执行 InfVerif 校验、Inf2Cat 生成编录并进行测试签名，输出至 dist\viogpu3d\
.\scripts\package-driver.ps1
```

---

## 命令行工具（`viogpu-ctl`）

`viogpu-ctl.exe` 支持连接真实运行中的 `viogpu3d.sys`（通过 `D3DKMTEscape`），也支持通过 `--emu` 参数运行在内置 QEMU 软件仿真器上：

```powershell
# 查询仿真 QEMU VirtIO-GPU 3D 能力（在安装驱动的虚拟机内去掉 --emu 即可查询真实驱动）
.\dist\viogpu3d\viogpu-ctl.exe info --emu

# 运行端到端 D3D11 UMD -> DXBC-to-TGSI -> VirGL -> KMD -> VirtQueue -> GPU Fence 测试
.\dist\viogpu3d\viogpu-ctl.exe test-3d --emu

# 将 DXBC SM4/SM5 字节码（可传文件路径或 sample）翻译为 Gallium TGSI 着色器 IR
.\dist\viogpu3d\viogpu-ctl.exe dxbc-to-tgsi sample

# 编码并反汇编一段示例 VirGL 3D 命令流
.\dist\viogpu3d\viogpu-ctl.exe disasm-virgl
```

---

## 在 QEMU Windows 虚拟机中部署测试

1. **启动启用 3D 的 QEMU 虚拟机**（参考 [scripts/run-qemu.ps1](scripts/run-qemu.ps1)）：
   ```bash
   qemu-system-x86_64 -machine q35 -m 8G -smp 4 \
     -device virtio-vga-gl,edid=on,xres=1920,yres=1080,blob=on,hostmem=4G,venus=on \
     -display sdl,gl=on ...
   ```
2. **准备测试签名环境**（在虚拟机内以管理员身份运行 PowerShell，且需关闭 Secure Boot）：
   ```powershell
   .\scripts\install-local-test.ps1 -Prepare
   # 执行完成后请重启虚拟机
   ```
3. **重启后安装驱动并执行诊断**：
   ```powershell
   .\scripts\install-local-test.ps1 -Install
   ```
4. **如需卸载回滚**至 Microsoft 基本显示适配器：
   ```powershell
   .\scripts\install-local-test.ps1 -Uninstall
   ```

### 查看 Ring 0 启动诊断信息

`viogpu3d.sys` 启动时会在 `HKLM\SYSTEM\CurrentControlSet\Services\viogpu3d` 写入诊断遥测值：

```powershell
Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\viogpu3d" |
    Select-Object DiagStage, DiagBarMask, DiagInitErr, DiagFeatLo, DiagFeatHi, DiagCaps, DiagQai
```

各字段及错误码含义请查阅 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#ring-0-boot-diagnostics)。

---

## 路线图

- [ ] 完成 QEMU `virtio-vga-gl` 下 Windows 10/11 真实虚拟机 WDDM Bring-up（彻底消除 Code 43 并稳定支持 DWM 桌面合成）
- [ ] 将 KMD 注册接口从 WDDM 1.3 Bring-up 模式升级为完整 WDDM 2.0+（GPUVA / Monitored Fences）
- [ ] 扩展 D3D11 UMD DDI 覆盖面与 DXBC SM4/SM5 → TGSI 指令集支持
- [ ] 完善 Venus Vulkan ICD 的命令缓冲提交与 WSI 呈现管线
- [ ] 支持多显示器 EDID Scanout 与动态分辨率切换

---

## 参与贡献

欢迎在非商业研究与学习前提下提交 Issue 与 Pull Request！提交代码前请先阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。

---

## 开源许可协议

Copyright (c) 2026 **799953468**。

本项目采用 **VirtIO-GPU-Win 非商业署名许可协议 1.0（NC-BY-1.0）** 发布，完整条款见 [LICENSE](LICENSE)：

- **不可商用**：允许个人学习、学术研究等非商业用途免费使用、修改与分发；未经作者书面授权，禁止用于任何商业用途（包括售卖、集成至商业产品/云桌面/付费服务或商业生产部署等）。
- **二次开发必须标注**：任何分发、Fork、修改或二次开发项目，均须保留原始版权声明与 `LICENSE` 文件，并在 README、文档或关于页面中醒目标注原作者 **799953468** 及原项目仓库地址 `https://github.com/799953468/virtio-gpu-win`。
