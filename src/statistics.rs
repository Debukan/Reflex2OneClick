//! Statistics stay local. The log describes the selected game's last run.
use crate::frameview::{self, Event, Reading};
use crate::profile::{self, Generation};
use crate::releases::Backend;
use crate::theme as t;
use crate::warp_log::{self, Report};
use eframe::egui::{self, RichText};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

#[derive(Serialize, Deserialize)]
struct Entry {
    game: String,
    label: String,
    reading: Reading,
}

struct Job {
    rx: Receiver<Event>,
    game: String,
    label: String,
    progress: Option<(u32, u64)>,
}

#[derive(Default)]
pub struct Statistics {
    history: Vec<Entry>,
    label: String,
    report: Option<Report>,
    log: PathBuf,
    job: Option<Job>,
    error: Option<String>,
}

fn key(exe: &Path) -> String {
    exe.to_string_lossy().to_lowercase()
}

impl Statistics {
    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        Self {
            history: storage
                .and_then(|s| s.get_string("measurements"))
                .and_then(|v| serde_json::from_str(&v).ok())
                .unwrap_or_default(),
            ..Default::default()
        }
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        if let Ok(v) = serde_json::to_string(&self.history) {
            storage.set_string("measurements", v);
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn refresh(&mut self, exe: &Path) {
        if self.log != exe.with_file_name("ReShade.log") {
            self.label.clear();
            self.error = None;
        }
        self.log = exe.with_file_name("ReShade.log");
        self.report = profile::log_tail(&self.log)
            .ok()
            .map(|log| warp_log::parse(&log));
    }

    fn start(&mut self, exe: &Path, file: Option<PathBuf>, installed: Option<Backend>) {
        let (tx, rx) = channel();
        self.error = None;
        self.job = Some(Job {
            rx,
            game: key(exe),
            label: if self.label.trim().is_empty() && file.is_none() {
                installed.map(Backend::label).unwrap_or_default().into()
            } else {
                self.label.trim().into()
            },
            progress: file.is_none().then_some((0, 0)),
        });
        let exe = exe.to_owned();
        std::thread::spawn(move || {
            let result = match file {
                Some(path) => frameview::import(&path, &exe),
                None => frameview::capture(&exe, &tx),
            };
            let _ = tx.send(Event::Done(result.map_err(|e| format!("{e:#}"))));
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = &mut self.job else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(300));
        let result = match job.rx.try_recv() {
            #[cfg(frameview_sdk)]
            Ok(Event::Tick(s, n)) => {
                job.progress = Some((s, n));
                return;
            }
            Ok(Event::Done(result)) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("FrameView worker stopped".into()),
        };
        let job = self.job.take().unwrap();
        match result {
            Ok(reading) => {
                self.history.insert(
                    0,
                    Entry {
                        game: job.game.clone(),
                        label: job.label.clone(),
                        reading,
                    },
                );
                self.history.truncate(64);
                if key(&self.log) == key(&Path::new(&job.game).with_file_name("ReShade.log")) {
                    self.report = profile::log_tail(&self.log)
                        .ok()
                        .map(|log| warp_log::parse(&log));
                }
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn page(
        &mut self,
        ui: &mut egui::Ui,
        exe: Option<&Path>,
        installed: Option<Backend>,
        ru: bool,
        ready: bool,
    ) {
        let l = crate::gui::language(ru);
        ui.set_max_width(920.);
        ui.set_min_width(500.);
        ui.spacing_mut().item_spacing.y = 9.;
        ui.label(RichText::new(l("Statistics", "Статистика")).font(t::sora(18.)));
        let Some(exe) = exe else {
            ui.label(l(
                "Select a game in Games or Setup first.",
                "Сначала выбери игру в библиотеке или в разделе «Установка».",
            ));
            return;
        };
        if self.log != exe.with_file_name("ReShade.log") {
            self.refresh(exe);
        }
        ui.label(
            RichText::new(exe.display().to_string())
                .font(t::mono(11.5))
                .color(t::TEXT_OFF),
        );
        ui.separator();
        ui.label(RichText::new("NVIDIA FrameView").font(t::plex_semibold(15.)));
        ui.label(l("PC Latency excludes the mouse and display. Third-party Frame Warp may not be reflected in this metric.",
            "Задержка ПК не включает отклик мыши и экрана. Метрика может не учитывать коррекцию стороннего мода."));
        if let Some(progress) = self.job.as_ref().map(|job| job.progress) {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                if let Some((s, n)) = progress {
                    ui.label(format!(
                        "{}   {n}/30   ·   {s}/60 {}",
                        l(
                            "Switch to the game and play.",
                            "Переключись в игру и играй."
                        ),
                        l("s", "с")
                    ));
                } else {
                    ui.label(l("Reading CSV…", "Чтение CSV…"));
                }
                if ui.button(l("Cancel", "Отмена")).clicked() {
                    self.job = None;
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.label(l("Run label", "Метка"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.label)
                        .desired_width(200.)
                        .char_limit(64)
                        .hint_text(l("e.g. Warp · FG ×2", "Например, Warp · FG ×2")),
                );
                if cfg!(frameview_sdk)
                    && ui
                        .add_enabled(
                            ready,
                            egui::Button::new(l("Measure · 30 samples", "Замер · 30 отсчётов")),
                        )
                        .clicked()
                {
                    self.start(exe, None, installed);
                }
                if ui
                    .button(l("Import CSV…", "Импорт CSV…"))
                    .on_hover_text("FrameView_Summary.csv · FrameView_*_Log.csv")
                    .clicked()
                {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter("FrameView", &["csv"])
                        .pick_file()
                    {
                        self.start(exe, Some(p), None);
                    }
                }
            });
            if cfg!(frameview_sdk) {
                ui.label(RichText::new(l("Start the game first. Keep it in the foreground for 30 seconds. Timeout 60 s.",
                    "Сначала запусти игру. После нажатия вернись в игру на 30 секунд. Лимит ожидания 60 с.")).color(t::TEXT_OFF));
            } else {
                ui.label(l(
                    "CSV only in this build. Use FrameView_Summary.csv or *_Log.csv.",
                    "В этой сборке доступен импорт FrameView_Summary.csv или *_Log.csv.",
                ));
            }
        }
        if let Some(e) = &self.error {
            ui.colored_label(
                t::WARN,
                format!(
                    "{}  {e}",
                    l(
                        "Check the NVIDIA service or CSV.",
                        "Проверь службу NVIDIA или файл CSV."
                    )
                ),
            );
        }
        self.table(ui, exe, ru);
        ui.add_space(6.);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(l(
                    "Last session · ReShade.log",
                    "Последний сеанс · ReShade.log",
                ))
                .font(t::plex_semibold(15.)),
            );
            if ui.button(l("Refresh log", "Перечитать лог")).clicked() {
                self.refresh(exe);
            }
        });
        if let Some(r) = &self.report {
            report_ui(ui, r, ru);
        } else {
            ui.label(l(
                "No readable ReShade.log beside this executable.",
                "В папке игры нет доступного ReShade.log.",
            ));
        }
    }

    fn table(&mut self, ui: &mut egui::Ui, exe: &Path, ru: bool) {
        let l = crate::gui::language(ru);
        let path = key(exe);
        let rows: Vec<_> = self
            .history
            .iter()
            .enumerate()
            .filter(|(_, r)| r.game == path)
            .collect();
        if rows.is_empty() {
            return;
        }
        let mut remove = None;
        let number = |x: Option<f64>| {
            x.map_or_else(
                || l("No data", "Нет данных").to_owned(),
                |v| format!("{v:.2}"),
            )
        };
        egui::Grid::new("measurements")
            .striped(true)
            .spacing([16., 8.])
            .show(ui, |ui| {
                ui.strong(l("Newest first", "Сначала новые"));
                ui.strong("FPS");
                ui.strong(l("PC latency, ms", "Задержка ПК, мс"));
                ui.strong(l("Source", "Источник"));
                ui.end_row();
                for &(i, row) in rows.iter().take(8) {
                    let r = &row.reading;
                    ui.add(
                        egui::Label::new(if row.label.is_empty() {
                            "—"
                        } else {
                            &row.label
                        })
                        .truncate(),
                    )
                    .on_hover_text(&row.label);
                    ui.monospace(number(r.fps));
                    let pcl = ui.monospace(number(r.pcl));
                    if r.samples > 0 {
                        pcl.on_hover_text(format!(
                            "{} {}",
                            l("Valid samples", "Замеров задержки"),
                            r.samples
                        ));
                    }
                    ui.add(egui::Label::new(&r.source).truncate())
                        .on_hover_text(&r.source);
                    if ui
                        .small_button("×")
                        .on_hover_text(l("Remove this entry", "Убрать запись"))
                        .clicked()
                    {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
        if let [(_, a), (_, b), ..] = rows.as_slice() {
            if let (Some(new), Some(prev)) = (a.reading.pcl, b.reading.pcl) {
                ui.label(format!(
                    "{} {:+.2} {}",
                    l(
                        "Latest minus previous PC latency",
                        "Изменение задержки ПК к предыдущему замеру"
                    ),
                    new - prev,
                    l("ms", "мс")
                ));
            }
        }
        if let Some(i) = remove {
            self.history.remove(i);
        }
    }
}

fn report_ui(ui: &mut egui::Ui, r: &Report, ru: bool) {
    let l = crate::gui::language(ru);
    let Some(b) = r.backend else {
        ui.label(l(
            "No supported add-on entries.",
            "В логе нет записей поддерживаемых модов.",
        ));
        return;
    };
    let fg = match r.fg {
        Generation::Unknown => l("FG unknown", "Нет данных о FG").into(),
        Generation::Stopped => l("FG stopped", "Генерация остановлена").into(),
        Generation::Seen(Some(n)) => format!("FG ×{n}"),
        Generation::Seen(None) => l("FG detected", "Обнаружена генерация").into(),
    };
    let warp = match r.enabled {
        Some(true) => l("Frame Warp switched on", "Frame Warp включён"),
        Some(false) => l("Frame Warp switched off", "Frame Warp выключен"),
        None if r.intervals.iter().any(|i| i.warped.is_some_and(|n| n > 0)) => {
            l("Corrections recorded", "Есть коррекции кадров")
        }
        _ => l("Correction status unknown", "Нет подтверждения коррекции"),
    };
    ui.colored_label(t::ACCENT, format!("{}   ·   {fg}   ·   {warp}", b.label()));
    if r.hud_warning {
        ui.colored_label(t::WARN,l("The log reports HUD separation issues. Check the minimap during turns and enable HUD protection.",
            "В логе есть проблемы с отделением интерфейса. Проверь мини-карту в поворотах и включи защиту интерфейса."));
    }
    let Some(last) = r.intervals.back() else {
        ui.label(l("No completed intervals.", "Завершённых интервалов нет."));
        return;
    };
    if last.learning.is_some_and(|n| n > 0) {
        ui.label(l(
            "Mouse calibration was in progress. Turn the camera and repeat the test.",
            "Шла калибровка мыши. Поверни камеру и повтори тест.",
        ));
    }
    if last.missing_camera.is_some_and(|n| n > 0) {
        ui.label(l(
            "Some frames lacked camera data.",
            "Для части кадров нет данных камеры.",
        ));
    }
    let value = |x: Option<u32>| x.map_or_else(|| "—".into(), |v| v.to_string());
    let rate = |x: Option<f64>| x.map_or_else(|| "—".into(), |v| format!("{v:.1}"));
    egui::Grid::new("log-samples")
        .striped(true)
        .spacing([14., 7.])
        .show(ui, |ui| {
            ui.strong(l("Time", "Время"));
            ui.strong(l("Base FPS", "Базовый FPS"));
            ui.strong(l("Total FPS", "Итоговый FPS"));
            ui.strong(l("Generated", "Сгенерировано"));
            if b == Backend::Mfg {
                ui.strong(l("Warped", "Коррекции"));
                ui.strong(l("Still", "Без движения"));
                ui.strong(l("Lead, ms", "Опережение, мс"));
            } else {
                ui.strong(l("Without HUD separation", "Без отделения интерфейса"));
            }
            ui.end_row();
            for row in r.intervals.iter().rev() {
                ui.monospace(&row.time);
                ui.monospace(rate(
                    row.seconds.map(|s| (row.total - row.generated) as f64 / s),
                ));
                ui.monospace(rate(row.seconds.map(|s| row.total as f64 / s)));
                ui.monospace(format!("{} / {}", row.generated, row.total));
                if b == Backend::Mfg {
                    ui.monospace(value(row.warped));
                    ui.monospace(value(row.still));
                    ui.monospace(rate(row.lead));
                } else {
                    ui.monospace(value(row.unprotected));
                }
                ui.end_row();
            }
        });
    let text = if b == Backend::Mfg {
        l("Camera lead does not measure latency reduction. Still frames need no movement correction.",
            "Опережение камеры не измеряет выигрыш в задержке. При неподвижной камере коррекция не требуется.")
    } else {
        l(
            "A dash indicates missing data. FPS is estimated from successive log timestamps.",
            "Прочерк означает отсутствие данных. FPS рассчитан по времени между записями лога.",
        )
    };
    ui.label(RichText::new(text).color(t::TEXT_OFF));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurements_are_scoped_to_the_selected_game_in_both_languages() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("witcher3.exe");
        let ctx = egui::Context::default();
        t::install(&ctx);
        let mut stats = Statistics::default();
        for (game, label) in [(key(&exe), "FG-off"), ("other.exe".into(), "hidden-run")] {
            stats.history.push(Entry {
                game,
                label: label.into(),
                reading: Reading::default(),
            });
        }
        for line in [
            "21:09:29:224 [MFG Unlock] Frame Warp: 737 presents (369 generated), warped 356, still 381",
            "20:54:11:587 Reflex2Warp: frame generation: groups 1/2 = 0/373, matched 2x; generated 373, original 373",
        ] {
            std::fs::write(dir.path().join("ReShade.log"),line).unwrap();
            stats.refresh(&exe);
            for ru in [true,false] {
                let mut frame=ctx.run_ui(Default::default(),|ui|stats.page(ui,Some(&exe),None,ru,true));
                frame.textures_delta.clear();
                let has=|s:&str|frame.shapes.iter().any(|a|matches!(&a.shape,egui::Shape::Text(t) if t.galley.text().contains(s)));
                assert!(has("FG-off") && !has("hidden-run"));
                assert!(has(if ru {"Импорт CSV"} else {"Import CSV"}));
                assert!(has(stats.report.as_ref().unwrap().backend.unwrap().label()));
            }
        }
    }
}
