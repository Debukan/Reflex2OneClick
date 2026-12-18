//! FrameView measurements. A missing latency sample is never inferred from FPS.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::mpsc::Sender;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Source {
    #[default]
    Legacy,
    Sdk(u64),
    Csv,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Reading {
    pub fps: Option<f64>,
    pub pcl: Option<f64>,
    pub samples: u64,
    pub source: String,
    #[serde(default)]
    pub origin: Source,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<(f64, Option<f64>)>,
}

fn positive(v: f64) -> Option<f64> {
    (v.is_finite() && v > 0.0 && v < 1_000_000.0).then_some(v)
}

#[derive(Default)]
struct Mean {
    sum: f64,
    count: u64,
}
impl Mean {
    fn push(&mut self, value: f64) {
        if let Some(v) = positive(value) {
            self.sum += v;
            self.count += 1;
        }
    }

    fn value(&self) -> Option<f64> {
        (self.count > 0).then(|| self.sum / self.count as f64)
    }
}

pub enum Event {
    #[cfg(frameview_sdk)]
    Tick(u32, u64),
    Done(Result<Reading, String>, crate::warp_log::WarpState),
}

#[cfg(frameview_sdk)]
pub fn capture(exe: &Path, tx: &Sender<Event>) -> Result<Reading> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    struct Capture<'a> {
        tx: &'a Sender<Event>,
        seconds: u32,
        fps: Mean,
        pcl: Mean,
        series: Vec<(f64, Option<f64>)>,
    }
    extern "C" fn tick(ctx: *mut c_void, fps: f64, pcl: f64) -> i32 {
        // The bridge calls back synchronously on the worker thread and never stores ctx.
        let run = unsafe { &mut *ctx.cast::<Capture<'_>>() };
        run.seconds += 1;
        if let Some(value) = positive(fps) {
            run.series.push((value, positive(pcl)));
        }
        run.fps.push(fps);
        run.pcl.push(pcl);
        i32::from(
            run.seconds < 60
                && run.fps.count < 30
                && run.tx.send(Event::Tick(run.seconds, run.fps.count)).is_ok(),
        )
    }
    extern "C" {
        fn r2oc_capture(
            exe: *const u16,
            ctx: *mut c_void,
            callback: extern "C" fn(*mut c_void, f64, f64) -> i32,
        ) -> u32;
    }
    // A canceled worker can still be releasing the SDK when the next run starts.
    static SESSION: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _session = SESSION
        .try_lock()
        .map_err(|_| anyhow::anyhow!("FrameView busy"))?;
    let path: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut run = Capture {
        tx,
        seconds: 0,
        fps: Mean::default(),
        pcl: Mean::default(),
        series: Vec::with_capacity(30),
    };
    let mut time = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut time) };
    let code = unsafe { r2oc_capture(path.as_ptr(), (&mut run as *mut Capture<'_>).cast(), tick) };
    ensure!(code == 0, "FrameView SDK ({code:#x})");
    ensure!(
        run.fps.count > 0,
        "No foreground samples for {}",
        exe.display()
    );
    Ok(Reading {
        fps: run.fps.value(),
        pcl: run.pcl.value(),
        samples: run.pcl.count,
        source: format!("FrameView SDK · {} / 30", run.fps.count),
        origin: Source::Sdk(run.fps.count),
        timestamp: format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
        ),
        version: None,
        series: run.series,
    })
}

#[cfg(not(frameview_sdk))]
pub fn capture(_: &Path, _: &Sender<Event>) -> Result<Reading> {
    bail!("FrameView SDK unavailable")
}

pub fn import(path: &Path, exe: &Path) -> Result<Reading> {
    use std::io::{BufRead, BufReader};
    let mut input = BufReader::new(std::fs::File::open(path)?);
    let meta = input.get_ref().metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 256 * 1024 * 1024,
        "Expected a CSV up to 256 MiB"
    );
    let start = input
        .fill_buf()?
        .split(|b| *b == b'\n')
        .next()
        .unwrap_or_default();
    let delimiter = if start.contains(&b';') { b';' } else { b',' };
    let mut csv = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .trim(csv::Trim::All)
        .from_reader(input);
    let header = csv.headers()?.clone();
    let index = |name: &str| header.iter().position(|v| v.eq_ignore_ascii_case(name));
    let app = index("Application").context("Missing FrameView Application column")?;
    let avg = index("AvgPCLatency (ms)").or_else(|| index("AvgPCLatency"));
    let pcl = index("MsPCLatency");
    let fps = index("Avg FPS");
    let frame = index("MsBetweenPresents");
    let summary = avg.is_some() || fps.is_some();
    ensure!(
        summary || pcl.is_some() || frame.is_some(),
        "Unsupported FrameView columns"
    );
    let (dropped, pid, chain) = (
        index("Dropped"),
        index("ProcessID"),
        index("SwapChainAddress"),
    );
    let time = index("Timestamp");
    let expected = exe
        .file_name()
        .context("Missing executable name")?
        .to_string_lossy();
    let stem = exe.file_stem().unwrap_or_default().to_string_lossy();
    let source = path.file_name().unwrap_or_default().to_string_lossy();
    let mut last = None;
    let mut intervals = Mean::default();
    let mut samples = Mean::default();
    let mut stream = None;
    for row in csv.records() {
        let row = row?;
        let get = |i: Option<usize>| i.and_then(|n| row.get(n)).unwrap_or_default();
        let name = get(Some(app));
        if name.contains(['/', '\\']) {
            if !name
                .replace('/', "\\")
                .eq_ignore_ascii_case(&exe.to_string_lossy().replace('/', "\\"))
            {
                continue;
            }
        } else if !name.eq_ignore_ascii_case(&expected) && !name.eq_ignore_ascii_case(&stem) {
            continue;
        }
        let number = |i| {
            get(i)
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .and_then(positive)
        };
        if summary {
            // FrameView appends benchmarks. Keep the last matching run, including NA values.
            last = Some(Reading {
                fps: number(fps),
                pcl: number(avg),
                samples: 0,
                source: source.to_string(),
                origin: Source::Csv,
                timestamp: get(time).to_owned(),
                ..Default::default()
            });
        } else if get(dropped) != "1" {
            let key = stream.get_or_insert_with(|| (get(pid).to_owned(), get(chain).to_owned()));
            ensure!(
                key.0 == get(pid) && key.1 == get(chain),
                "Multiple processes or swap chains. Use FrameView_Summary.csv"
            );
            if let Some(v) = number(pcl) {
                samples.push(v);
            }
            if let Some(v) = number(frame) {
                intervals.push(v);
            }
        }
    }
    if let Some(r) = last {
        ensure!(
            r.fps.is_some() || r.pcl.is_some(),
            "No numeric values for {expected}"
        );
        return Ok(r);
    }
    if stream.is_none() {
        bail!("No matching application: {expected}");
    }
    ensure!(
        intervals.count > 0 || samples.count > 0,
        "No numeric samples for {expected}"
    );
    Ok(Reading {
        fps: intervals.value().and_then(|ms| positive(1000. / ms)),
        pcl: samples.value(),
        samples: samples.count,
        source: source.into_owned(),
        origin: Source::Csv,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(text: &str) -> Result<Reading> {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("FrameView.csv");
        std::fs::write(&file, text)?;
        import(&file, Path::new("witcher3.exe"))
    }

    #[test]
    fn summary_keeps_latest_matching_game_and_does_not_invent_pcl() {
        let r = parse("\u{feff}Application;Avg FPS;AvgPCLatency (ms);GPU\nwitcher3;30;20;GPU\nWitcher3.exe;75,4;NA;\"GPU;0\"\nother.exe;120;1;GPU") .unwrap();
        assert_eq!(r.fps, Some(75.4));
        assert_eq!(r.pcl, None);
        assert!(parse("Application,Avg FPS\nother,70").is_err());
    }

    #[test]
    fn dropped_frames_and_different_streams_are_not_mixed() {
        let data = "Application,ProcessID,Dropped,MsPCLatency,MsBetweenPresents\nwitcher3,5,0,20,10\nwitcher3,5,1,100,60\nwitcher3,5,0,NA,20\nwitcher3,5,0,30,30\n";
        let r = parse(data).unwrap();
        assert_eq!((r.fps, r.pcl, r.samples), (Some(50.), Some(25.), 2));
        assert!(parse(&format!("{data}witcher3,9,0,10,5")).is_err());
    }
}
