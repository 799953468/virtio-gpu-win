---
name: Bug Report
about: Report a driver crash, Code 43, build issue, or protocol bug
title: "[Bug]: "
labels: bug
assignees: ""
---

## Summary
A clear and concise description of what happened.

## Environment
- **Host OS & QEMU / virglrenderer version**: (e.g., Ubuntu 24.04, QEMU 9.2, virglrenderer 1.1)
- **QEMU GPU device flags**: (e.g., `-device virtio-vga-gl,edid=on,blob=on,hostmem=4G,venus=on`)
- **Guest Windows version & build**: (e.g., Windows 11 24H2 Build 26100 x64)
- **virtio-gpu-win commit / version**: (e.g., `v0.1.5`)

## Steps to Reproduce
1. ...
2. ...
3. ...

## Diagnostics / Logs
Please attach relevant output if applicable:
- `Get-PnpDevice | Where-Object { $_.InstanceId -match "VEN_1AF4&DEV_1050" }`
- Ring 0 registry telemetry (`HKLM:\SYSTEM\CurrentControlSet\Services\viogpu3d`: `DiagStage`, `DiagBarMask`, `DiagInitErr`, `DiagFeatLo`, `DiagFeatHi`, `DiagCaps`, `DiagQai`)
- `viogpu-ctl info` / `viogpu-ctl test-3d` output
- Bugcheck (BSOD) stop code & parameters (if applicable)

```text
Paste logs here
```
