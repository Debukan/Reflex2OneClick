use crate::library::reg;
use crate::{
    i18n::{language, Language},
    net, theme as t,
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Duration;

const URL: &str =
    "https://us.download.nvidia.com/nvapp/client/11.0.9.603/x64/NVIDIA_app_v11.0.9.603_x64.exe";
const SHA256: &str = "ae929f36c07a3d3ebf73cdf6de275326300a255f32ac07ce23259d8981443e31";

fn supported(version: &str, dir: &Path) -> bool {
    version
        .split('.')
        .next()
        .and_then(|v| v.parse::<u32>().ok())
        .is_some_and(|major| major >= 2)
        && dir.join("bin/FvSDK_x64.dll").is_file()
        && dir.join("nvfvsdksvc_x64.exe").is_file()
}

fn installed() -> bool {
    // FvSvc starts on demand. A stopped service is normal between measurements.
    if reg::read_sz(
        reg::HKLM,
        r"SYSTEM\CurrentControlSet\Services\FvSvc",
        "DisplayName",
    )
    .is_none()
    {
        return false;
    }
    let root = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    reg::subkeys(reg::HKLM, root)
        .iter()
        .filter(|k| k.ends_with("_FrameViewSdk"))
        .any(|key| {
            let sub = format!(r"{root}\{key}");
            let read = |name| reg::read_sz(reg::HKLM, &sub, name);
            match (read("DisplayVersion"), read("InstallLocation")) {
                (Some(version), Some(dir)) => supported(&version, Path::new(&dir)),
                _ => false,
            }
        })
}

fn launch(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{WaitForSingleObject, INFINITE},
        UI::{
            Shell::{
                ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };

    // Keep the verified file read-only until the interactive NVIDIA launcher exits.
    let _guard = std::fs::File::options()
        .read(true)
        .share_mode(1)
        .open(path)?;
    ensure!(
        net::sha256_file(path)? == SHA256,
        "NVIDIA App SHA-256 mismatch"
    );
    let file: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpFile: file.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            return Err(std::io::Error::last_os_error()).context("NVIDIA App");
        }
        ensure!(!info.hProcess.is_null(), "No NVIDIA installer process");
        let result = WaitForSingleObject(info.hProcess, INFINITE);
        CloseHandle(info.hProcess);
        ensure!(result == WAIT_OBJECT_0, "NVIDIA installer wait failed");
    }
    Ok(())
}

enum Event {
    Progress(u8),
    Done(Result<()>),
}

#[derive(Default)]
pub struct Setup {
    detected: Option<bool>,
    job: Option<Receiver<Event>>,
    progress: u8,
    error: Option<String>,
}

impl Setup {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn start(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        self.job = Some(rx);
        self.error = None;
        self.progress = 0;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let dir = tempfile::tempdir()?;
                let path = dir.path().join("NVIDIA_App.exe");
                let client = reqwest::blocking::Client::builder()
                    .timeout(Duration::from_secs(900))
                    .build()?;
                net::download_once(&client, URL, &path, "NVIDIA App", &|pct, _| {
                    let _ = tx.send(Event::Progress(pct));
                })?;
                if tx.send(Event::Progress(100)).is_ok() {
                    launch(&path)?;
                }
                Ok(())
            })();
            let _ = tx.send(Event::Done(result));
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.job else { return };
        ctx.request_repaint_after(Duration::from_millis(300));
        let result = match rx
            .try_recv()
            .map(|first| rx.try_iter().last().unwrap_or(first))
        {
            Err(TryRecvError::Empty) => return,
            Ok(Event::Progress(p)) => {
                self.progress = p;
                return;
            }
            Ok(Event::Done(result)) => result,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("NVIDIA installer stopped")),
        };
        self.job = None;
        self.detected = Some(installed());
        self.error = result.err().map(|e| format!("{e:#}"));
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, lang: Language, settings: bool, ready: bool) {
        let l = language(lang);
        if self.busy() {
            if self.progress == 100 {
                ui.label(l(
                    "Complete the NVIDIA App setup wizard.",
                    "Заверши установку в мастере NVIDIA App.",
                ));
            } else {
                ui.add(
                    egui::ProgressBar::new(self.progress as f32 / 100.)
                        .show_percentage()
                        .text("NVIDIA App"),
                );
            }
            return;
        }
        let detected = *self.detected.get_or_insert_with(installed);
        if detected && !settings {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if detected {
                ui.label(l(
                    "FrameView SDK 2.0 or later detected",
                    "Обнаружен FrameView SDK 2.0 или новее",
                ));
            } else {
                ui.label(l(
                    "FrameView SDK 2.0 not detected",
                    "FrameView SDK 2.0 не обнаружен",
                ));
            }
            if ui.button(l("Check again", "Проверить снова")).clicked() {
                self.detected = Some(installed());
                self.error = None;
            }
        });
        if !detected {
            ui.label(l("For live measurements, download and open the NVIDIA installer (176 MiB). It also installs or updates NVIDIA App. Windows may ask for administrator approval.",
            "Для замеров скачай и открой мастер NVIDIA (176 МиБ). Вместе с SDK он установит или обновит NVIDIA App. Windows может запросить права администратора."));
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(l(
                        "Install FrameView SDK via NVIDIA App",
                        "Установить FrameView SDK через NVIDIA App",
                    )),
                )
                .clicked()
            {
                self.start(ui.ctx());
            }
        }
        if let Some(err) = &self.error {
            ui.colored_label(
                t::WARN,
                format!(
                    "{} · {err}",
                    l(
                        "Setup failed or canceled",
                        "Установка не удалась или отменена"
                    )
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_changed_installer_before_launch() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fake.exe");
        std::fs::write(&path, b"wrong package").unwrap();
        assert!(launch(&path).unwrap_err().to_string().contains("SHA-256"));
    }

    #[test]
    fn setup_is_optional_and_stays_idle_in_every_language() {
        let ctx = egui::Context::default();
        t::install(&ctx);
        for lang in Language::ALL {
            let label = language(lang)(
                "Install FrameView SDK via NVIDIA App",
                "Установить FrameView SDK через NVIDIA App",
            );
            for detected in [true, false] {
                let mut setup = Setup {
                    detected: Some(detected),
                    ..Default::default()
                };
                let mut frame = ctx.run_ui(Default::default(), |ui| setup.ui(ui, lang, true, true));
                frame.textures_delta.clear();
                let button = frame
                    .shapes
                    .iter()
                    .any(|a| matches!(&a.shape,egui::Shape::Text(t) if t.galley.text() == label));
                assert_eq!(button, !detected);
                assert!(!setup.busy());
            }
        }
    }

    #[test]
    fn interrupted_setup_can_be_retried() {
        let (tx, rx) = channel();
        let mut setup = Setup {
            job: Some(rx),
            ..Default::default()
        };
        tx.send(Event::Progress(27)).unwrap();
        let ctx = egui::Context::default();
        setup.poll(&ctx);
        assert!(setup.busy());
        assert_eq!(setup.progress, 27);
        drop(tx);
        setup.poll(&ctx);
        assert!(!setup.busy());
        assert!(setup.error.is_some());
        assert_eq!(setup.detected, Some(installed()));
    }

    #[test]
    fn sdk_requires_both_runtime_files_and_supported_version() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::create_dir(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/FvSDK_x64.dll"), []).unwrap();
        assert!(!supported("2.0", dir));
        std::fs::write(dir.join("nvfvsdksvc_x64.exe"), []).unwrap();
        assert!(!supported("1.4.4999", dir));
        assert!(!supported("unknown", dir));
        assert!(supported("2.0.13102.39269172", dir));
    }
}
