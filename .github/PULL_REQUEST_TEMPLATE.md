## Summary
Briefly describe what this pull request changes and why.

## Related Issue(s)
Closes #

## Verification
- [ ] `.\scripts\verify-abi.ps1` passed
- [ ] `cargo test --workspace` passed
- [ ] `.\scripts\build-driver.ps1` passed (including PE header/import/export and zero `__chkstk` audit)
- [ ] `.\scripts\package-driver.ps1` passed (if INF/packaging changed)
- [ ] Tested in QEMU Windows guest VM (optional — describe results below if applicable)

## License & Attribution Confirmation
- [ ] I confirm that my contribution is submitted under the project's [LICENSE](LICENSE) (Non-Commercial Attribution License 1.0).
