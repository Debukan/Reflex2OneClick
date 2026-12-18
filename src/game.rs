//! Game-folder inspection: exe bitness, ReShade presence, installed pieces.

use crate::gpu;
use anyhow::{bail, Context, Result};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const PE_X64: u16 = 0x8664;
pub const PE_X86: u16 = 0x014C;
pub const HOST_DIR: &str = "host64";
pub const HOST_EXE: &str = "dlss5-feed-host64.exe";
pub const DLSS_DLL: &str = "nvngx_dlss.dll";
pub const DLSS_MARKER: &str = "nvngx_dlss.dll.dlss5oneclick";
pub const RESHADE_PROXY: &str = "dxgi.dll";
pub const RE_ENGINE_PAK: &str = "re_chunk_000.pak";
/// 64 or 32, read from the PE header's Machine field.
pub fn exe_bitness(exe: &Path) -> Result<u8> {
    let mut f = fs::File::open(exe).with_context(|| format!("cannot open {}", exe.display()))?;
    let mut head = [0u8; 0x40];
    f.read_exact(&mut head)
        .with_context(|| format!("{} is not a Windows executable", exe.display()))?;
    if &head[..2] != b"MZ" {
        bail!("{} is not a Windows executable", exe.display());
    }
    let pe_off = u32::from_le_bytes([head[0x3C], head[0x3D], head[0x3E], head[0x3F]]);
    f.seek(SeekFrom::Start(pe_off as u64))?;
    let mut sig = [0u8; 6];
    f.read_exact(&mut sig)
        .with_context(|| format!("{} has no PE header", exe.display()))?;
    if &sig[..4] != b"PE\0\0" {
        bail!("{} has no PE header", exe.display());
    }
    match u16::from_le_bytes([sig[4], sig[5]]) {
        PE_X64 => Ok(64),
        PE_X86 => Ok(32),
        m => bail!("{}: unsupported machine type 0x{m:04x}", exe.display()),
    }
}

/// A ReShade proxy DLL carries a literal "ReShade" string and is >1 MB.
pub fn is_reshade_dll(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < (1 << 20) {
        return false;
    }
    match fs::read(path) {
        Ok(bytes) => is_reshade_image(&bytes),
        Err(_) => false,
    }
}

/// OptiScaler embeds the ReShade name too. Look for crosire when both names occur.
fn is_reshade_image(bytes: &[u8]) -> bool {
    let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    has(b"ReShade") && (has(b"crosire") || !has(b"OptiScaler"))
}

/// Graphics API the exe imports, from its PE import table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    Dx9,
    Dx10,
    Dx11,
    Dx12,
    Vulkan,
    Unknown,
}

impl Api {
    pub fn label(self) -> &'static str {
        match self {
            Api::Dx9 => "DX9",
            Api::Dx10 => "DX10",
            Api::Dx11 => "DX11",
            Api::Dx12 => "DX12",
            Api::Vulkan => "Vulkan",
            Api::Unknown => "unknown API",
        }
    }
}

/// The head of a PE file through the end of the section that holds its
/// import directory — everything `pe_imports` and `pe_import_fns` index,
/// as a prefix so their file offsets stay valid. Crimson Desert's exe is
/// 358 MB and reading all of it, then twelve engine DLLs the same way,
/// froze the window for a minute on clicking the game; the import section
/// ends a few tens of MB in.
fn pe_import_prefix(exe: &Path) -> Option<Vec<u8>> {
    let mut f = fs::File::open(exe).ok()?;
    let len = f.metadata().ok()?.len() as usize;
    let mut head = vec![0u8; len.min(64 * 1024)];
    f.read_exact(&mut head).ok()?;
    let rd32 = |o: usize| -> Option<u32> {
        head.get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let rd16 =
        |o: usize| -> Option<u16> { head.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]])) };
    let end = (|| -> Option<usize> {
        if head.get(..2)? != b"MZ" {
            return None;
        }
        let pe = rd32(0x3C)? as usize;
        if head.get(pe..pe + 4)? != b"PE\0\0" {
            return None;
        }
        let coff = pe + 4;
        let nsec = rd16(coff + 2)? as usize;
        let opt_size = rd16(coff + 16)? as usize;
        let opt = coff + 20;
        let dd_off = match rd16(opt)? {
            0x20B => 112,
            0x10B => 96,
            _ => return None,
        };
        let import_rva = rd32(opt + dd_off + 8)? as usize;
        if import_rva == 0 {
            return Some(head.len());
        }
        let sec = opt + opt_size;
        (0..nsec).find_map(|i| {
            let s = sec + i * 40;
            let (va, size, raw, raw_size) = (
                rd32(s + 12)? as usize,
                rd32(s + 16)? as usize,
                rd32(s + 20)? as usize,
                rd32(s + 8)? as usize,
            );
            (import_rva >= va && import_rva < va + size).then_some(raw + raw_size.max(size))
        })
    })()?;
    let end = end.min(len);
    if end <= head.len() {
        head.truncate(end);
        return Some(head);
    }
    let mut data = head;
    data.resize(end, 0);
    f.seek(SeekFrom::Start(64 * 1024)).ok()?;
    f.read_exact(&mut data[64 * 1024..]).ok()?;
    Some(data)
}

/// List the symbols imported from one DLL. D3DPERF markers alone do not prove a game renders with D3D9.
pub fn pe_import_fns(exe: &Path, dll: &str) -> Vec<String> {
    let Some(data) = pe_import_prefix(exe) else {
        return vec![];
    };
    let rd32 = |o: usize| -> Option<u32> {
        data.get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let rd64 = |o: usize| -> Option<u64> {
        data.get(o..o + 8)
            .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    };
    let rd16 =
        |o: usize| -> Option<u16> { data.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]])) };
    let cstr = |off: usize| -> String {
        let end = data[off..]
            .iter()
            .position(|&b| b == 0)
            .map(|n| off + n)
            .unwrap_or(off);
        String::from_utf8_lossy(&data[off..end]).to_ascii_lowercase()
    };
    let parse = || -> Option<Vec<String>> {
        if data.get(..2)? != b"MZ" {
            return None;
        }
        let pe = rd32(0x3C)? as usize;
        if data.get(pe..pe + 4)? != b"PE\0\0" {
            return None;
        }
        let coff = pe + 4;
        let nsec = rd16(coff + 2)? as usize;
        let opt_size = rd16(coff + 16)? as usize;
        let opt = coff + 20;
        let magic = rd16(opt)?;
        let (dd_off, pe32_plus) = match magic {
            0x20B => (112, true),
            0x10B => (96, false),
            _ => return None,
        };
        let import_rva = rd32(opt + dd_off + 8)? as usize;
        if import_rva == 0 {
            return Some(vec![]);
        }
        let sec = opt + opt_size;
        let mut sections = Vec::new();
        for i in 0..nsec {
            let s = sec + i * 40;
            sections.push((
                rd32(s + 12)? as usize,
                rd32(s + 16)? as usize,
                rd32(s + 20)? as usize,
            ));
        }
        let to_off = |rva: usize| -> Option<usize> {
            sections
                .iter()
                .find(|(va, size, _)| rva >= *va && rva < va + size)
                .map(|(va, _, raw)| raw + (rva - va))
        };
        let want = dll.to_ascii_lowercase();
        let mut out = Vec::new();
        let mut desc = to_off(import_rva)?;
        for _ in 0..512 {
            let name_rva = rd32(desc + 12)? as usize;
            if name_rva == 0 && rd32(desc)? == 0 {
                break;
            }
            let is_ours = to_off(name_rva).map(cstr).is_some_and(|n| n == want);
            if is_ours {
                // OriginalFirstThunk when present, else FirstThunk.
                let thunk_rva = match rd32(desc)? {
                    0 => rd32(desc + 16)? as usize,
                    v => v as usize,
                };
                if let Some(mut t) = to_off(thunk_rva) {
                    for _ in 0..4096 {
                        let (entry, step) = if pe32_plus {
                            (rd64(t)?, 8)
                        } else {
                            (rd32(t)? as u64, 4)
                        };
                        if entry == 0 {
                            break;
                        }
                        let by_ordinal = if pe32_plus {
                            entry & (1 << 63) != 0
                        } else {
                            entry & (1 << 31) != 0
                        };
                        if !by_ordinal {
                            // IMAGE_IMPORT_BY_NAME: 2-byte hint, then the name.
                            if let Some(off) = to_off(entry as usize & 0x7fff_ffff) {
                                out.push(cstr(off + 2));
                            }
                        }
                        t += step;
                    }
                }
            }
            desc += 20;
        }
        Some(out)
    };
    parse().unwrap_or_default()
}

/// Lower-cased DLL names from the executable's static import table.
pub fn pe_imports(exe: &Path) -> Vec<String> {
    let Some(data) = pe_import_prefix(exe) else {
        return vec![];
    };
    let rd32 = |o: usize| -> Option<u32> {
        data.get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let rd16 =
        |o: usize| -> Option<u16> { data.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]])) };
    let parse = || -> Option<Vec<String>> {
        if data.get(..2)? != b"MZ" {
            return None;
        }
        let pe = rd32(0x3C)? as usize;
        if data.get(pe..pe + 4)? != b"PE\0\0" {
            return None;
        }
        let coff = pe + 4;
        let nsec = rd16(coff + 2)? as usize;
        let opt_size = rd16(coff + 16)? as usize;
        let opt = coff + 20;
        let magic = rd16(opt)?;
        let dd_off = match magic {
            0x20B => 112,
            0x10B => 96,
            _ => return None,
        };
        let import_rva = rd32(opt + dd_off + 8)? as usize;
        if import_rva == 0 {
            return Some(vec![]);
        }
        let sec = opt + opt_size;
        let mut sections = Vec::new();
        for i in 0..nsec {
            let s = sec + i * 40;
            sections.push((
                rd32(s + 12)? as usize,
                rd32(s + 16)? as usize,
                rd32(s + 20)? as usize,
            ));
        }
        let to_off = |rva: usize| -> Option<usize> {
            sections
                .iter()
                .find(|(va, size, _)| rva >= *va && rva < va + size)
                .map(|(va, _, raw)| raw + (rva - va))
        };
        let mut names = Vec::new();
        let mut desc = to_off(import_rva)?;
        for _ in 0..512 {
            let name_rva = rd32(desc + 12)? as usize;
            if name_rva == 0 && rd32(desc)? == 0 {
                break;
            }
            if let Some(off) = to_off(name_rva) {
                let end = data[off..]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|n| off + n)
                    .unwrap_or(off);
                names.push(String::from_utf8_lossy(&data[off..end]).to_ascii_lowercase());
            }
            desc += 20;
        }
        Some(names)
    };
    parse().unwrap_or_default()
}

/// Which D3D a static import table implies. `d3d10_1.dll` is what a Direct3D
/// 10 game actually imports (often alongside `d3d9.dll`); higher APIs win so
/// those are not misclassified as DirectX 9.
fn classify_imports(imports: &[String]) -> Api {
    let has = |n: &str| imports.iter().any(|i| i == n);
    if has("d3d12.dll") {
        Api::Dx12
    } else if has("d3d11.dll") {
        Api::Dx11
    } else if has("d3d10_1.dll") || has("d3d10.dll") {
        Api::Dx10
    } else if has("vulkan-1.dll") {
        Api::Vulkan
    } else if has("d3d9.dll") {
        Api::Dx9
    } else {
        Api::Unknown
    }
}

/// True when the game carries its own DirectX 12 Agility SDK runtime.
/// Unreal puts it in a `D3D12` subfolder; Unity players declare the exe's own
/// folder, so the file sits directly beside the exe. Both count, and the
/// second layout is the one that produced a 0x887E0003 nobody could find
/// (dlss5-bridge#24).
pub fn has_agility_redist(dir: &Path) -> Option<PathBuf> {
    [
        dir.join("D3D12").join("D3D12Core.dll"),
        dir.join("D3D12Core.dll"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// An import that only a renderer newer than Direct3D 9 would carry.
///
/// Direct3D 9 predates DXGI and never uses it, so `dxgi.dll` settles it alone.
/// Beyond that, upscaler and latency libraries are shipped per graphics API and
/// name it in the file: FidelityFX FSR2's backends are `..._dx12_x64.dll` and
/// `..._vk_x64.dll` (AMD ships one per target API), and NVIDIA's Reflex library
/// for Vulkan is `nvlowlatencyvk.dll`. Red Dead Redemption 2 imports all three
/// while creating its real device at runtime, and statically imports
/// `Direct3DCreate9Ex` besides, so neither the marker rule nor DXGI alone
/// caught it (#53).
fn implies_newer_than_d3d9(import: &str) -> bool {
    let stem = import.strip_suffix(".dll").unwrap_or(import);
    matches!(
        stem,
        "dxgi" | "d3d10" | "d3d10_1" | "d3d11" | "d3d12" | "vulkan-1"
    ) || stem.contains("dx11")
        || stem.contains("dx12")
        || stem.contains("vulkan")
        || stem.ends_with("vk")
        || stem.contains("_vk_")
}

/// True when the PE imports `d3d9.dll` for something other than the
/// `D3DPERF_*` debug markers *and* carries nothing that implies a newer API.
fn d3d9_is_the_renderer(pe: &Path) -> bool {
    let imports = pe_imports(pe);
    if imports.iter().any(|i| implies_newer_than_d3d9(i)) {
        return false;
    }
    let fns = pe_import_fns(pe, "d3d9.dll");
    fns.is_empty() || fns.iter().any(|f| !f.starts_with("d3dperf_"))
}

/// The API from static imports, else from what the game itself logged the last
/// time it ran (Unity's `Player.log`, Unreal's `Saved\\Logs`): Unity and Unreal
/// load Direct3D at run time, so the exe shows nothing, and an unknown API was
/// assumed to be DirectX 12, which Unity's own logs on one machine said it
/// mostly was not (22 of 26 ran Direct3D 11).
pub fn detect_api(exe: &Path) -> Api {
    // A DX12-specific launcher can load its renderer dynamically.
    let stem = exe
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if stem.ends_with("_dx12") || stem.ends_with("-dx12") {
        return Api::Dx12;
    }
    if stem.ends_with("_dx11") || stem.ends_with("-dx11") {
        return Api::Dx11;
    }
    let a = detect_api_static(exe);
    if matches!(a, Api::Dx11 | Api::Unknown) {
        if let Some(api) = api_from_last_run(exe) {
            return api;
        }
        // Only use a ReShade trace of this executable. Some engines also import
        // d3d11.dll when presenting via a D3D12 command queue.
        if let Some(dir) = exe.parent() {
            if let Some(log) = read_log_head(&dir.join("ReShade.log"), 512 * 1024) {
                let target = format!("into '{}'", slash_lower(&exe.to_string_lossy()));
                if log.lines().next().is_some_and(|line| {
                    line.to_ascii_lowercase()
                        .replace('\\', "/")
                        .contains(&target)
                }) && log.contains("Redirecting ID3D12Device::CreateCommandQueue(")
                    && !log.contains("Passing on to D3D11CreateDeviceAndSwapChain")
                {
                    return Api::Dx12;
                }
            }
        }
    }
    if a != Api::Unknown {
        return a;
    }
    // Last, what PCGamingWiki says for a Steam game (cached; the lookup itself
    // runs on a background thread or the command line, never here).
    crate::pcgw::cached_api(exe).unwrap_or(Api::Unknown)
}

/// Start of a log, as lossy text.
fn read_log_head(p: &Path, max: u64) -> Option<String> {
    let f = fs::File::open(p).ok()?;
    let mut buf = Vec::new();
    f.take(max).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn slash_lower(s: &str) -> String {
    s.replace('\\', "/").to_ascii_lowercase()
}

fn api_from_last_run(exe: &Path) -> Option<Api> {
    let dir = exe.parent()?;
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let unity = fs::read_dir(dir).ok().is_some_and(|rd| {
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n == "unityplayer.dll" || n.ends_with("_data")
        })
    });
    if unity {
        if let Some(a) = home
            .as_ref()
            .and_then(|h| unity_logged_api(dir, &h.join("AppData").join("LocalLow")))
        {
            return Some(a);
        }
    }
    local.and_then(|l| unreal_logged_api(exe, &l))
}

/// `Direct3D 11` / `Direct3D 12` / `Vulkan` from the "Version:" line of Unity's
/// graphics section ("Direct3D:\n    Version:  Direct3D 11.0 [level 11.1]").
fn unity_api_in(log: &str) -> Option<Api> {
    log.lines().find_map(|l| {
        let v = l.trim().strip_prefix("Version:")?.trim();
        if v.starts_with("Direct3D 12") {
            Some(Api::Dx12)
        } else if v.starts_with("Direct3D 11") {
            Some(Api::Dx11)
        } else if v.starts_with("Vulkan") {
            Some(Api::Vulkan)
        } else {
            None
        }
    })
}

/// The Unity log of this install: `LocalLow\<company>\<product>\Player.log`,
/// told from another install of the same game by the install path on its first
/// line (`Mono path[0] = '<dir>/<name>_Data/Managed'`).
fn unity_logged_api(exe_dir: &Path, locallow: &Path) -> Option<Api> {
    let want = slash_lower(&exe_dir.to_string_lossy());
    let want = want.trim_end_matches('/');
    for company in fs::read_dir(locallow).ok()?.flatten() {
        let Ok(products) = fs::read_dir(company.path()) else {
            continue;
        };
        for product in products.flatten() {
            for name in ["Player.log", "Player-prev.log"] {
                let Some(txt) = read_log_head(&product.path().join(name), 128 * 1024) else {
                    continue;
                };
                if slash_lower(&txt).contains(want) {
                    if let Some(a) = unity_api_in(&txt) {
                        return Some(a);
                    }
                }
            }
        }
    }
    None
}

/// The RHI an Unreal log says the game ran on: the plug-in's "selected dynamic
/// RHI" line, else the last RHI module loaded (a failed Direct3D 12 falls back
/// to Direct3D 11 and loads it second), else the default it announced.
fn unreal_api_in(log: &str) -> Option<Api> {
    let map = |n: &str| {
        if n.starts_with("D3D12") {
            Some(Api::Dx12)
        } else if n.starts_with("D3D11") {
            Some(Api::Dx11)
        } else if n.starts_with("Vulkan") {
            Some(Api::Vulkan)
        } else {
            None
        }
    };
    let last = |key: &str| {
        log.lines()
            .filter_map(|l| l.find(key).map(|i| l[i + key.len()..].trim()))
            .filter_map(map)
            .next_back()
    };
    last("GetSelectedDynamicRHIModuleName = ")
        .or_else(|| last("Loading RHI module "))
        .or_else(|| last("Using Default RHI: "))
}

/// The Unreal log of this install: `%LOCALAPPDATA%\<Project>\Saved\Logs\<Project>.log`,
/// where the project is read from the exe (`<Project>-Win64-Shipping.exe`, or
/// the folder above `Binaries`) and the log is confirmed by its "Base
/// Directory" line being inside the exe's folder.
fn unreal_logged_api(exe: &Path, local: &Path) -> Option<Api> {
    let dir = exe.parent()?;
    let stem = exe.file_stem()?.to_string_lossy().into_owned();
    let mut names = vec![stem
        .split("-Win64-")
        .next()
        .unwrap_or(&stem)
        .split("-WinGDK-")
        .next()
        .unwrap_or(&stem)
        .to_owned()];
    // <Project>\Binaries\Win64\x.exe
    if let Some(p) = dir
        .ancestors()
        .find(|a| {
            a.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("binaries"))
        })
        .and_then(|b| b.parent())
        .and_then(|p| p.file_name())
    {
        names.push(p.to_string_lossy().into_owned());
    }
    let names: Vec<String> = names
        .iter()
        .map(|n| norm(n))
        .filter(|n| n.len() >= 4)
        .collect();
    let want = slash_lower(&dir.to_string_lossy());
    let want = want.trim_end_matches('/');
    for e in fs::read_dir(local).ok()?.flatten() {
        let folder = e.file_name().to_string_lossy().into_owned();
        let f = norm(&folder);
        // The project folder is named after the project; a store suffix on the
        // exe ("CrimsonMoonNGSteam" for "CrimsonMoonNG") makes it a prefix.
        if !names.iter().any(|n| {
            *n == f || (f.len() >= 5 && n.starts_with(&f)) || (n.len() >= 5 && f.starts_with(n))
        }) {
            continue;
        }
        let logs = e.path().join("Saved").join("Logs");
        for name in [format!("{folder}.log"), format!("{folder}-backup.log")] {
            let Some(txt) = read_log_head(&logs.join(&name), 2 * 1024 * 1024) else {
                continue;
            };
            let in_dir = txt
                .lines()
                .find(|l| l.contains("Base Directory:"))
                .is_some_and(|l| slash_lower(l).contains(want));
            if in_dir {
                if let Some(a) = unreal_api_in(&txt) {
                    return Some(a);
                }
            }
        }
    }
    None
}

fn detect_api_static(exe: &Path) -> Api {
    use classify_imports as classify;
    let mut api = classify(&pe_imports(exe));
    if api == Api::Dx9 && !d3d9_is_the_renderer(exe) {
        api = Api::Unknown;
    }
    let agility_sdk = exe
        .parent()
        .is_some_and(|d| has_agility_redist(d).is_some());
    if api == Api::Dx12 || (matches!(api, Api::Dx11 | Api::Unknown) && agility_sdk) {
        // The DirectX 12 Agility SDK redist ships only with D3D12 renderers;
        // RE Engine exes import d3d11.dll statically and create D3D12 at runtime.
        return Api::Dx12;
    }
    if api != Api::Unknown {
        return api;
    }
    // Engines like Unity and Unreal load D3D from an engine DLL next to the exe
    // (UnityPlayer.dll, *-Win64-Shipping.dll, ...). Scan those, largest first,
    // skipping proxies/add-ons that would mislead (dxgi.dll, d3d*.dll, nvngx*).
    let Some(dir) = exe.parent() else {
        return Api::Unknown;
    };
    let Ok(rd) = fs::read_dir(dir) else {
        return Api::Unknown;
    };
    let mut dlls: Vec<(u64, PathBuf)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")))
        .filter(|p| {
            let n = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            !(n.starts_with("dxgi")
                || n.starts_with("d3d")
                || n.starts_with("nvngx")
                || n.starts_with("reshade"))
        })
        .filter_map(|p| fs::metadata(&p).ok().map(|m| (m.len(), p)))
        .collect();
    dlls.sort_by_key(|(size, _)| std::cmp::Reverse(*size));
    let mut seen_dx11 = false;
    let mut seen_dx10 = false;
    let mut seen_dx9 = false;
    for (_, dll) in dlls.into_iter().take(12) {
        match classify(&pe_imports(&dll)) {
            Api::Dx12 => return Api::Dx12,
            Api::Dx11 => seen_dx11 = true,
            // CryEngine 1 (Crysis) ships one renderer DLL per API and picks
            // at run time, so a Direct3D 10 renderer is the only place the
            // API shows (#114). Only a DLL named like a renderer counts: a
            // stray d3d10 import in some other module must not turn a
            // Direct3D 11 game's unknown exe into a DirectX 10 one.
            Api::Dx10 => {
                let n = dll
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                seen_dx10 |= n.contains("render") || n.contains("d3d10");
            }
            // Aion renders through XRenderD3D9.dll rather than from the exe,
            // so the renderer DLL is the only place the API shows (#16). The
            // marker-only case is excluded here too (#53).
            Api::Dx9 => seen_dx9 |= d3d9_is_the_renderer(&dll),
            Api::Vulkan | Api::Unknown => {}
        }
    }
    if seen_dx11 {
        Api::Dx11
    } else if seen_dx10 {
        // Beside a Direct3D 9 renderer too (Crysis ships both), the game runs
        // DirectX 10 unless it is started with -dx9.
        Api::Dx10
    } else if seen_dx9 {
        Api::Dx9
    } else {
        Api::Unknown
    }
}

/// Cap the scan to keep large asset folders from stalling the game picker.
pub fn huge_dir(d: &Path) -> bool {
    const CAP: usize = 2000;
    fs::read_dir(d)
        .map(|rd| rd.take(CAP + 1).count() > CAP)
        .unwrap_or(false)
}

/// Check for known anti-cheat files up to three levels below the game directory.
pub fn detect_anticheat(game_dir: &Path) -> Option<&'static str> {
    fn walk(d: &Path, depth: u8) -> Option<&'static str> {
        let rd = fs::read_dir(d).ok()?;
        for e in rd.flatten() {
            let p = e.path();
            let n = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if p.is_dir() {
                if n == "easyanticheat" || n == "easyanticheat_eos" {
                    return Some("Easy Anti-Cheat");
                }
                if n == "battleye" {
                    return Some("BattlEye");
                }
                if n == "gameguard" {
                    return Some("GameGuard");
                }
                // EA Javelin is kernel-mode and, by EA's own description, also
                // guards single-player against tampering — so it is in play even
                // in a game nobody is competing in (#21).
                if n == "eaanticheat" {
                    return Some("EA Javelin Anticheat");
                }
                // Tencent's Anti-Cheat Expert, kernel-mode. Arknights: Endfield
                // ships it as an AntiCheatExpert folder beside the exe; with
                // OptiScaler in place the game crashed at start (#113).
                if n == "anticheatexpert" {
                    return Some("Anti-Cheat Expert (ACE)");
                }
                if depth > 0 && !huge_dir(&p) {
                    if let Some(hit) = walk(&p, depth - 1) {
                        return Some(hit);
                    }
                }
            } else {
                if n.starts_with("easyanticheat") && n.ends_with(".exe") {
                    return Some("Easy Anti-Cheat");
                }
                if n == "beservice_x64.exe" || n == "install_battleye.bat" || n.ends_with("_be.exe")
                {
                    return Some("BattlEye");
                }
                if n == "ggsetup.exe" || n == "gameguard.des" {
                    return Some("GameGuard");
                }
                if n.starts_with("eaanticheat") {
                    return Some("EA Javelin Anticheat");
                }
            }
        }
        None
    }
    walk(game_dir, 3)
}

/// Online titles whose anti-cheat ships no marker files (Blizzard's, Riot's).
/// Overwatch also blocks unsigned DLLs outright (add-ons fail with 0x80090006).
pub fn known_anticheat_exe(exe: &Path) -> Option<&'static str> {
    let n = exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match n.as_str() {
        "overwatch.exe" => Some("Blizzard anti-cheat (Overwatch)"),
        "wow.exe" | "wowclassic.exe" => Some("Blizzard Warden (World of Warcraft)"),
        "valorant.exe" | "valorant-win64-shipping.exe" => Some("Riot Vanguard"),
        "leagueclient.exe" | "league of legends.exe" => Some("Riot Vanguard"),
        // Roblox's Hyperion anti-tamper refuses any DLL it did not load itself,
        // and the game is not a DLSS title to begin with (#135, #136).
        "robloxplayerbeta.exe" | "robloxplayerlauncher.exe" | "robloxstudiobeta.exe" => {
            Some("Roblox Hyperion anti-tamper")
        }
        // Wardogs (Bulkhead) is online-only; its enforcement policy bans
        // modifying the game's files or running tools that do, and its anti-cheat
        // watches other programs. It ships no marker files (#151).
        "wardogsclient-win64-shipping.exe" => Some("Wardogs anti-cheat"),
        _ => None,
    }
}

/// Where OptiScaler's RTX 20/30 unlocker and its SR/RR add-on live. The add-on
/// carries NVIDIA's DLSS DLLs, which are not the game's.
const UNLOCKER_DIR: &str = "dlssg_sm86";

fn is_unlocker_dir(p: &Path) -> bool {
    p.file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(UNLOCKER_DIR))
}

pub const MFG: &str = "renodx-mfgunlock.addon64";
pub const ADDON: &str = "reflex2warp.addon64";
pub const HELPER: &str = "reflex2warp_input.exe";
pub const LATEWARP: &str = "nvngx_latewarp.dll";
pub const MANIFEST: &str = ".reflex2oneclick.json";

/// Collect actual SR locations. Streamline and FG alone cannot locate Latewarp.
fn dlss_dirs(dir: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: u8, found: &mut Vec<PathBuf>) {
        if is_unlocker_dir(d) || d.is_symlink() {
            return;
        }
        let dll = d.join(DLSS_DLL);
        if dll.is_file() && !d.join(DLSS_MARKER).exists() && exe_bitness(&dll).ok() == Some(64) {
            found.push(d.to_owned());
        }
        if depth == 0 || huge_dir(d) {
            return;
        }
        if let Ok(entries) = fs::read_dir(d) {
            for e in entries.flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    walk(&e.path(), depth - 1, found);
                }
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, 4, &mut found);
    for root in dir.ancestors().take(4) {
        walk(&root.join("Engine").join("Plugins"), 8, &mut found);
        if root == dir || root.join("Binaries").is_dir() {
            walk(&root.join("Plugins"), 8, &mut found);
        }
    }
    found.sort();
    found.dedup();
    found
}

#[derive(Clone, Debug)]
pub struct GameStatus {
    pub exe: PathBuf,
    pub bitness: u8,
    pub api: Api,
    pub gpu: Option<(gpu::Gpu, gpu::Tier)>,
    pub dlss_dirs: Vec<PathBuf>,
    pub dlss: Option<PathBuf>,
    pub reshade: bool,
    pub addon: bool,
    pub mfg: bool,
    pub mfg_ini: bool,
    pub(crate) manifest: crate::installer::Manifest,
    pub recovery_pending: bool,
    pub helper: bool,
    pub latewarp: bool,
    pub installed: bool,
    pub problems: Vec<String>,
}

impl GameStatus {
    pub fn game_dir(&self) -> &Path {
        self.exe.parent().unwrap()
    }
    pub fn managed_mod(&self) -> bool {
        self.installed
            && (self.manifest.tracks_mod()
                || self.addon
                || self.mfg
                || self.helper
                || self.latewarp)
    }
    pub fn complete(&self) -> bool {
        self.reshade && self.latewarp && (self.mfg ^ self.addon) && (self.mfg || self.helper)
    }
}

pub fn inspect(exe: &Path) -> Result<GameStatus> {
    inspect_with(exe, None, false)
}

pub fn inspect_with(
    exe: &Path,
    preferred: Option<&Path>,
    confirm_dx12: bool,
) -> Result<GameStatus> {
    let dir = exe.parent().context("Select a game executable")?;
    let bitness = exe_bitness(exe)?;
    let api = detect_api(exe);
    let gpu = gpu::best();
    let mut problems = vec![];
    if !exe
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("exe") || x.eq_ignore_ascii_case("bin"))
        || exe
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(HELPER))
    {
        bail!("Select the game's executable.");
    }
    if bitness != 64 {
        problems.push("Reflex2Warp requires a 64-bit game.".into());
    }
    if gpu.as_ref().is_some_and(|(_, tier)| !tier.can_run()) {
        problems.push("Frame Warp requires a GeForce RTX GPU.".into());
    }
    if api != Api::Dx12 && !(confirm_dx12 && api == Api::Unknown) {
        problems.push(format!(
            "Detected {}. Run the game in DirectX 12 mode with DLSS Super Resolution enabled.",
            api.label()
        ));
    }
    let mut root = dir;
    if let Some(bin) = dir.parent().filter(|p| p.ends_with("Binaries")) {
        root = bin.parent().unwrap_or(dir);
        if let Some(parent) = root.parent().filter(|p| p.join("Engine").is_dir()) {
            root = parent;
        }
    }
    if let Some(ac) = known_anticheat_exe(exe)
        .or_else(|| detect_anticheat(dir))
        .or_else(|| {
            if root != dir {
                detect_anticheat(root)
            } else {
                None
            }
        })
    {
        problems.push(format!(
            "{ac} detected. Frame Warp is for offline single-player games only."
        ));
    }
    let dlss_dirs = dlss_dirs(dir);
    // Setup uses this snapshot for display. Writes recheck the manifest under the installer lock.
    let recovery_pending = crate::installer::pending(dir);
    if recovery_pending {
        problems.push(
            "Interrupted operation. Open Setup to restore previous files (--recover).".into(),
        );
    }
    let manifest = crate::installer::read_manifest(dir).unwrap_or_else(|e| {
        problems.push(format!("Manifest: {e:#}"));
        Default::default()
    });
    let dlss = preferred
        .or(manifest.saved_dir())
        .filter(|p| dlss_dirs.iter().any(|d| d == p))
        .map(Path::to_owned)
        .or_else(|| (dlss_dirs.len() == 1).then(|| dlss_dirs[0].clone()));
    if dlss_dirs.is_empty() {
        problems.push("No native 64-bit nvngx_dlss.dll found in this game.".into());
    } else if dlss.is_none() {
        problems.push("Choose the DLSS folder used by the game.".into());
    }
    let proxy = dir.join(RESHADE_PROXY);
    let reshade = is_reshade_dll(&proxy) && exe_bitness(&proxy).ok() == Some(64);
    if proxy.exists() && !reshade {
        problems.push(
            "Another dxgi.dll occupies the ReShade slot. Check the existing mod loader.".into(),
        );
    }
    let installed = dir.join(MANIFEST).is_file();
    if dir.join("FrameWarp.addon64").exists() {
        problems.push("Another Frame Warp add-on is already installed. Use only one Frame Warp implementation.".into());
    }
    let addon = dir.join(ADDON).is_file();
    let mfg = dir.join(MFG).is_file();
    if addon && mfg {
        problems.push("Two Frame Warp add-ons are active. Disable the external copy first.".into());
    }
    let helper = dir.join(HELPER).is_file();
    // A missing add-on still needs the runtime location of the last installed mod.
    let latewarp = if manifest.backend(addon, mfg) == crate::releases::Backend::Mfg {
        dir.join(LATEWARP).is_file()
    } else {
        dlss.as_ref().is_some_and(|p| p.join(LATEWARP).is_file())
    };
    Ok(GameStatus {
        exe: exe.to_owned(),
        bitness,
        api,
        gpu,
        dlss_dirs,
        dlss,
        reshade,
        addon,
        mfg,
        mfg_ini: dir.join("MFGAdaUnlock.ini").is_file(),
        manifest,
        recovery_pending,
        helper,
        latewarp,
        installed,
        problems,
    })
}

pub fn unreal_likely(exe: &Path, game_dir: &Path) -> bool {
    let stem = exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if stem.contains("-shipping") || stem.ends_with("shipping") {
        return true;
    }
    if game_dir
        .parent()
        .and_then(|b| b.file_name())
        .is_some_and(|n| n.eq_ignore_ascii_case("binaries"))
    {
        return true;
    }
    let proj = game_dir
        .parent()
        .filter(|b| {
            b.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("binaries"))
        })
        .and_then(|b| b.parent());
    if let Some(proj) = proj {
        if proj.join("Plugins").is_dir() || proj.join("Content").is_dir() {
            return true;
        }
    }
    false
}

/// UnityPlayer.dll beside the exe (or one folder up for some layouts).
pub fn unity_likely(game_dir: &Path) -> bool {
    game_dir.join("UnityPlayer.dll").is_file()
        || game_dir
            .parent()
            .is_some_and(|p| p.join("UnityPlayer.dll").is_file())
}

/// Lightweight install-time RT / ray-reconstruction hints (not a DXR hook).
/// Looks for known ini keys, folder names, and `nvngx_dlssd.dll`.
pub fn rt_likely(game_dir: &Path) -> bool {
    fn name_hit(n: &str) -> bool {
        let n = n.to_ascii_lowercase();
        n.contains("raytracing")
            || n.contains("ray_tracing")
            || n.contains("rtxgi")
            || n.contains("dlssd")
            || n == "nvngx_dlssd.dll"
            || n.contains("lumen") && n.contains("hardware")
    }
    fn walk_names(d: &Path, depth: u8) -> bool {
        let Ok(rd) = fs::read_dir(d) else {
            return false;
        };
        for e in rd.flatten() {
            let p = e.path();
            let n = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if name_hit(&n) {
                return true;
            }
            if p.is_file()
                && (n.ends_with(".ini") || n.ends_with(".cfg") || n.ends_with(".txt"))
                && file_mentions_rt(&p)
            {
                return true;
            }
            if depth > 0
                && p.is_dir()
                && !n.starts_with('.')
                && n != UNLOCKER_DIR
                && !huge_dir(&p)
                && walk_names(&p, depth - 1)
            {
                return true;
            }
        }
        false
    }
    fn file_mentions_rt(p: &Path) -> bool {
        let Ok(s) = fs::read_to_string(p) else {
            return false;
        };
        // Cap read cost: only scan first ~64 KiB worth of UTF-8 lossy via take on chars.
        let head: String = s.chars().take(64 * 1024).collect();
        let l = head.to_ascii_lowercase();
        l.contains("hardwareraytracing")
            || l.contains("r.raytracing")
            || l.contains("raytracing=")
            || l.contains("ray tracing")
            || l.contains("dlss-rr")
            || l.contains("rayreconstruction")
    }
    if walk_names(game_dir, 3) {
        return true;
    }
    // Unreal Plugins tree
    if let Some(proj) = game_dir
        .parent()
        .filter(|b| {
            b.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("binaries"))
        })
        .and_then(Path::parent)
    {
        if walk_names(&proj.join("Plugins"), 5) {
            return true;
        }
    }
    false
}
/// The `Content` folder of a Game Pass / Microsoft Store install: the one with
/// `MicrosoftGame.config`, at the exe's folder or a few levels up.
pub fn game_pass_content_dir(d: &Path) -> Option<PathBuf> {
    d.ancestors()
        .take(4)
        .find(|a| a.join("MicrosoftGame.config").is_file())
        .map(Path::to_path_buf)
}

/// What to tell the user about a Game Pass copy Windows has locked.
fn game_pass_locked_message(content: &Path) -> String {
    format!(
        "Windows protects the Game Pass folder {}",
        content.display()
    )
}
fn dir_writable(d: &Path) -> bool {
    tempfile::NamedTempFile::new_in(d).is_ok()
}

/// Helper/launcher executables that are never the game.
const NOT_GAME: [&str; 19] = [
    "reflex2warp_input",
    "unitycrashhandler",
    "unrealcefsubprocess",
    "crashreportclient",
    "easyanticheat",
    "vcredist",
    "vc_redist",
    "dxwebsetup",
    "dxsetup",
    "oalinst",
    "ue4prereqsetup",
    "ueprereqsetup",
    "installer",
    "uninstall",
    "unins",
    "setup",
    // Ubisoft's Support\GDF\FirewallInstall.exe outranked ACBSP.exe (#105).
    "install",
    // Rockstar's 64-bit PlayGTAIV.exe launcher outranked the 32-bit game (#94).
    "playgtaiv",
    // Game Pass's launch stub. It is the one readable exe in a protected
    // install, so it was picked as "the game", read as an unknown API, and let a
    // protected copy past the lock check: the real exe under WinGDK is the one
    // Windows locks.
    "gamelaunchhelper",
];

fn is_helper_name(stem_lower: &str) -> bool {
    NOT_GAME.iter().any(|n| stem_lower.contains(n))
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Candidate game executables in `dir`, best first.
///
/// Prefer 64-bit games and Unreal shipping executables over launchers.
/// Keep 32-bit candidates as a fallback so Setup can explain why they are unsupported.
pub fn find_game_exes(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut push_dir = |d: &Path| {
        if let Ok(rd) = fs::read_dir(d) {
            for e in rd.flatten() {
                let p = e.path();
                // Not every game launcher is named .exe: Aion ships aion.bin,
                // which is an ordinary PE (#16). Anything that is not really a
                // PE is dropped by the bitness read further down, so widening
                // the extension costs nothing.
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if p.extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("exe") || x.eq_ignore_ascii_case("bin"))
                    && p.is_file()
                    && name != HOST_EXE.to_ascii_lowercase()
                {
                    found.push(p);
                }
            }
        }
    };
    push_dir(dir);
    // Subfolders that never hold a launch exe, skipped at every level.
    let skip = |p: &Path| {
        let n = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        matches!(
            n.as_str(),
            "engine"
                | "content"
                | "support"
                | "gdf"
                | "saved"
                | "intermediate"
                | "reshade-shaders"
                | "_commonredist"
                | "commonredist"
                | "redist"
                | "redistributables"
                // DLSS5oneclick's 64-bit helper would outrank a 32-bit game.
                | HOST_DIR
        ) || n.ends_with("_data")
    };
    // Down to four levels, which is where games actually put the launch exe:
    // bin/x64, Game/Binaries/Win64, and ph_ft/work/bin/x64 (Dying Light: The
    // Beast, #43). Engine and content trees are skipped at every level.
    fn walk(d: &Path, depth: u8, skip: &dyn Fn(&Path) -> bool, out: &mut dyn FnMut(&Path)) {
        if depth == 0 {
            return;
        }
        let Ok(rd) = fs::read_dir(d) else {
            return;
        };
        for sub in rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && !skip(p) && !huge_dir(p))
        {
            out(&sub);
            walk(&sub, depth - 1, skip, out);
        }
    }
    walk(dir, 4, &skip, &mut push_dir);
    // The Engine tree is skipped above because it is full of helper exes, but
    // Satisfactory keeps its shipping exe in exactly one place inside it (#29).
    let eng = dir.join("Engine").join("Binaries").join("Win64");
    if eng.is_dir() {
        push_dir(&eng);
    }
    let folder = norm(dir.file_name().and_then(|n| n.to_str()).unwrap_or(""));
    let mut scored: Vec<(u8, i64, PathBuf)> = found
        .into_iter()
        .filter_map(|p| {
            let stem = p.file_stem()?.to_str()?.to_ascii_lowercase();
            let bits = exe_bitness(&p).ok()?;
            if is_helper_name(&stem) {
                return None;
            }
            let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0) as i64;
            let mut score: i64 = 0;
            let n = norm(&stem);
            // An Unreal `-Shipping.exe` is always the real game; the root exe
            // named after the folder (Expedition33_Steam.exe, 700 KB) is a bootstrapper.
            if stem.ends_with("-shipping") {
                score += 2_000_000_000;
            }
            if !folder.is_empty()
                && (n == folder || n.starts_with(&folder) || folder.starts_with(&n))
            {
                score += 1_000_000_000;
            }
            score += size.min(400_000_000);
            // A 32-bit exe sitting beside a 64-bit one is usually a tool, so a
            // 64-bit candidate still outranks every 32-bit one. It used to
            // *delete* them, which hid the real game: Prince of Persia: The Two
            // Thrones keeps a 64-bit launcher named after the folder next to the
            // 32-bit game, and the game could not be chosen at all (#89). They
            // are ranked, not discarded, so the exe picker still offers them.
            if bits == 64 {
                score += 8_000_000_000;
            }
            Some((bits, score, p))
        })
        .collect();
    scored.sort_by_key(|s| std::cmp::Reverse(s.1));
    scored.into_iter().map(|(_, _, p)| p).collect()
}

/// Accepts either a game exe or a game folder; returns the exe to use plus
/// every candidate found.
///
/// When the input is a **file** (e.g. a 500 KB Unreal bootstrapper next to a
/// `Game\Binaries\Win64\*-Shipping.exe`), we still search the parent tree so
/// Install lands next to the real game — not the launcher (Ghostrunner).
pub fn resolve_target(input: &Path) -> Result<(PathBuf, Vec<PathBuf>)> {
    resolve_target_with(input, &dir_writable)
}

fn resolve_target_with(
    input: &Path,
    writable: &dyn Fn(&Path) -> bool,
) -> Result<(PathBuf, Vec<PathBuf>)> {
    if input.is_file() {
        // A named file is an instruction, not a hint: installing into a different
        // game than the one the user pointed at writes DLLs into the wrong folder.
        // The one substitution worth making is the Unreal launcher case, where
        // `…/Game/Game.exe` is a bootstrapper and the real target is the
        // `-Shipping.exe` under that same folder — never a sibling directory's game.
        let shipping = input
            .parent()
            .map(find_game_exes)
            .unwrap_or_default()
            .into_iter()
            .find(|p| {
                p != input
                    && p.file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|s| s.to_ascii_lowercase().ends_with("-shipping"))
            });
        return match shipping {
            Some(ship) => Ok((ship.clone(), vec![ship, input.to_path_buf()])),
            None => Ok((input.to_path_buf(), Vec::new())),
        };
    }
    if input.is_dir() {
        let c = find_game_exes(input);
        return match c.first() {
            Some(first) => Ok((first.clone(), c)),
            None => {
                // A Game Pass folder whose real exe is locked has nothing
                // readable but the launch stub, which is skipped as a game.
                if let Some(content) = game_pass_content_dir(input) {
                    // Only use the launch stub if its directory accepts the proxy DLL.
                    for dir in [input, content.as_path()] {
                        let stub = dir.join("gamelaunchhelper.exe");
                        if stub.is_file() && writable(dir) {
                            return Ok((stub.clone(), vec![stub]));
                        }
                    }
                    bail!("{}", game_pass_locked_message(&content));
                }
                bail!("no 64-bit game executable found in {}", input.display())
            }
        };
    }
    bail!("not found: {}", input.display())
}
#[cfg(test)]
pub mod testutil {
    use super::*;

    pub fn make_pe(path: &Path, machine: u16) -> PathBuf {
        let mut head = vec![0u8; 0x40];
        head[..2].copy_from_slice(b"MZ");
        head[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        let mut pe = b"PE\0\0".to_vec();
        pe.extend_from_slice(&machine.to_le_bytes());
        pe.extend_from_slice(&[0u8; 18]);
        head.extend_from_slice(&pe);
        fs::write(path, head).unwrap();
        path.to_path_buf()
    }

    /// A minimal PE32+ with one import descriptor, so the import reader can be
    /// tested on a file whose contents are known exactly.
    pub fn make_pe_importing(path: &Path, dll: &str, fns: &[&str]) -> PathBuf {
        make_pe_importing_many(path, &[(dll, fns)])
    }

    /// The same, with one descriptor per (DLL, functions) pair.
    pub fn make_pe_importing_many(path: &Path, dlls: &[(&str, &[&str])]) -> PathBuf {
        // One section mapped 1:1 (RVA == file offset) keeps the maths trivial.
        const SEC: usize = 0x400;
        let mut img = vec![0u8; SEC];
        img[..2].copy_from_slice(b"MZ");
        img[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        let pe = 0x80usize;
        img[pe..pe + 4].copy_from_slice(b"PE\0\0");
        img[pe + 4..pe + 6].copy_from_slice(&PE_X64.to_le_bytes());
        img[pe + 6..pe + 8].copy_from_slice(&1u16.to_le_bytes()); // 1 section
        let opt_size: u16 = 240;
        img[pe + 20..pe + 22].copy_from_slice(&opt_size.to_le_bytes());
        let opt = pe + 24;
        img[opt..opt + 2].copy_from_slice(&0x20Bu16.to_le_bytes()); // PE32+

        let mut blob: Vec<u8> = Vec::new();
        let at = |b: &Vec<u8>| (SEC + b.len()) as u32;
        // Names and thunks first, one set per DLL; the descriptors follow.
        let mut parts: Vec<(u32, u32)> = Vec::new(); // (dll name RVA, thunk RVA)
        for (dll, fns) in dlls {
            let mut name_rvas = Vec::new();
            for f in *fns {
                name_rvas.push(at(&blob));
                blob.extend_from_slice(&0u16.to_le_bytes());
                blob.extend_from_slice(f.as_bytes());
                blob.push(0);
            }
            let dll_rva = at(&blob);
            blob.extend_from_slice(dll.as_bytes());
            blob.push(0);
            while !blob.len().is_multiple_of(8) {
                blob.push(0);
            }
            let thunk_rva = at(&blob);
            for r in &name_rvas {
                blob.extend_from_slice(&(*r as u64).to_le_bytes());
            }
            blob.extend_from_slice(&0u64.to_le_bytes()); // terminator
            parts.push((dll_rva, thunk_rva));
        }
        let desc_rva = at(&blob);
        for (dll_rva, thunk_rva) in &parts {
            blob.extend_from_slice(&thunk_rva.to_le_bytes()); // OriginalFirstThunk
            blob.extend_from_slice(&[0u8; 8]); // TimeDateStamp, ForwarderChain
            blob.extend_from_slice(&dll_rva.to_le_bytes()); // Name
            blob.extend_from_slice(&thunk_rva.to_le_bytes()); // FirstThunk
        }
        blob.extend_from_slice(&[0u8; 20]); // null descriptor

        // PE32+ data directories start at optional-header offset 112, and the
        // import table is index 1, so it sits eight bytes further in.
        img[opt + 120..opt + 124].copy_from_slice(&desc_rva.to_le_bytes());
        // Section header: VirtualAddress == PointerToRawData == SEC.
        let sh = opt + opt_size as usize;
        img[sh + 8..sh + 12].copy_from_slice(&(blob.len() as u32).to_le_bytes()); // VirtualSize
        img[sh + 12..sh + 16].copy_from_slice(&(SEC as u32).to_le_bytes()); // VirtualAddress
        img[sh + 16..sh + 20].copy_from_slice(&(blob.len() as u32).to_le_bytes()); // SizeOfRawData
        img[sh + 20..sh + 24].copy_from_slice(&(SEC as u32).to_le_bytes()); // PointerToRawData
        img.extend_from_slice(&blob);
        fs::write(path, &img).unwrap();
        path.to_path_buf()
    }

    /// Minimal PE with a real import directory so `pe_imports` / `detect_api`
    /// can see sibling engine DLLs the way Gothic 3 does (exe → Engine.dll → d3d9).
    pub fn make_pe_with_imports(path: &Path, machine: u16, dlls: &[&str]) -> PathBuf {
        let pe32 = machine == PE_X86;
        let opt_magic: u16 = if pe32 { 0x10B } else { 0x20B };
        // Standard optional header sizes including 16 data directories.
        let opt_size: u16 = if pe32 { 224 } else { 240 };
        let sect_raw = 0x400usize;
        let sect_va = 0x1000usize;

        let mut names_blob = Vec::new();
        let mut name_rvas = Vec::new();
        // Descriptors first (20 bytes each + null), then the DLL name strings.
        let desc_bytes = (dlls.len() + 1) * 20;
        for dll in dlls {
            name_rvas.push(sect_va + desc_bytes + names_blob.len());
            names_blob.extend_from_slice(dll.as_bytes());
            names_blob.push(0);
        }
        let mut idata = vec![0u8; desc_bytes];
        for (i, &rva) in name_rvas.iter().enumerate() {
            let off = i * 20;
            idata[off + 12..off + 16].copy_from_slice(&(rva as u32).to_le_bytes());
        }
        idata.extend_from_slice(&names_blob);
        while !idata.len().is_multiple_of(16) {
            idata.push(0);
        }

        let mut file = vec![0u8; sect_raw + idata.len()];
        file[0] = b'M';
        file[1] = b'Z';
        file[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());

        let pe = 0x80usize;
        file[pe..pe + 4].copy_from_slice(b"PE\0\0");
        file[pe + 4..pe + 6].copy_from_slice(&machine.to_le_bytes());
        file[pe + 6..pe + 8].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections
        file[pe + 20..pe + 22].copy_from_slice(&opt_size.to_le_bytes());

        let opt = pe + 24;
        file[opt..opt + 2].copy_from_slice(&opt_magic.to_le_bytes());
        // DataDirectory[1] = Import (Export is [0] at +0/+4; Import follows at +8).
        let dd_base = opt + if pe32 { 96 } else { 112 };
        let n_dirs = dd_base - 4; // NumberOfRvaAndSizes sits just before the dirs
        file[n_dirs..n_dirs + 4].copy_from_slice(&16u32.to_le_bytes());
        file[dd_base + 8..dd_base + 12].copy_from_slice(&(sect_va as u32).to_le_bytes());
        file[dd_base + 12..dd_base + 16].copy_from_slice(&(idata.len() as u32).to_le_bytes());

        let sec = opt + opt_size as usize;
        file[sec..sec + 8].copy_from_slice(b".idata\0\0");
        file[sec + 8..sec + 12].copy_from_slice(&(idata.len() as u32).to_le_bytes()); // VirtualSize
        file[sec + 12..sec + 16].copy_from_slice(&(sect_va as u32).to_le_bytes());
        file[sec + 16..sec + 20].copy_from_slice(&(idata.len() as u32).to_le_bytes()); // SizeOfRawData
        file[sec + 20..sec + 24].copy_from_slice(&(sect_raw as u32).to_le_bytes());

        file[sect_raw..sect_raw + idata.len()].copy_from_slice(&idata);
        fs::write(path, file).unwrap();
        path.to_path_buf()
    }

    pub fn make_reshade_dll(path: &Path) -> PathBuf {
        let mut b = b"MZ".to_vec();
        b.extend(std::iter::repeat_n(0u8, 1 << 20));
        b.extend_from_slice(b"ReShade");
        b.extend_from_slice(&[0u8; 16]);
        fs::write(path, b).unwrap();
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {

    /// Unreal keeps its Agility runtime in a D3D12 subfolder, Unity players put
    /// it directly beside the exe. Missing the second layout is what made a
    /// 0x887E0003 look unexplainable (dlss5-bridge#24).
    #[test]
    fn agility_redist_found_in_both_layouts() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        assert!(has_agility_redist(d).is_none());

        fs::write(d.join("D3D12Core.dll"), b"x").unwrap();
        assert_eq!(has_agility_redist(d), Some(d.join("D3D12Core.dll")));

        fs::create_dir(d.join("D3D12")).unwrap();
        fs::write(d.join("D3D12").join("D3D12Core.dll"), b"x").unwrap();
        // The subfolder wins when a game somehow carries both.
        assert_eq!(
            has_agility_redist(d),
            Some(d.join("D3D12").join("D3D12Core.dll"))
        );
    }
    use super::testutil::*;
    use super::*;

    #[test]
    fn bitness_x64_and_x86() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(
            exe_bitness(&make_pe(&t.path().join("a.exe"), PE_X64)).unwrap(),
            64
        );
        assert_eq!(
            exe_bitness(&make_pe(&t.path().join("b.exe"), PE_X86)).unwrap(),
            32
        );
    }

    #[test]
    fn bitness_rejects_non_pe() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("x.exe");
        fs::write(&p, b"hello").unwrap();
        assert!(exe_bitness(&p).is_err());
    }

    #[test]
    fn reshade_dll_needs_marker_and_size() {
        let t = tempfile::tempdir().unwrap();
        let small = t.path().join("dxgi.dll");
        fs::write(&small, b"ReShade").unwrap();
        assert!(!is_reshade_dll(&small));
        assert!(is_reshade_dll(&make_reshade_dll(
            &t.path().join("real.dll")
        )));
    }

    #[test]
    fn find_game_exes_falls_back_to_32bit_when_no_64bit_exists() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("Max Payne");
        fs::create_dir_all(&d).unwrap();
        make_pe(&d.join("maxpayne.exe"), PE_X86);
        assert_eq!(find_game_exes(&d), vec![d.join("maxpayne.exe")]);
    }

    /// Prince of Persia: The Two Thrones ships a 64-bit launcher named after
    /// the folder beside the 32-bit game. The 64-bit one still wins by default,
    /// but the game must stay in the list or it cannot be chosen at all (#89).
    #[test]
    fn a_thirty_two_bit_game_stays_listed_behind_a_64_bit_launcher() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("Prince of Persia Two Thrones");
        fs::create_dir_all(&d).unwrap();
        let launcher = d.join("PrinceOfPersia.exe");
        let game = d.join("PoP3.exe");
        make_pe(&launcher, PE_X64);
        make_pe(&game, PE_X86);
        let found = find_game_exes(&d);
        assert_eq!(found.first(), Some(&launcher), "{found:?}");
        assert!(found.contains(&game), "{found:?}");
    }

    /// A named .exe is an instruction. Searching outward from it and picking a
    /// "better" candidate installed into a different game entirely — the tool
    /// wrote to a sibling folder's exe when handed one under a shared parent.
    #[test]
    fn resolve_target_honours_a_named_exe() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("GameA");
        let b = t.path().join("GameB");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let mine = make_pe(&a.join("small.exe"), PE_X64);
        // A much larger exe next door would outrank it on size.
        let big = b.join("Huge.exe");
        make_pe(&big, PE_X64);
        fs::write(&big, [b"MZ".as_slice(), &[0u8; 8_000_000]].concat()).unwrap();
        make_pe(&big, PE_X64);
        let (exe, _) = resolve_target(&mine).unwrap();
        assert_eq!(exe, mine);
    }

    /// The one substitution that is still right: an Unreal launcher beside its
    /// own -Shipping.exe resolves to the shipping build.
    #[test]
    fn resolve_target_prefers_shipping_beside_a_launcher() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("SomeGame");
        fs::create_dir_all(&d).unwrap();
        let launcher = make_pe(&d.join("SomeGame.exe"), PE_X64);
        let ship = make_pe(&d.join("SomeGame-Win64-Shipping.exe"), PE_X64);
        let (exe, all) = resolve_target(&launcher).unwrap();
        assert_eq!(exe, ship);
        assert!(all.contains(&launcher));
    }

    /// Madden NFL 27 ships EA Javelin, which is kernel-mode and — by EA's own
    /// description — guards single-player too. NGX then refuses to initialise in
    /// the game's process (0xBAD00001 on the capability query itself), and the
    /// tool said nothing about it, so the reporter spent days on reinstalls (#21).
    #[test]
    fn ea_javelin_is_detected_by_its_launcher_and_folder() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        assert_eq!(detect_anticheat(d), None);

        fs::write(d.join("EAAntiCheat.GameServiceLauncher.exe"), b"x").unwrap();
        assert_eq!(detect_anticheat(d), Some("EA Javelin Anticheat"));

        let t2 = tempfile::tempdir().unwrap();
        fs::create_dir_all(t2.path().join("EAAntiCheat")).unwrap();
        assert_eq!(detect_anticheat(t2.path()), Some("EA Javelin Anticheat"));
    }

    /// Blizzard blocked a dxgi.dll override in retail WoW twice in 2025 and
    /// treats render-chain injection as a terms violation. Installing into it
    /// silently is the one outcome worth refusing outright (#45).
    #[test]
    fn world_of_warcraft_is_named_before_anything_is_installed() {
        for n in ["Wow.exe", "WowClassic.exe", "wow.exe"] {
            assert_eq!(
                known_anticheat_exe(Path::new(n)),
                Some("Blizzard Warden (World of Warcraft)"),
                "{n}"
            );
        }
        assert_eq!(known_anticheat_exe(Path::new("wowzers.exe")), None);
    }

    #[test]
    fn wardogs_is_refused_by_exe_name() {
        assert_eq!(
            known_anticheat_exe(Path::new("WardogsClient-Win64-Shipping.exe")),
            Some("Wardogs anti-cheat")
        );
    }

    #[test]
    fn roblox_is_refused_by_exe_name() {
        for n in ["RobloxPlayerBeta.exe", "robloxplayerlauncher.exe"] {
            assert_eq!(
                known_anticheat_exe(Path::new(n)),
                Some("Roblox Hyperion anti-tamper"),
                "{n}"
            );
        }
    }
    #[test]
    fn find_game_exes_skips_helpers_and_prefers_folder_name() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("Fell & Sell");
        fs::create_dir_all(&d).unwrap();
        make_pe(&d.join("UnityCrashHandler64.exe"), PE_X64);
        make_pe(&d.join("tool32.exe"), PE_X86);
        make_pe(&d.join("Fell & Sell.exe"), PE_X64);
        let c = find_game_exes(&d);
        // The helper is dropped by name; the 32-bit tool is ranked last rather
        // than hidden, because hiding every 32-bit exe hid real games (#89).
        assert_eq!(c.first(), Some(&d.join("Fell & Sell.exe")), "{c:?}");
        assert!(!c.contains(&d.join("UnityCrashHandler64.exe")), "{c:?}");
        let (exe, _all) = resolve_target(&d).unwrap();
        assert_eq!(exe, d.join("Fell & Sell.exe"));
    }

    /// Two launchers that outranked the game: Ubisoft's
    /// Support\GDF\FirewallInstall.exe beat ACBSP.exe (#105), and Rockstar's
    /// 64-bit PlayGTAIV.exe beat the 32-bit GTAIV.exe (#94).
    #[test]
    fn firewall_installers_and_playgtaiv_are_not_the_game() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("Assassin's Creed Brotherhood");
        fs::create_dir_all(d.join("Support").join("GDF")).unwrap();
        make_pe(&d.join("ACBSP.exe"), PE_X86);
        make_pe(
            &d.join("Support").join("GDF").join("FirewallInstall.exe"),
            PE_X64,
        );
        let (exe, _) = resolve_target(&d).unwrap();
        assert_eq!(exe, d.join("ACBSP.exe"));

        let g = t.path().join("Grand Theft Auto IV").join("GTAIV");
        fs::create_dir_all(&g).unwrap();
        make_pe(&g.join("GTAIV.exe"), PE_X86);
        make_pe(&g.join("PlayGTAIV.exe"), PE_X64);
        let (exe, _) = resolve_target(&g).unwrap();
        assert_eq!(exe, g.join("GTAIV.exe"));
    }

    #[test]
    fn optiscaler_is_not_mistaken_for_reshade() {
        assert!(is_reshade_image(
            b"...crosire's ReShade version '6.8.0.2155'..."
        ));
        assert!(!is_reshade_image(
            b"OptiScaler ... LoadReshade ... ReShade64.dll ..."
        ));
        // A ReShade build without the author's name is still ReShade.
        assert!(is_reshade_image(b"ReShade effect runtime"));
        assert!(!is_reshade_image(b"some other dxgi wrapper"));
    }

    // RDR2 imports D3D9 for debug markers even when using a newer renderer.
    #[test]
    fn d3d9_debug_markers_alone_are_not_a_d3d9_game() {
        let t = tempfile::tempdir().unwrap();
        let markers = testutil::make_pe_importing(
            &t.path().join("markers.exe"),
            "d3d9.dll",
            &["D3DPERF_BeginEvent", "D3DPERF_EndEvent"],
        );
        assert_eq!(
            pe_import_fns(&markers, "d3d9.dll"),
            vec!["d3dperf_beginevent", "d3dperf_endevent"]
        );
        assert_eq!(pe_imports(&markers), vec!["d3d9.dll"]);
        assert_eq!(detect_api(&markers), Api::Unknown);

        // A real Direct3D 9 renderer still reads as one.
        let real = testutil::make_pe_importing(
            &t.path().join("real.exe"),
            "d3d9.dll",
            &["Direct3DCreate9", "D3DPERF_BeginEvent"],
        );
        assert_eq!(detect_api(&real), Api::Dx9);

        // Direct3D 9 predates DXGI, so a PE importing both is not a D3D9 game
        // however it uses d3d9.dll - it creates its real device at runtime.
        let dxgi = testutil::make_pe_importing_many(
            &t.path().join("dxgi.exe"),
            &[
                ("d3d9.dll", &["Direct3DCreate9"][..]),
                ("dxgi.dll", &["CreateDXGIFactory1"][..]),
            ],
        );
        assert_eq!(detect_api(&dxgi), Api::Unknown);

        // Red Dead Redemption 2's own import table (#53): a real
        // Direct3DCreate9Ex import, no dxgi.dll at all, and the FSR2 and Reflex
        // libraries for D3D12 and Vulkan beside it.
        let rdr2 = testutil::make_pe_importing_many(
            &t.path().join("RDR2.exe"),
            &[
                ("d3d9.dll", &["Direct3DCreate9Ex"][..]),
                ("nvlowlatencyvk.dll", &["NvLL_VK_Initialize"][..]),
                (
                    "ffx_fsr2_api_dx12_x64.dll",
                    &["ffxFsr2GetInterfaceDX12"][..],
                ),
                ("ffx_fsr2_api_vk_x64.dll", &["ffxFsr2GetInterfaceVK"][..]),
            ],
        );
        assert_eq!(detect_api(&rdr2), Api::Unknown);
    }

    #[test]
    fn classify_imports_reads_d3d9() {
        // Aion imports d3d9.dll (through XRenderD3D9.dll) and nothing newer;
        // before this it read as "unknown, assume DX12" and the tool installed
        // a dxgi.dll the game never loads (#16).
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(classify_imports(&s(&["d3d9.dll"])), Api::Dx9);
        // A game that also uses something newer is not a D3D9 game.
        assert_eq!(classify_imports(&s(&["d3d9.dll", "d3d11.dll"])), Api::Dx11);
        assert_eq!(classify_imports(&s(&["d3d9.dll", "d3d12.dll"])), Api::Dx12);
    }

    #[test]
    fn classify_imports_reads_vulkan() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(classify_imports(&s(&["vulkan-1.dll"])), Api::Vulkan);
        // A game offering both still takes the Direct3D path.
        assert_eq!(
            classify_imports(&s(&["vulkan-1.dll", "d3d12.dll"])),
            Api::Dx12
        );
        assert_eq!(
            classify_imports(&s(&["vulkan-1.dll", "d3d11.dll"])),
            Api::Dx11
        );
    }

    #[test]
    fn classify_imports_reads_d3d10() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            classify_imports(&s(&["d3d10_1.dll", "d3d9.dll"])),
            Api::Dx10
        );
        assert_eq!(classify_imports(&s(&["d3d10.dll"])), Api::Dx10);
        // The newer APIs still win when both are imported.
        assert_eq!(
            classify_imports(&s(&["d3d10_1.dll", "d3d11.dll"])),
            Api::Dx11
        );
        assert_eq!(
            classify_imports(&s(&["d3d10_1.dll", "d3d12.dll"])),
            Api::Dx12
        );
        assert_eq!(classify_imports(&s(&["d3d9.dll"])), Api::Dx9);
        assert_eq!(classify_imports(&s(&["kernel32.dll"])), Api::Unknown);
    }

    #[test]
    fn find_game_exes_finds_shipping_exe_under_engine_binaries() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("SatisfactoryEarlyAccess");
        let eng = d.join("Engine").join("Binaries").join("Win64");
        fs::create_dir_all(&eng).unwrap();
        make_pe(&d.join("FactoryGameEGS.exe"), PE_X64);
        let real = make_pe(&eng.join("FactoryGameEGS-Win64-Shipping.exe"), PE_X64);
        make_pe(&eng.join("CrashReportClient.exe"), PE_X64);
        let (exe, all) = resolve_target(&d).unwrap();
        assert_eq!(exe, real);
        assert!(all.contains(&d.join("FactoryGameEGS.exe")));
    }

    #[test]
    fn find_game_exes_skips_redistributables_and_setup_exes() {
        // Red Dead Redemption 2: RDR2.exe in the root, a much larger
        // Social-Club-Setup.exe under Redistributables\ (#22).
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("Red Dead Redemption 2");
        fs::create_dir_all(d.join("Redistributables").join("SocialClub")).unwrap();
        let game = make_pe(&d.join("RDR2.exe"), PE_X64);
        let big = make_pe(
            &d.join("Redistributables")
                .join("SocialClub")
                .join("Social-Club-Setup.exe"),
            PE_X64,
        );
        fs::write(&big, [b"MZ".as_slice(), &[0u8; 4_000_000]].concat()).unwrap();
        make_pe(
            &d.join("Redistributables")
                .join("SocialClub")
                .join("Social-Club-Setup.exe"),
            PE_X64,
        );
        let found = find_game_exes(&d);
        assert_eq!(found.first(), Some(&game));
        assert!(!found
            .iter()
            .any(|p| p.to_string_lossy().contains("Redistributables")));
    }

    #[test]
    fn find_game_exes_accepts_bin_launchers() {
        // Aion's launcher is aion.bin, an ordinary PE with an unusual
        // extension; before this it was invisible to the scan (#16).
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("Aion");
        fs::create_dir_all(&d).unwrap();
        let exe = d.join("aion.bin");
        make_pe(&exe, PE_X64);
        assert_eq!(find_game_exes(&d), vec![exe]);

        // A .bin that is not a PE at all is still ignored.
        let t2 = tempfile::tempdir().unwrap();
        let d2 = t2.path().join("Game");
        fs::create_dir_all(&d2).unwrap();
        fs::write(d2.join("data.bin"), b"not a PE, just data").unwrap();
        assert!(find_game_exes(&d2).is_empty());
    }

    #[test]
    fn find_game_exes_finds_exe_four_levels_down() {
        // Dying Light: The Beast keeps its exe at ph_ft\work\bin\x64 (#43);
        // two levels of search reported "no 64-bit game executable found".
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("Dying Light The Beast");
        let deep = d.join("ph_ft").join("work").join("bin").join("x64");
        fs::create_dir_all(&deep).unwrap();
        let exe = deep.join("DyingLightGame_TheBeast_x64_rwdi.exe");
        make_pe(&exe, PE_X64);
        assert_eq!(find_game_exes(&d), vec![exe]);

        // Five levels down is still out of reach, and content trees stay skipped.
        let t2 = tempfile::tempdir().unwrap();
        let d2 = t2.path().join("Game");
        let too_deep = d2.join("a").join("b").join("c").join("d").join("e");
        fs::create_dir_all(&too_deep).unwrap();
        make_pe(&too_deep.join("Game.exe"), PE_X64);
        let content = d2.join("Content").join("bin");
        fs::create_dir_all(&content).unwrap();
        make_pe(&content.join("Game.exe"), PE_X64);
        assert!(find_game_exes(&d2).is_empty());
    }

    #[test]
    fn resolve_target_launcher_file_prefers_shipping() {
        // Ghostrunner-style: root launcher + Shipping under Game\Binaries\Win64.
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("Ghostrunner");
        let bin = d.join("Ghostrunner").join("Binaries").join("Win64");
        fs::create_dir_all(&bin).unwrap();
        let launcher = make_pe(&d.join("Ghostrunner.exe"), PE_X64);
        let shipping = make_pe(&bin.join("Ghostrunner-Win64-Shipping.exe"), PE_X64);
        // Passing the launcher FILE must still resolve to Shipping.
        let (exe, all) = resolve_target(&launcher).unwrap();
        assert_eq!(exe, shipping);
        assert!(all.contains(&shipping));
        assert!(all.contains(&launcher));
    }

    #[test]
    fn find_game_exes_unreal_layout_prefers_shipping() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("SomeGame");
        let bin = d.join("SomeGame").join("Binaries").join("Win64");
        fs::create_dir_all(&bin).unwrap();
        make_pe(&d.join("SomeGame.exe"), PE_X64);
        make_pe(&bin.join("SomeGame-Win64-Shipping.exe"), PE_X64);
        make_pe(&bin.join("CrashReportClient.exe"), PE_X64);
        let c = find_game_exes(&d);
        assert_eq!(c[0], bin.join("SomeGame-Win64-Shipping.exe"));
        assert_eq!(c.len(), 2);
        assert!(resolve_target(&t.path().join("nope")).is_err());
        let empty = t.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(resolve_target(&empty).is_err());
    }

    #[test]
    fn unreal_likely_from_binaries_layout() {
        let t = tempfile::tempdir().unwrap();
        let win64 = t.path().join("MyGame").join("Binaries").join("Win64");
        fs::create_dir_all(&win64).unwrap();
        let exe = make_pe(&win64.join("MyGame-Win64-Shipping.exe"), PE_X64);
        assert!(unreal_likely(&exe, &win64));
    }

    #[test]
    fn the_games_own_log_names_an_api_the_exe_hides() {
        let unity = "Mono path[0] = 'F:/Games/Fell/Fell_Data/Managed'\nDirect3D:\n    Version:  Direct3D 11.0 [level 11.1]\n";
        assert_eq!(unity_api_in(unity), Some(Api::Dx11));
        assert_eq!(
            unity_api_in(
                "Direct3D:\n    Version:         Direct3D 12 [level 12.1]\nVulkan PSO LRU decision"
            ),
            Some(Api::Dx12)
        );
        assert_eq!(unity_api_in("nothing"), None);
        // A Direct3D 11 RHI that enumerates Direct3D 12 adapters for DLSS is not Direct3D 12.
        let ue4 = "LogD3D11RHI: D3D11 adapters:\nLogDLSSNGXVulkanRHIPreInit: GetSelectedDynamicRHIModuleName = D3D11RHI\nLogD3D12RHI: Found D3D12 adapter 0: X";
        assert_eq!(unreal_api_in(ue4), Some(Api::Dx11));
        let ue5 = "LogRHI: Using Default RHI: D3D12\nLogRHI: Loading RHI module D3D12RHI\nLogRHI: Loading RHI module D3D11RHI\n";
        assert_eq!(unreal_api_in(ue5), Some(Api::Dx11));
        assert_eq!(
            unreal_api_in("LogRHI: Using Default RHI: D3D12\n"),
            Some(Api::Dx12)
        );

        let t = tempfile::tempdir().unwrap();
        let game = t.path().join("Games").join("Fell");
        fs::create_dir_all(game.join("Fell_Data")).unwrap();
        let ll = t.path().join("LocalLow");
        let prod = ll.join("Studio").join("Fell");
        fs::create_dir_all(&prod).unwrap();
        let other = ll.join("Studio").join("Other");
        fs::create_dir_all(&other).unwrap();
        let line = format!(
            "Mono path[0] = '{}/Fell_Data/Managed'\nDirect3D:\n    Version:  Direct3D 11.0 [level 11.1]\n",
            game.to_string_lossy().replace('\\', "/")
        );
        fs::write(prod.join("Player.log"), line).unwrap();
        fs::write(
            other.join("Player.log"),
            "Mono path[0] = 'Z:/elsewhere/Other_Data/Managed'\nDirect3D:\n    Version:  Direct3D 12 [level 12.1]\n",
        )
        .unwrap();
        assert_eq!(unity_logged_api(&game, &ll), Some(Api::Dx11));
        assert_eq!(
            unity_logged_api(&t.path().join("Games").join("Else"), &ll),
            None
        );

        let bin = t
            .path()
            .join("Steam")
            .join("Proj")
            .join("Binaries")
            .join("Win64");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("Proj-Win64-Shipping.exe");
        let local = t.path().join("Local");
        let logs = local.join("Proj").join("Saved").join("Logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join("Proj.log"),
            format!(
                "LogInit: Base Directory: {}/\nLogRHI: Loading RHI module D3D12RHI\n",
                bin.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        assert_eq!(unreal_logged_api(&exe, &local), Some(Api::Dx12));
        // The same project installed somewhere else is not this one.
        let elsewhere = t
            .path()
            .join("Other")
            .join("Proj")
            .join("Binaries")
            .join("Win64");
        fs::create_dir_all(&elsewhere).unwrap();
        assert_eq!(
            unreal_logged_api(&elsewhere.join("Proj-Win64-Shipping.exe"), &local),
            None
        );
    }

    #[test]
    fn an_imported_renderer_is_required() {
        let dir = tempfile::tempdir().unwrap();
        let exe = make_pe_with_imports(&dir.path().join("test.exe"), PE_X64, &["d3d12.dll"]);
        assert_eq!(detect_api(&exe), Api::Dx12);
        make_pe(&dir.path().join("nvngx_dlssg.dll"), PE_X64);
        assert!(dlss_dirs(dir.path()).is_empty());
        make_pe(&dir.path().join(DLSS_DLL), PE_X64);
        assert_eq!(dlss_dirs(dir.path()), [dir.path()]);
        fs::write(dir.path().join(DLSS_MARKER), b"1").unwrap();
        assert!(dlss_dirs(dir.path()).is_empty());
    }

    #[test]
    fn last_run_can_resolve_a_dx11_import() {
        let dir = tempfile::tempdir().unwrap();
        let exe = make_pe_with_imports(&dir.path().join("game.exe"), PE_X64, &["d3d11.dll"]);
        assert_eq!(detect_api(&exe), Api::Dx11);
        let write_log = |name: &Path| {
            fs::write(
                dir.path().join("ReShade.log"),
                format!(
                    "ReShade into '{}'\nRedirecting ID3D12Device::CreateCommandQueue(...",
                    name.display()
                ),
            )
            .unwrap();
        };
        write_log(Path::new("other.exe"));
        assert_eq!(detect_api(&exe), Api::Dx11);
        write_log(&exe);
        assert_eq!(detect_api(&exe), Api::Dx12);
    }

    #[test]
    fn nested_dlss_and_helper() {
        let t = tempfile::tempdir().unwrap();
        let dll = t
            .path()
            .join("Engine/Plugins/Runtime/NVIDIA/DLSS/Binaries/ThirdParty/Win64");
        let bin = t.path().join("Game/Binaries/Win64");
        fs::create_dir_all(&dll).unwrap();
        fs::create_dir_all(&bin).unwrap();
        make_pe(&dll.join(DLSS_DLL), PE_X64);
        make_pe(&bin.join(HELPER), PE_X64);
        assert!(find_game_exes(&bin).is_empty());
        assert_eq!(dlss_dirs(&bin), vec![dll]);
    }
}
