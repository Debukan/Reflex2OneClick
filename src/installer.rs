//! Install only verified components. The manifest tracks files created by this application.
use crate::game::{self, GameStatus, ADDON, HELPER, LATEWARP, MANIFEST, MFG, RESHADE_PROXY};
use crate::i18n::{language, Language};
use crate::net::{self, sha256_file, Progress};
use crate::releases::{Backend, Release, MFG_SHA};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

mod recovery;
pub(crate) use recovery::{pending, recover};

const NVIDIA_URL: &str =
    "https://github.com/skuza-oss/vodka-runtimes/releases/download/latewarp-310.7/nvngx_latewarp.dll";
const RESHADE_URL: &str = "https://reshade.me/downloads/ReShade_Setup_6.8.0_Addon.exe";
const SETUP_SHA: &str = "afe4c8f13048306307983b8b3d41d5bf00a86820440b0e57dea10950e1176445";
const LATEWARP_SHA: &str = "4cd075c1602458f731480db39c8c84965fb15c36e77c5ecc3304a6c199a893d2";
const ADDON_SHA: &str = "022d7122d6952c41d7e1ea4cc1dd07680daa752fd9d69e34d9d5408f54919bc1";
pub(crate) const WRITING_FILES: u8 = 88;

const COMPONENTS: [(&str, &str); 5] = [
    (LATEWARP, LATEWARP_SHA),
    (
        HELPER,
        "04aa974975d4f8fc626f61fc891f29ed3ec872191de8acf71f38eed45df1caef",
    ),
    (ADDON, ADDON_SHA),
    (MFG, MFG_SHA),
    (
        RESHADE_PROXY,
        "0cee63f9c9f13f3ac909c5b4903f4dbb4b719a7ab3b4f13b0deaf83c814b94f7",
    ),
];

fn is_addon_file(name: &str) -> bool {
    matches!(name, ADDON | HELPER | MFG)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Manifest {
    dlss_dir: PathBuf,
    owned: Vec<String>,
    #[serde(default)]
    release: Option<Release>,
    // Switching mods saves the other release in previous. Only an in-place update sets rollback.
    #[serde(default)]
    previous: Option<Release>,
    #[serde(default)]
    rollback: Option<Release>,
    #[serde(default)]
    hashes: BTreeMap<String, String>,
}

pub(crate) fn read_manifest(dir: &Path) -> Result<Manifest> {
    let file = dir.join(MANIFEST);
    if !file.try_exists()? {
        return Ok(Manifest::default());
    }
    ensure!(!file.is_symlink(), "Unexpected link at {}", file.display());
    serde_json::from_slice(&fs::read(&file)?).context("Unreadable Reflex2OneClick manifest")
}

pub fn backend(st: &GameStatus) -> Backend {
    st.manifest.backend(st.addon, st.mfg)
}

#[cfg(frameview_sdk)]
pub fn installed_version(dir: &Path, b: Backend) -> Option<String> {
    let (name, other) = match b {
        Backend::Warp => (ADDON, MFG),
        Backend::Mfg => (MFG, ADDON),
    };
    if dir.join(other).is_file() {
        return None;
    }
    let hash = sha256_file(&dir.join(name)).ok()?;
    if let Ok(m) = read_manifest(dir) {
        // Warp release digests cover the ZIP. Compare the installed DLL to the manifest.
        if let Some(r) = m.release.filter(|r| r.backend == b && r.validate().is_ok()) {
            if m.hashes.get(name) == Some(&hash) {
                return Some(r.tag);
            }
        }
    }
    COMPONENTS
        .iter()
        .any(|&(n, h)| n == name && h == hash)
        .then(|| b.pinned().tag)
}

impl Manifest {
    pub(crate) fn tracks_mod(&self) -> bool {
        self.owns(ADDON)
            || self.owns(HELPER)
            || self.owns(MFG)
            || self.owns(LATEWARP)
            || self.release.is_some()
    }

    pub fn backend(&self, addon: bool, mfg: bool) -> Backend {
        if mfg {
            Backend::Mfg
        } else if addon {
            Backend::Warp
        } else {
            self.release.as_ref().map(|r| r.backend).unwrap_or_default()
        }
    }

    pub fn current(&self, b: Backend) -> Release {
        self.release
            .iter()
            .chain(&self.previous)
            .find(|r| r.backend == b)
            .cloned()
            .unwrap_or_else(|| b.pinned())
    }

    pub fn rollback_available(&self, b: Backend) -> Option<&Release> {
        let active = self.release.as_ref()?;
        self.rollback
            .as_ref()
            .filter(|r| r.backend == b && active.newer_than(r) && r.validate().is_ok())
    }

    pub fn saved_dir(&self) -> Option<&Path> {
        (!self.owned.is_empty()).then_some(self.dlss_dir.as_path())
    }

    fn owns(&self, name: &str) -> bool {
        self.owned.iter().any(|n| n == name)
    }
    fn runtime_dir<'a>(&'a self, dir: &'a Path) -> &'a Path {
        if self
            .release
            .as_ref()
            .is_some_and(|r| r.backend == Backend::Mfg)
        {
            dir
        } else {
            &self.dlss_dir
        }
    }
    fn expected<'a>(&'a self, name: &str, fallback: &'a str) -> &'a str {
        self.hashes
            .get(name)
            .map(String::as_str)
            .unwrap_or(fallback)
    }
}

#[cfg(test)]
fn save_manifest(dir: &Path, m: &Manifest) -> Result<()> {
    fs::write(dir.join(MANIFEST), serde_json::to_vec_pretty(m)?)?;
    Ok(())
}

pub(crate) fn lock() -> Result<fs::File> {
    acquire_lock(
        &net::cache_dir().join("install.lock"),
        "Another installation is running",
    )
}

pub(crate) fn gui_lock() -> Result<fs::File> {
    acquire_lock(
        &crate::data_dir().join("gui.lock"),
        "Reflex2OneClick is already running. Приложение уже запущено.",
    )
}

fn acquire_lock(path: &Path, busy: &str) -> Result<fs::File> {
    let dir = path.parent().context("Missing lock directory")?;
    fs::create_dir_all(dir)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    f.try_lock().with_context(|| busy.to_owned())?;
    Ok(f)
}

fn verify(path: &Path, sha: &str) -> Result<()> {
    ensure!(
        sha256_file(path)? == sha,
        "SHA-256 mismatch for {}. Expected {sha}.",
        path.display()
    );
    Ok(())
}

fn fetch(
    url: &str,
    sha: &str,
    dest: &Path,
    label: &str,
    lang: Language,
    progress: Progress,
) -> Result<()> {
    let cache = net::cache_path(url).context("Invalid component URL")?;
    if cache.is_file() && verify(&cache, sha).is_ok() {
        fs::copy(&cache, dest).with_context(|| format!("Cannot copy cached {label}"))?;
        verify(dest, sha)?;
        progress(
            100,
            &format!("{label} ({})", language(lang)("cached", "из кеша")),
        );
        return Ok(());
    }
    if url == RESHADE_URL {
        // Reuse a verified add-on setup already cached by DLSS5oneclick.
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let existing = PathBuf::from(local)
                .join("dlss5oneclick/downloads")
                .join(cache.file_name().unwrap());
            if verify(&existing, sha).is_ok() {
                fs::copy(existing, dest)?;
                return verify(dest, sha);
            }
        }
    }
    net::download(&net::client()?, url, dest, label, sha, progress).with_context(|| {
        format!("No verified cached copy of {label}. Check the connection and retry.")
    })
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(skip)]
    pub backend: Option<Backend>,
    #[serde(skip)]
    pub release: Option<Release>,
    #[serde(skip)]
    pub rollback: bool,
    #[serde(alias = "russian", deserialize_with = "crate::i18n::read_language")]
    pub language: Language,
    pub profiles: BTreeMap<String, BTreeMap<String, i32>>,
    pub compatibility: BTreeMap<String, String>,
    pub runtime: Option<PathBuf>,
    pub sort_newest: bool,
    pub in_game: bool,
    pub latency: u8,
}

fn prepare(
    work: &Path,
    missing: &[&str],
    release: &Release,
    settings: &Settings,
    progress: Progress,
) -> Result<()> {
    let checking = language(settings.language)("Checking", "Проверка");
    if missing.contains(&LATEWARP) {
        progress(5, &format!("{checking} NVIDIA Latewarp 310.7"));
        let p = work.join(LATEWARP);
        if let Some(runtime) = &settings.runtime {
            fs::copy(runtime, &p).with_context(|| format!("Cannot read {}", runtime.display()))?;
            verify(&p, LATEWARP_SHA)?;
        } else {
            fetch(
                NVIDIA_URL,
                LATEWARP_SHA,
                &p,
                "NVIDIA Latewarp",
                settings.language,
                &|n, s| progress(5 + n / 5, s),
            )?;
        }
    }
    if missing.contains(&ADDON) || missing.contains(&HELPER) {
        progress(26, &format!("{checking} Reflex2Warp {}", release.tag));
        let archive = work.join("warp.zip");
        fetch(
            &release.url(),
            &release.sha,
            &archive,
            "Reflex2Warp",
            settings.language,
            &|n, s| progress(26 + n / 4, s),
        )?;
        let mut zip = zip::ZipArchive::new(fs::File::open(archive)?)?;
        for name in [HELPER, ADDON] {
            net::extract_member(&mut zip, name, &work.join(name))?;
        }
    }
    if missing.contains(&MFG) {
        progress(26, &format!("{checking} MFG Unlock {}", release.tag));
        fetch(
            &release.url(),
            &release.sha,
            &work.join(MFG),
            "MFG Unlock",
            settings.language,
            &|n, s| progress(26 + n / 4, s),
        )?;
    }
    if missing.contains(&RESHADE_PROXY) {
        progress(52, &format!("{checking} ReShade 6.8.0 Add-on"));
        let setup = work.join("ReShade_Setup_6.8.0_Addon.exe");
        fetch(
            RESHADE_URL,
            SETUP_SHA,
            &setup,
            "ReShade",
            settings.language,
            &|n, s| progress(52 + n / 3, s),
        )?;
        let mut zip = zip::ZipArchive::new(fs::File::open(setup)?)?;
        net::extract_member(&mut zip, "ReShade64.dll", &work.join(RESHADE_PROXY))?;
    }
    for (name, sha) in COMPONENTS {
        if missing.contains(&name) {
            let path = work.join(name);
            if is_addon_file(name) {
                ensure!(game::exe_bitness(&path)? == 64, "Expected 64-bit {name}");
                // For newer Warp releases we know the ZIP digest but lack hashes for its contents.
                if release == &release.backend.pinned() {
                    verify(&path, sha)?;
                }
            } else {
                verify(&path, sha)?;
            }
        }
    }
    Ok(())
}

fn component_path(dir: &Path, dlss: &Path, name: &str) -> PathBuf {
    if name == LATEWARP {
        dlss.join(name)
    } else {
        dir.join(name)
    }
}

// Windows denies write access to mapped executables. No bytes are written.
pub fn check_closed(exe: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        let result = fs::OpenOptions::new().write(true).open(exe);
        if let Err(e) = result {
            if !fs::metadata(exe)?.permissions().readonly() || e.raw_os_error() != Some(5) {
                return Err(e).context("Close the game before changing files. Check folder permissions if the game is closed.");
            }
        }
    }
    Ok(())
}

pub fn install(st: &GameStatus, settings: &Settings, progress: Progress) -> Result<String> {
    let _lock = lock()?;
    check_closed(&st.exe)?;
    let fresh = game::inspect_with(
        &st.exe,
        st.dlss.as_deref(),
        st.api == game::Api::Unknown && st.problems.is_empty(),
    )?;
    ensure!(fresh.problems.is_empty(), "{}", fresh.problems.join("\n"));
    let dir = fresh.game_dir();
    let dlss = fresh.dlss.as_deref().context("Select a DLSS folder")?;
    ensure!(
        fresh.dlss == st.dlss,
        "DLSS location changed. Reopen Setup."
    );
    let manifest_hash = recovery::digest(&dir.join(MANIFEST))?;
    let mut m = read_manifest(dir)?;
    if !m.owned.is_empty() && m.dlss_dir != dlss {
        bail!("Remove the previous installation before switching DLSS folders.");
    }
    m.dlss_dir = dlss.to_owned();
    let chosen = settings.backend.unwrap_or_else(|| backend(&fresh));
    let installed = m.current(chosen);
    let release = if settings.rollback {
        m.rollback_available(chosen)
            .context("No previous version for this mod")?
            .clone()
    } else {
        settings
            .release
            .clone()
            .unwrap_or_else(|| installed.clone())
    };
    release.validate()?;
    ensure!(
        release.backend == chosen
            && (settings.rollback || release == installed || release.newer_than(&installed)),
        "The selected release cannot replace this installation."
    );
    let runtime_dir = if chosen == Backend::Mfg { dir } else { dlss };
    let mut plan = recovery::Plan::default();
    let mut missing = Vec::new();
    // An older installation may pair disabled Warp files with a manually installed MFG Unlock.
    // Preserve that exact layout by moving the verified manual file aside during the switch.
    let trial = m.release.is_none()
        && m.owns(ADDON)
        && m.owns(HELPER)
        && !fresh.addon
        && fresh.mfg
        && !m.owns(MFG)
        && verify(&dir.join("reflex2warp.addon64.off"), ADDON_SHA).is_ok();
    let parked = dir.join("renodx-mfgunlock.addon64.off");
    if trial {
        verify(&dir.join(MFG), MFG_SHA)?;
        ensure!(
            !parked.try_exists()?,
            "Cannot park MFG Unlock: {} already exists",
            parked.display()
        );
    }
    for (name, sha) in COMPONENTS {
        let needed = match name {
            MFG => chosen == Backend::Mfg,
            ADDON | HELPER => chosen == Backend::Warp,
            _ => true,
        };
        let file = component_path(dir, m.runtime_dir(dir), name);
        let target = component_path(dir, runtime_dir, name);
        let replace = is_addon_file(name) && installed != release;
        if trial && name == MFG {
            if needed {
                missing.push(MFG);
            }
            continue;
        }
        if m.owns(name) {
            if file.try_exists()? {
                if name == RESHADE_PROXY && fresh.reshade {
                    continue;
                }
                verify(&file, m.expected(name, sha)).with_context(|| {
                    format!("{name} changed outside Reflex2OneClick. Check it before switching.")
                })?;
                if !needed || replace || file != target {
                    plan.remove(file.clone(), m.expected(name, sha));
                } else {
                    continue;
                }
            }
            m.owned.retain(|n| n != name);
            m.hashes.remove(name);
        }
        if !needed {
            ensure!(
                name == HELPER || !file.try_exists()? || plan.removes(&file),
                "External {name} is active. Disable it before switching."
            );
            continue;
        }
        if target.try_exists()? && !plan.removes(&target) {
            if name == RESHADE_PROXY && fresh.reshade {
                continue;
            }
            ensure!(
                !is_addon_file(name) || release == chosen.pinned(),
                "Cannot update external {name}."
            );
            verify(&target, sha).with_context(|| {
                format!("Existing {name} differs from the supported version. Check it before installing.")
            })?;
        } else {
            missing.push(name);
        }
    }
    let work = tempfile::tempdir()?;
    prepare(work.path(), &missing, &release, settings, progress)?;
    // The game may have started during the download.
    check_closed(&st.exe)?;
    if settings.rollback {
        m.rollback = None;
    } else if release.newer_than(&installed)
        && chosen == backend(&fresh)
        && (fresh.addon || fresh.mfg)
    {
        m.rollback = Some(installed);
    }
    if m.release.as_ref().is_some_and(|r| r.backend != chosen) {
        m.previous = m.release.take();
    }
    m.release = Some(release.clone());
    let l = language(settings.language);
    progress(
        WRITING_FILES,
        l("Installing verified files", "Установка проверенных файлов"),
    );
    if trial {
        let hash = Backend::Mfg.pinned().sha;
        fs::copy(dir.join(MFG), work.path().join(parked.file_name().unwrap()))?;
        plan.remove(dir.join(MFG), &hash);
        plan.put(parked, hash);
    }
    for name in missing {
        let target = component_path(dir, runtime_dir, name);
        let hash = sha256_file(&work.path().join(name))?;
        if is_addon_file(name) {
            m.hashes.insert(name.into(), hash.clone());
        }
        plan.put(target, hash);
        m.owned.push(name.to_owned());
    }
    let ini = dir.join(chosen.ini());
    if !ini.try_exists()? {
        let defaults = match chosen {
            Backend::Mfg => Some("[FrameWarp]\r\nEnabled=1\r\nKeepHud=1\r\n".to_owned()),
            Backend::Warp if !fresh.addon && (settings.in_game || settings.latency > 0) => {
                let legacy = fs::read_to_string(dir.join("ReShade.ini")).is_ok_and(|text| {
                    text.lines()
                        .any(|line| line.trim().eq_ignore_ascii_case("[Reflex2Warp]"))
                });
                (!legacy).then(|| {
                    format!(
                        "[Reflex2Warp]\r\nPresentMode={}\r\nLatencyReduction={:.2}\r\n",
                        u8::from(!settings.in_game),
                        settings.latency.min(100) as f32 / 100.0
                    )
                })
            }
            _ => None,
        };
        if let Some(text) = defaults {
            let path = work.path().join(chosen.ini());
            fs::write(&path, text)?;
            plan.put(ini, sha256_file(&path)?);
        }
    }
    plan.commit(&fresh, work.path(), &m, manifest_hash)?;
    progress(100, l("Installed", "Установлено"));
    Ok(format!(
        "{} {} {}. {} {}: {}",
        chosen.label(),
        release.tag,
        l("verified", "проверен"),
        if chosen == Backend::Mfg {
            l(
                "Check Latency → Frame Warp in MFG Unlock. Existing settings are preserved.",
                "Проверь Latency → Frame Warp в MFG Unlock. Настройки сохранены.",
            )
        } else {
            l("F8 toggles Frame Warp.", "F8 переключает Frame Warp.")
        },
        l("DLSS folder", "Папка DLSS"),
        dlss.display()
    ))
}

fn shared_reshade(dir: &Path, m: &Manifest) -> Result<bool> {
    for item in fs::read_dir(dir)? {
        let name = item?.file_name().to_string_lossy().to_ascii_lowercase();
        if (name.ends_with(".addon64") || name.ends_with(".addon32")) && !m.owned.contains(&name) {
            return Ok(true);
        }
    }
    Ok(dir.join("reshade-shaders").is_dir())
}

pub fn manual_files(st: &GameStatus) -> Result<Vec<&'static str>> {
    let m = read_manifest(st.game_dir())?;
    let mut names = Vec::new();
    for (name, sha) in COMPONENTS {
        if !is_addon_file(name)
            || m.owns(name)
            || (name == HELPER && !st.game_dir().join(ADDON).is_file())
        {
            continue;
        }
        let file = st.game_dir().join(name);
        if file.try_exists()? {
            ensure!(
                !file.is_symlink() && file.is_file(),
                "Unexpected file type for {name}"
            );
            verify(&file, sha).with_context(|| {
                format!("Unknown manual build of {name}. No files were removed.")
            })?;
            names.push(name);
        }
    }
    Ok(names)
}

pub fn uninstall(st: &GameStatus, all: bool, approved: &[&str]) -> Result<String> {
    let _lock = lock()?;
    check_closed(&st.exe)?;
    let fresh = game::inspect(&st.exe)?;
    let st = &fresh;
    let dir = st.game_dir();
    ensure!(
        !pending(dir),
        "Recover the interrupted operation in Setup first."
    );
    let manifest_hash = recovery::digest(&dir.join(MANIFEST))?;
    let mut m = read_manifest(dir)?;
    // Recheck any manual removal against the list shown before we acquired the lock.
    let external = manual_files(st)?;
    let manual = !approved.is_empty();
    if manual {
        ensure!(
            external == approved,
            "The add-ons changed. Review the removal again."
        );
        for &name in &external {
            m.owned.push(name.to_owned());
        }
    }
    ensure!(!m.owned.is_empty(), "No managed installation here.");
    ensure!(manual || external.is_empty() || !m.owns(LATEWARP),
        "External Frame Warp add-on uses the runtime. Disable it or switch to the managed add-on first.");
    let keep_proxy = !all || shared_reshade(dir, &m)?;
    let mut plan = recovery::Plan::default();
    for (name, sha) in COMPONENTS {
        if !m.owns(name) || (name == RESHADE_PROXY && keep_proxy) {
            continue;
        }
        if name == LATEWARP && m.runtime_dir(dir) != dir {
            ensure!(
                m.dlss_dir == dir || st.dlss_dirs.contains(&m.dlss_dir),
                "Could not confirm the original DLSS folder. Restore the game's DLSS files before removal."
            );
        }
        let file = component_path(dir, m.runtime_dir(dir), name);
        if file.try_exists()? {
            ensure!(!file.is_symlink(), "Unexpected link at {}", file.display());
            let expected = if external.contains(&name) {
                sha
            } else {
                m.expected(name, sha)
            };
            verify(&file, expected)
                .with_context(|| format!("{name} was changed externally. Removal stopped."))?;
            plan.remove(file, expected);
        }
    }
    m.owned.retain(|n| n == RESHADE_PROXY && keep_proxy);
    m.hashes.clear();
    m.release = None;
    m.previous = None;
    m.rollback = None;
    let backup = crate::data_dir().join("manual-backups");
    if manual {
        fs::create_dir_all(&backup)?;
        for name in &external {
            let source = dir.join(name);
            let hash = sha256_file(&source)?;
            let target = backup.join(format!("{hash}-{name}.bak"));
            if !target.try_exists()? {
                let mut temp = NamedTempFile::new_in(&backup)?;
                std::io::copy(&mut fs::File::open(source)?, &mut temp)?;
                temp.persist_noclobber(&target)?;
            }
            verify(&target, &hash)?;
        }
    }
    let work = tempfile::tempdir()?;
    plan.commit(st, work.path(), &m, manifest_hash)?;
    if manual {
        return Ok(format!(
            "Removed verified add-ons. Settings kept. Manual backups: {}",
            backup.display()
        ));
    }
    Ok(if m.owned.is_empty() {
        "Removed managed components. Game settings kept."
    } else {
        "Frame Warp removed. ReShade kept."
    }
    .into())
}

pub fn diagnose(st: &GameStatus) -> String {
    let dir = st.game_dir();
    let mut lines = vec![
        format!("Game: {}", st.exe.display()),
        format!(
            "{}-bit / {} / {} / driver {}",
            st.bitness,
            st.api.label(),
            st.gpu
                .as_ref()
                .map(|(g, _)| g.name.as_str())
                .unwrap_or("GPU unknown"),
            crate::gpu::nvidia_driver().unwrap_or_default()
        ),
    ];
    if let Some(layer) = crate::library::compat_layer(&st.exe) {
        lines.push(format!("Windows compatibility flags: {layer}"));
    }
    lines.extend(st.problems.iter().cloned());
    for path in &st.dlss_dirs {
        lines.push(format!("DLSS folder: {}", path.display()));
    }
    let b = backend(st);
    let manifest = read_manifest(dir).unwrap_or_else(|e| {
        lines.push(format!("Manifest: {e:#}"));
        Manifest::default()
    });
    if let Some(r) = &manifest.release {
        lines.push(format!("Managed release: {} {}", r.backend.label(), r.tag));
    }
    if st.mfg {
        lines.push("MFG Unlock: Latency → Frame Warp. Restart after changing the switch.".into());
    }
    if st.addon || st.mfg {
        match crate::profile::Profile::read_settings(&st.exe, b) {
            Ok(profile) => lines.push(format!(
                "{}: Frame Warp setting {}",
                b.ini(),
                match profile.enabled_setting() {
                    Some(true) => "on",
                    Some(false) => "off",
                    None => "not specified",
                }
            )),
            Err(e) => lines.push(format!("Check {}: {e:#}", b.ini())),
        }
    }
    for (name, sha) in COMPONENTS {
        if (b == Backend::Mfg && matches!(name, ADDON | HELPER) && !st.addon)
            || (b == Backend::Warp && name == MFG)
        {
            continue;
        }
        if name == LATEWARP && b == Backend::Warp && st.dlss.is_none() {
            continue;
        }
        let file = component_path(
            dir,
            if b == Backend::Mfg {
                dir
            } else {
                st.dlss.as_deref().unwrap_or(dir)
            },
            name,
        );
        let status = if !file.exists() {
            "missing"
        } else if verify(&file, manifest.expected(name, sha)).is_ok() {
            "verified"
        } else {
            "different build or unreadable"
        };
        lines.push(format!("{name}: {status}"));
    }
    if let Ok(log) = crate::profile::log_tail(&dir.join("ReShade.log")) {
        let report = crate::warp_log::parse(&log);
        if let Some(recorded) = report.backend {
            lines.push(format!(
                "ReShade.log: {} activity recorded",
                recorded.label()
            ));
            if recorded != b || !(st.addon || st.mfg) {
                lines.push(
                    "Log does not match the installed add-on. Launch the game and check again."
                        .into(),
                );
            }
            lines.push(report.generation_label(Language::English));
            lines.push(report.evidence(Language::English));
            if report.hud_warning {
                lines
                    .push("HUD separation issues recorded. Check the minimap during turns.".into());
            }
        } else {
            lines.push("No supported add-on activity in the latest log entries.".into());
        }
        let mut recent = log
            .lines()
            .rev()
            .filter(|l| {
                let lower = l.to_ascii_lowercase();
                lower.contains("reflex2warp")
                    || lower.contains("mfg unlock")
                    || lower.contains("latewarp")
                    || lower.contains("frame warp")
            })
            .take(12)
            .collect::<Vec<_>>();
        recent.reverse();
        lines.extend(recent.into_iter().map(String::from));
    } else {
        lines.push(
            "ReShade.log missing or unreadable. Launch the game to collect runtime diagnostics."
                .into(),
        );
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(frameview_sdk)]
    #[test]
    fn installed_version_checks_the_actual_addon() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join(ADDON);
        fs::write(&path, "mock addon").unwrap();
        let mut m = Manifest {
            owned: vec![ADDON.into()],
            release: Some(Backend::Warp.pinned()),
            ..Default::default()
        };
        m.hashes.insert(ADDON.into(), sha256_file(&path).unwrap());
        save_manifest(dir, &m).unwrap();
        assert_eq!(
            installed_version(dir, Backend::Warp),
            Some(Backend::Warp.pinned().tag)
        );
        fs::write(&path, "changed").unwrap();
        assert_eq!(installed_version(dir, Backend::Warp), None);
    }

    #[test]
    fn missing_mfg_addon_keeps_the_runtime_visible_for_repair() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let dlss_dir = dir.join("plugins");
        fs::create_dir(&dlss_dir).unwrap();
        game::testutil::make_pe(&dlss_dir.join(game::DLSS_DLL), game::PE_X64);
        let exe = game::testutil::make_pe(&dir.join("demo.exe"), game::PE_X64);
        fs::write(dir.join(LATEWARP), []).unwrap();
        let m = Manifest {
            dlss_dir,
            owned: vec![MFG.into(), LATEWARP.into()],
            release: Some(Backend::Mfg.pinned()),
            ..Default::default()
        };
        save_manifest(dir, &m).unwrap();
        let st = game::inspect(&exe).unwrap();
        assert_eq!(backend(&st), Backend::Mfg);
        assert!(st.latewarp && st.managed_mod() && !st.complete());
        fs::remove_file(dir.join(LATEWARP)).unwrap();
        let empty = game::inspect(&exe).unwrap();
        assert!(empty.managed_mod() && !empty.complete());
        assert_eq!(backend(&empty), Backend::Mfg);
    }

    #[test]
    fn a_second_window_must_wait_for_the_first_to_release_its_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("gui.lock");
        let first = acquire_lock(&path, "busy").unwrap();
        assert!(acquire_lock(&path, "busy").is_err());
        drop(first);
        assert!(acquire_lock(&path, "busy").is_ok());
    }

    #[test]
    fn rollback_and_switch_use_different_releases() {
        let mut m = Manifest::default();
        for b in [Backend::Warp, Backend::Mfg] {
            assert_eq!(m.current(b), b.pinned());
            assert!(m.rollback_available(b).is_none());
        }
        let mut active = Backend::Mfg.pinned();
        active.tag = "1.14.0".into();
        let mut previous = Backend::Warp.pinned();
        previous.tag = "v0.8.0".into();
        let old = Backend::Mfg.pinned();
        m.release = Some(active.clone());
        m.previous = Some(previous.clone());
        m.rollback = Some(old.clone());
        assert_eq!(m.current(Backend::Warp), previous);
        assert_eq!(m.current(Backend::Mfg), active);
        assert_eq!(m.rollback_available(Backend::Mfg), Some(&old));
        assert!(m.rollback_available(Backend::Warp).is_none());
        m.rollback = Some(active);
        assert!(m.rollback_available(Backend::Mfg).is_none());
    }
}
