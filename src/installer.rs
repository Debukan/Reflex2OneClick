//! Install only verified components. The manifest tracks files created by this application.
use crate::game::{self, GameStatus, ADDON, HELPER, LATEWARP, MANIFEST, MFG, RESHADE_PROXY};
use crate::net::{self, sha256_file, Progress};
use crate::releases::{Backend, Release};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

const NVIDIA_URL: &str =
    "https://github.com/skuza-oss/vodka-runtimes/releases/download/latewarp-310.7/nvngx_latewarp.dll";
const RESHADE_URL: &str = "https://reshade.me/downloads/ReShade_Setup_6.8.0_Addon.exe";
const SETUP_SHA: &str = "afe4c8f13048306307983b8b3d41d5bf00a86820440b0e57dea10950e1176445";
const COMPONENTS: [(&str, &str); 5] = [
    (
        LATEWARP,
        "4cd075c1602458f731480db39c8c84965fb15c36e77c5ecc3304a6c199a893d2",
    ),
    (
        HELPER,
        "04aa974975d4f8fc626f61fc891f29ed3ec872191de8acf71f38eed45df1caef",
    ),
    (
        ADDON,
        "022d7122d6952c41d7e1ea4cc1dd07680daa752fd9d69e34d9d5408f54919bc1",
    ),
    (
        MFG,
        "2495b4079892217435fad32ca70e9d86ece1fb158e8d396e30cbafe8994177dd",
    ),
    (
        RESHADE_PROXY,
        "0cee63f9c9f13f3ac909c5b4903f4dbb4b719a7ab3b4f13b0deaf83c814b94f7",
    ),
];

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

impl Manifest {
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

fn save_manifest(dir: &Path, m: &Manifest) -> Result<()> {
    let path = dir.join(MANIFEST);
    if m.owned.is_empty() {
        if path.try_exists()? {
            fs::remove_file(path)?;
        }
    } else {
        let mut file = NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut file, m)?;
        file.flush()?;
        file.persist(path)?;
    }
    Ok(())
}

pub(crate) fn lock() -> Result<fs::File> {
    let dir = net::cache_dir();
    fs::create_dir_all(&dir)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("install.lock"))?;
    f.try_lock().context("Another installation is running")?;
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

fn fetch(url: &str, sha: &str, dest: &Path, label: &str, progress: Progress) -> Result<()> {
    let cache = net::cache_path(url).context("Invalid component URL")?;
    if cache.exists() && verify(&cache, sha).is_err() {
        fs::remove_file(&cache)?;
    }
    if url == RESHADE_URL && !cache.exists() {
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
    net::download(&net::client()?, url, dest, label, progress)?;
    verify(dest, sha)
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
    pub russian: bool,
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
    if missing.contains(&LATEWARP) {
        progress(5, "Checking NVIDIA Latewarp 310.7");
        let p = work.join(LATEWARP);
        if let Some(runtime) = &settings.runtime {
            fs::copy(runtime, &p).with_context(|| format!("Cannot read {}", runtime.display()))?;
            verify(&p, COMPONENTS[0].1)?;
        } else {
            fetch(
                NVIDIA_URL,
                COMPONENTS[0].1,
                &p,
                "NVIDIA Latewarp",
                &|n, s| progress(5 + n / 5, s),
            )?;
        }
    }
    if missing.contains(&ADDON) || missing.contains(&HELPER) {
        progress(26, &format!("Checking Reflex2Warp {}", release.tag));
        let archive = work.join("warp.zip");
        fetch(
            &release.url(),
            &release.sha,
            &archive,
            "Reflex2Warp",
            &|n, s| progress(26 + n / 4, s),
        )?;
        let mut zip = zip::ZipArchive::new(fs::File::open(archive)?)?;
        for name in [HELPER, ADDON] {
            net::extract_member(&mut zip, name, &work.join(name))?;
        }
    }
    if missing.contains(&MFG) {
        progress(26, &format!("Checking MFG Unlock {}", release.tag));
        fetch(
            &release.url(),
            &release.sha,
            &work.join(MFG),
            "MFG Unlock",
            &|n, s| progress(26 + n / 4, s),
        )?;
    }
    if missing.contains(&RESHADE_PROXY) {
        progress(52, "Checking ReShade 6.8.0 Add-on");
        let setup = work.join("ReShade_Setup_6.8.0_Addon.exe");
        fetch(RESHADE_URL, SETUP_SHA, &setup, "ReShade", &|n, s| {
            progress(52 + n / 3, s)
        })?;
        let mut zip = zip::ZipArchive::new(fs::File::open(setup)?)?;
        net::extract_member(&mut zip, "ReShade64.dll", &work.join(RESHADE_PROXY))?;
    }
    for (name, sha) in COMPONENTS {
        if missing.contains(&name) {
            let path = work.join(name);
            if matches!(name, ADDON | HELPER | MFG) {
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
    let mut old = Vec::new();
    let mut missing = Vec::new();
    // An older installation may pair disabled Warp files with a manually installed MFG Unlock.
    // Preserve that exact layout by moving the verified manual file aside during the switch.
    let trial = m.release.is_none()
        && m.owns(ADDON)
        && m.owns(HELPER)
        && !fresh.addon
        && fresh.mfg
        && !m.owns(MFG)
        && verify(&dir.join("reflex2warp.addon64.off"), COMPONENTS[2].1).is_ok();
    let parked = dir.join("renodx-mfgunlock.addon64.off");
    if trial {
        verify(&dir.join(MFG), &Backend::Mfg.pinned().sha)?;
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
        let replace = matches!(name, ADDON | HELPER | MFG) && installed != release;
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
                    old.push(file.clone());
                } else {
                    continue;
                }
            }
            m.owned.retain(|n| n != name);
            m.hashes.remove(name);
        }
        if !needed {
            ensure!(
                name == HELPER || !file.try_exists()? || old.contains(&file),
                "External {name} is active. Disable it before switching."
            );
            continue;
        }
        if target.try_exists()? && !old.contains(&target) {
            if name == RESHADE_PROXY && fresh.reshade {
                continue;
            }
            ensure!(
                !matches!(name, ADDON | HELPER | MFG) || release == chosen.pinned(),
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
    progress(88, "Installing verified files");
    let mut created = Vec::new();
    let mut backups = Vec::new();
    let mut parked_trial = false;
    let result = (|| -> Result<()> {
        if trial {
            fs::rename(dir.join(MFG), &parked)?;
            parked_trial = true;
        }
        for file in old {
            let backup = NamedTempFile::new_in(file.parent().unwrap())?.into_temp_path();
            fs::rename(&file, &backup)
                .with_context(|| format!("Close the game before switching {}", file.display()))?;
            backups.push((file, backup));
        }
        for name in missing {
            let target = component_path(dir, runtime_dir, name);
            let mut temp = NamedTempFile::new_in(target.parent().unwrap())?;
            std::io::copy(&mut fs::File::open(work.path().join(name))?, &mut temp)?;
            temp.flush()?;
            if matches!(name, ADDON | HELPER | MFG) {
                m.hashes.insert(name.into(), sha256_file(temp.path())?);
            }
            temp.persist_noclobber(&target)
                .with_context(|| format!("Cannot install {}", target.display()))?;
            created.push(target);
            m.owned.push(name.to_owned());
        }
        if chosen == Backend::Mfg {
            let ini = dir.join("MFGAdaUnlock.ini");
            if !ini.try_exists()? {
                let mut file = NamedTempFile::new_in(dir)?;
                write!(file, "[FrameWarp]\r\nEnabled=1\r\nKeepHud=1\r\n")?;
                file.persist_noclobber(&ini)?;
                created.push(ini);
            }
        } else {
            let ini = dir.join("Reflex2Warp.ini");
            let has_legacy_settings =
                fs::read_to_string(dir.join("ReShade.ini")).is_ok_and(|ini| {
                    ini.lines()
                        .any(|line| line.trim().eq_ignore_ascii_case("[Reflex2Warp]"))
                });
            if !ini.exists()
                && !has_legacy_settings
                && !fresh.addon
                && (settings.in_game || settings.latency > 0)
            {
                let mut file = NamedTempFile::new_in(dir)?;
                write!(
                    file,
                    "[Reflex2Warp]\r\nPresentMode={}\r\nLatencyReduction={:.2}\r\n",
                    u8::from(!settings.in_game),
                    settings.latency.min(100) as f32 / 100.0
                )?;
                file.persist_noclobber(&ini)?;
                created.push(ini);
            }
        }
        save_manifest(dir, &m)
    })();
    if let Err(e) = result {
        let mut failed = Vec::new();
        for p in created.iter().rev() {
            if fs::remove_file(p).is_err() {
                failed.push(p.display().to_string());
            }
        }
        if parked_trial && fs::rename(&parked, dir.join(MFG)).is_err() {
            failed.push(parked.display().to_string());
        }
        for (file, backup) in backups.into_iter().rev() {
            if fs::rename(&backup, &file).is_err() {
                failed.push(backup.keep()?.display().to_string());
            }
        }
        if !failed.is_empty() {
            bail!("{e:#}. Rollback failed for {}", failed.join(", "));
        }
        return Err(e);
    }
    progress(100, "Installed");
    Ok(format!(
        "{} {} verified. {} DLSS folder: {}",
        chosen.label(),
        release.tag,
        if chosen == Backend::Mfg {
            "Check Latency → Frame Warp in MFG Unlock. Existing settings are preserved."
        } else {
            "F8 toggles Frame Warp."
        },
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
        if !matches!(name, ADDON | HELPER | MFG)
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
    let dir = st.game_dir();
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
    let mut files = Vec::new();
    for (name, sha) in COMPONENTS {
        if !m.owned.iter().any(|n| n == name) || (name == RESHADE_PROXY && keep_proxy) {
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
            verify(
                &file,
                if external.contains(&name) {
                    sha
                } else {
                    m.expected(name, sha)
                },
            )
            .with_context(|| format!("{name} was changed externally. Removal stopped."))?;
            files.push(file);
        }
    }
    m.owned.retain(|n| n == RESHADE_PROXY && keep_proxy);
    m.hashes.clear();
    m.release = None;
    m.previous = None;
    m.rollback = None;
    if manual {
        let backup = net::cache_dir().parent().unwrap().join("manual-backups");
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
    // Keep originals in the same folder until all renames and the manifest commit succeed.
    let mut backups = Vec::new();
    let result = (|| -> Result<()> {
        for file in files {
            let backup = NamedTempFile::new_in(file.parent().unwrap())?.into_temp_path();
            fs::rename(&file, &backup)
                .with_context(|| format!("Close the game before removing {}", file.display()))?;
            backups.push((file, backup));
        }
        save_manifest(dir, &m)
    })();
    if let Err(e) = result {
        let mut failed = Vec::new();
        for (file, backup) in backups.into_iter().rev() {
            if fs::rename(&backup, &file).is_err() {
                failed.push(backup.keep()?.display().to_string());
            }
        }
        if !failed.is_empty() {
            bail!("{e:#}. Restore backups from {}", failed.join(", "));
        }
        return Err(e);
    }
    if manual {
        return Ok(format!(
            "Removed verified add-ons. Settings kept. Manual backups: {}",
            net::cache_dir()
                .parent()
                .unwrap()
                .join("manual-backups")
                .display()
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
    let manifest = read_manifest(dir).unwrap_or_default();
    if let Some(r) = &manifest.release {
        lines.push(format!("Managed release: {} {}", r.backend.label(), r.tag));
    }
    if st.mfg {
        lines.push("MFG Unlock: Latency → Frame Warp. Restart after enabling.".into());
    }
    for (name, sha) in COMPONENTS {
        if (b == Backend::Mfg && matches!(name, ADDON | HELPER) && !st.addon)
            || (b == Backend::Warp && name == MFG)
        {
            continue;
        }
        if name == LATEWARP && st.dlss.is_none() {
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
    if let Ok(log) = fs::read_to_string(dir.join("ReShade.log")) {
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
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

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
