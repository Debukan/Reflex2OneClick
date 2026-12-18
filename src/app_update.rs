//! Manual updates for the application only. Game add-ons have their own release selection.
use crate::releases::{version, ApiRelease};
use crate::{game, installer, net};
use anyhow::{ensure, Context, Result};
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tempfile::{NamedTempFile, TempPath};

const REPO: &str = "Debukan/Reflex2OneClick";
const ASSET: &str = if cfg!(frameview_sdk) {
    "reflex2oneclick.exe"
} else {
    "reflex2oneclick-lite.exe"
};
const MAX_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone)]
pub struct Update {
    pub tag: String,
    url: String,
    sha: String,
}

pub enum Check {
    Unpublished,
    Current,
    Available(Update),
}

pub fn check() -> Result<Check> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let response = net::client()?
        .get(&url)
        .timeout(Duration::from_secs(12))
        .send()?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Check::Unpublished);
    }
    let response = response.error_for_status()?;
    ensure!(
        response.url().as_str() == url,
        "Unexpected release repository"
    );
    let data = serde_json::from_reader(response.take(1024 * 1024))?;
    select(data, env!("CARGO_PKG_VERSION"))
}

fn select(data: ApiRelease, current: &str) -> Result<Check> {
    let tag = &data.tag_name;
    ensure!(
        tag.starts_with('v') && tag.len() <= 32,
        "Invalid release tag"
    );
    let latest = version(tag).context("Expected vMAJOR.MINOR.PATCH")?;
    // The stable release with the same numeric version supersedes our beta.
    let beta = current.strip_suffix("-beta");
    let installed = version(beta.unwrap_or(current)).context("Invalid installed version")?;
    if latest < installed || (latest == installed && beta.is_none()) {
        return Ok(Check::Current);
    }
    let url = format!("https://github.com/{REPO}/releases/download/{tag}/{ASSET}");
    let sha = data.asset_sha(ASSET, &url)?;
    Ok(Check::Available(Update {
        tag: data.tag_name,
        url,
        sha,
    }))
}

pub struct Pending {
    file: TempPath,
    sha: String,
}

impl Update {
    pub fn download(self) -> Result<Pending> {
        let exe = std::env::current_exe()?;
        let dir = exe.parent().context("Missing application directory")?;
        let mut file =
            NamedTempFile::new_in(dir).context("Cannot write to the application folder")?;
        let response = net::client()?.get(&self.url).send()?.error_for_status()?;
        ensure!(response.url().scheme() == "https", "Insecure download URL");
        let bytes = io::copy(&mut response.take(MAX_BYTES + 1), &mut file)?;
        ensure!(bytes <= MAX_BYTES, "Update exceeds 128 MiB");
        file.as_file().sync_all()?;
        Pending::verify(file.into_temp_path(), self.sha)
    }
}

impl Pending {
    fn verify(file: TempPath, sha: String) -> Result<Self> {
        ensure!(net::sha256_file(&file)? == sha, "Update SHA-256 mismatch");
        ensure!(
            game::exe_bitness(&file)? == 64,
            "Expected a 64-bit Windows application"
        );
        Ok(Self { file, sha })
    }

    pub fn install(self) -> Result<()> {
        let _lock = installer::lock()?;
        self.replace(&std::env::current_exe()?, |path| {
            Command::new(path).spawn().map(|_| ())
        })
    }

    fn replace(self, exe: &Path, start: impl FnOnce(&Path) -> io::Result<()>) -> Result<()> {
        let dir = exe.parent().context("Missing application directory")?;
        ensure!(
            self.file.parent() == Some(dir) && !exe.is_symlink() && !self.file.is_symlink(),
            "Unexpected application path"
        );
        ensure!(
            net::sha256_file(&self.file)? == self.sha,
            "Staged update changed"
        );

        // Windows can rename a running image on the same volume. Keep the old image
        // under a unique name so an earlier backup is never overwritten.
        let backup = tempfile::Builder::new()
            .prefix(concat!("Reflex2OneClick-", env!("CARGO_PKG_VERSION"), "-"))
            .suffix(".bak")
            .tempfile_in(dir)?
            .into_temp_path()
            .keep()?;
        if let Err(e) = fs::rename(exe, &backup) {
            let _ = fs::remove_file(&backup);
            return Err(e.into());
        }
        let result = match self.file.persist_noclobber(exe) {
            Ok(()) => start(exe),
            Err(e) => {
                ensure!(
                    !exe.exists(),
                    "Application path occupied. Backup at {}",
                    backup.display()
                );
                Err(e.error)
            }
        };
        if let Err(e) = result {
            fs::rename(&backup, exe).with_context(|| {
                format!(
                    "Update failed ({e}). Previous application saved at {}",
                    backup.display()
                )
            })?;
            return Err(e).context("Update failed. Previous application restored");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metadata(tag: &str) -> serde_json::Value {
        json!({
            "tag_name": tag, "prerelease": false, "draft": false,
            "assets": [{
                "name": ASSET, "digest": format!("sha256:{}", "a".repeat(64)),
                "browser_download_url": format!("https://github.com/{REPO}/releases/download/{tag}/{ASSET}")
            }]
        })
    }

    #[test]
    fn update_keeps_the_installed_edition() {
        let mut release = metadata("v1.0.0");
        let other = if cfg!(frameview_sdk) {
            "reflex2oneclick-lite.exe"
        } else {
            "reflex2oneclick.exe"
        };
        let mut wrong = release["assets"][0].clone();
        wrong["name"] = json!(other);
        wrong["browser_download_url"] = json!(format!(
            "https://github.com/{REPO}/releases/download/v1.0.0/{other}"
        ));
        let parse = |v| select(serde_json::from_value(v).unwrap(), "0.7.0-beta");
        let mut only_other = release.clone();
        only_other["assets"][0] = wrong.clone();
        assert!(parse(only_other).is_err());
        release["assets"].as_array_mut().unwrap().insert(0, wrong);
        let Check::Available(update) = parse(release).unwrap() else {
            panic!("missing update")
        };
        assert!(update.url.ends_with(ASSET));
    }

    #[test]
    fn only_a_newer_stable_app_can_be_offered() {
        let parse = |v| select(serde_json::from_value(v).unwrap(), "0.3.9");
        for tag in ["v0.3.9", "v0.2.10"] {
            assert!(matches!(parse(metadata(tag)), Ok(Check::Current)));
        }
        let good = metadata("v0.3.10");
        assert!(matches!(parse(good.clone()), Ok(Check::Available(_))));
        for tag in ["v1.0.0-beta", "v1.0", "v../2", "1.0.0"] {
            assert!(parse(metadata(tag)).is_err());
        }
        for field in ["draft", "prerelease"] {
            let mut bad = good.clone();
            bad[field] = json!(true);
            assert!(parse(bad).is_err());
        }
        for field in ["name", "digest", "browser_download_url"] {
            let mut bad = good.clone();
            bad["assets"][0][field] = json!("wrong");
            assert!(parse(bad).is_err());
        }
    }

    #[test]
    fn beta_can_upgrade_to_the_matching_stable_release() {
        let check = |tag| select(serde_json::from_value(metadata(tag)).unwrap(), "0.7.0-beta");
        assert!(matches!(check("v0.6.4"), Ok(Check::Current)));
        assert!(matches!(check("v0.7.0"), Ok(Check::Available(_))));
        assert!(matches!(check("v0.7.1"), Ok(Check::Available(_))));
        assert!(check("v0.8.0-beta").is_err());
    }

    fn staged(dir: &Path) -> TempPath {
        let file = NamedTempFile::new_in(dir).unwrap().into_temp_path();
        game::testutil::make_pe(&file, game::PE_X64);
        file
    }

    #[test]
    fn corrupt_or_changed_files_never_replace_the_application() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("app.exe");
        fs::write(&exe, "original").unwrap();
        assert!(Pending::verify(staged(dir.path()), "a".repeat(64)).is_err());
        let file = staged(dir.path());
        game::testutil::make_pe(&file, game::PE_X86);
        let sha = net::sha256_file(&file).unwrap();
        assert!(Pending::verify(file, sha).is_err());
        let file = staged(dir.path());
        let sha = net::sha256_file(&file).unwrap();
        let ready = Pending::verify(file, sha).unwrap();
        fs::write(&ready.file, "changed").unwrap();
        assert!(ready
            .replace(&exe, |_| panic!("unexpected launch"))
            .is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"original");
    }

    #[test]
    fn replacement_preserves_a_backup_and_restores_it_on_launch_error() {
        for success in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("Приложение 1.exe");
            fs::write(&exe, "old").unwrap();
            let file = staged(dir.path());
            let sha = net::sha256_file(&file).unwrap();
            let ready = Pending::verify(file, sha.clone()).unwrap();
            let result = ready.replace(&exe, |program| {
                assert_eq!(net::sha256_file(program).unwrap(), sha);
                if success {
                    Ok(())
                } else {
                    Err(io::Error::other("launch failed"))
                }
            });
            assert_eq!(result.is_ok(), success);
            if success {
                let backup = fs::read_dir(dir.path())
                    .unwrap()
                    .flatten()
                    .find(|f| f.path().extension().is_some_and(|x| x == "bak"))
                    .unwrap();
                assert_eq!(fs::read(backup.path()).unwrap(), b"old");
                assert_eq!(net::sha256_file(&exe).unwrap(), sha);
            } else {
                assert_eq!(fs::read(&exe).unwrap(), b"old");
            }
        }
    }
}
