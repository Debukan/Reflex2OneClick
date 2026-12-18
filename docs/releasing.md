# Preparing a Windows x64 release

The project uses manual GitHub releases. CI tests Lite and builds it on version tags and manual runs. It cannot publish a release. Build Full on a machine with the FrameView development kit.

## Before packaging

1. Review the diff, untracked files and intended Git history. Check that the fork's destination is `Debukan/Reflex2OneClick`. Keep the original project as `upstream`. Keep local paths, private logs, game files, SDK headers and binaries out of the repository.
2. Match the package version in Cargo.toml and Cargo.lock to CHANGELOG.md and the localized guides. Review the README screenshots, component versions, licenses and release notes.
3. Run the [build checks](../README.md#build-and-cli) with `R2OC_EDITION` set first to `full` and then to `lite`. An explicit Full build must fail if the SDK is missing.
4. Use the release path remapping flags in the README. Confirm the edition with `--version`. Verify that **Statistics → Measure · 30 samples** appears only in Full. Test installation, switching, repair, recovery and removal on disposable copies.

## Local packaging

For Full, verify the NVIDIA App installer URL and SHA-256 in `src/frameview_setup.rs`, the NVIDIA signature, and the bundled FrameView SDK version. Confirm that Lite never offers the download and Full only offers it when the SDK is missing.

Run from the source checkout in a fresh PowerShell 7 session after setting the path remapping flags. Cargo writes both editions to the same location, so save each EXE before the next build.

```powershell
$target = (cargo metadata --locked --format-version 1 --no-deps | ConvertFrom-Json).target_directory
$exe = "$target/x86_64-pc-windows-msvc/release/reflex2oneclick.exe"
foreach ($edition in 'full', 'lite') {
    $env:R2OC_EDITION = $edition
    cargo build --locked --release --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE) { throw "Build failed for $edition" }
    Copy-Item -LiteralPath $exe -Destination "$target/$edition.exe" -ErrorAction Stop
}
./tools/package.ps1 -Exe "$target/full.exe" -LiteExe "$target/lite.exe"
```

For one edition, pass just `-Exe` (Full) or `-LiteExe` (Lite). Only Full requires the SDK terms. For a custom SDK installation, pass `-FrameViewTerms` with the path to its EULA.txt. The script checks the version, architecture, edition, SDK marker and common local paths, then creates a new `dist/v<version>` directory. Use `-Output` to choose another parent folder. Existing bundles are never overwritten.

Extract the ZIP into a clean directory. Compare the extracted EXE to the standalone file with `Get-FileHash`. Check the guide, screenshots, package inventory and notices. Review any change in dependencies or SDK terms before distribution. The SDK marker alone cannot confirm live capture.

## When publication is authorized

Use a tag matching Cargo.toml at the reviewed commit. For `v0.7.0-beta`, mark the draft as a **pre-release** and keep it out of the stable update channel. Reserve `v0.7.0` for the stable build. Attach both ZIPs, `SHA256SUMS.txt`, `reflex2oneclick.exe` (Full) and `reflex2oneclick-lite.exe` (Lite). The updater requires the exact lowercase filename for its edition. Check all downloads against the local hashes and verify the GitHub asset digests before making the release public.

After a stable release, check **Settings → Check for updates** on the current version and an older build in a disposable folder. Confirm cancellation, update, restart and backup behavior. The updater queries the latest stable release and checks the EXE's GitHub SHA-256 digest.
