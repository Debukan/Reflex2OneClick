//! Statistics stay local. The log describes the selected game's last run.
use crate::frameview::{self, Event, Reading, Source};
use crate::i18n::{language, Language};
use crate::profile;
use crate::releases::Backend;
use crate::theme as t;
use crate::warp_log::{self, Report, WarpState};
use eframe::egui::{self, RichText};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

#[derive(Serialize, Deserialize)]
struct Entry {
    game: String,
    label: String,
    reading: Reading,
    #[serde(default)]
    warp: WarpState,
    #[serde(default)]
    backend: Option<Backend>,
}

impl Entry {
    fn run_ui(&self, ui: &mut egui::Ui) {
        ui.vertical(|ui| {
            ui.set_width(144.);
            if let Some(b) = self.backend {
                let version = self.reading.version.as_deref().unwrap_or("—");
                ui.add(egui::Label::new(format!("{} {version}", b.label())).wrap());
            }
            if !self.label.is_empty() {
                ui.add(egui::Label::new(&self.label).wrap());
            } else if self.backend.is_none() {
                ui.label("—");
            }
        });
        let time = &self.reading.timestamp;
        if time.is_empty() {
            ui.label("—");
        } else {
            ui.vertical(|ui| {
                ui.set_width(98.);
                ui.add(
                    egui::Label::new(
                        RichText::new(time.replacen(' ', "\n", 1)).font(t::mono(11.5)),
                    )
                    .wrap(),
                );
            });
        }
    }
}

fn capture_run(
    exe: &Path,
    backend: Option<Backend>,
    tx: &std::sync::mpsc::Sender<Event>,
) -> (anyhow::Result<Reading>, WarpState) {
    #[cfg(frameview_sdk)]
    if let Some((b, dir)) = backend.zip(exe.parent()) {
        let version = crate::installer::installed_version(dir, b);
        let state = warp_log::CaptureStart::new(dir, b);
        let result = frameview::capture(exe, tx).map(|mut r| {
            r.version = version;
            r
        });
        return (result, state.finish(dir));
    }
    #[cfg(not(frameview_sdk))]
    let _ = backend;
    (frameview::capture(exe, tx), WarpState::Unknown)
}

fn warp_label(state: WarpState, lang: Language) -> (&'static str, egui::Color32) {
    let l = language(lang);
    match state {
        WarpState::Confirmed(true) => (l("On", "Вкл."), t::TEXT),
        WarpState::Confirmed(false) => (l("Off", "Выкл."), t::TEXT),
        WarpState::Configured(true) => (l("On · INI", "Вкл. · INI"), t::TEXT_OFF),
        WarpState::Configured(false) => (l("Off · INI", "Выкл. · INI"), t::TEXT_OFF),
        WarpState::Changed => (l("Changed", "Менялся"), t::WARN),
        WarpState::Conflict => (l("Conflict", "Расхождение"), t::WARN),
        WarpState::Unknown => ("—", t::TEXT_OFF),
    }
}

fn csv_text(text: &str) -> String {
    // Labels and imported filenames can otherwise become spreadsheet formulas.
    if text.trim_start().starts_with(['=', '+', '-', '@']) || text.starts_with(['\t', '\r', '\n']) {
        format!("'{text}")
    } else {
        text.into()
    }
}

fn export_csv(
    path: &Path,
    exe: &Path,
    rows: &[(usize, &Entry)],
    lang: Language,
) -> anyhow::Result<()> {
    use std::io::Write;
    let l = language(lang);
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    tmp.write_all(b"\xef\xbb\xbf")?;
    let mut csv = csv::WriterBuilder::new()
        .delimiter(if lang.decimal_comma() { b';' } else { b',' })
        .from_writer(&mut tmp);
    csv.write_record([
        l("Executable", "Игра"),
        l("Date and time", "Дата и время"),
        l("Mod", "Мод"),
        l("Version", "Версия"),
        l("Label", "Метка"),
        "Frame Warp",
        "FPS",
        l("PC latency (ms)", "Задержка ПК (мс)"),
        l("PC latency samples", "Отсчёты задержки"),
        l("Source", "Источник"),
    ])?;
    let game = exe.file_name().unwrap_or_default().to_string_lossy();
    let number = |x: Option<f64>| {
        x.map(|v| {
            let s = format!("{v:.2}");
            if lang.decimal_comma() {
                s.replace('.', ",")
            } else {
                s
            }
        })
        .unwrap_or_default()
    };
    for (_, row) in rows {
        let r = &row.reading;
        let state = if row.warp == WarpState::Unknown {
            ""
        } else {
            warp_label(row.warp, lang).0
        };
        csv.write_record([
            csv_text(&game),
            csv_text(&r.timestamp),
            row.backend.map_or("", Backend::label).into(),
            csv_text(r.version.as_deref().unwrap_or_default()),
            csv_text(&row.label),
            state.into(),
            number(r.fps),
            number(r.pcl),
            r.samples.to_string(),
            csv_text(&r.source),
        ])?;
    }
    csv.flush()?;
    drop(csv);
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

struct Job {
    rx: Receiver<Event>,
    game: String,
    label: String,
    backend: Option<Backend>,
    progress: Option<(u32, u64)>,
}

#[derive(Default)]
pub struct Statistics {
    #[cfg(frameview_sdk)]
    pub setup: crate::frameview_setup::Setup,
    history: Vec<Entry>,
    label: String,
    report: Option<Report>,
    log: PathBuf,
    job: Option<Job>,
    error: Option<String>,
    comparison: [usize; 2],
    dirty: bool,
    recovery: Option<String>,
    export_status: Option<Result<usize, String>>,
}

fn key(exe: &Path) -> String {
    exe.to_string_lossy().replace('/', "\\").to_lowercase()
}

impl Statistics {
    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut stats = Self::default();
        let Some(raw) = storage.and_then(|s| s.get_string("measurements")) else {
            return stats;
        };
        let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) else {
            stats.recovery = Some(raw);
            return stats;
        };
        let count = rows.len();
        for value in rows {
            if let Ok(mut entry) = serde_json::from_value::<Entry>(value) {
                entry.game = key(Path::new(&entry.game));
                let r = &mut entry.reading;
                // Older builds stored the sample count only in the display string.
                if r.origin == Source::Legacy {
                    if let Some(n) = r
                        .source
                        .strip_prefix("FrameView SDK · ")
                        .and_then(|s| s.strip_suffix(" / 30"))
                        .and_then(|s| s.parse().ok())
                    {
                        r.origin = Source::Sdk(n);
                    }
                }
                stats.history.push(entry);
            }
        }
        if stats.history.len() != count {
            stats.recovery = Some(raw);
        }
        stats
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        if let Some(raw) = &self.recovery {
            storage.set_string("measurements_recovery", raw.clone());
        }
        if let Ok(v) = serde_json::to_string(&self.history) {
            storage.set_string("measurements", v);
        }
    }

    pub fn busy(&self) -> bool {
        #[cfg(frameview_sdk)]
        if self.setup.busy() {
            return true;
        }
        self.job.is_some()
    }

    pub fn refresh(&mut self, exe: &Path) {
        if self.log != exe.with_file_name("ReShade.log") {
            self.label.clear();
            self.error = None;
            self.export_status = None;
            self.comparison = [1, 0];
        }
        self.log = exe.with_file_name("ReShade.log");
        self.read_log();
    }

    fn read_log(&mut self) {
        self.report = profile::log_tail(&self.log)
            .ok()
            .map(|log| warp_log::parse(&log));
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        exe: &Path,
        file: Option<PathBuf>,
        installed: Option<Backend>,
    ) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let backend = installed.filter(|_| file.is_none());
        self.error = None;
        self.export_status = None;
        self.job = Some(Job {
            rx,
            game: key(exe),
            label: self.label.trim().into(),
            backend,
            progress: file.is_none().then_some((0, 0)),
        });
        let exe = exe.to_owned();
        std::thread::spawn(move || {
            let (result, warp) = match file {
                Some(path) => (frameview::import(&path, &exe), WarpState::Unknown),
                None => capture_run(&exe, backend, &tx),
            };
            let _ = tx.send(Event::Done(result.map_err(|e| format!("{e:#}")), warp));
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        #[cfg(frameview_sdk)]
        self.setup.poll(ctx);
        let Some(job) = &mut self.job else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(300));
        // After a minimized run only the newest progress event or final result matters.
        let latest = job
            .rx
            .try_recv()
            .map(|first| job.rx.try_iter().last().unwrap_or(first));
        let (result, warp) = match latest {
            #[cfg(frameview_sdk)]
            Ok(Event::Tick(s, n)) => {
                job.progress = Some((s, n));
                return;
            }
            Ok(Event::Done(result, warp)) => (result, warp),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                (Err("FrameView worker stopped".into()), WarpState::Unknown)
            }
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
                        warp,
                        backend: job.backend,
                    },
                );
                self.history.truncate(64);
                self.dirty = true;
                self.comparison = [1, 0];
                if key(&self.log) == key(&Path::new(&job.game).with_file_name("ReShade.log")) {
                    self.read_log();
                }
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn flush_changes(&mut self, storage: Option<&mut (dyn eframe::Storage + 'static)>) {
        if self.dirty {
            if let Some(storage) = storage {
                self.save(storage);
                storage.flush();
                self.dirty = false;
            }
        }
    }

    pub fn page(
        &mut self,
        ui: &mut egui::Ui,
        exe: Option<&Path>,
        installed: Option<Backend>,
        lang: Language,
        ready: bool,
    ) {
        let l = language(lang);
        ui.set_max_width(920.);
        ui.set_min_width(500.);
        ui.spacing_mut().item_spacing.y = 9.;
        ui.label(RichText::new(l("Statistics", "Статистика")).font(t::sora(18.)));
        #[cfg(frameview_sdk)]
        self.setup.ui(ui, lang, false, ready && self.job.is_none());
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
        let title = if cfg!(frameview_sdk) {
            "NVIDIA FrameView · Full"
        } else {
            "FrameView CSV · Lite"
        };
        ui.label(RichText::new(title).font(t::plex_semibold(15.)));
        ui.label(l("PC Latency excludes the mouse and display. Third-party Frame Warp may not be reflected in this metric.",
            "Задержка ПК не включает отклик мыши и экрана. Метрика может не учитывать коррекцию стороннего мода."));
        self.measurement_controls(ui, exe, installed, lang, ready);
        if self.recovery.is_some() {
            ui.colored_label(
                t::WARN,
                l(
                    "Unreadable history entries skipped. Original data retained for recovery.",
                    "Повреждённые записи пропущены. Исходные данные сохранены для восстановления.",
                ),
            );
        }
        self.table(ui, exe, lang);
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
            if r.backend.is_some() && r.backend != installed {
                ui.colored_label(t::WARN, l("Log and installation differ. Check the game path and refresh after launching.",
                    "Лог не совпадает с установкой. Проверь путь игры и обнови лог после запуска."));
            }
            report_ui(ui, r, lang);
        } else {
            ui.label(l(
                "No readable ReShade.log beside this executable.",
                "В папке игры нет доступного ReShade.log.",
            ));
        }
    }

    fn measurement_controls(
        &mut self,
        ui: &mut egui::Ui,
        exe: &Path,
        installed: Option<Backend>,
        lang: Language,
        ready: bool,
    ) {
        let l = language(lang);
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
                            ready && !self.busy(),
                            egui::Button::new(l("Measure · 30 samples", "Замер · 30 отсчётов")),
                        )
                        .clicked()
                {
                    self.start(ui.ctx(), exe, None, installed);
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
                        self.start(ui.ctx(), exe, Some(p), None);
                    }
                }
                let path = key(exe);
                if ui
                    .add_enabled(
                        self.history.iter().any(|e| e.game == path),
                        egui::Button::new(l("Export CSV…", "Экспорт CSV…")),
                    )
                    .on_hover_text(l(
                        "All saved runs for this game",
                        "Все сохранённые замеры этой игры",
                    ))
                    .clicked()
                {
                    if let Some(file) = rfd::FileDialog::new()
                        .add_filter("CSV", &["csv"])
                        .set_file_name("Reflex2OneClick.csv")
                        .save_file()
                    {
                        let rows = Self::game_rows(&self.history, &path);
                        self.export_status = Some(
                            export_csv(&file, exe, &rows, lang)
                                .map(|_| rows.len())
                                .map_err(|e| e.to_string()),
                        );
                    }
                }
            });
            match &self.export_status {
                Some(Ok(count)) => {
                    ui.label(format!(
                        "{} {count}",
                        l("Exported runs", "Сохранено замеров")
                    ));
                }
                Some(Err(e)) => {
                    ui.colored_label(
                        t::WARN,
                        format!("{} · {e}", l("Export failed", "Ошибка экспорта")),
                    );
                }
                None => {}
            }
            if cfg!(frameview_sdk) {
                ui.label(RichText::new(l("Start the game first. Keep it in the foreground for 30 seconds. Timeout 60 s.",
                    "Сначала запусти игру. После нажатия вернись в игру на 30 секунд. Лимит ожидания 60 с.")).color(t::TEXT_OFF));
            } else {
                ui.label(l(
                    "Import FrameView_Summary.csv or *_Log.csv. Live measurements require Full.",
                    "Импортируй FrameView_Summary.csv или *_Log.csv. Для замеров в игре нужна версия Full.",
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
    }

    fn game_rows<'a>(history: &'a [Entry], path: &str) -> Vec<(usize, &'a Entry)> {
        history
            .iter()
            .enumerate()
            .filter(|(_, r)| r.game == path)
            .collect()
    }

    fn table(&mut self, ui: &mut egui::Ui, exe: &Path, lang: Language) {
        let l = language(lang);
        let path = key(exe);
        let rows = Self::game_rows(&self.history, &path);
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
        ui.label(
            RichText::new(l(
                "Newest first. Select A as the baseline and B to compare.",
                "Сначала новые. Выбери исходный замер A и сравни с ним B.",
            ))
            .color(t::TEXT_OFF),
        );
        egui::Grid::new("measurements")
            .striped(true)
            .spacing([10., 8.])
            .show(ui, |ui| {
                ui.strong("A");
                ui.strong("B");
                ui.strong(l("Run / version", "Замер / версия"));
                ui.strong(l("Date and time", "Дата и время"));
                ui.strong("Frame Warp");
                ui.strong("FPS");
                ui.strong(l("PC latency, ms", "Задержка ПК, мс"));
                ui.strong(l("Source", "Источник"));
                ui.end_row();
                for (n, &(i, row)) in rows.iter().take(8).enumerate() {
                    let r = &row.reading;
                    for j in 0..2 {
                        if rows.len() == 1 {
                            ui.label(if j == 0 { "A" } else { "—" });
                            continue;
                        }
                        if ui.radio(self.comparison[j] == n, "").clicked() {
                            if self.comparison[1 - j] == n {
                                self.comparison.swap(0, 1);
                            } else {
                                self.comparison[j] = n;
                            }
                        }
                    }
                    row.run_ui(ui);
                    let (status, color) = warp_label(row.warp, lang);
                    ui.colored_label(color, status);
                    ui.monospace(number(r.fps));
                    let pcl = ui.monospace(number(r.pcl));
                    if r.samples > 0 {
                        pcl.on_hover_text(format!(
                            "{} {}",
                            l("Valid samples", "Замеров задержки"),
                            r.samples
                        ));
                    }
                    let source = match r.origin {
                        Source::Sdk(n) => format!("SDK {n}/30"),
                        Source::Csv => "CSV".into(),
                        Source::Legacy => l("Legacy", "Архив").into(),
                    };
                    ui.monospace(source).on_hover_text(&r.source);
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
        ui.label(RichText::new(l("INI = setting only. A dash means unknown. Hover over the source for details.",
            "INI — только настройка, прочерк — нет данных. Наведи курсор на источник для подробностей.")).color(t::TEXT_OFF));
        let [a, b] = self.comparison;
        if let (Some((_, left)), Some((_, right))) = (rows.get(a), rows.get(b)) {
            if [left.warp, right.warp]
                .iter()
                .any(|s| matches!(s, WarpState::Changed | WarpState::Conflict))
            {
                ui.colored_label(t::WARN,l("The switch changed or conflicts with the log. Repeat with a stable setting.",
                    "Режим менялся или расходится с логом. Повтори замер без переключений."));
            }
            comparison_ui(ui, &left.reading, &right.reading, lang);
        } else if let Some((_, row)) = rows.first() {
            if !row.reading.series.is_empty() {
                chart(ui, &row.reading, None, lang);
            }
        }
        if let Some(i) = remove {
            self.history.remove(i);
            self.export_status = None;
            self.comparison = [1, 0];
            self.dirty = true;
        }
    }
}

fn delta(a: Option<f64>, b: Option<f64>, unit: &str) -> String {
    match (a, b) {
        (Some(a), Some(b)) if a > 0. => {
            format!("{:+.2} {unit} ({:+.1}%)", b - a, (b - a) * 100. / a)
        }
        _ => "—".to_owned(),
    }
}

fn comparison_ui(ui: &mut egui::Ui, a: &Reading, b: &Reading, lang: Language) {
    let l = language(lang);
    ui.horizontal_wrapped(|ui| {
        ui.strong("B − A");
        ui.label(delta(a.fps, b.fps, "FPS"));
        ui.separator();
        ui.label(format!(
            "{}   {}",
            l("PC latency", "Задержка ПК"),
            delta(a.pcl, b.pcl, l("ms", "мс"))
        ));
    });
    if !a.series.is_empty() || !b.series.is_empty() {
        chart(ui, a, Some(b), lang);
    }
}

fn chart(ui: &mut egui::Ui, a: &Reading, b: Option<&Reading>, lang: Language) {
    let l = language(lang);
    let runs = [
        ("A", Some(a), egui::Color32::from_rgb(109, 196, 243)),
        ("B", b, t::WARN),
    ];
    ui.horizontal(|ui| {
        for (name, run, color) in runs {
            if run.is_some_and(|r| !r.series.is_empty()) {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(9., 12.), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.5, color);
                ui.colored_label(color, name);
            }
        }
        ui.label(l(
            "Samples in order · gaps mean missing data",
            "По порядку отсчётов · пропуски означают отсутствие данных",
        ));
    });
    let width = ui.available_width().clamp(480., 880.);
    for (latency, title) in [
        (false, "FPS"),
        (true, l("PC latency, ms", "Задержка ПК, мс")),
    ] {
        let value = |(fps, pcl): &(f64, Option<f64>)| if latency { *pcl } else { Some(*fps) };
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        let mut count = 2;
        for r in [Some(a), b].into_iter().flatten() {
            count = count.max(r.series.len());
            for v in r.series.iter().filter_map(value) {
                min = min.min(v);
                max = max.max(v);
            }
        }
        if !min.is_finite() {
            continue;
        }
        let (outer, response) =
            ui.allocate_exact_size(egui::vec2(width, 70.), egui::Sense::hover());
        let p = ui.painter_at(outer);
        p.rect_filled(outer, 5., t::HEADER);
        let rect = egui::Rect::from_min_max(
            outer.min + egui::vec2(156., 10.),
            outer.max - egui::vec2(10., 10.),
        );
        p.text(
            outer.left_center() + egui::vec2(8., 0.),
            egui::Align2::LEFT_CENTER,
            title,
            t::plex(12.),
            t::TEXT_SOFT,
        );
        for (v, y) in [(max, rect.top()), (min, rect.bottom())] {
            p.text(
                egui::pos2(rect.left() - 6., y),
                egui::Align2::RIGHT_CENTER,
                format!("{v:.1}"),
                t::mono(10.),
                t::TEXT_OFF,
            );
            p.hline(rect.x_range(), y, egui::Stroke::new(1., t::BORDER_STRONG));
        }
        let step = rect.width() / (count - 1) as f32;
        let hover = response
            .hover_pos()
            .filter(|pos| rect.contains(*pos))
            .map(|pos| ((pos.x - rect.left()) / step).round() as usize);
        let mut tip = String::new();
        for (name, run, color) in runs {
            let Some(run) = run else { continue };
            let mut last = None;
            for (i, sample) in run.series.iter().enumerate() {
                let Some(v) = value(sample) else {
                    last = None;
                    continue;
                };
                let y = if max == min {
                    0.5
                } else {
                    ((max - v) / (max - min)) as f32
                };
                let point = egui::pos2(
                    rect.left() + i as f32 * step,
                    rect.top() + y * rect.height(),
                );
                if let Some(prev) = last {
                    p.line_segment([prev, point], egui::Stroke::new(1.6, color));
                }
                if hover == Some(i) {
                    tip.push_str(&format!("{name} #{}   {v:.2}   ", i + 1));
                    p.circle_filled(point, 3.8, color);
                }
                p.circle_filled(point, 1.8, color);
                last = Some(point);
            }
        }
        if !tip.is_empty() {
            response.on_hover_text(tip);
        }
    }
}

fn report_ui(ui: &mut egui::Ui, r: &Report, lang: Language) {
    let l = language(lang);
    let Some(b) = r.backend else {
        ui.label(l(
            "No supported add-on entries.",
            "В логе нет записей поддерживаемых модов.",
        ));
        return;
    };
    let fg = r.generation_label(lang);
    let warp = match r.enabled {
        Some(true) => l("Frame Warp switched on", "Frame Warp включён"),
        Some(false) => l("Frame Warp switched off", "Frame Warp выключен"),
        None if r.intervals.iter().any(|i| i.warped.is_some_and(|n| n > 0)) => {
            l("Corrections recorded", "Есть коррекции кадров")
        }
        _ => l("Correction status unknown", "Нет подтверждения коррекции"),
    };
    ui.colored_label(t::ACCENT, format!("{}   ·   {fg}   ·   {warp}", b.label()));
    ui.label(r.evidence(lang));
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

    #[derive(Default)]
    struct Store {
        data: String,
        writes: u32,
    }

    impl eframe::Storage for Store {
        fn remove_string(&mut self, key: &str) {
            assert_eq!(key, "measurements");
            self.data.clear();
        }
        fn get_string(&self, key: &str) -> Option<String> {
            (key == "measurements").then(|| self.data.clone())
        }
        fn set_string(&mut self, key: &str, value: String) {
            assert_eq!(key, "measurements");
            self.data = value;
        }
        fn flush(&mut self) {
            self.writes += 1;
        }
    }

    #[test]
    fn history_uses_the_same_key_for_windows_path_separators() {
        assert_eq!(
            key(Path::new("D:/Games/Example/game.exe")),
            key(Path::new(r"d:\games\example\game.exe"))
        );
    }

    #[test]
    fn history_recovers_good_entries_and_keeps_original() {
        let entry = r#"{"game":"x","label":"previous","reading":{"fps":81.5,"pcl":58.03,"samples":28,"source":"FrameView SDK · 30 / 30"}}"#;
        let raw = format!("[{entry},{{}}, {entry}]");
        let store = Store {
            data: raw.clone(),
            writes: 0,
        };
        let stats = Statistics::load(Some(&store));
        assert_eq!(stats.history.len(), 2);
        assert_eq!(stats.history[0].reading.origin, Source::Sdk(30));
        assert_eq!(stats.recovery.as_deref(), Some(raw.as_str()));
        assert!(stats.history[1].reading.timestamp.is_empty());
        let broken = Statistics::load(Some(&Store {
            data: "[".into(),
            writes: 0,
        }));
        assert_eq!(broken.recovery.as_deref(), Some("["));
    }

    #[test]
    fn localized_csv_preserves_metadata_and_handles_missing_samples() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("выгрузка.csv");
        let row = Entry {
            game: "witcher3.exe".into(),
            label: "=2+2".into(),
            backend: Some(Backend::Warp),
            warp: WarpState::Configured(false),
            reading: Reading {
                timestamp: "2026-12-19 13:15:12".into(),
                version: Some("v0.7.3".into()),
                fps: Some(77.125),
                source: "FrameView SDK · 30 / 30".into(),
                origin: Source::Sdk(30),
                ..Default::default()
            },
        };
        for lang in Language::ALL {
            export_csv(
                &file,
                Path::new("C:/Games/witcher3.exe"),
                &[(0, &row); 10],
                lang,
            )
            .unwrap();
            let mut reader = csv::ReaderBuilder::new()
                .delimiter(if lang == Language::English {
                    b','
                } else {
                    b';'
                })
                .from_path(&file)
                .unwrap();
            if lang == Language::Spanish {
                assert_eq!(&reader.headers().unwrap()[7], "Latencia del PC (ms)");
            }
            let rows = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
            assert_eq!(rows.len(), 10);
            assert_eq!(&rows[0][0], "witcher3.exe");
            assert_eq!(&rows[0][1], row.reading.timestamp.as_str());
            assert_eq!(&rows[0][3], "v0.7.3");
            assert_eq!(&rows[0][4], "'=2+2");
            assert_eq!(
                &rows[0][6],
                if lang == Language::English {
                    "77.12"
                } else {
                    "77,12"
                }
            );
            assert_eq!(&rows[0][7], "");
        }
    }

    #[test]
    fn pending_result_survives_without_drawing_a_window() {
        let mut store=Store {
            data:r#"[{"game":"x","label":"previous","reading":{"fps":81.5,"pcl":58.03,"samples":28,"source":"FrameView SDK · 30 / 30"}}]"#.into(),
            writes:0,
        };
        let mut stats = Statistics::load(Some(&store));
        let (tx, rx) = channel();
        stats.job = Some(Job {
            rx,
            game: "x".into(),
            label: "new".into(),
            backend: Some(Backend::Warp),
            progress: None,
        });
        #[cfg(frameview_sdk)]
        for i in 1..30 {
            tx.send(Event::Tick(i, i.into())).unwrap();
        }
        tx.send(Event::Done(
            Ok(Reading {
                series: vec![(70., None), (71., Some(55.))],
                ..Default::default()
            }),
            WarpState::Changed,
        ))
        .unwrap();
        stats.poll(&egui::Context::default());
        stats.flush_changes(Some(&mut store));
        stats.flush_changes(Some(&mut store));
        assert_eq!(store.writes, 1);
        let loaded = Statistics::load(Some(&store));
        assert_eq!(loaded.history.len(), 2);
        assert_eq!(loaded.history[1].warp, WarpState::Unknown);
        assert_eq!(loaded.history[0].warp, WarpState::Changed);
        assert_eq!(loaded.history[0].reading.series[0], (70., None));
    }

    #[test]
    fn comparison_uses_baseline_and_respects_missing_latency() {
        assert_eq!(delta(Some(80.), Some(72.), "FPS"), "-8.00 FPS (-10.0%)");
        assert_eq!(delta(Some(50.), Some(55.), "ms"), "+5.00 ms (+10.0%)");
        assert_eq!(delta(None, Some(55.), "ms"), "—");
        assert_eq!(delta(Some(0.), Some(55.), "ms"), "—");
    }

    #[test]
    fn measurements_are_scoped_to_the_selected_game_in_all_languages() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("witcher3.exe");
        let ctx = egui::Context::default();
        t::install(&ctx);
        let mut stats = Statistics::default();
        for (game, label) in [
            (key(&exe), "FG-off"),
            ("other.exe".into(), "hidden-run"),
            (key(&exe), "FG-on"),
        ] {
            stats.history.push(Entry {
                game,
                label: label.into(),
                reading: Reading {
                    fps: Some(80.),
                    pcl: Some(50.),
                    samples: 2,
                    source: "FrameView SDK · 30 / 30".into(),
                    origin: Source::Sdk(30),
                    timestamp: "2026-12-19 00:11:12".into(),
                    version: None,
                    series: vec![(80., Some(50.)), (80., None), (80., Some(50.))],
                },
                warp: WarpState::Unknown,
                backend: None,
            });
        }
        for line in [
            "21:09:29:224 [MFG Unlock] Frame Warp: 737 presents (369 generated), warped 356, still 381",
            "20:54:11:587 Reflex2Warp: frame generation: groups 1/2 = 0/373, matched 2x; generated 373, original 373",
        ] {
            std::fs::write(dir.path().join("ReShade.log"),line).unwrap();
            stats.refresh(&exe);
            for lang in Language::ALL {
                let mut frame=ctx.run_ui(Default::default(),|ui|stats.page(ui,Some(&exe),None,lang,true));
                frame.textures_delta.clear();
                let has=|s:&str|frame.shapes.iter().any(|a|matches!(&a.shape,egui::Shape::Text(t) if t.galley.text().contains(s)));
                assert!(has("FG-off") && !has("hidden-run"));
                assert_eq!(has(language(lang)("Measure · 30 samples", "Замер · 30 отсчётов")), cfg!(frameview_sdk));
                assert!(has(if cfg!(frameview_sdk) { "NVIDIA FrameView · Full" } else { "FrameView CSV · Lite" }));
                assert!(has(language(lang)("Export CSV…", "Экспорт CSV…")));
                assert!(has("SDK 30/30") && has("B − A") && has("FG-on"));
                assert!(has(language(lang)("Import CSV…", "Импорт CSV…")));
                assert!(has(stats.report.as_ref().unwrap().backend.unwrap().label()));
            }
        }
    }
}
