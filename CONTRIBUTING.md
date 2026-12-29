# Contributing to virtio-gpu-win

Thank you for your interest in contributing to **virtio-gpu-win**!

By submitting a contribution (pull request, patch, or code snippet), you agree that your contribution will be licensed under the project's **VirtIO-GPU-Win Non-Commercial Attribution License 1.0 (NC-BY-1.0)** (see [LICENSE](LICENSE)).

---

## Development Setup

1. Install **Rust** (`stable-x86_64-pc-windows-msvc`) and **Visual Studio 2022** with the **Desktop development with C++** workload (MSVC x64 + Windows 11 SDK `10.0.26100`).
2. Download the local WDK NuGet package (no Administrator privileges required):
   ```powershell
   .\scripts\setup-wdk.ps1
   ```
3. Run the verification suite before making changes:
   ```powershell
   .\scripts\verify-abi.ps1
   cargo test --workspace
   .\scripts\build-driver.ps1
   ```

---

## Engineering & Kernel Safety Rules

Because `viogpu3d.sys` executes in Windows **Ring 0**, please strictly follow these guidelines:

1. **Zero `__chkstk` Imports (24 KiB Kernel Stack Limit)**
   - Never allocate large structs (such as `DRIVER_INITIALIZATION_DATA` or `VirtioGpuDevice`) directly on the kernel stack; allocate them on the non-paged kernel heap via `Box::new(...)`.
   - `scripts/build-driver.ps1` automatically fails if `dumpbin /imports` detects `__chkstk` in `viogpu3d.sys`.
2. **IRQL Discipline**
   - `DxgkDdiInterruptRoutine`, `DxgkDdiSetVidPnSourceAddress`, and `DxgkDdiSetVidPnSourceVisibility` can execute at `DIRQL`. Never acquire `DISPATCH_LEVEL` spinlocks or call `PASSIVE_LEVEL` APIs (such as registry writes) from DIRQL paths; defer work cleanly to `DxgkDdiDpcRoutine`.
3. **WDDM ABI Verification**
   - Any modification to `crates/wddm-sys` MUST be accompanied by corresponding `sizeof` and `offsetof` assertions in `tools/verify-wddm-abi/verify_kmd_abi.c` or `verify_umd_abi.c`, and must pass `.\scripts\verify-abi.ps1`.
4. **No User-Mode Dependencies in `no_std` Crates**
   - `virtio-gpu-proto`, `viogpu-abi`, `wddm-sys`, `virtio-gpu-device`, and `viogpu3d-kmd` must continue compiling cleanly under `no_std`.
5. **Emulator Test Coverage**
   - New protocol commands, Escape opcodes, or VirGL/Venus flows should include unit tests or E2E tests in `crates/viogpu-emu/tests/e2e_3d_tests.rs`.
6. **Code Readability**
   - Prefer explicit, readable, debuggable control flow over terse one-liners.

---

## Pull Request Checklist

Before opening a PR, please ensure:

- [ ] `.\scripts\verify-abi.ps1` passes with zero errors
- [ ] `cargo test --workspace` passes
- [ ] `.\scripts\build-driver.ps1` succeeds (including PE header, import, export, and `__chkstk` audits)
- [ ] `.\scripts\package-driver.ps1` passes `InfVerif` and `Inf2Cat` if packaging/INF files were touched
- [ ] Documentation (`README.md`, `README.zh-CN.md`, `docs/ARCHITECTURE.md`, `CHANGELOG.md`) is updated if behavior changed
- [ ] Commit messages follow Conventional Commits (e.g., `feat(kmd): ...`, `fix(umd): ...`, `docs: ...`)
