//! Per-game INI documents. Keep comments, line endings and unknown settings intact.
use crate::{installer, releases::Backend};
use anyhow::{bail, ensure, Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

pub type Values = BTreeMap<String, i32>;

pub struct Field {
    pub key: &'static str,
    pub default: i32,
    pub min: i32,
    pub max: i32,
    pub en: &'static str,
    pub ru: &'static str,
}
const fn field(
    key: &'static str,
    default: i32,
    min: i32,
    max: i32,
    en: &'static str,
    ru: &'static str,
) -> Field {
    Field {
        key,
        default,
        min,
        max,
        en,
        ru,
    }
}
const WARP: &[Field] = &[
    field(
        "Enabled",
        1,
        0,
        1,
        "Enable Frame Warp",
        "Включить Frame Warp",
    ),
    field("PresentMode", 1, 0, 1, "Presentation", "Вывод кадров"),
    field(
        "LatencyReduction",
        0,
        0,
        100,
        "Latency reduction (%)",
        "Снижение задержки (%)",
    ),
    field(
        "PresentQueuedFrames",
        2,
        1,
        3,
        "Frames queued ahead",
        "Кадры в очереди",
    ),
    field(
        "PresentFpsCap",
        0,
        0,
        500,
        "Warp FPS limit (0 = display)",
        "Лимит FPS (0 = частота экрана)",
    ),
    field(
        "FrameGenerationSupport",
        1,
        0,
        1,
        "Support DLSS Frame Generation",
        "Поддержка генерации кадров DLSS",
    ),
    field(
        "HudEnable",
        1,
        0,
        1,
        "Keep HUD in place",
        "Фиксировать игровой интерфейс",
    ),
    field(
        "ProtectCharacter",
        1,
        0,
        1,
        "Protect third-person character",
        "Защита персонажа от искажений",
    ),
    field(
        "WarpMovementThirdPerson",
        0,
        0,
        1,
        "Smooth third-person movement",
        "Сглаживать движение от третьего лица",
    ),
    field(
        "SensitivityAuto",
        1,
        0,
        1,
        "Learn mouse sensitivity",
        "Автокалибровка мыши",
    ),
    field("CleanWarp", 1, 0, 2, "Clean warp", "Снижение артефактов"),
];
const MFG: &[Field] = &[
    field(
        "Enabled",
        0,
        0,
        1,
        "Enable Frame Warp",
        "Включить Frame Warp",
    ),
    field(
        "MaxLeadMs",
        20,
        0,
        200,
        "Max lead, ms (0 = unlimited)",
        "Опережение, мс (0 = без лимита)",
    ),
    field(
        "ThirdPersonLeadMs",
        8,
        0,
        200,
        "Third-person lead, ms",
        "От третьего лица, мс",
    ),
    field(
        "MaxDegrees",
        10,
        1,
        30,
        "Max turn, degrees",
        "Максимальный поворот, °",
    ),
    field(
        "KeepHud",
        1,
        0,
        1,
        "Keep HUD in place",
        "Фиксировать игровой интерфейс",
    ),
    field(
        "ThirdPersonHold",
        1,
        0,
        1,
        "Protect third-person character",
        "Защита персонажа от искажений",
    ),
    field(
        "GeneratedMouseOnly",
        1,
        0,
        1,
        "Mouse only on generated frames",
        "На сгенерированных кадрах учитывать только мышь",
    ),
    field(
        "HoldMoving",
        1,
        0,
        1,
        "Protect moving foreground",
        "Защита движущихся объектов на первом плане",
    ),
    field(
        "PerfOverlay",
        0,
        0,
        1,
        "Performance overlay",
        "Мониторинг производительности",
    ),
    field(
        "PerfOverlayLevel",
        1,
        0,
        2,
        "Overlay detail",
        "Подробность мониторинга",
    ),
];

impl Backend {
    pub fn fields(self) -> &'static [Field] {
        match self {
            Self::Warp => WARP,
            Self::Mfg => MFG,
        }
    }
    pub fn ini(self) -> &'static str {
        match self {
            Self::Warp => "Reflex2Warp.ini",
            Self::Mfg => "MFGAdaUnlock.ini",
        }
    }
    fn section(self, key: &str) -> &'static str {
        match self {
            Self::Warp => "Reflex2Warp",
            Self::Mfg if key.starts_with("PerfOverlay") => "Overlay",
            Self::Mfg => "FrameWarp",
        }
    }
}

fn section(line: &str) -> Option<&str> {
    let s = line
        .trim_start_matches('\u{feff}')
        .trim()
        .strip_prefix('[')?;
    Some(s.split_once(']')?.0.trim())
}

/// Locate the value and section end by byte offset so edits preserve comments and spacing.
fn locate(
    text: &str,
    group: &str,
    key: &str,
) -> Result<(Option<std::ops::Range<usize>>, Option<usize>)> {
    let mut pos = 0;
    let mut inside = false;
    let mut insert = None;
    let mut found = None;
    for line in text.split_inclusive('\n') {
        if let Some(name) = section(line) {
            inside = name.eq_ignore_ascii_case(group);
            ensure!(!inside || insert.is_none(), "Duplicate section [{group}]");
        } else if inside {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim().eq_ignore_ascii_case(key) {
                    ensure!(found.is_none(), "Duplicate setting [{group}] {key}");
                    let value = v.split([';', '#']).next().unwrap().trim();
                    let offset = pos + k.len() + 1 + v.find(value).unwrap();
                    found = Some(offset..offset + value.len());
                }
            }
        }
        pos += line.len();
        if inside {
            insert = Some(pos);
        }
    }
    Ok((found, insert))
}
fn set_value(text: &mut String, group: &str, key: &str, value: &str) -> Result<()> {
    let (at, insert) = locate(text, group, key)?;
    if let Some(range) = at {
        text.replace_range(range, value);
    } else {
        let nl = if text.contains("\r\n") || !text.contains('\n') {
            "\r\n"
        } else {
            "\n"
        };
        let pos = insert.unwrap_or(text.len());
        let mut extra = String::new();
        if pos > 0 && !text[..pos].ends_with('\n') {
            extra.push_str(nl);
        }
        if insert.is_none() {
            extra.push_str(&format!("[{group}]{nl}"));
        }
        extra.push_str(&format!("{key}={value}{nl}"));
        text.insert_str(pos, &extra);
    }
    Ok(())
}

fn read(path: &Path) -> Result<Option<String>> {
    ensure!(!path.is_symlink(), "Unexpected link at {}", path.display());
    if !path.try_exists()? {
        return Ok(None);
    }
    ensure!(
        path.metadata()?.len() < 4 * 1024 * 1024,
        "Unexpectedly large INI"
    );
    let text = fs::read_to_string(path)
        .with_context(|| format!("Cannot read {} as UTF-8", path.display()))?;
    ensure!(!text.contains('\0'), "Unsupported INI encoding");
    Ok(Some(text))
}
fn atomic(path: &Path, data: &str) -> Result<()> {
    let mut f = NamedTempFile::new_in(path.parent().unwrap())?;
    f.write_all(data.as_bytes())?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generation {
    Unknown,
    Seen(Option<u32>),
    Stopped,
}
pub fn generation(dir: &Path) -> Generation {
    log_tail(&dir.join("ReShade.log"))
        .map(|log| generation_log(&log))
        .unwrap_or(Generation::Unknown)
}

pub fn log_tail(path: &Path) -> std::io::Result<String> {
    let mut f = fs::File::open(path)?;
    let offset = f.metadata()?.len().saturating_sub(512 * 1024);
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    f.take(512 * 1024).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}
pub fn generation_log(log: &str) -> Generation {
    let mut result = Generation::Unknown;
    for line in log.lines().rev() {
        if line.contains("Reflex2Warp: frame generation: interpolation evaluations stopped") {
            return Generation::Stopped;
        }
        if line.contains("Reflex2Warp: frame generation: interpolation evaluations active") {
            return Generation::Seen(None);
        }
        if line.contains("Reflex2Warp: frame generation: groups") {
            if let Some((_, tail)) = line.split_once("matched ") {
                if let Some(x) = tail
                    .split('x')
                    .next()
                    .and_then(|n| n.parse::<u32>().ok())
                    .filter(|x| *x >= 2)
                {
                    return Generation::Seen(Some(x));
                }
            }
        }
        if line.contains("[MFG Unlock]") {
            if let Some((_, tail)) = line.split_once("Frame Warp: ") {
                if let Some((n, g)) = tail.split_once(" presents (") {
                    let total = n.parse::<u32>().unwrap_or(0);
                    let generated = g
                        .split_whitespace()
                        .next()
                        .and_then(|x| x.parse::<u32>().ok())
                        .unwrap_or(0);
                    if generated > 0 && generated < total {
                        let base = total - generated;
                        let ratio = total as f64 / base as f64;
                        // Entering a menu can end a run with a partially generated interval.
                        // Prefer the latest full group. A mixed sample alone proves only FG.
                        if base >= 10
                            && (ratio - ratio.round()).abs() < 0.03
                            && (2.0..=6.0).contains(&ratio.round())
                        {
                            return Generation::Seen(Some(ratio.round() as u32));
                        }
                        result = Generation::Seen(None);
                    }
                }
            }
        }
    }
    result
}

pub struct Profile {
    pub exe: PathBuf,
    pub backend: Backend,
    pub values: Values,
    original: Values,
    source: Option<String>,
    base: String,
    pub fg: Generation,
    pub backup: bool,
    pub message: String,
}
impl Profile {
    pub fn preview_witcher(&mut self) {
        let changes = match self.backend {
            Backend::Warp => [
                ("PresentMode", 0),
                ("FrameGenerationSupport", 1),
                ("HudEnable", 1),
                ("ProtectCharacter", 1),
            ],
            Backend::Mfg => [
                ("KeepHud", 1),
                ("ThirdPersonHold", 1),
                ("HoldMoving", 1),
                ("ThirdPersonLeadMs", self.values["ThirdPersonLeadMs"].min(8)),
            ],
        };
        for (key, value) in changes {
            self.values.insert(key.to_owned(), value);
        }
    }

    pub fn open(exe: &Path, b: Backend) -> Result<Self> {
        let dir = exe.parent().context("Missing game directory")?;
        let source = read(&dir.join(b.ini()))?;
        let mut base = source.clone().unwrap_or_default();
        if source.is_none() && b == Backend::Warp {
            if let Some(legacy) = read(&dir.join("ReShade.ini"))? {
                let mut inside = false;
                for line in legacy.split_inclusive('\n') {
                    if let Some(s) = section(line) {
                        inside = s.eq_ignore_ascii_case("Reflex2Warp");
                    }
                    if inside {
                        base.push_str(line);
                    }
                }
            }
        }
        let mut values = Values::new();
        for f in b.fields() {
            let (range, _) = locate(&base, b.section(f.key), f.key)?;
            let mut v = f.default;
            if let Some(range) = range {
                let s = &base[range];
                v = if f.key == "LatencyReduction" {
                    (s.parse::<f64>()? * 100.).round() as i32
                } else if s.eq_ignore_ascii_case("true") {
                    1
                } else if s.eq_ignore_ascii_case("false") {
                    0
                } else {
                    s.parse()
                        .with_context(|| format!("Invalid {} in {}", f.key, b.ini()))?
                };
            }
            values.insert(f.key.into(), v.clamp(f.min, f.max));
        }
        let backup = dir.join(format!("{}.r2oc.bak", b.ini())).is_file();
        Ok(Self {
            exe: exe.into(),
            backend: b,
            original: values.clone(),
            values,
            source,
            base,
            fg: generation(dir),
            backup,
            message: String::new(),
        })
    }
    pub fn id(&self) -> String {
        format!(
            "{}|{}",
            self.exe.to_string_lossy().to_lowercase(),
            self.backend.ini()
        )
    }
    pub fn dirty(&self) -> bool {
        self.values != self.original
    }
    pub fn apply(&mut self, values: &Values) {
        for f in self.backend.fields() {
            if let Some(v) = values.get(f.key) {
                self.values.insert(f.key.into(), (*v).clamp(f.min, f.max));
            }
        }
    }
    pub fn save(&mut self, restore: bool) -> Result<()> {
        let _lock = installer::lock()?;
        installer::check_closed(&self.exe)?;
        let dir = self.exe.parent().unwrap();
        let path = dir.join(self.backend.ini());
        let backup = dir.join(format!("{}.r2oc.bak", self.backend.ini()));
        // Auto-calibration can rewrite the INI while the editor is open.
        ensure!(
            read(&path)? == self.source,
            "Settings changed outside the app. Reload before saving."
        );
        let next = if restore {
            read(&backup)?.context("No backup")?
        } else {
            let mut text = self.base.clone();
            for f in self.backend.fields() {
                let v = self.values[f.key];
                if v == self.original[f.key] && !(f.key == "Enabled" && self.source.is_none()) {
                    continue;
                }
                ensure!((f.min..=f.max).contains(&v), "Invalid value for {}", f.key);
                let value = if f.key == "LatencyReduction" {
                    format!("{:.2}", v as f64 / 100.)
                } else {
                    v.to_string()
                };
                set_value(&mut text, self.backend.section(f.key), f.key, &value)?;
            }
            text
        };
        // Back up the current file even on restore so the user can undo a restore.
        if let Some(old) = &self.source {
            if old == &next {
                return Ok(());
            }
            if backup.is_symlink() {
                bail!("Cannot write backup through a link");
            }
            atomic(&backup, old)?;
        }
        atomic(&path, &next)?;
        *self = Self::open(&self.exe, self.backend)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_preserves_custom_values_and_never_writes_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("witcher3.exe");
        let mut mfg = Profile::open(&exe, Backend::Mfg).unwrap();
        mfg.values.insert("ThirdPersonLeadMs".into(), 15);
        mfg.values.insert("MaxDegrees".into(), 6);
        mfg.values.insert("KeepHud".into(), 0);
        mfg.preview_witcher();
        assert_eq!(mfg.values["ThirdPersonLeadMs"], 8);
        assert_eq!(mfg.values["MaxDegrees"], 6);
        assert_eq!(mfg.values["KeepHud"], 1);
        let mut warp = Profile::open(&exe, Backend::Warp).unwrap();
        warp.preview_witcher();
        assert_eq!(warp.values["PresentMode"], 0);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn logs_distinguish_installed_and_active() {
        let tail = "[MFG Unlock] Frame Warp: 242 presents (24 generated)";
        assert_eq!(generation_log(tail), Generation::Seen(None));
        assert_eq!(
            generation_log(&format!(
                "[MFG Unlock] Frame Warp: 756 presents (378 generated)\n{tail}"
            )),
            Generation::Seen(Some(2))
        );
        assert_eq!(generation_log("sl.dlss_g.dll loaded"), Generation::Unknown);
        let warp = "Reflex2Warp: frame generation: groups 1/2 = 0/412, matched 2x; generated 412";
        assert_eq!(generation_log(warp), Generation::Seen(Some(2)));
        assert_eq!(
            generation_log(&format!(
                "{warp}\nReflex2Warp: frame generation: interpolation evaluations stopped"
            )),
            Generation::Stopped
        );
        assert_eq!(
            generation_log(
                "[MFG Unlock] mfgunlock: Frame Warp: 756 presents (378 generated), warped 345"
            ),
            Generation::Seen(Some(2))
        );
        assert_eq!(
            generation_log(
                "[MFG Unlock] mfgunlock: Frame Warp: 420 presents (0 generated), warped 100"
            ),
            Generation::Unknown
        );
    }
    #[test]
    fn edits_keep_comments_bom_and_other_sections() {
        let mut s =
            "\u{feff}[FrameWarp]\r\n enabled = 0 ; comment\r\n[Other]\r\nEnabled=0\r\n".to_string();
        set_value(&mut s, "framewarp", "Enabled", "1").unwrap();
        set_value(&mut s, "FrameWarp", "KeepHud", "1").unwrap();
        set_value(&mut s, "Overlay", "PerfOverlay", "0").unwrap();
        assert_eq!(s,"\u{feff}[FrameWarp]\r\n enabled = 1 ; comment\r\nKeepHud=1\r\n[Other]\r\nEnabled=0\r\n[Overlay]\r\nPerfOverlay=0\r\n");
        assert!(locate("[a]\nx=0\nX=1", "a", "x").is_err());
        assert!(locate("[a]\nx=0\n[A]", "a", "x").is_err());
    }
    #[test]
    fn profiles_roundtrip_and_refuse_stale_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("witcher3.exe");
        fs::write(&exe, b"stub").unwrap();
        let path = tmp.path().join(Backend::Warp.ini());
        let src =
            "[Reflex2Warp]\r\nEnabled=0\r\nSensitivityYaw=0.0734811\r\nLatencyReduction=0.345\r\n";
        fs::write(&path, src).unwrap();
        let mut p = Profile::open(&exe, Backend::Warp).unwrap();
        p.values.insert("Enabled".into(), 1);
        p.save(false).unwrap();
        assert_eq!(
            read(&path).unwrap().unwrap(),
            src.replace("Enabled=0", "Enabled=1")
        );
        assert!(p.backup && !p.dirty());
        p.save(true).unwrap();
        assert_eq!(read(&path).unwrap().unwrap(), src);
        p.values.insert("LatencyReduction".into(), 75);
        p.save(false).unwrap();
        assert!(read(&path)
            .unwrap()
            .unwrap()
            .contains("LatencyReduction=0.75"));
        fs::write(&path, "[Reflex2Warp]\nEnabled=0").unwrap();
        assert!(p.save(true).is_err());
        assert!(p.save(false).is_err());
        let file = tmp.path().join(Backend::Mfg.ini());
        fs::write(
            &file,
            "[FrameWarp]\nEnabled=1\nThirdPersonLeadMs=8\n[DLSS5]\nEnabled=0\n",
        )
        .unwrap();
        let mut m = Profile::open(&exe, Backend::Mfg).unwrap();
        assert_ne!(p.id(), m.id());
        m.apply(&Values::from([
            ("ThirdPersonLeadMs".into(), 15),
            ("PerfOverlay".into(), 1),
            ("Unknown".into(), 99),
        ]));
        m.save(false).unwrap();
        assert_eq!(read(&file).unwrap().unwrap(),"[FrameWarp]\nEnabled=1\nThirdPersonLeadMs=15\n[DLSS5]\nEnabled=0\n[Overlay]\nPerfOverlay=1\n");
    }
    #[test]
    fn legacy_settings_are_read_without_modifying_reshade() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("ReShade.ini");
        let text = "[General]\nEnabled=0\n[Reflex2Warp]\nPresentMode=0\nMouseKey=54\n[Other]\nX=1";
        fs::write(&old, text).unwrap();
        let p = Profile::open(&tmp.path().join("game.exe"), Backend::Warp).unwrap();
        assert_eq!(p.base, "[Reflex2Warp]\nPresentMode=0\nMouseKey=54\n");
        assert_eq!(p.values["PresentMode"], 0);
        assert_eq!(fs::read_to_string(old).unwrap(), text);
    }

    #[test]
    fn both_dialogs_render_in_both_languages() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = eframe::egui::Context::default();
        crate::theme::install(&ctx);
        for b in [Backend::Mfg, Backend::Warp] {
            let mut profile = Profile::open(&tmp.path().join("witcher3.exe"), b).unwrap();
            profile.fg = Generation::Seen(Some(2));
            for russian in [false, true] {
                let mut settings = installer::Settings {
                    russian,
                    ..Default::default()
                };
                let mut frame = ctx.run_ui(Default::default(), |ui| {
                    crate::profile_ui::editor(ui.ctx(), &mut profile, &mut settings);
                });
                frame.textures_delta.clear();
                assert!(!frame.shapes.is_empty());
            }
        }
    }
}
