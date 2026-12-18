//! Read the last session from ReShade. The two add-ons expose different counters.
use crate::i18n::{language, Language};
#[cfg(frameview_sdk)]
use crate::profile;
use crate::profile::Generation;
use crate::releases::Backend;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
#[cfg(frameview_sdk)]
use std::{
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WarpState {
    #[default]
    Unknown,
    Configured(bool),
    Confirmed(bool),
    Changed,
    Conflict,
}

#[cfg(frameview_sdk)]
pub struct CaptureStart {
    backend: Backend,
    setting: Option<bool>,
    log_size: Option<u64>,
    last_toggle: Option<bool>,
}

#[cfg(frameview_sdk)]
impl CaptureStart {
    pub fn new(dir: &Path, backend: Backend) -> Self {
        let path = dir.join("ReShade.log");
        let log_size = path.metadata().ok().map(|m| m.len());
        let last_toggle = profile::log_tail(&path).ok().and_then(|s| {
            let r = parse(&s);
            (r.backend == Some(backend)).then_some(r.enabled).flatten()
        });
        Self {
            backend,
            setting: profile::warp_setting(dir, backend),
            log_size,
            last_toggle,
        }
    }

    pub fn finish(self, dir: &Path) -> WarpState {
        let setting = profile::warp_setting(dir, self.backend);
        if self.setting != setting {
            return WarpState::Changed;
        }
        let fallback = setting.map_or(WarpState::Unknown, WarpState::Configured);
        let Some(offset) = self.log_size else {
            return fallback;
        };
        let Ok(mut file) = std::fs::File::open(dir.join("ReShade.log")) else {
            return fallback;
        };
        // Only new lines can establish activity during this measurement.
        let Some(size) = file
            .metadata()
            .ok()
            .and_then(|m| m.len().checked_sub(offset))
        else {
            return WarpState::Unknown;
        };
        if size > 512 * 1024 || file.seek(SeekFrom::Start(offset)).is_err() {
            return WarpState::Unknown;
        }
        let mut bytes = vec![0; size as usize];
        if file.read_exact(&mut bytes).is_err() {
            return fallback;
        }
        let log = String::from_utf8_lossy(&bytes);
        if log.contains("Initializing crosire's ReShade") {
            return WarpState::Unknown;
        }
        if log.contains("Reflex2Warp: Frame Warp on") || log.contains("Reflex2Warp: Frame Warp off")
        {
            return WarpState::Changed;
        }
        let report = parse(&log);
        if report.backend.is_some_and(|b| b != self.backend) {
            return WarpState::Conflict;
        }
        // Protection counters can still include frames from before F8.
        if self.backend == Backend::Warp && report.backend == Some(self.backend) {
            if let Some(last) = self.last_toggle {
                return if setting.is_some_and(|ini| ini != last) {
                    WarpState::Conflict
                } else {
                    WarpState::Confirmed(last)
                };
            }
        }
        let active = report
            .intervals
            .iter()
            .any(|i| i.warped.is_some_and(|n| n > 0))
            || report.protected
            || log.contains("Frame Warp (Latewarp) created");
        if active {
            return if setting == Some(false) {
                WarpState::Conflict
            } else {
                WarpState::Confirmed(true)
            };
        }
        fallback
    }
}

#[derive(Default, Debug)]
pub struct Interval {
    pub time: String,
    pub total: u32,
    pub generated: u32,
    pub seconds: Option<f64>,
    pub warped: Option<u32>,
    pub still: Option<u32>,
    pub lead: Option<f64>,
    pub unprotected: Option<u32>,
    pub learning: Option<u32>,
    pub missing_camera: Option<u32>,
}

pub struct Report {
    pub backend: Option<Backend>,
    pub fg: Generation,
    pub enabled: Option<bool>,
    pub hud_warning: bool,
    pub camera: bool,
    pub protected: bool,
    pub hud_detected: bool,
    pub calibrated: bool,
    pub intervals: VecDeque<Interval>,
}

impl Report {
    pub fn generation_label(&self, lang: Language) -> String {
        let l = language(lang);
        match self.fg {
            Generation::Unknown => l("FG unknown", "Нет данных о FG").into(),
            Generation::Stopped => l("FG stopped", "Генерация остановлена").into(),
            Generation::Seen(Some(n)) => format!("FG ×{n}"),
            Generation::Seen(None) => l("FG detected", "Обнаружена генерация").into(),
        }
    }

    pub fn evidence(&self, lang: Language) -> String {
        let l = language(lang);
        let mut items = Vec::new();
        if self.camera {
            items.push(l("camera", "камера"));
        }
        if self.calibrated {
            items.push(l("mouse calibration", "калибровка мыши"));
        }
        if self.hud_detected {
            items.push(l("HUD masks", "маски интерфейса"));
        }
        if self.protected {
            items.push(l("character protection", "защита персонажа"));
        }
        if items.is_empty() {
            return l(
                "No camera or protection details in the log.",
                "В логе нет сведений о камере и защите изображения.",
            )
            .into();
        }
        format!("{} · {}", l("Logged", "В логе"), items.join(" · "))
    }
}

fn counter(text: &str, name: &str) -> Option<u32> {
    text.split_once(name)?
        .1
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn seconds(line: &str) -> Option<f64> {
    let mut time = line.split_whitespace().next()?.split(':');
    let mut read = || time.next()?.parse::<u32>().ok();
    let (h, m, s, ms) = (read()?, read()?, read()?, read()?);
    (h < 24 && m < 60 && s < 60 && ms < 1000)
        .then(|| (3600 * h + 60 * m + s) as f64 + ms as f64 / 1000.)
}

fn interval(line: &str, b: Backend) -> Option<Interval> {
    let mut r = Interval::default();
    match b {
        Backend::Warp => {
            if !line.contains("Reflex2Warp: frame generation: groups") {
                return None;
            }
            r.generated = counter(line, "generated ")?;
            let original = counter(line, "original ")?;
            r.total = original.checked_add(r.generated)?;
            r.unprotected = counter(line, "without HUD separation ");
            r.missing_camera = counter(line, "missing previous camera ");
        }
        Backend::Mfg => {
            let tail = line.split_once("Frame Warp: ")?.1;
            let (total, details) = tail.split_once(" presents (")?;
            r.total = total.parse().ok()?;
            r.generated = details.split_once(" generated)")?.0.parse().ok()?;
            r.warped = counter(details, "warped ");
            r.still = counter(details, "still ");
            r.learning = counter(details, "learning ");
            r.missing_camera = counter(details, "no camera ");
            r.lead = details
                .split_once(" ms past the camera drawn")
                .and_then(|(head, _)| head.rsplit_once("to "))
                .and_then(|(_, v)| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v >= 0.);
        }
    }
    if r.total == 0 || r.generated > r.total || r.warped.is_some_and(|v| v > r.total) {
        return None;
    }
    r.time = if seconds(line).is_some() {
        line.get(..8).unwrap_or("—")
    } else {
        "—"
    }
    .into();
    Some(r)
}

pub fn parse(log: &str) -> Report {
    let mut report = Report {
        backend: None,
        fg: Generation::Unknown,
        enabled: None,
        hud_warning: false,
        camera: false,
        protected: false,
        hud_detected: false,
        calibrated: false,
        intervals: VecDeque::new(),
    };
    let mut previous: Option<f64> = None;
    let mut presented = None;
    for line in log.lines() {
        let backend = if line.contains("Reflex2Warp: ") {
            Backend::Warp
        } else if line.contains("[MFG Unlock]") {
            Backend::Mfg
        } else {
            continue;
        };
        if report.backend != Some(backend) {
            presented = None;
            report.fg = Generation::Unknown;
            report.intervals.clear();
            report.enabled = None;
            report.hud_warning = false;
            report.camera = false;
            report.protected = false;
            report.hud_detected = false;
            report.calibrated = false;
            previous = None;
            report.backend = Some(backend);
        }
        if line.contains("Reflex2Warp: Frame Warp off") {
            report.enabled = Some(false);
        }
        if line.contains("Reflex2Warp: Frame Warp on") {
            report.enabled = Some(true);
        }
        report.camera |= line.contains("position valid (") && line.contains("forward valid (")
            || line.contains("capture: presented frame") && line.contains("camera: frame ")
            || line.contains("the game's camera positions are used now")
            || counter(line, "camera check ").is_some_and(|n| n > 0);
        report.calibrated |= line.contains("sensitivity measured from the game's camera")
            || line.contains("Frame Warp: the game shows the mouse");
        report.protected |= line
            .split_once(" with character protection")
            .and_then(|(head, _)| head.split_whitespace().next_back()?.parse::<u32>().ok())
            .is_some_and(|n| n > 0);
        report.hud_detected |= counter(line, "HUD found ").is_some_and(|n| n > 0)
            || counter(line, "HUD masks: native ").is_some_and(|n| n > 0)
            || line.contains("HUD masks:") && counter(line, "difference ").is_some_and(|n| n > 0);
        if line.contains("the HUD cannot be found")
            || counter(line, "not warped for want of the HUD ").is_some_and(|n| n > 0)
        {
            report.hud_warning = true;
        }
        if backend == Backend::Warp {
            if line.contains("frame generation: interpolation evaluations stopped") {
                previous = None;
                report.fg = Generation::Stopped;
            } else if line.contains("frame generation: interpolation evaluations active") {
                previous = None;
                report.fg = Generation::Seen(None);
            } else if line.contains("frame generation: groups") {
                if let Some(n @ 2..=6) = counter(line, "matched ") {
                    report.fg = Generation::Seen(Some(n));
                }
            }
        } else if line.contains("frame(s) actually presented") {
            presented = counter(line, "slDLSSGGetState reports ");
        }
        let Some(mut item) = interval(line, backend) else {
            continue;
        };
        if backend == Backend::Mfg && item.generated > 0 {
            let base = item.total - item.generated;
            if base > 0 {
                let ratio = item.total as f64 / base as f64;
                // Keep the last complete group when a menu interrupts frame generation.
                if base >= 10
                    && (ratio - ratio.round()).abs() < 0.03
                    && (2.0..=6.0).contains(&ratio.round())
                {
                    report.fg = Generation::Seen(Some(ratio.round() as u32));
                } else if report.fg == Generation::Unknown {
                    report.fg = Generation::Seen(None);
                }
            }
        }
        let now = seconds(line);
        if let (Some(t), Some(last)) = (now, previous) {
            let dt = (t - last + 86400.0_f64).rem_euclid(86400.);
            // A gap in the log can span menus, a paused session or a lost record.
            if (8.0..=12.0).contains(&dt) {
                item.seconds = Some(dt);
            }
        }
        previous = now;
        report.hud_warning |= item.unprotected.is_some_and(|n| n > 0);
        if report.intervals.len() == 30 {
            report.intervals.pop_front();
        }
        report.intervals.push_back(item);
    }
    if report.fg == Generation::Unknown {
        if let Some(n @ 2..=6) = presented {
            report.fg = Generation::Seen(Some(n));
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(frameview_sdk)]
    #[test]
    fn live_run_distinguishes_toggle_changes_from_an_ini_setting() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let log = dir.join("ReShade.log");
        let ini = dir.join(Backend::Warp.ini());
        std::fs::write(&ini, "[Reflex2Warp]\nEnabled=0").unwrap();
        std::fs::write(&log, "Reflex2Warp: Frame Warp off\n").unwrap();
        let start = || CaptureStart::new(dir, Backend::Warp);
        assert_eq!(start().finish(dir), WarpState::Configured(false));
        let s = start();
        std::fs::write(&log,"Reflex2Warp: Frame Warp off\nReflex2Warp: frame generation: interpolation evaluations active\n").unwrap();
        assert_eq!(s.finish(dir), WarpState::Confirmed(false));
        let s = start();
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        writeln!(f, "Reflex2Warp: FG pictures: 776 with character protection").unwrap();
        assert_eq!(s.finish(dir), WarpState::Confirmed(false));
        let s = start();
        writeln!(f, "Reflex2Warp: Frame Warp on\nReflex2Warp: Frame Warp off").unwrap();
        assert_eq!(s.finish(dir), WarpState::Changed);
        let s = start();
        std::fs::write(&ini, "[Reflex2Warp]\nEnabled=1").unwrap();
        assert_eq!(s.finish(dir), WarpState::Changed);
        let s = start();
        std::fs::write(&log, "new").unwrap();
        assert_eq!(s.finish(dir), WarpState::Unknown);
    }

    #[cfg(frameview_sdk)]
    #[test]
    fn mfg_needs_fresh_evidence_and_reports_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let log = dir.join("ReShade.log");
        let row = "[MFG Unlock] Frame Warp: 756 presents (378 generated), warped 345, still 411\n";
        std::fs::write(&log, row).unwrap();
        for (enabled, expected) in [(0, WarpState::Conflict), (1, WarpState::Confirmed(true))] {
            std::fs::write(
                dir.join(Backend::Mfg.ini()),
                format!("[FrameWarp]\nEnabled={enabled}"),
            )
            .unwrap();
            let start = || CaptureStart::new(dir, Backend::Mfg);
            assert_eq!(start().finish(dir), WarpState::Configured(enabled == 1));
            let s = start();
            std::fs::write(&log, row.repeat(enabled + 2)).unwrap();
            assert_eq!(s.finish(dir), expected);
        }
    }

    #[test]
    fn diagnostics_only_report_observed_features() {
        let r=parse("Reflex2Warp: FG pictures: 711 with character protection\nReflex2Warp: capture: presented frame 3; camera: frame 3\nReflex2Warp: frame generation: HUD masks: native 0, difference 25\nReflex2Warp: sensitivity measured from the game's camera");
        assert!(r.camera && r.calibrated && r.protected && r.hud_detected);
        let r=parse("[MFG Unlock] mfgunlock: slDLSSGGetState reports 2 frame(s) actually presented since its previous call.");
        assert_eq!(r.fg, Generation::Seen(Some(2)));
        assert!(!r.camera && !r.protected && !r.hud_detected);
    }
    #[test]
    fn warp_is_separate_from_fg_and_does_not_invent_corrections() {
        let line="Reflex2Warp: frame generation: groups 1/2 = 0/373, matched 2x; generated 373, original 373, without HUD separation 4";
        let r = parse(&format!(
            "23:59:54:200 {line}\n00:00:04:200 {line}\nReflex2Warp: Frame Warp off"
        ));
        assert_eq!(r.enabled, Some(false));
        assert_eq!(r.fg, Generation::Seen(Some(2)));
        assert!(r.hud_warning);
        let sample = r.intervals.back().unwrap();
        assert_eq!(
            (sample.seconds, sample.total, sample.warped),
            (Some(10.), 746, None)
        );
    }
    #[test]
    fn mfg_keeps_still_frames_separate_and_rejects_bad_totals() {
        let line="[MFG Unlock] mfgunlock: Frame Warp: 756 presents (378 generated), warped 345, still 411, to 7.3 ms past the camera drawn";
        let r=parse(&format!("Reflex2Warp: Frame Warp off\n21:07:39:214 {line}\n21:08:39:214 {line}\n[MFG Unlock] Frame Warp: 2 presents (4 generated)"));
        assert_eq!(r.enabled, None);
        assert_eq!(r.intervals.len(), 2);
        let sample = r.intervals.back().unwrap();
        assert_eq!(
            (sample.seconds, sample.warped, sample.still, sample.lead),
            (None, Some(345), Some(411), Some(7.3))
        );
    }
}
