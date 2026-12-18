//! A pending journal survives process termination. Only an explicit recovery writes after restart.
use super::{check_closed, lock, verify, GameStatus, Manifest, COMPONENTS, LATEWARP, MANIFEST};
use crate::net::sha256_file;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

const JOURNAL: &str = "pending.json";

fn folder(dir: &Path) -> PathBuf {
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
    let key = canonical
        .to_string_lossy()
        .replace('/', "\\")
        .to_lowercase();
    crate::data_dir()
        .join("recovery")
        .join(format!("{:x}", Sha256::digest(key.as_bytes())))
}

pub(crate) fn pending(dir: &Path) -> bool {
    folder(dir).join(JOURNAL).try_exists().unwrap_or(true)
}

pub(super) fn digest(path: &Path) -> Result<Option<String>> {
    ensure!(!path.is_symlink(), "Unexpected link at {}", path.display());
    if !path.try_exists()? {
        return Ok(None);
    }
    ensure!(path.is_file(), "Expected a file at {}", path.display());
    Ok(Some(sha256_file(path)?))
}

#[derive(Serialize, Deserialize)]
struct Change {
    path: PathBuf,
    before: Option<String>,
    after: Option<String>,
}

impl Change {
    fn validate(&self, st: &GameStatus) -> Result<()> {
        let path = &self.path;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("Invalid recovery filename")?;
        let dir = path.parent().context("Missing recovery directory")?;
        let allowed = COMPONENTS.iter().any(|&(n, _)| name == n)
            || matches!(
                name,
                MANIFEST | "Reflex2Warp.ini" | "MFGAdaUnlock.ini" | "renodx-mfgunlock.addon64.off"
            );
        let same = |other: &Path| {
            dir == other
                || dir
                    .canonicalize()
                    .is_ok_and(|d| other.canonicalize().is_ok_and(|p| d == p))
        };
        ensure!(
            allowed
                && (same(st.game_dir())
                    || (name == LATEWARP && st.dlss_dirs.iter().any(|p| same(p)))),
            "Cannot confirm recovery location: {}",
            path.display()
        );
        Ok(())
    }

    fn apply(&self, source: &Path, restore: bool) -> Result<()> {
        let (from, to) = if restore {
            (&self.after, &self.before)
        } else {
            (&self.before, &self.after)
        };
        let current = digest(&self.path)?;
        if restore && &current == to {
            return Ok(());
        }
        ensure!(
            &current == from,
            "File changed outside the installer: {}",
            self.path.display()
        );
        if let Some(hash) = to {
            let mut temp = NamedTempFile::new_in(self.path.parent().unwrap())?;
            std::io::copy(&mut fs::File::open(source)?, &mut temp)?;
            temp.as_file().sync_all()?;
            verify(temp.path(), hash)?;
            if from.is_none() {
                temp.persist_noclobber(&self.path)?;
            } else {
                ensure!(
                    &digest(&self.path)? == from,
                    "File changed during copy: {}",
                    self.path.display()
                );
                temp.persist(&self.path)?;
            }
        } else {
            fs::remove_file(&self.path)?;
        }
        Ok(())
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Plan {
    changes: Vec<Change>,
}

impl Plan {
    pub(super) fn removes(&self, path: &Path) -> bool {
        self.changes
            .iter()
            .any(|c| c.path == path && c.after.is_none())
    }

    pub(super) fn remove(&mut self, path: PathBuf, hash: &str) {
        self.changes.push(Change {
            path,
            before: Some(hash.into()),
            after: None,
        });
    }

    pub(super) fn put(&mut self, path: PathBuf, hash: String) {
        if let Some(c) = self.changes.iter_mut().find(|c| c.path == path) {
            c.after = Some(hash);
        } else {
            self.changes.push(Change {
                path,
                before: None,
                after: Some(hash),
            });
        }
    }

    fn snapshot(&self, st: &GameStatus, backup: &Path) -> Result<()> {
        fs::create_dir_all(backup)?;
        let journal = backup.join(JOURNAL);
        ensure!(
            !journal.try_exists()?,
            "Recover the interrupted operation in Setup first."
        );
        let mut copies = Vec::new();
        for (i, c) in self.changes.iter().enumerate() {
            c.validate(st)?;
            ensure!(
                digest(&c.path)? == c.before,
                "File changed before installation: {}",
                c.path.display()
            );
            if let Some(hash) = &c.before {
                let mut file = NamedTempFile::new_in(backup)?;
                std::io::copy(&mut fs::File::open(&c.path)?, &mut file)?;
                file.as_file().sync_all()?;
                verify(file.path(), hash)?;
                copies.push((i, file));
            }
        }
        let mut file = NamedTempFile::new_in(backup)?;
        serde_json::to_writer(&mut file, self)?;
        file.as_file().sync_all()?;
        for (i, copy) in copies {
            copy.persist(backup.join(i.to_string()))?;
        }
        file.persist_noclobber(journal)?;
        Ok(())
    }

    fn finish(&self, backup: &Path) -> Result<()> {
        // Removing the journal commits the operation. Leftover copies are never replayed.
        fs::remove_file(backup.join(JOURNAL))?;
        for (i, c) in self.changes.iter().enumerate() {
            if c.before.is_some() {
                let _ = fs::remove_file(backup.join(i.to_string()));
            }
        }
        let _ = fs::remove_dir(backup);
        Ok(())
    }

    fn restore(&self, st: &GameStatus, backup: &Path) -> Result<()> {
        // Check the entire set before changing anything. Recovery can itself be interrupted.
        for (i, c) in self.changes.iter().enumerate() {
            c.validate(st)?;
            let current = digest(&c.path)?;
            if current == c.before {
                continue;
            }
            ensure!(
                current == c.after,
                "Preserving externally changed file: {}",
                c.path.display()
            );
            if let Some(hash) = &c.before {
                verify(&backup.join(i.to_string()), hash)?;
            }
        }
        check_closed(&st.exe)?;
        for (i, c) in self.changes.iter().enumerate().rev() {
            c.apply(&backup.join(i.to_string()), true)
                .with_context(|| format!("Cannot restore {}", c.path.display()))?;
        }
        self.finish(backup)
    }

    pub(super) fn commit(
        mut self,
        st: &GameStatus,
        work: &Path,
        manifest: &Manifest,
        before: Option<String>,
    ) -> Result<()> {
        let path = st.game_dir().join(MANIFEST);
        let after = if manifest.owned.is_empty() {
            None
        } else {
            let staged = work.join(MANIFEST);
            fs::write(&staged, serde_json::to_vec_pretty(manifest)?)?;
            Some(sha256_file(&staged)?)
        };
        ensure!(
            digest(&path)? == before,
            "Installation record changed. Reopen Setup."
        );
        if before != after {
            self.changes.push(Change {
                path,
                before,
                after,
            });
        }
        if self.changes.is_empty() {
            return Ok(());
        }
        let backup = folder(st.game_dir());
        self.snapshot(st, &backup)?;
        let result = (|| -> Result<()> {
            check_closed(&st.exe)?;
            for c in &self.changes {
                c.apply(&work.join(c.path.file_name().unwrap()), false)
                    .with_context(|| format!("Cannot change {}", c.path.display()))?;
            }
            self.finish(&backup)
        })();
        if let Err(e) = result {
            if let Err(r) = self.restore(st, &backup) {
                bail!(
                    "{e:#}. Recovery required in Setup: {r:#}. Backups: {}",
                    backup.display()
                );
            }
            return Err(e.context("Operation cancelled. Previous files restored"));
        }
        Ok(())
    }
}

pub(crate) fn recover(st: &GameStatus) -> Result<String> {
    let _lock = lock()?;
    let backup = folder(st.game_dir());
    let path = backup.join(JOURNAL);
    let plan: Plan = serde_json::from_slice(
        &fs::read(&path).with_context(|| format!("Cannot read {}", path.display()))?,
    )?;
    let fresh = crate::game::inspect(&st.exe)?;
    plan.restore(&fresh, &backup)
        .with_context(|| format!("Recovery incomplete. Backups: {}", backup.display()))?;
    Ok("Previous files restored. Review Setup before retrying.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{self, testutil, ADDON, MFG};

    #[test]
    fn resume_checks_changes_and_backups_before_touching_other_files() {
        let game = tempfile::tempdir().unwrap();
        let backup = tempfile::tempdir().unwrap();
        let dir = game.path();
        let exe = testutil::make_pe(&dir.join("demo.exe"), game::PE_X64);
        let st = game::inspect(&exe).unwrap();
        let warp = dir.join(ADDON);
        let mfg = dir.join(MFG);
        fs::write(&warp, "old").unwrap();
        let hash = sha256_file(&warp).unwrap();
        let mut plan = Plan::default();
        plan.remove(warp.clone(), &hash);
        plan.put(mfg.clone(), format!("{:x}", Sha256::digest(b"new")));
        let backup = backup.path().join("pending");
        plan.snapshot(&st, &backup).unwrap();
        fs::remove_file(&warp).unwrap();
        fs::write(&mfg, "changed outside").unwrap();
        let saved: Plan = serde_json::from_slice(&fs::read(backup.join(JOURNAL)).unwrap()).unwrap();
        assert!(saved.restore(&st, &backup).is_err());
        assert_eq!(fs::read(&mfg).unwrap(), b"changed outside");
        assert!(!warp.exists());
        fs::write(&mfg, "new").unwrap();
        fs::write(backup.join("0"), "corrupt").unwrap();
        assert!(saved.restore(&st, &backup).is_err());
        assert!(mfg.exists() && !warp.exists() && backup.join(JOURNAL).exists());
        fs::write(backup.join("0"), "old").unwrap();
        saved.restore(&st, &backup).unwrap();
        assert!(!mfg.exists() && !backup.exists());
        assert_eq!(sha256_file(&warp).unwrap(), hash);
    }

    #[test]
    fn recovery_rejects_unrelated_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let exe = testutil::make_pe(&dir.join("game.exe"), game::PE_X64);
        let st = game::inspect(&exe).unwrap();
        for path in [
            exe,
            dir.join("save.dat"),
            dir.join("other").join(ADDON),
            dir.join("other").join(LATEWARP),
        ] {
            let change = Change {
                path,
                before: None,
                after: Some("invalid".into()),
            };
            assert!(change.validate(&st).is_err());
        }
    }
}
