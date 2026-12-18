# Release notes

## 0.7.0-beta

- Detect FrameView SDK 2.0 in Full and offer the verified NVIDIA App installer on request in Settings and Statistics.
- Offer Full with live FrameView capture and Lite with CSV import and log analysis. Both use the same mod installer and keep their edition during updates.
- Add Spanish to the interface and CSV export. Keep the existing language on upgrade and use English for new installations.
- Prepare the public beta with English, Russian and Spanish guides, localized screenshots and a Windows packaging script.
- Allow the manual updater to offer stable 0.7.0 to users of 0.7.0 Beta. Pre-releases stay outside the stable update channel.
- Keep GitHub Actions read-only and separate verification from release publication.

## 0.6.4

- Share registry reads, application data paths and component checks across the installer and library.
- Localize more installation messages, component labels and library tooltips in Russian.
- Accept `REFLEX2ONECLICK_NO_PCGW` alongside the original environment variable.
- Drop the unused Zopfli compressor while keeping ZIP extraction support.

## 0.6.3

- Restore interrupted installations, switches, updates and removals from Setup or with `--recover`.
- Keep managed installations eligible for repair even if all mod binaries are missing.
- Verify downloads before caching them. Use verified cached files without creating a network client.
- Prevent a second GUI from writing to the same settings. Keep the existing settings and measurement history.

## 0.6.2

- Skip offscreen game rows and reuse the sorted order while scrolling and resizing.
- Limit poster uploads to four per frame and bound the queue of decoded images.

## 0.6.1

- Avoid redundant redraws while dragging the Windows title bar. Resizing still updates the layout, and the window repaints when the drag ends.

## 0.6.0

- Compare two saved measurements, inspect live sample charts and export all retained runs for one game as CSV.
- Show the local start time and identified add-on version on new live runs. Import timestamps from FrameView summaries when available.
- Keep valid measurements when another entry is invalid and back up the original data during recovery.
- Use one frame generation parser for settings, diagnostics and statistics. Respect explicit F8 changes when an older interval still reports character protection.
- Keep existing local settings and history. No game reinstall is required for these changes.

Live capture requires the SDK-enabled build and the NVIDIA FrameView service. Other builds support CSV import and export and ReShade log analysis. The desktop app checks for its own updates only on request.
