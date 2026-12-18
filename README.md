# Reflex2OneClick

**0.7.0 Beta** · Windows x64 · English / Русский / Español

Install, switch and remove **Reflex2Warp** or **MFG Unlock** for offline DirectX 12 games on Windows x64. Compare FPS and reported PC latency with FrameView. Frame Warp is experimental and can distort the HUD. Results vary by game.

[Русский](docs/ru.md) · [Español](docs/es.md) · [Install](#install) · [Statistics](#statistics) · [Recovery](#interrupted-operations) · [Build from source](#build-and-cli) · [Changelog](CHANGELOG.md)

**Getting the beta.** Check [Releases](https://github.com/Debukan/Reflex2OneClick/releases) for a Windows ZIP marked **Pre-release**. Until a binary is posted, [build from source](#build-and-cli). The manual updater offers stable releases only.

## Full or Lite?

| Edition | Windows executable | Measuring FPS and PC latency |
| --- | --- | --- |
| **Full** | `reflex2oneclick.exe` | Measure 30 samples in the app with NVIDIA FrameView SDK, or import a CSV. |
| **Lite** | `reflex2oneclick-lite.exe` | Import an existing FrameView CSV. No SDK installation is needed for Lite. |

Both install the same game files and support both mods, settings, recovery, ReShade log analysis, A/B comparisons and CSV export. They share local settings and measurement history. Close one before opening the other. The manual updater keeps your edition.

Full can record the add-on version and Frame Warp state during a live run. Imported CSV files lack this information, so label your runs. Installing the FrameView service alone does not add the measurement button to Lite. Open Full to use it.

**Setting up Full.** If the SDK is missing, choose **Settings → Install FrameView SDK via NVIDIA App**. The same button appears in **Statistics**. Full downloads the [NVIDIA App](https://www.nvidia.com/en-us/software/nvidia-app/) installer (176 MiB), checks its SHA-256 and opens the interactive wizard. This also installs or updates NVIDIA App and may require administrator approval. After setup, use **Check again** if needed. If you already have the SDK, Full shows its status in Settings. A detected SDK does not guarantee that a game reports PC latency.

## Choosing a mod

| Choose | When to try it |
| --- | --- |
| **Reflex2Warp** | Start here for Frame Warp with the F8 toggle, mouse calibration and HUD controls. |
| **MFG Unlock** | Try this for frame generation controls. Check the HUD during camera movement and restart after changing Frame Warp. |

You can switch add-ons without losing their individual settings. See [components and removal](#components-and-removal) before modifying a game with existing mods.

![Statistics with two illustrative FrameView runs](docs/statistics-en.png)

The screenshots show Full with sample data. The numbers illustrate the controls and do not predict performance.

## Install

Extract the Full or Lite Windows ZIP into a writable folder. It includes the app, guides and third-party notices. GitHub's **Source code** archives require a local build.

English is the default on first launch. Choose **Settings → Language → Русский** or **Español** to switch. Your selection persists across restarts. Technical diagnostics, upstream log lines and some system errors stay in English.

1. Close the game. Use a 64-bit, offline single-player game with DirectX 12 and native DLSS Super Resolution on an NVIDIA GeForce RTX GPU. Avoid online games and anti-cheat. The file scan can identify some anti-cheat systems.
2. Run the EXE from your ZIP and select a poster under **Games**. Use **Add a game** for a missing executable. Check the executable and DLSS folder under **Setup**. If several copies exist, select the one the game uses.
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

Select the game in **Games** or **Setup**, start it and open **Statistics**. Measurements stay on this PC. Use the same scene, camera motion, DLSS mode and frame cap for each comparison. Add an optional label for the scene. The installed add-on is shown separately.

The **Frame Warp** column uses the add-on settings and log. **On** and **Off** use evidence from the game log. **INI** means the setting alone was available. MFG Unlock can require a restart. **Changed** flags a switch during capture and **Conflict** flags inconsistent evidence. Repeat those runs without changing settings. Older measurements and CSV imports retain their original labels and show a dash for unknown state.

- **Measure · 30 samples** uses the local NVIDIA FrameView SDK. Switch back to the game. Sampling checks the foreground process against the selected executable's full path. The app collects up to 30 FPS readings at roughly one-second intervals, with up to 60 polling attempts. A short run may contain fewer samples. Latency is averaged over valid PC latency readings for the same process and swap chain. No game files are modified. A missing SDK, inactive game or unsupported metric may leave PC latency unavailable.
- **Import CSV** reads the latest matching application in `FrameView_Summary.csv` or a per-frame `FrameView_*_Log.csv`. The latter averages positive `MsPCLatency` values and estimates FPS from `MsBetweenPresents`, skipping dropped frames. Use a summary for multiple process IDs or swap chains. When a report contains only application names, check that the correct game produced the CSV. FrameView CSV files do not identify the mod. Use a label.
- **Export CSV** saves all retained runs for the selected executable, newest first. Even runs outside the eight visible rows are included. English exports use commas and decimal points. Russian and Spanish exports use semicolons and decimal commas. The report contains the executable name, label and source. Review these before sharing. The export is a comparison report and uses a different format from FrameView imports.
- New live runs record local start time and the add-on version when the file hash matches a known build or the installation record. Imported summaries retain a supplied timestamp. Unknown timestamps, versions and latency measurements are blank in the export. Missing historical data is never reconstructed from today's installation.
- Damaged entries are skipped individually. When saving recovered history, the original payload is retained under `measurements_recovery` in the same local settings file. If the entire measurement payload is invalid JSON, individual entries cannot be recovered automatically.
- Completed measurements are saved immediately, including while minimized. The table shows the last eight entries for this game, with up to 64 stored across the library. Select **A** as the baseline and **B** as the comparison. Differences are B minus A and percentages use A as the baseline. The newest run defaults to B. The charts plot new live measurements in sample order. Hover to see values. Gaps indicate missing latency samples.
- Compare measurements from the same source. A negative change means the reported PC latency fell. PC latency excludes the peripheral and monitor. Third-party camera correction may not be reflected in the result. See the [NVIDIA FrameView guidance for Frame Warp](https://www.nvidia.com/en-us/geforce/news/reflex-2-the-finals-pc-latency-optimization-guide/).
- **Diagnose** checks the selected add-on configuration and lists evidence of camera input, mouse calibration, HUD masks and character protection found in the log. Some add-ons omit these details. Missing evidence alone cannot establish that a feature failed.
- **Refresh log** reads the last 512 KiB of the game's `ReShade.log`. The log may be from an earlier launch or a different mod. Look for the add-on name and timestamps. The last 30 intervals show generated and total frame counts, with approximate FPS for adjacent records 8–12 seconds apart. Missing values are displayed as dashes. Camera lead is separate from measured PC latency. HUD warnings come from log entries and settings. Inspect the minimap or subtitles during turns to confirm an artifact.

## Updates

### Reflex2OneClick

![Settings and manual update check](docs/settings-en.png)

Select **Settings → Check for updates** to check the latest public release of `Debukan/Reflex2OneClick`. The app checks its own version only when you press the button. **Update and restart** downloads the new EXE, checks its SHA-256 against the GitHub release digest, saves settings and restarts the app. A writable application folder is required. The old EXE stays beside the app as `Reflex2OneClick-<version>-<id>.bak`. If Windows cannot launch the new EXE, the updater attempts to restore the previous file. To revert manually, close the app and rename the backup to the original EXE name after moving the newer file aside.

The updater trusts this GitHub repository and requires a SHA-256 digest. It does not check a separate publisher signature. A beta can upgrade to the stable release with the same version number. Until the first stable release, the app may report that no release is available.

### Game add-ons

**Games → Repair** restores missing files for the installed mod. **Repair all** follows the current search filter and display order. Each game is checked again before repair. To refresh the file and version information after external changes, reopen **Setup** or click **Diagnose**.

The GUI checks the latest stable GitHub releases for both add-ons at launch. Setup offers a separate button for a newer compatible release. The normal install, switch and repair actions use the last selected version for that game or the reference version below. GitHub checks never change game files. ReShade and Latewarp stay on their fixed versions.

Each release must come from the expected project and have a supported tag, asset name and SHA-256 digest. Newer releases rely on the digest published by GitHub. Reference versions also have built-in checksums. The installer reuses matching downloads from the local cache. If GitHub is unavailable, the normal action still works when the required files are available locally.

After an in-place update made by this version, **Roll back to** reinstalls the recorded previous release. One previous version is tracked per game. Its download must still be cached or available online. Settings stay in place. Use **Restore backup** separately to restore a previous configuration.

## Components and removal

The [source repository](https://github.com/Debukan/Reflex2OneClick) lists reference versions and verification checks in `src/installer.rs` and `src/releases.rs`.

- [Reflex2Warp 0.7.3](https://github.com/JeanueOW/reflex2warp/releases/tag/v0.7.3) supplies `reflex2warp.addon64` and `reflex2warp_input.exe` beside the game executable.
- [MFG Unlock 1.13.0](https://github.com/mavismmg/MFGAdaUnlock-RenoDx/releases/tag/1.13.0) supplies `renodx-mfgunlock.addon64`. Only one Frame Warp add-on is active at a time.
- [ReShade 6.8.0 Add-on](https://reshade.me/) supplies `dxgi.dll`. The app can reuse a matching download from the DLSS5oneclick cache.
- NVIDIA `nvngx_latewarp.dll` 310.7 goes beside `nvngx_dlss.dll` for Reflex2Warp and beside the game executable for MFG Unlock. The default source is the [vodka-runtimes mirror](https://github.com/skuza-oss/vodka-runtimes/releases/tag/latewarp-310.7). A matching file from THE FINALS can be selected in Settings.

**Remove** uses `.reflex2oneclick.json` to remove managed Frame Warp files. **Remove incl. ReShade** can also remove a managed proxy if no other add-ons or shader folder require it. User settings survive both actions. Changed files stop removal for review.

For manual installations, review the listed files and select **Include these manual files**. Only recognized reference builds of the active add-on and its matching helper can be removed this way. Copies are kept under `%LOCALAPPDATA%\reflex2oneclick\manual-backups`. Unmanaged runtime DLLs, external ReShade, settings and disabled .off files are preserved. Unknown builds require manual review.

## Interrupted operations

From 0.6.3, the installer saves a journal and verified copies in `%LOCALAPPDATA%\reflex2oneclick\recovery` before modifying the game. Keep this folder until recovery finishes. Ordinary write errors trigger rollback. After an unexpected exit, close the game, select the same executable and use **Setup → Restore previous files** or `reflex2oneclick.exe <game.exe> --recover`. Then retry the original action. Diagnostics and scanning never run recovery.

Recovery checks the target locations, current file contents and required backups before writing. A conflict stops recovery and keeps the journal for a retry. The journal only covers changes made by this installer. Restoring settings and rolling back a completed version update are separate actions.

Only one GUI instance of 0.6.3 or later can use the same local application data at once. Close older versions before starting the new one.

## Local data and network access

Settings, notes and measurements stay in the local application profile. Downloaded components, cached posters, API hints, manual backups and recovery journals use `%LOCALAPPDATA%\reflex2oneclick`. Keep backups and recovery journals until the related operations are complete.

The app contacts GitHub for add-on versions on startup. Library artwork and graphics API lookups may send Steam app IDs to Steam and PCGamingWiki. Component downloads use the sources listed above. Review local paths, account names and notes before sharing logs, screenshots or CSV reports.

Set `REFLEX2ONECLICK_NO_PCGW=1` before launch to disable PCGamingWiki lookups and cached API hints. The legacy `DLSS5ONECLICK_NO_PCGW` variable still works. This does not disable component or poster downloads.

## Build and CLI

Use `--install --rollback` to restore the previous release, or `--remove --include-manual` to opt in to removal of verified manual files. The manual option also works with `--remove-all`.

Use Rust stable on Windows with the MSVC toolchain and Windows SDK.

Set `$env:R2OC_EDITION = 'full'` or `'lite'` in PowerShell before building. Full requires the x64 MSVC target and both `FvSDK.h` and `FvSDK_x64.lib` in `C:\Program Files\NVIDIA Corporation\FrameViewSDK\SDK\Public_Release` or the directory specified by `FRAMEVIEW_SDK`. A missing kit stops an explicit Full build. Lite skips the SDK even when installed. Unset or `auto` keeps automatic detection for local development. Install the NVIDIA FrameView SDK 2.0 runtime on the target system for live sampling in Full.

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
.\target\release\reflex2oneclick.exe --version
.\target\release\reflex2oneclick.exe --help
```

With a game path alone, the CLI runs diagnostics. Specify `--install`, `--remove` or `--remove-all` to change the game folder. Use `--install --backend=warp` or `--install --backend=mfg` to switch. Use `--check-updates` without a game path to check **both add-ons** on GitHub. Add `--latest` to an install command to request the latest stable release explicitly. Optional arguments include `--dlss-dir=PATH`, `--runtime=DLL` and `--api=dx12` for games where the renderer could not be detected.

For a local release build, remap paths before compiling dependencies. Run this in a fresh PowerShell session with the project and Cargo cache under the user profile. The MSVC flag trims file names in native dependencies. Check the resulting executable for local paths before packaging.

```powershell
$homeDir = $env:USERPROFILE
$targetDir = (cargo metadata --locked --format-version 1 --no-deps | ConvertFrom-Json).target_directory
$env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$homeDir=build", "--remap-path-prefix=$($homeDir.Replace('\','/'))=build", "--remap-path-prefix=$targetDir=target") -join [char]31
$env:CFLAGS_x86_64_pc_windows_msvc = "/d1trimfile:$homeDir\"
cargo build --locked --release --target x86_64-pc-windows-msvc
```

CI checks Lite with read-only repository permissions. Tags and manual runs also build the Lite EXE. Publication is a separate manual step. See [the maintainer checklist](docs/releasing.md) to build and package both editions.

## Credits and license

This independent fork keeps the library, interface and detection code from [DLSS5oneclick](https://github.com/faisalkindi/DLSS5oneclick) by Faisal Bahashwan. The support link in the app goes to the original author. The original [MIT license](LICENSE) is preserved.

Thanks to the authors of [Reflex2Warp](https://github.com/JeanueOW/reflex2warp), [MFG Unlock](https://github.com/mavismmg/MFGAdaUnlock-RenoDx) and [ReShade](https://reshade.me/). See [third-party components](THIRD_PARTY.md) for notices and separate terms.
