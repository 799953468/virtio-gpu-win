# Changelog

All notable changes to **virtio-gpu-win** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.5] - 2026-12-29

### Added
- Ring 0 registry boot diagnostics in `viogpu3d.sys` (`DiagStage`, `DiagBarMask`, `DiagInitErr`, `DiagFeatLo`, `DiagFeatHi`, `DiagCaps`, `DiagQai`) for debugger-free live guest bring-up.
- Open-source project structure: bilingual documentation (`README.md`, `README.zh-CN.md`), `docs/ARCHITECTURE.md`, `CONTRIBUTING.md`, `SECURITY.md`, `CHANGELOG.md`, GitHub issue/PR templates, GitHub Actions CI workflow, and Non-Commercial Attribution License (`LICENSE`).

### Changed
- Aligned workspace `Cargo.toml` version to `0.1.5` and updated license metadata to reference `LICENSE` (NC-BY-1.0).

## [0.1.4] - 2026-12-29

### Fixed
- Restored WDDM 1.3 required `FlipCaps` and `MaxQueuedFlipOnVSync` capabilities in `DxgkDdiQueryAdapterInfo` to address post-start Code 43 failures.

## [0.1.3] - 2026-12-29

### Fixed
- Resolved 3D-enabled boot hangs, DIRQL safety hazards during scanout updates, and `virglrenderer` protocol compatibility issues across `viogpu3d-kmd` and `virtio-gpu-device`.
- Extended `viogpu-emu` E2E test coverage for 3D bring-up flows.

## [0.1.2] - 2026-12-29

### Fixed
- Updated `viogpu3d-umd` to return `E_NOTIMPL` / `DXGI_ERROR_UNSUPPORTED` safely and eliminated NULL DDI slots, preventing LogonUI/DWM black screens over RDP.

## [0.1.1] - 2026-12-29

### Fixed
- Eliminated a 30.8 KiB kernel stack overflow (`BSOD 0x50`) by heap-allocating large WDDM/device structures and added a build-time `__chkstk` import audit in `scripts/build-driver.ps1`.
- Bounded `DXGKRNL_INTERFACE` copies to `dxgk_interface->Size` to avoid guard-page reads.
- Fixed VidPN reporting, memory segment definitions, and PCI 64-bit BAR slot matching.

## [0.1.0] - 2026-12-29

### Added
- Initial pure-Rust VirtIO-GPU 3D driver workspace (`virtio-gpu-proto`, `viogpu-abi`, `wddm-sys`, `virtio-gpu-device`, `viogpu3d-kmd`, `viogpu3d-umd`, `viogpu-emu`, `viogpu-ctl`).
- Automated WDK 10.0.26100 NuGet bootstrap (`scripts/setup-wdk.ps1`), C ABI layout verifiers (`scripts/verify-abi.ps1`), driver build/audit script (`scripts/build-driver.ps1`), `InfVerif`/`Inf2Cat`/signing script (`scripts/package-driver.ps1`), and local guest test helper (`scripts/install-local-test.ps1`).
- WDDM INF (`packaging/viogpu3d.inf`) and Khronos Vulkan ICD manifest (`packaging/virtio_icd.json`).
