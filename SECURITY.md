# Security Policy

## Scope & Safety Notice

`virtio-gpu-win` includes a Windows **Ring 0** kernel-mode display driver (`viogpu3d.sys`). Bugs in kernel-mode drivers can cause system instability (Blue Screen of Death / bugchecks), privilege escalation, or memory corruption inside the Windows guest VM.

- This project is intended strictly for **non-commercial research, learning, and development inside isolated test VMs**.
- Pre-built test-signed packages use the Microsoft WDK OEM test certificate (`testsigning on`) and are **not** WHQL-signed for production systems.

## Reporting a Vulnerability or Kernel Bug

If you discover a security vulnerability (such as an unvalidated `D3DKMTEscape` buffer length, kernel memory leak, out-of-bounds DMA access, or privilege escalation vector):

1. **Do not** disclose exploit details publicly before a fix is available.
2. Please report it privately via GitHub Security Advisories on [799953468/virtio-gpu-win](https://github.com/799953468/virtio-gpu-win/security/advisories) (or open an issue without exploit details requesting a private contact channel).
3. Include, where possible:
   - Windows guest version & build number
   - QEMU / `virglrenderer` host version and command line
   - Reproduction steps or `viogpu-ctl` / `viogpu-emu` test case
   - Bugcheck code / crash dump summary or `DiagStage` / `DiagInitErr` registry values

We will acknowledge reports and investigate as quickly as possible.
