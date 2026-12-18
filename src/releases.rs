//! Only stable, tagged assets from the two supported projects can be selected.
use crate::game::MFG;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Backend {
    #[default]
    Warp,
    Mfg,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Warp => "Reflex2Warp",
            Self::Mfg => "MFG Unlock",
        }
    }

    fn repo(self) -> &'static str {
        match self {
            Self::Warp => "JeanueOW/reflex2warp",
            Self::Mfg => "mavismmg/MFGAdaUnlock-RenoDx",
        }
    }

    pub fn pinned(self) -> Release {
        let (tag, sha) = match self {
            Self::Warp => (
                "v0.7.3",
                "5241b9e47bc5e1729edd1e655901f2d13bbd10487cefaeb79702be29d15f89ad",
            ),
            Self::Mfg => (
                "1.13.0",
                "2495b4079892217435fad32ca70e9d86ece1fb158e8d396e30cbafe8994177dd",
            ),
        };
        Release {
            backend: self,
            tag: tag.into(),
            sha: sha.into(),
        }
    }

    pub fn latest(self) -> Result<Release> {
        let data = crate::net::client()?
            .get(format!(
                "https://api.github.com/repos/{}/releases/latest",
                self.repo()
            ))
            .timeout(Duration::from_secs(12))
            .send()?
            .error_for_status()?
            .json()?;
        self.parse(data)
    }

    fn parse(self, data: ApiRelease) -> Result<Release> {
        let mut r = Release {
            backend: self,
            tag: data.tag_name.clone(),
            sha: String::new(),
        };
        r.sha = data.asset_sha(&r.file(), &r.url())?;
        r.validate()?;
        Ok(r)
    }
}

#[derive(Deserialize)]
pub(crate) struct ApiRelease {
    pub tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

impl ApiRelease {
    pub fn asset_sha(&self, file: &str, url: &str) -> Result<String> {
        ensure!(
            !self.draft && !self.prerelease,
            "Unpublished or prerelease build"
        );
        let asset = self
            .assets
            .iter()
            .find(|f| f.name == file)
            .context("Unsupported release layout")?;
        ensure!(
            asset.browser_download_url == url,
            "Unexpected GitHub asset URL"
        );
        let sha = asset
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .context("GitHub did not supply a SHA-256 digest")?;
        ensure!(
            sha.len() == 64 && sha.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid SHA-256"
        );
        Ok(sha.to_ascii_lowercase())
    }
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
    browser_download_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub backend: Backend,
    pub tag: String,
    pub sha: String,
}

pub fn version(tag: &str) -> Option<[u32; 3]> {
    tag.strip_prefix('v')
        .unwrap_or(tag)
        .split('.')
        .map(|s| {
            if s.bytes().all(|b| b.is_ascii_digit()) {
                s.parse().ok()
            } else {
                None
            }
        })
        .collect::<Option<Vec<_>>>()?
        .try_into()
        .ok()
}
impl Release {
    pub fn newer_than(&self, other: &Self) -> bool {
        self.backend == other.backend && version(&self.tag) > version(&other.tag)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            version(&self.tag).is_some() && self.tag.len() <= 32,
            "Unsupported release tag"
        );
        ensure!(
            self.sha.len() == 64 && self.sha.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid SHA-256"
        );
        // A re-upload under the pinned tag must still match the original digest.
        let base = self.backend.pinned();
        ensure!(
            self == &base || self.newer_than(&base),
            "Refusing older or republished release"
        );
        Ok(())
    }
    fn file(&self) -> String {
        match self.backend {
            Backend::Warp => format!("reflex2warp-{}.zip", self.tag),
            Backend::Mfg => MFG.to_owned(),
        }
    }
    pub fn url(&self) -> String {
        format!(
            "https://github.com/{}/releases/download/{}/{}",
            self.backend.repo(),
            self.tag,
            self.file()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn api(r: &Release) -> ApiRelease {
        ApiRelease {
            tag_name: r.tag.clone(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: r.file(),
                browser_download_url: r.url(),
                digest: Some(format!("sha256:{}", r.sha)),
            }],
        }
    }
    #[test]
    fn stable_assets_only() {
        for b in [Backend::Mfg, Backend::Warp] {
            let mut r = b.pinned();
            assert_eq!(b.parse(api(&r)).unwrap(), r);
            let mut data = api(&r);
            data.prerelease = true;
            assert!(b.parse(data).is_err());
            let mut data = api(&r);
            data.assets[0].digest = None;
            assert!(b.parse(data).is_err());
            let mut data = api(&r);
            data.assets[0].browser_download_url.push_str("/bad");
            assert!(b.parse(data).is_err());
            r.sha = "a".repeat(64);
            assert!(b.parse(api(&r)).is_err());
            r.tag = "v1.20.0".into();
            assert!(b.parse(api(&r)).unwrap().newer_than(&b.pinned()));
            r.tag = "../v1.21.0".into();
            assert!(b.parse(api(&r)).is_err());
        }
    }
}
