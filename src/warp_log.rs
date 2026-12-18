//! Read the last session from ReShade. The two add-ons expose different counters.
use crate::profile::{self, Generation};
use crate::releases::Backend;
use std::collections::VecDeque;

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
    pub intervals: VecDeque<Interval>,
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
        intervals: VecDeque::new(),
    };
    let mut previous: Option<f64> = None;
    let mut start = 0;
    let mut offset = 0;
    for line in log.split_inclusive('\n') {
        let line_start = offset;
        offset += line.len();
        let backend = if line.contains("Reflex2Warp: ") {
            Backend::Warp
        } else if line.contains("[MFG Unlock]") {
            Backend::Mfg
        } else {
            continue;
        };
        if report.backend != Some(backend) {
            start = line_start;
            report.intervals.clear();
            report.enabled = None;
            report.hud_warning = false;
            previous = None;
            report.backend = Some(backend);
        }
        if line.contains("Reflex2Warp: Frame Warp off") {
            report.enabled = Some(false);
        }
        if line.contains("Reflex2Warp: Frame Warp on") {
            report.enabled = Some(true);
        }
        if line.contains("the HUD cannot be found") {
            report.hud_warning = true;
        }
        if line.contains("interpolation evaluations ") {
            previous = None;
        }
        let Some(mut item) = interval(line, backend) else {
            continue;
        };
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
    report.fg = profile::generation_log(&log[start..]);
    report
}

#[cfg(test)]
mod tests {
    use super::*;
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
