# Third-party components

The application is an independent fork of [DLSS5oneclick](https://github.com/faisalkindi/DLSS5oneclick). Its MIT license and original attribution are preserved in [LICENSE](LICENSE). Store names and logos identify the corresponding game libraries. They belong to their respective owners.

## Included in the application

- Sora, IBM Plex Sans and JetBrains Mono are bundled under the SIL Open Font License. See the [font notices](assets/fonts).
- Rust package versions are pinned in Cargo.lock. The Windows archive includes `licenses/Rust-packages.txt` and collected license notices for the Windows target, including build dependencies. For crates that omit their declared standard license text, the packaging script uses a copy of the Apache 2.0 or Boost 1.0 text from the locked dependency tree.
- Full links the NVIDIA FrameView SDK client library. NVIDIA components are subject to the NVIDIA SDK agreement and its FrameView supplement. See the SDK installation's EULA.txt or the FrameView terms in the Full archive. Lite reads existing CSV files without linking the SDK. Neither edition installs the FrameView service.

## Installed separately on request

Full can download the official [NVIDIA App](https://www.nvidia.com/en-us/software/nvidia-app/) 11.0.9.603 installer from NVIDIA. Its FrameView SDK component is version 2.0.13102.39269172. Full checks the pinned SHA-256 before opening NVIDIA's interactive installer. Installing the package also installs or updates NVIDIA App under NVIDIA's terms.

[Reflex2Warp](https://github.com/JeanueOW/reflex2warp), [MFG Unlock](https://github.com/mavismmg/MFGAdaUnlock-RenoDx), [ReShade](https://reshade.me/) and NVIDIA Latewarp are separate components with their own terms. Their game binaries are excluded from the application archive. See [the installation guide](README.md#components-and-removal) for sources and versions.
