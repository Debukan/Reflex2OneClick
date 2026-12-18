# Reflex2OneClick

Windows installer for NVIDIA Reflex 2 Frame Warp through Reflex2Warp or MFG Unlock. This independent fork keeps the game library, interface and detection code from [DLSS5oneclick](https://github.com/faisalkindi/DLSS5oneclick). The original MIT copyright notice is in [LICENSE](LICENSE).

## Install

Choose **Settings → Language → Русский** for the Russian interface. Technical diagnostics, upstream log lines and some system errors stay in English.

1. Close the game. Use a 64-bit, offline single-player game with DirectX 12 and native DLSS Super Resolution on an NVIDIA GeForce RTX GPU. Avoid online games and anti-cheat. The file scan can identify some anti-cheat systems.
2. Run `reflex2oneclick.exe` and select a poster under **Games**. Use **Add a game** for a missing executable. Check the executable and DLSS folder under **Setup**. If several copies exist, select the one the game uses.
3. Under **Setup → Frame Warp**, choose **Reflex2Warp** (default) or **MFG Unlock**. Click **Install Reflex 2** or **Switch to …**. An existing ReShade needs full add-on support. A different proxy occupying `dxgi.dll` blocks installation.
4. Start in windowed or borderless mode with DLSS Super Resolution enabled. For **Reflex2Warp**, open **Home → Add-ons → Reflex2Warp**. **F8** toggles Frame Warp. For manual mouse calibration, press **F9**, turn exactly 360 degrees, then press **F9** again.
5. For **MFG Unlock**, open **Ctrl + Home → Latency → Frame Warp**. New configurations enable Frame Warp. Check the switch in existing configurations and restart after changing it. Move the mouse for a few seconds to calibrate. HUD separation is game dependent. We saw distortion in The Witcher 3 with DLSS Frame Generation. F8 is specific to Reflex2Warp.

**Settings** selects a runtime source and defaults for new Reflex2Warp installations. Both mods keep their own INI files across switches. **Diagnose** checks the files and shows relevant ReShade log entries. **Save report** writes a local text file containing paths and diagnostic results.

## Game settings and compatibility

Select a game in **Setup**, select the installed add-on, then open **Mod settings**. Edit Frame Warp, HUD handling, character protection and latency settings. Reflex2Warp also offers presentation mode, queue depth, a warp FPS cap and camera options. MFG Unlock has separate camera lead limits and performance overlay controls.

- **Remember preset** stores the controls in this app for the selected executable and mod. **Load preset** previews them. **Save to game** writes them to the INI after the game is closed.
- The editor preserves other sections and untouched settings. An existing file gets a sibling backup ending in `.r2oc.bak`. **Restore backup** swaps the saved and current files. **Reload** discards pending edits and reads external changes. Legacy Reflex2Warp settings migrate from their section in ReShade.ini on first save.
- The editor reads recent ReShade.log entries. A reported multiplier describes the last matching sample. It cannot guarantee what the game is doing now. Without evidence the editor reports an unknown state. A recommendation never changes game graphics settings.
- **Compatibility notes** stores personal notes locally for each game and mod. **Settings → Local compatibility notes** includes the results from our Witcher 3 test and your notes.
- For `witcher3.exe`, **Preview recommended settings** proposes HUD and character protection plus game-frame presentation for Reflex2Warp or a third-person lead of at most 8 ms for MFG Unlock. The preview keeps a smaller custom lead. Check the controls before choosing **Save to game**. These suggestions are based on our DX12 test and cannot guarantee a stable HUD on other configurations.

## Statistics

Select the game in **Games** or **Setup**, start it and open **Statistics**. Measurements stay on this PC. Use the same scene, camera motion, DLSS mode and frame cap for each comparison. Give each run a distinct label such as `FG ×2 / Warp off`. A blank live label defaults to the detected add-on name. This identifies the installed mod without confirming the in-game toggle.

- **Measure · 30 samples** uses the local NVIDIA FrameView SDK. Switch back to the game. Sampling checks the foreground process against the selected executable's full path. The app collects up to 30 FPS readings at roughly one-second intervals, with up to 60 polling attempts. A short run may contain fewer samples. Latency is averaged over valid PC latency readings for the same process and swap chain. No game files are modified. A missing SDK, inactive game or unsupported metric may leave PC latency unavailable.
- **Import CSV** reads the latest matching application in `FrameView_Summary.csv` or a per-frame `FrameView_*_Log.csv`. The latter averages positive `MsPCLatency` values and estimates FPS from `MsBetweenPresents`, skipping dropped frames. Use a summary for multiple process IDs or swap chains. When a report contains only application names, check that the correct game produced the CSV. FrameView CSV files do not identify the mod. Use a label.
- The table shows the last eight entries for this game, with up to 64 stored across the library. The difference is the newest PC latency minus the previous one. Compare measurements from the same source. A negative change means the reported PC latency fell. PC latency excludes the peripheral and monitor. Third-party camera correction may not be reflected in the result. See the [NVIDIA FrameView guidance for Frame Warp](https://www.nvidia.com/en-us/geforce/news/reflex-2-the-finals-pc-latency-optimization-guide/).
- **Refresh log** reads the last 512 KiB of the game's `ReShade.log`. The log may be from an earlier launch or a different mod. Look for the add-on name and timestamps. The last 30 intervals show generated and total frame counts, with approximate FPS for adjacent records 8–12 seconds apart. Missing values are displayed as dashes. Camera lead is separate from measured PC latency. HUD warnings come from log entries and settings. Inspect the minimap or subtitles during turns to confirm an artifact.

## Updates

### Reflex2OneClick

Select **Settings → Check for updates** to check the latest public release of `Debukan/Reflex2OneClick`. The app checks its own version only when you press the button. **Update and restart** downloads the new EXE, checks its SHA-256 against the GitHub release digest, saves settings and restarts the app. A writable application folder is required. The old EXE stays beside the app as `Reflex2OneClick-<version>-<id>.bak`. If Windows cannot launch the new EXE, the updater attempts to restore the previous file. To revert manually, close the app and rename the backup to the original EXE name after moving the newer file aside.

Maintainers should publish a stable release tagged `vMAJOR.MINOR.PATCH` matching Cargo.toml, with a Windows x64 asset named `reflex2oneclick.exe`. The updater trusts this GitHub repository and requires a SHA-256 digest. It does not check a separate publisher signature.

### Game add-ons

**Games → Repair** restores missing files for the installed mod. **Repair all** follows the current search filter and display order. Each game is checked again before repair. To refresh the file and version information after external changes, reopen **Setup** or click **Diagnose**.

The GUI checks the latest stable GitHub releases for both add-ons at launch. Setup offers a separate button for a newer compatible release. The normal install, switch and repair actions use the last selected version for that game or the reference version below. GitHub checks never change game files. ReShade and Latewarp stay on their fixed versions.

Each release must come from the expected project and have a supported tag, asset name and SHA-256 digest. Newer releases rely on the digest published by GitHub. Reference versions also have built-in checksums. The installer reuses matching downloads from the local cache. If GitHub is unavailable, the normal action still works when the required files are available locally.

After an in-place update made by this version, **Roll back to** reinstalls the recorded previous release. One previous version is tracked per game. Its download must still be cached or available online. Settings stay in place. Use **Restore backup** separately to restore a previous configuration.

## Components and removal

See [installer.rs](src/installer.rs) and [releases.rs](src/releases.rs) for reference versions and verification.

- [Reflex2Warp 0.7.3](https://github.com/JeanueOW/reflex2warp/releases/tag/v0.7.3) supplies `reflex2warp.addon64` and `reflex2warp_input.exe` beside the game executable.
- [MFG Unlock 1.13.0](https://github.com/mavismmg/MFGAdaUnlock-RenoDx/releases/tag/1.13.0) supplies `renodx-mfgunlock.addon64`. Only one Frame Warp add-on is active at a time.
- [ReShade 6.8.0 Add-on](https://reshade.me/) supplies `dxgi.dll`. The app can reuse a matching download from the DLSS5oneclick cache.
- NVIDIA `nvngx_latewarp.dll` 310.7 goes beside `nvngx_dlss.dll` for Reflex2Warp and beside the game executable for MFG Unlock. The default source is the [vodka-runtimes mirror](https://github.com/skuza-oss/vodka-runtimes/releases/tag/latewarp-310.7). A matching file from THE FINALS can be selected in Settings.

**Remove** uses `.reflex2oneclick.json` to remove managed Frame Warp files. **Remove incl. ReShade** can also remove a managed proxy if no other add-ons or shader folder require it. User settings survive both actions. Changed files stop removal for review.

For manual installations, review the listed files and select **Include these manual files**. Only recognized reference builds of the active add-on and its matching helper can be removed this way. Copies are kept under `%LOCALAPPDATA%\reflex2oneclick\manual-backups`. Unmanaged runtime DLLs, external ReShade, settings and disabled .off files are preserved. Unknown builds require manual review.

## Build and CLI

Use `--install --rollback` to restore the previous release, or `--remove --include-manual` to opt in to removal of verified manual files. The manual option also works with `--remove-all`.

Use Rust stable on Windows with the MSVC toolchain and Windows SDK.

Live measurement is optional at build time. For Windows x64 MSVC, `build.rs` looks for `FvSDK.h` and `FvSDK_x64.lib` in `C:\Program Files\NVIDIA Corporation\FrameViewSDK\SDK\Public_Release` or the directory specified by `FRAMEVIEW_SDK`. Install the NVIDIA FrameView SDK 2.0 runtime on the target system for live sampling. SDK files are not vendored. Builds without the development kit, including a clean CI runner, retain CSV import and ReShade statistics. Use an SDK-equipped builder for releases with live measurement.

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
.\target\release\reflex2oneclick.exe --help
```

With a game path alone, the CLI runs diagnostics. Specify `--install`, `--remove` or `--remove-all` to change the game folder. Use `--install --backend=warp` or `--install --backend=mfg` to switch. Use `--check-updates` without a game path to query GitHub. Add `--latest` to an install command to request the latest stable release explicitly. Optional arguments include `--dlss-dir=PATH`, `--runtime=DLL` and `--api=dx12` for games where the renderer could not be detected.
