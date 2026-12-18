# Preparing a Windows x64 release

The project uses manual GitHub releases. CI tests source changes and builds on version tags and manual runs. It cannot publish a release. A hosted build without the FrameView development kit supports CSV and log analysis only.

## Before packaging

1. Review the diff, untracked files and intended Git history. Check that the fork's destination is `Debukan/Reflex2OneClick`. Keep the original project as `upstream`. Keep local paths, private logs, game files, SDK headers and binaries out of the repository.
2. Match the package version in Cargo.toml and Cargo.lock to CHANGELOG.md and the localized guides. Review the README screenshots, component versions, licenses and release notes.
3. Run the [build checks](../README.md#build-and-cli) with the SDK installed. Repeat with `FRAMEVIEW_SDK` temporarily pointing to a missing directory to test the fallback. Restore the SDK path before the final build.
4. Use the release path remapping flags in the README. Check that the FrameView bridge was enabled, that the EXE reports the intended version and that **Statistics → Measure · 30 samples** is available. Verify installation, switching, repair, recovery and removal on disposable copies.

## Local packaging

Run from the source checkout in PowerShell 7 with the same Cargo cache used for the build.

```powershell
$target = (cargo metadata --locked --format-version 1 --no-deps | ConvertFrom-Json).target_directory
./tools/package.ps1 -Exe "$target/x86_64-pc-windows-msvc/release/reflex2oneclick.exe"
```

For a custom SDK installation, pass `-FrameViewTerms` with the path to its EULA.txt. The script reads locked package metadata offline, checks the version, architecture, SDK marker and common local paths, and creates a new `dist/vMAJOR.MINOR.PATCH` directory. Use `-Output` to choose another parent folder. Existing bundles are never overwritten.

Extract the ZIP into a clean directory. Compare the extracted EXE to the standalone file with `Get-FileHash`. Check the guide, screenshots, package inventory and notices. Review any change in dependencies or SDK terms before distribution. The SDK marker alone cannot confirm live capture.

## When publication is authorized

Use a tag matching Cargo.toml at the reviewed commit. For `v0.7.0-beta`, mark the draft as a **pre-release** and keep it out of the stable update channel. Reserve `v0.7.0` for the stable build. Attach the standalone `reflex2oneclick.exe`, versioned Windows ZIP and `SHA256SUMS.txt`. Keep the EXE asset name lowercase. Check all downloads against the local hashes and verify the GitHub asset digest before making the release public.

After a stable release, check **Settings → Check for updates** on the current version and an older build in a disposable folder. Confirm cancellation, update, restart and backup behavior. The updater queries the latest stable release and checks the EXE's GitHub SHA-256 digest.
