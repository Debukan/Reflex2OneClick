//! Game library, per-game setup and background installer jobs.

use crate::app_update::{self, Check, Pending};
use crate::game::{self, GameStatus};
use crate::i18n::{language, Language};
use crate::installer::{self, Settings};
use crate::library::{self, Game, Store};
use crate::logo;
use crate::net;
use crate::releases::{Backend, Release};
use crate::theme::{self as t};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, Stroke, StrokeKind, Vec2,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;

enum Msg {
    Progress(u8, String),
    Log(LogLine),
    Finished(Result<String, String>),
}

enum AppUpdate {
    Idle,
    Checking(Receiver<anyhow::Result<Check>>),
    Checked(Check),
    Downloading(Receiver<anyhow::Result<Pending>>),
    Failed(String),
    Restarting,
}

fn update_job<T: Send + 'static>(
    ctx: &egui::Context,
    job: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Receiver<anyhow::Result<T>> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    thread::spawn(move || {
        let _ = tx.send(job());
        ctx.request_repaint();
    });
    rx
}

#[derive(Clone)]
enum LogLine {
    Step(String),
    Ok(String),
    Fail(String),
    Plain(String),
}

pub struct App {
    statistics: crate::statistics::Statistics,
    profile: Option<crate::profile::Profile>,
    manual: Vec<&'static str>,
    include_manual: bool,
    exe_text: String,
    status: Option<Result<Arc<GameStatus>, String>>,
    running: bool,
    progress: u8,
    progress_msg: String,
    log: Vec<LogLine>,
    rx: Option<Receiver<Msg>>,
    confirm_remove: bool,
    last_error: Option<String>,
    candidates: Vec<PathBuf>,
    resolved_exe: Option<PathBuf>,
    /// A card whose install just finished and whose state has to be re-read.
    pending_refresh: Option<usize>,
    /// Repair visible games one at a time in display order.
    update_queue: Vec<usize>,
    /// Retain each game's log across batch repairs.
    game_logs: HashMap<PathBuf, Vec<LogLine>>,
    /// The card being installed from the Games page, so the progress is shown
    /// where the user started it instead of throwing them onto another page.
    updating: Option<usize>,
    /// One refreshed card, after its install finished.
    meta_one_rx: Option<Receiver<(usize, GameMeta)>>,
    page: Page,
    games: Vec<Game>,
    game_order: Vec<usize>,
    order_newest: bool,
    scanning: bool,
    scan_rx: Option<Receiver<Vec<Game>>>,
    /// Per game: decoded poster texture, or `None` once decoding failed.
    posters: HashMap<usize, Option<egui::TextureHandle>>,
    poster_rx: Option<Receiver<(usize, Option<egui::ColorImage>)>>,
    meta: HashMap<usize, GameMeta>,
    meta_rx: Option<Receiver<(usize, GameMeta)>>,
    search: String,
    /// Official store marks (Simple Icons, CC0), white on transparent, tinted at paint time.
    store_icons: HashMap<Store, egui::TextureHandle>,
    kofi_icon: Option<egui::TextureHandle>,
    settings: Settings,
    latest: HashMap<Backend, Result<Release, String>>,
    release_rx: Receiver<(Backend, Result<Release, String>)>,
    app_update: AppUpdate,
    restart_tx: Sender<Pending>,
    confirm_dx12: bool,
    dlss_choice: Option<PathBuf>,
    /// Collapsed install log shows a one-line summary.
    log_expanded: bool,
    /// First-run tip dismissed (also persisted in eframe storage / settings).
    tip_dismissed: bool,
}

pub const KOFI_URL: &str = "https://ko-fi.com/kindiboy";
/// Ko-fi's brand red.
const KOFI_RED: Color32 = Color32::from_rgb(0xff, 0x5e, 0x5b);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Games,
    Setup,
    Statistics,
    Settings,
    About,
}

/// What a poster card asked for this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CardAction {
    #[default]
    None,
    /// Left click: open the game on the Setup page.
    Open,
    /// Install or repair from the card or its context menu.
    Update,
    /// Right click ▸ Forget: drop a hand-added game from the list.
    Forget,
}

/// What the tool knows about an installed game without touching it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct GameMeta {
    api: String,
    has_dlss: bool,
    addon: bool,
    ready: bool,
    /// This tool installed into that folder.
    installed: bool,
    /// Components eligible for batch repair. GitHub updates require explicit selection in Setup.
    stale: Vec<String>,
    rt_likely: bool,
    unreal_likely: bool,
    unity_likely: bool,
    re_engine: bool,
    problem: Option<String>,
    /// Canonical Shipping (or best) exe.
    exe: PathBuf,
}

fn repair_queue(visible: &[usize], meta: &HashMap<usize, GameMeta>) -> Vec<usize> {
    visible
        .iter()
        .copied()
        .filter(|i| {
            meta.get(i)
                .is_some_and(|m| m.installed && !m.stale.is_empty())
        })
        .collect()
}

fn meta_from_status(st: &GameStatus) -> GameMeta {
    let dir = st.game_dir();
    let installed = st.managed_mod();
    GameMeta {
        api: match st.api {
            game::Api::Dx12 => "DirectX 12",
            game::Api::Dx11 => "DirectX 11",
            other => other.label(),
        }
        .into(),
        has_dlss: !st.dlss_dirs.is_empty(),
        addon: st.addon || st.mfg,
        ready: st.complete() && st.problems.is_empty(),
        installed,
        stale: if installed && !st.complete() && st.problems.is_empty() {
            vec!["Missing components".into()]
        } else {
            vec![]
        },
        rt_likely: game::rt_likely(dir),
        unreal_likely: game::unreal_likely(&st.exe, dir),
        unity_likely: game::unity_likely(dir),
        re_engine: dir.join(game::RE_ENGINE_PAK).is_file(),
        problem: st.problems.first().cloned(),

        exe: st.exe.clone(),
    }
}

/// Last known state of every game, kept on disk so the cards (above all
/// "Installed by this tool") show the moment the window opens instead of after
/// a full re-inspection of the library.
fn meta_cache_path() -> PathBuf {
    crate::data_dir().join("library-cache.json")
}

fn cache_key(dir: &Path) -> String {
    dir.to_string_lossy().to_ascii_lowercase()
}

fn load_meta_cache() -> HashMap<String, GameMeta> {
    std::fs::read_to_string(meta_cache_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_meta_cache(m: &HashMap<String, GameMeta>) {
    let p = meta_cache_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(t) = serde_json::to_string(m) {
        let _ = std::fs::write(p, t);
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, restart_tx: Sender<Pending>) -> Self {
        t::install(&cc.egui_ctx);
        logo::set_taskbar_icon(cc);
        #[cfg(windows)]
        setup_window_drag(cc);
        let (tx, release_rx) = channel();
        for b in [Backend::Warp, Backend::Mfg] {
            let tx = tx.clone();
            let ctx = cc.egui_ctx.clone();
            thread::spawn(move || {
                let _ = tx.send((b, b.latest().map_err(|e| format!("{e:#}"))));
                ctx.request_repaint();
            });
        }
        let mut app = Self::from_storage(cc.storage, release_rx, restart_tx);
        app.refresh();
        if app.resolved_exe.is_some() {
            app.page = Page::Setup;
        }
        app.start_scan(&cc.egui_ctx);
        app
    }

    fn from_storage(
        storage: Option<&dyn eframe::Storage>,
        release_rx: Receiver<(Backend, Result<Release, String>)>,
        restart_tx: Sender<Pending>,
    ) -> Self {
        Self {
            statistics: crate::statistics::Statistics::load(storage),
            app_update: AppUpdate::Idle,
            restart_tx,
            latest: HashMap::new(),
            release_rx,
            profile: None,
            manual: Vec::new(),
            include_manual: false,
            exe_text: storage
                .and_then(|s| s.get_string("exe"))
                .unwrap_or_default(),
            status: None,
            running: false,
            progress: 0,
            progress_msg: String::new(),
            log: Vec::new(),
            rx: None,
            confirm_remove: false,
            last_error: None,
            candidates: Vec::new(),
            resolved_exe: None,
            game_logs: HashMap::new(),
            page: Page::Games,
            games: Vec::new(),
            game_order: Vec::new(),
            order_newest: false,
            scanning: false,
            scan_rx: None,
            posters: HashMap::new(),
            poster_rx: None,
            meta: HashMap::new(),
            meta_rx: None,
            search: String::new(),
            store_icons: HashMap::new(),
            kofi_icon: None,
            updating: None,
            update_queue: Vec::new(),
            pending_refresh: None,
            meta_one_rx: None,
            settings: storage
                .and_then(|s| s.get_string("settings"))
                .and_then(|v| serde_json::from_str(&v).ok())
                .unwrap_or_default(),
            confirm_dx12: false,
            dlss_choice: None,
            log_expanded: true,
            tip_dismissed: storage
                .and_then(|s| s.get_string("tip_dismissed"))
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
        }
    }

    fn input_path(&self) -> PathBuf {
        PathBuf::from(self.exe_text.trim().trim_matches('"'))
    }

    /// Text box accepts an exe or a game folder; a folder is resolved to its game exe.
    fn refresh(&mut self) {
        let input = self.input_path();
        let input = std::path::absolute(&input)
            .ok()
            .filter(|_| !input.as_os_str().is_empty())
            .unwrap_or(input);
        let prev = self.resolved_exe.take();
        self.candidates.clear();
        if input.as_os_str().is_empty() {
            self.status = None;
            return;
        }
        match game::resolve_target(&input) {
            Ok((exe, cands)) => {
                self.resolved_exe = Some(match prev.clone() {
                    Some(p) if cands.len() > 1 && cands.contains(&p) => p,
                    _ => exe,
                });
                self.candidates = cands;
            }
            Err(e) => {
                self.status = Some(Err(format!("{e:#}")));
                return;
            }
        }

        if prev != self.resolved_exe {
            self.reset_choices();
        }
        self.inspect_resolved();
    }

    fn reset_choices(&mut self) {
        self.settings.backend = None;
        self.profile = None;
        self.confirm_dx12 = false;
        self.dlss_choice = None;
        self.confirm_remove = false;
        self.progress = 0;
        self.progress_msg.clear();
        self.log.clear();
    }

    fn inspect_resolved(&mut self) {
        self.status = self.resolved_exe.as_ref().map(|exe| {
            game::inspect_with(exe, self.dlss_choice.as_deref(), self.confirm_dx12)
                .map(Arc::new)
                .map_err(|e| format!("{e:#}"))
        });
    }

    fn start(&mut self, remove: Option<bool>) {
        if self.running {
            return;
        }
        let Some(Ok(st)) = self.status.clone() else {
            return;
        };
        let mut settings = self.settings.clone();
        let manual = if self.include_manual && remove.is_some() {
            self.manual.clone()
        } else {
            Vec::new()
        };
        self.settings.release = None;
        self.settings.rollback = false;
        // Library actions must use the game's own add-on even if Setup has a pending selection.
        if self.updating.is_some() {
            settings.backend = None;
            settings.release = None;
        }
        let (tx, rx) = channel();
        self.running = true;
        self.rx = Some(rx);
        self.progress = if remove.is_some() || st.recovery_pending {
            installer::WRITING_FILES
        } else {
            0
        };
        self.progress_msg =
            language(settings.language)("Checking files…", "Проверка файлов…").into();
        self.log.clear();
        self.log_expanded = true;
        thread::spawn(move || {
            let progress = |p: u8, s: &str| {
                let _ = tx.send(Msg::Progress(p, s.into()));
                if matches!(p, 5 | 26 | 52 | installer::WRITING_FILES | 100) {
                    let _ = tx.send(Msg::Log(LogLine::Step(format!("{p}% {s}"))));
                }
            };
            let result = match remove {
                Some(all) => installer::uninstall(&st, all, &manual),
                None if st.recovery_pending => installer::recover(&st),
                None => installer::install(&st, &settings, &progress),
            };
            let _ = tx.send(Msg::Finished(result.map_err(|e| format!("{e:#}"))));
        });
    }

    fn run_diagnose(&mut self) {
        self.inspect_resolved();
        if let Some(Ok(st)) = &self.status {
            self.log = installer::diagnose(st)
                .lines()
                .map(|l| LogLine::Plain(l.to_owned()))
                .collect();
            self.log_expanded = true;
        }
    }

    fn save_report(&mut self) {
        if let Some(Ok(st)) = &self.status {
            if let Some(p) = rfd::FileDialog::new()
                .set_file_name("Reflex2OneClick.txt")
                .save_file()
            {
                self.log
                    .push(match std::fs::write(&p, installer::diagnose(st)) {
                        Ok(()) => LogLine::Ok(format!(
                            "{} {}",
                            language(self.settings.language)("Saved", "Сохранено в"),
                            p.display()
                        )),
                        Err(e) => LogLine::Fail(e.to_string()),
                    });
                self.log_expanded = true;
            }
        }
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel::<Vec<Game>>();
        self.scan_rx = Some(rx);
        self.scanning = true;
        self.games.clear();
        self.poster_rx = None;
        self.meta_rx = None;
        self.meta_one_rx = None;
        self.posters.clear();
        self.meta.clear();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(library::scan());
            ctx.request_repaint();
        });
    }

    fn start_game_details(&mut self, ctx: &egui::Context) {
        self.game_order.clear();
        self.meta_one_rx = None;
        let games = self.games.clone();
        // Bound decoded images even when the window is minimized.
        let (ptx, prx) = sync_channel(2 * POSTERS_PER_FRAME);
        let (mtx, mrx) = channel();
        self.poster_rx = Some(prx);
        self.meta_rx = Some(mrx);
        let ctx2 = ctx.clone();
        let g2 = games.clone();
        let cached = load_meta_cache();
        for (i, g) in games.iter().enumerate() {
            if let Some(m) = cached.get(&cache_key(&g.dir)) {
                self.meta.insert(i, m.clone());
            }
        }
        thread::spawn(move || {
            // Games this tool changed last time go first, so their state is
            // re-read before the long tail of untouched ones.
            let mut order: Vec<usize> = (0..g2.len()).collect();
            order.sort_by_key(|&i| {
                !cached
                    .get(&cache_key(&g2[i].dir))
                    .is_some_and(|m| m.installed)
            });
            let mut fresh = HashMap::new();
            for (n, i) in order.into_iter().enumerate() {
                let g = &g2[i];
                let meta = game::resolve_target(&g.dir)
                    .inspect(|(exe, _)| crate::pcgw::warm(exe))
                    .and_then(|(exe, _)| game::inspect(&exe))
                    .ok()
                    .map(|st| meta_from_status(&st));
                if let Some(m) = meta {
                    fresh.insert(cache_key(&g.dir), m.clone());
                    let _ = mtx.send((i, m));
                }
                if n % 8 == 7 {
                    ctx2.request_repaint();
                }
            }
            save_meta_cache(&fresh);
            ctx2.request_repaint();
        });
        let ctx3 = ctx.clone();
        thread::spawn(move || {
            let client = net::client().ok();
            for (i, g) in games.iter().enumerate() {
                let img = client
                    .as_ref()
                    .and_then(|c| library::poster_rgba(c, &g.poster))
                    .map(|rgba| {
                        // Cards are 150 px wide; 300x450 keeps 2x for HiDPI and saves VRAM.
                        let (w, h) = (rgba.width(), rgba.height());
                        let scale = (300.0 / w as f32).min(450.0 / h as f32).min(1.0);
                        let (nw, nh) = (
                            ((w as f32 * scale) as u32).max(1),
                            ((h as f32 * scale) as u32).max(1),
                        );
                        let small = image::imageops::resize(
                            &rgba,
                            nw,
                            nh,
                            image::imageops::FilterType::Triangle,
                        );
                        egui::ColorImage::from_rgba_unmultiplied(
                            [nw as usize, nh as usize],
                            small.as_raw(),
                        )
                    });
                if ptx.send((i, img)).is_err() {
                    return;
                }
                if (i + 1) % POSTERS_PER_FRAME == 0 {
                    ctx3.request_repaint();
                }
            }
            ctx3.request_repaint();
        });
    }

    fn pump_library(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.scan_rx {
            if let Ok(games) = rx.try_recv() {
                self.games = games;
                self.scanning = false;
                self.scan_rx = None;
                self.start_game_details(ctx);
            }
        }
        if let Some(rx) = self
            .poster_rx
            .as_ref()
            .filter(|_| ctx.current_pass_index() == 0)
        {
            for (n, (i, img)) in rx.try_iter().take(POSTERS_PER_FRAME).enumerate() {
                let tex = img.map(|im| {
                    ctx.load_texture(format!("poster{i}"), im, egui::TextureOptions::LINEAR)
                });
                self.posters.insert(i, tex);
                if n + 1 == POSTERS_PER_FRAME {
                    ctx.request_repaint();
                }
            }
        }
        if let Some(rx) = &self.meta_rx {
            while let Ok((i, m)) = rx.try_recv() {
                self.meta.insert(i, m);
            }
        }
    }

    /// Add a game by hand and keep it: it comes back on the next start (#28).
    fn add_game(&mut self, path: PathBuf, ctx: &egui::Context) {
        library::remember_added(&path);
        let mut added = library::added_games(std::slice::from_ref(&path));
        if let Some(g) = added.pop() {
            self.games.insert(0, g);
            library::sort_and_dedupe(&mut self.games);
            self.posters.clear();
            self.meta.clear();
            self.start_game_details(ctx);
        }
        self.open_game(path);
    }

    /// Install or repair without leaving the library.
    fn update_game(&mut self, path: PathBuf, index: usize, repair_only: bool) {
        self.exe_text = path.to_string_lossy().into_owned();
        self.refresh();
        if let Some(Ok(st)) = &self.status {
            // A cached card can outlive an uninstall or a change of executable.
            if repair_only
                && (!st.managed_mod()
                    || st.complete()
                    || !self.meta.get(&index).is_some_and(|m| m.exe == st.exe))
            {
                return;
            }
            if st.problems.is_empty() {
                self.updating = Some(index);
                self.start(None);
                return;
            }
        }
        if !repair_only {
            self.page = Page::Setup;
        }
    }

    /// The folder (or exe) to install into for a library game: the folder, so
    /// the exe finder ranks every candidate (a store's launch exe can be a
    /// bootstrapper, #29), and the store's exe when nothing is found.
    fn launch_path(g: &library::Game) -> PathBuf {
        match game::resolve_target(&g.dir) {
            Ok(_) => g.dir.clone(),
            Err(_) => match &g.exe_hint {
                Some(e) if e.is_file() && game::exe_bitness(e).is_ok() => e.clone(),
                _ => g.dir.clone(),
            },
        }
    }

    /// Start the next repair once the previous job finishes.
    fn step_update_queue(&mut self) {
        if self.running || self.update_queue.is_empty() {
            return;
        }
        let i = self.update_queue.remove(0);
        let Some(path) = self.games.get(i).map(Self::launch_path) else {
            return;
        };
        self.update_game(path, i, true);
    }

    /// Re-read the card after installation or repair.
    fn refresh_one(&mut self, index: usize, ctx: &egui::Context) {
        let Some(g) = self.games.get(index).cloned() else {
            return;
        };
        let (tx, rx) = channel();
        self.meta_one_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            if let Some(m) = game::resolve_target(&g.dir)
                .inspect(|(exe, _)| crate::pcgw::warm(exe))
                .and_then(|(exe, _)| game::inspect(&exe))
                .ok()
                .map(|st| meta_from_status(&st))
            {
                let _ = tx.send((index, m));
            }
            ctx.request_repaint();
        });
    }

    fn open_game(&mut self, path: PathBuf) {
        self.exe_text = path.to_string_lossy().into_owned();
        self.refresh();
        self.page = Page::Setup;
        // Show this game's own last log, not the last game's.
        if !self.running {
            self.log = self
                .resolved_exe
                .as_ref()
                .and_then(|e| self.game_logs.get(e))
                .cloned()
                .unwrap_or_default();
        }
    }
    fn pump(&mut self) {
        let l = language(self.settings.language);
        let Some(rx) = &self.rx else { return };
        let mut finished = None;
        loop {
            let m = match rx.try_recv() {
                Ok(m) => m,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if finished.is_none() {
                        finished = Some(Err(
                            l("Installer stopped unexpectedly. Review Setup before retrying.", "Установщик неожиданно завершил работу. Перед повтором проверь вкладку «Установка».").into(),
                        ));
                    }
                    break;
                }
            };
            match m {
                Msg::Progress(p, s) => {
                    self.progress = p;
                    self.progress_msg = s;
                }
                Msg::Log(l) => self.log.push(l),
                Msg::Finished(r) => finished = Some(r),
            }
        }
        if let Some(r) = finished {
            self.rx = None;
            self.running = false;
            // Jobs started in Setup also invalidate the corresponding library card.
            let current = match &self.status {
                Some(Ok(st)) => card_for_exe(&st.exe, &self.games),
                _ => None,
            };
            if let Some(i) = self.updating.take().or(current) {
                self.pending_refresh = Some(i);
            }
            match r {
                Ok(msg) => {
                    self.progress = 100;
                    self.progress_msg = l("Done.", "Готово.").into();
                    self.log.push(LogLine::Plain(msg));
                }
                Err(e) => {
                    self.progress_msg = l("Failed.", "Ошибка.").into();
                    self.log.push(LogLine::Fail(e.clone()));
                    self.last_error = Some(e);
                }
            }
            self.refresh();
            if let Some(e) = self.resolved_exe.clone() {
                self.game_logs.insert(e, self.log.clone());
            }
        }
    }
}

/// The library card a game exe belongs to: the one whose folder holds it, and
/// the deepest such folder when one library folder sits inside another.
fn card_for_exe(exe: &Path, games: &[library::Game]) -> Option<usize> {
    let norm = |p: &Path| p.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
    let e = norm(exe);
    games
        .iter()
        .enumerate()
        .filter_map(|(i, g)| {
            let d = norm(&g.dir);
            let d = d.trim_end_matches('/');
            (e.len() > d.len() && e.starts_with(d) && e.as_bytes()[d.len()] == b'/')
                .then_some((d.len(), i))
        })
        .max()
        .map(|(_, i)| i)
}

struct Tile {
    title: &'static str,
    detail: &'static str,
    ok: fn(&GameStatus) -> bool,
    optional: bool,
}

fn component_tiles(active: Backend, lang: Language) -> [Tile; 4] {
    let l = language(lang);
    let mfg = active == Backend::Mfg;
    [
        Tile {
            title: "ReShade",
            detail: l(
                "dxgi.dll · Full add-on support",
                "dxgi.dll · Поддержка аддонов",
            ),
            ok: |s| s.reshade,
            optional: false,
        },
        Tile {
            title: active.label(),
            detail: if mfg { game::MFG } else { game::ADDON },
            ok: if mfg { |s| s.mfg } else { |s| s.addon },
            optional: false,
        },
        if mfg {
            Tile {
                title: l("Frame Warp settings", "Настройки Frame Warp"),
                detail: active.ini(),
                ok: |s| s.mfg_ini,
                optional: true,
            }
        } else {
            Tile {
                title: l("Input helper", "Ввод мыши"),
                detail: game::HELPER,
                ok: |s| s.helper,
                optional: false,
            }
        },
        Tile {
            title: "NVIDIA Frame Warp",
            detail: game::LATEWARP,
            ok: |s| s.latewarp,
            optional: false,
        },
    ]
}

fn truncate_to_fit(text: &str, max_w: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= max_w {
        return text.to_owned();
    }
    let mut end = text.len();
    while end > 0 {
        // Step back to a character boundary, never into the middle of one.
        end -= 1;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        let candidate = format!("{}\u{2026}", text[..end].trim_end());
        if measure(&candidate) <= max_w {
            return candidate;
        }
    }
    String::new()
}
fn chip(ui: &mut egui::Ui, text: &str, color: Color32, outlined: bool) {
    Frame::new()
        .stroke(Stroke::new(1.0, if outlined { color } else { t::BORDER }))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).font(t::mono(10.0)).color(color));
        });
}

fn tile(ui: &mut egui::Ui, rect: egui::Rect, tl: &Tile, st: Option<&GameStatus>, lang: Language) {
    let l = language(lang);
    let ok = st.is_some_and(tl.ok);
    let dashed = tl.optional && !ok;
    let inner = rect.shrink2(Vec2::new(6.0, 4.0));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            paint_status_glyph(ui, ok, tl.optional);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let title_color = if ok {
                    t::TEXT
                } else if dashed {
                    t::TEXT_DIM
                } else {
                    t::TEXT_OFF
                };
                ui.label(
                    RichText::new(tl.title)
                        .font(t::plex_medium(12.5))
                        .color(title_color),
                );
                ui.label(
                    RichText::new(tl.detail)
                        .font(t::plex(10.5))
                        .color(if dashed { t::TEXT_DIM } else { t::TEXT_MUTED }),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (text, color) = if ok {
                    (l("installed", "установлено"), t::ACCENT)
                } else if dashed {
                    (l("not needed", "не требуется"), t::TEXT_DIM)
                } else {
                    (l("missing", "отсутствует"), t::TEXT_MUTED)
                };
                ui.label(RichText::new(text).font(t::plex(10.5)).color(color));
            });
        },
    );
    // Hairline under each row, so the list reads as a table.
    ui.painter().hline(
        rect.left() + 6.0..=rect.right() - 6.0,
        rect.bottom(),
        Stroke::new(1.0, t::BORDER),
    );
}

/// Filled check (installed), hollow ring (missing), dash (optional, not needed).
fn paint_status_glyph(ui: &mut egui::Ui, ok: bool, optional: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    if ok {
        p.circle_filled(c, 7.0, t::ACCENT);
        let s = Stroke::new(1.7, t::BG);
        p.line_segment([c + Vec2::new(-3.2, 0.2), c + Vec2::new(-1.1, 2.3)], s);
        p.line_segment([c + Vec2::new(-1.1, 2.3), c + Vec2::new(3.2, -2.1)], s);
    } else if optional {
        p.line_segment(
            [c + Vec2::new(-4.0, 0.0), c + Vec2::new(4.0, 0.0)],
            Stroke::new(1.6, t::RING_OFF),
        );
    } else {
        p.circle_stroke(c, 6.2, Stroke::new(1.4, t::TEXT_DIM));
    }
}

const CARD_W: f32 = 150.0;
const CARD_GAP: f32 = 14.0;
const CAPTION_H: f32 = 40.0;
const POSTERS_PER_FRAME: usize = 4;

impl App {
    fn game_sections(&mut self) -> HashMap<Option<Store>, Vec<usize>> {
        let newest = self.settings.sort_newest;
        if self.game_order.len() != self.games.len() || self.order_newest != newest {
            self.game_order = (0..self.games.len()).collect();
            self.game_order.sort_by_cached_key(|&i| {
                let game = &self.games[i];
                (
                    newest.then_some(std::cmp::Reverse(game.installed)),
                    game.title.to_lowercase(),
                )
            });
            self.order_newest = newest;
        }

        // Installation status can change independently of the library order.
        let needle = self.search.trim().to_ascii_lowercase();
        let mut sections = HashMap::<_, Vec<_>>::new();
        for &i in &self.game_order {
            let game = &self.games[i];
            if !needle.is_empty() && !game.title.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            let installed = self.meta.get(&i).is_some_and(|m| m.installed);
            sections
                .entry((!installed).then_some(game.store))
                .or_default()
                .push(i);
        }
        sections
    }

    fn games_page(&mut self, ui: &mut egui::Ui) {
        let l = language(self.settings.language);
        if self.store_icons.is_empty() {
            self.store_icons = load_store_icons(ui.ctx());
        }
        // ── header ────────────────────────────────────────────────
        let dx12 = self
            .meta
            .values()
            .filter(|m| m.api.starts_with("DirectX 12"))
            .count();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.label(
                RichText::new(l("Games", "Игры"))
                    .font(t::sora(16.0))
                    .color(t::TEXT),
            );
            let summary = if self.scanning {
                l(
                    "scanning Steam, Epic, GOG and Xbox…",
                    "Поиск в Steam, Epic, GOG и Xbox…",
                )
                .to_owned()
            } else {
                format!(
                    "{} {} · DirectX 12 · {dx12}",
                    l("Found", "Найдено"),
                    self.games.len()
                )
            };
            ui.label(
                RichText::new(summary)
                    .font(t::plex(12.0))
                    .color(t::TEXT_MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let btn = |text: &str, accent: bool| {
                    egui::Button::new(
                        RichText::new(text)
                            .font(t::plex_medium(12.5))
                            .color(if accent { t::BG } else { t::TEXT_OFF }),
                    )
                    .fill(if accent {
                        t::ACCENT
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if accent { t::ACCENT } else { t::BORDER_STRONG },
                    ))
                    .corner_radius(CornerRadius::same(8))
                    .min_size(Vec2::new(96.0, 34.0))
                };
                if ui
                    // Rescanning mid-install would renumber the cards under the
                    // one being worked on.
                    .add_enabled(
                        !self.scanning && !self.running,
                        btn(l("Rescan", "Обновить"), true),
                    )
                    .clicked()
                {
                    self.start_scan(ui.ctx());
                }
                if ui
                    .add_enabled(
                        !self.running,
                        btn(l("Add a folder", "Добавить папку"), false),
                    )
                    .clicked()
                {
                    if let Some(p) = rfd::FileDialog::new()
                        .set_title(l("Pick the game's install folder", "Выбери папку игры"))
                        .pick_folder()
                    {
                        self.add_game(p, ui.ctx());
                    }
                }
                if ui
                    .add_enabled(!self.running, btn(l("Add a game", "Добавить игру"), false))
                    .clicked()
                {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter(l("Executables", "Программы"), &["exe", "bin"])
                        .pick_file()
                    {
                        self.add_game(p, ui.ctx());
                    }
                }
                let sort_label = if self.settings.sort_newest {
                    l("Sort: Newest", "Сначала новые")
                } else {
                    l("Sort: A-Z", "По алфавиту")
                };
                if ui
                    .add(btn(sort_label, false))
                    .on_hover_text(l(
                        "Switch between alphabetical and newest install first",
                        "Изменить порядок сортировки",
                    ))
                    .clicked()
                {
                    self.settings.sort_newest = !self.settings.sort_newest;
                }
                let search = egui::TextEdit::singleline(&mut self.search)
                    .font(t::plex(12.0))
                    .hint_text(RichText::new(l("Search", "Поиск")).color(t::TEXT_DIM))
                    .desired_width(160.0);
                ui.add(search);
            });
        });
        ui.add_space(4.0);

        // ── grid, grouped by store ────────────────────────────────
        let groups = self.game_sections();
        let mut clicked: Option<(PathBuf, usize)> = None;
        let mut forgotten: Option<PathBuf> = None;
        let mut update = false;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                // Room for the scrollbar, then as many columns as fit at the
                // minimum width; the cards then grow to fill the row (up to 190 px).
                let avail = ui.available_width() - 14.0;
                let cols = ((avail + CARD_GAP) / (CARD_W + CARD_GAP)).floor().max(1.0) as usize;
                let card_w =
                    ((avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32).clamp(CARD_W, 190.0);
                let poster_h = (card_w * 1.5).round();
                // Managed installations form the first section.
                let sections: [Option<Store>; 8] = [
                    None,
                    Some(Store::Manual),
                    Some(Store::Steam),
                    Some(Store::Epic),
                    Some(Store::Gog),
                    Some(Store::Xbox),
                    Some(Store::Ea),
                    Some(Store::Ubisoft),
                ];
                for section in sections {
                    let Some(idx) = groups.get(&section) else {
                        continue;
                    };
                    let ready = idx
                        .iter()
                        .filter(|i| self.meta.get(i).is_some_and(|m| m.ready))
                        .count();
                    let stale_idx = repair_queue(idx, &self.meta);
                    let stale = stale_idx.len();
                    let batch_busy = self.running || !self.update_queue.is_empty();
                    let queued = self.update_queue.len();
                    ui.horizontal(|ui| {
                        ui.set_max_width(avail);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            RichText::new(match section {
                                None => l("Installed by this tool","Установлены приложением"),
                                Some(st) => st.label(),
                            })
                            .font(t::plex_semibold(13.0))
                            .color(t::TEXT),
                        );
                        ui.label(
                            RichText::new(idx.len().to_string())
                                .font(t::plex(12.0))
                                .color(t::TEXT_DIM),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if stale > 0 {
                                let label = if queued > 0 {
                                    format!("{} {queued}", l("Repairs queued", "В очереди"))
                                } else {
                                    format!("{} ({stale})", l("Repair all", "Восстановить все"))
                                };
                                if ui
                                    .add_enabled(!batch_busy, egui::Button::new(label))
                                    .on_hover_text(l(
                                        "Restore missing components for the listed games, one at a time.",
                                        "По очереди восстановить недостающие файлы для игр из списка.",
                                    ))
                                    .clicked()
                                {
                                    self.update_queue = stale_idx;
                                }
                                ui.label(
                                    RichText::new(format!("{} {stale}", l("Needs repair", "Требуют восстановления")))
                                        .font(t::plex(11.5))
                                        .color(t::WARN),
                                );
                            } else if ready > 0 {
                                ui.label(
                                    RichText::new(format!("{ready} {}",l("ready for Reflex 2","готово к Reflex 2")))
                                        .font(t::plex(11.5))
                                        .color(t::ACCENT),
                                );
                            }
                        });
                    });
                    for row in idx.chunks(cols) {
                        let (row_rect, _) = ui.allocate_exact_size(
                            Vec2::new(avail, poster_h + CAPTION_H),
                            egui::Sense::hover(),
                        );
                        if !ui.is_rect_visible(row_rect) {
                            continue;
                        }
                        for (k, &i) in row.iter().enumerate() {
                            let x = row_rect.left() + k as f32 * (card_w + CARD_GAP);
                            let rect = egui::Rect::from_min_size(
                                egui::pos2(x, row_rect.top()),
                                Vec2::new(card_w, poster_h + CAPTION_H),
                            );
                            let action = self.game_card(ui, rect, i);
                            if action == CardAction::Forget {
                                forgotten = Some(self.games[i].dir.clone());
                            }
                            if matches!(action, CardAction::Open | CardAction::Update) {
                                update = action == CardAction::Update;
                                let path = Self::launch_path(&self.games[i]);
                                clicked = Some((path, i));
                            }
                        }
                    }
                    ui.add_space(10.0);
                }
                if !self.scanning && self.games.is_empty() {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(
                                l("No installed games found from Steam, Epic, GOG or Xbox.","Не найдено установленных игр из Steam, Epic, GOG или Xbox."),
                            )
                            .font(t::plex(13.0))
                            .color(t::TEXT_MUTED),
                        );
                        ui.label(
                            RichText::new(l("Use Add a folder to point at a game by hand.","Укажи папку игры вручную."))
                                .font(t::plex(12.0))
                                .color(t::TEXT_DIM),
                        );
                    });
                }
            });
        if let Some(p) = forgotten {
            library::forget_added(&p);
            self.games
                .retain(|g| !(g.store == Store::Manual && g.dir == p));
            self.posters.clear();
            self.meta.clear();
            self.start_game_details(ui.ctx());
        }
        if let Some((p, index)) = clicked {
            if update {
                self.update_game(p, index, false);
            } else {
                self.open_game(p);
            }
        }
    }

    /// One poster card, and what it was asked to do.
    fn game_card(&self, ui: &mut egui::Ui, rect: egui::Rect, i: usize) -> CardAction {
        let l = language(self.settings.language);
        let g = &self.games[i];
        let meta = self.meta.get(&i);
        let installed = meta.is_some_and(|m| m.installed);
        let stale = meta.is_some_and(|m| !m.stale.is_empty());
        let resp = ui.interact(rect, ui.id().with(("card", i)), egui::Sense::click());
        let hovered = resp.hovered();
        let p = ui.painter();
        let r = CornerRadius::same(10);
        p.rect_filled(rect, r, t::TILE);
        let poster =
            egui::Rect::from_min_size(rect.min, Vec2::new(rect.width(), rect.height() - CAPTION_H));
        match self.posters.get(&i) {
            Some(Some(tex)) => {
                let top = CornerRadius {
                    nw: 10,
                    ne: 10,
                    sw: 0,
                    se: 0,
                };
                let [tw, th] = tex.size();
                let aspect = tw as f32 / th.max(1) as f32;
                if (aspect - 2.0 / 3.0).abs() < 0.08 {
                    // Real 600x900 art: fill the frame.
                    egui::Image::from_texture(tex)
                        .fit_to_exact_size(poster.size())
                        .corner_radius(top)
                        .paint_at(ui, poster);
                } else {
                    // Landscape header, logo or icon: contain it on the dark card.
                    p.rect_filled(poster, top, t::BG);
                    let scale = (poster.width() / tw as f32).min(poster.height() / th as f32);
                    let size = Vec2::new(tw as f32 * scale, th as f32 * scale);
                    let inner = egui::Rect::from_center_size(poster.center(), size);
                    egui::Image::from_texture(tex)
                        .fit_to_exact_size(size)
                        .paint_at(ui, inner);
                }
            }
            Some(None) | None => {
                // No artwork (yet): title on the dark card.
                p.rect_filled(
                    poster,
                    CornerRadius {
                        nw: 10,
                        ne: 10,
                        sw: 0,
                        se: 0,
                    },
                    t::BG,
                );
                p.text(
                    poster.center(),
                    egui::Align2::CENTER_CENTER,
                    if self.posters.contains_key(&i) {
                        &g.title
                    } else {
                        "…"
                    },
                    t::sora(13.0),
                    t::TEXT_MUTED,
                );
            }
        }
        let p = ui.painter();
        // DirectX chip, top right.
        if let Some(m) = meta {
            let font = t::plex_semibold(9.5);
            let galley = p.layout_no_wrap(m.api.to_owned(), font.clone(), t::BG);
            let pad = Vec2::new(7.0, 3.0);
            let chip = egui::Rect::from_min_size(
                egui::pos2(
                    poster.right() - galley.size().x - pad.x * 2.0 - 8.0,
                    poster.top() + 8.0,
                ),
                galley.size() + pad * 2.0,
            );
            p.rect_filled(chip, CornerRadius::same(6), t::ACCENT);
            p.galley(chip.min + pad, galley, t::BG);
            if stale && self.updating != Some(i) {
                let galley = p.layout_no_wrap(l("REPAIR", "ВОССТАНОВИТЬ").to_owned(), font, t::BG);
                let size = galley.size() + pad * 2.0;
                let x = poster.left() + 8.0;
                let y = if x + size.x + 4.0 > chip.left() {
                    chip.bottom() + 4.0
                } else {
                    chip.top()
                };
                let badge = egui::Rect::from_min_size(egui::pos2(x, y), size);
                p.rect_filled(badge, CornerRadius::same(6), t::WARN);
                p.galley(badge.min + pad, galley, t::BG);
            }
            // Status line over the bottom of the poster.
            let band = egui::Rect::from_min_max(
                egui::pos2(poster.left(), poster.bottom() - 26.0),
                poster.max,
            );
            p.rect_filled(band, CornerRadius::ZERO, Color32::from_black_alpha(170));
            let mut x = band.left() + 10.0;
            let dlss_label = if m.has_dlss {
                "DLSS"
            } else {
                l("no DLSS", "нет DLSS")
            };
            let ready_label = if stale {
                Some(l("repair", "не всё"))
            } else if m.ready {
                Some(l("ready", "готово"))
            } else if m.installed {
                Some(l("partial", "не всё"))
            } else {
                None
            };
            for (on, label) in [
                (m.has_dlss, Some(dlss_label)),
                (m.addon || m.installed, Some("Warp")),
                (m.ready && !stale, ready_label),
            ] {
                let Some(label) = label else { continue };
                let cy = band.center().y;
                let galley = p.layout_no_wrap(label.to_owned(), t::plex_medium(10.5), t::TEXT_SOFT);
                let w = galley.size().x;
                if x + 11.0 + w > band.right() - 6.0 {
                    break;
                }
                p.circle_filled(
                    egui::pos2(x + 3.0, cy),
                    3.0,
                    if on { t::ACCENT } else { t::TEXT_DIM },
                );
                p.galley(
                    egui::pos2(x + 11.0, cy - galley.size().y / 2.0),
                    galley,
                    t::TEXT_SOFT,
                );
                x += 11.0 + w + 10.0;
            }
            // Keep the warning clear of the install button at the bottom.
            if m.installed && m.problem.is_some() {
                let warn = p.layout_no_wrap("!".to_owned(), t::plex_semibold(10.0), t::BG);
                let badge = egui::Rect::from_min_size(
                    egui::pos2(poster.right() - 22.0, poster.top() + 34.0),
                    warn.size() + Vec2::new(10.0, 4.0),
                );
                p.rect_filled(badge, CornerRadius::same(6), t::WARN);
                p.galley(badge.min + Vec2::new(5.0, 2.0), warn, t::BG);
            }
        }
        // Caption: store mark on the left, title beside it.
        let cap = egui::Rect::from_min_max(egui::pos2(rect.left(), poster.bottom()), rect.max);
        let mark = egui::Rect::from_min_size(
            egui::pos2(cap.left() + 10.0, cap.top() + 9.0),
            Vec2::splat(16.0),
        );
        store_mark(ui, &self.store_icons, mark, g.store, t::TEXT_OFF);
        let title_x = mark.right() + 7.0;
        let avail = cap.right() - title_x - 8.0;
        let measure = |t: &str| {
            p.layout_no_wrap(t.to_owned(), t::plex_medium(12.0), t::TEXT)
                .size()
                .x
        };
        let title = p.layout_no_wrap(
            truncate_to_fit(&g.title, avail, measure),
            t::plex_medium(12.0),
            t::TEXT,
        );
        let clip = egui::Rect::from_min_max(cap.min, egui::pos2(cap.right(), cap.bottom() - 4.0));
        ui.painter().with_clip_rect(clip).galley(
            egui::pos2(title_x, cap.top() + 8.0),
            title,
            t::TEXT,
        );
        p.rect_stroke(
            rect,
            r,
            Stroke::new(1.0, if hovered { t::ACCENT } else { t::BORDER }),
            StrokeKind::Inside,
        );
        if hovered {
            let repair_hint = if stale {
                l(
                    "\n\nMissing components. Repair restores the installed version.",
                    "\n\nНе хватает файлов. Восстановление сохранит установленную версию.",
                )
            } else {
                ""
            };
            let mut caps = String::new();
            if let Some(m) = meta {
                let mut bits = Vec::new();
                if m.rt_likely {
                    bits.push(l("RT-likely", "Возможна трассировка лучей"));
                }
                if m.unreal_likely {
                    bits.push("Unreal");
                }
                if m.unity_likely {
                    bits.push("Unity");
                }
                if m.re_engine {
                    bits.push("RE Engine");
                }
                if !bits.is_empty() {
                    caps = format!("\n{}: {}", l("Features", "Особенности"), bits.join(", "));
                }
                if let Some(w) = &m.problem {
                    caps.push_str(&format!("\n{}: {w}", l("Warning", "Внимание")));
                }
            }
            resp.clone().on_hover_text(format!(
                "{}{}\n{}{repair_hint}",
                g.title,
                caps,
                g.dir.display()
            ));
        }
        if self.updating == Some(i) {
            let p = ui.painter();
            p.rect_filled(poster, r, Color32::from_black_alpha(190));
            let pct = self.progress.min(100);
            let title = p.layout_no_wrap(
                if self.running {
                    let action = if installed {
                        l("Repairing…", "Восстановление…")
                    } else {
                        l("Installing…", "Установка…")
                    };
                    format!("{action} {pct}%")
                } else {
                    l("Finishing…", "Завершение…").to_owned()
                },
                t::plex_semibold(13.0),
                t::TEXT,
            );
            p.galley(
                egui::pos2(
                    poster.center().x - title.size().x / 2.0,
                    poster.center().y - 22.0,
                ),
                title,
                t::TEXT,
            );
            // Which step, so a long download does not look stuck.
            if !self.progress_msg.is_empty() {
                let step = p.layout(
                    self.progress_msg.clone(),
                    t::plex(10.5),
                    t::TEXT_SOFT,
                    poster.width() - 20.0,
                );
                p.galley(
                    egui::pos2(poster.center().x - step.size().x / 2.0, poster.center().y),
                    step,
                    t::TEXT_SOFT,
                );
            }
            let track = egui::Rect::from_min_size(
                egui::pos2(poster.left() + 16.0, poster.bottom() - 26.0),
                Vec2::new(poster.width() - 32.0, 4.0),
            );
            p.rect_filled(track, CornerRadius::same(2), t::BORDER_STRONG);
            let done = egui::Rect::from_min_size(
                track.min,
                Vec2::new(track.width() * pct as f32 / 100.0, track.height()),
            );
            p.rect_filled(done, CornerRadius::same(2), t::ACCENT);
        }
        let mut action = if resp.clicked() && !self.running && self.updating != Some(i) {
            CardAction::Open
        } else {
            CardAction::None
        };
        let meta_ready = meta.is_some_and(|m| m.problem.is_none());
        let label = if !installed {
            l("Install", "Установить")
        } else if stale {
            l("Repair", "Восстановить")
        } else {
            l("Re-install", "Переустановить")
        };
        if meta_ready && self.updating != Some(i) && !self.running {
            let btn_h = 28.0;
            let btn = egui::Rect::from_min_size(
                egui::pos2(poster.left() + 10.0, poster.bottom() - btn_h - 30.0),
                Vec2::new(poster.width() - 20.0, btn_h),
            );
            let btn_resp =
                ui.interact(btn, ui.id().with(("card_install", i)), egui::Sense::click());
            let fill = if btn_resp.hovered() {
                t::ACCENT
            } else {
                Color32::from_black_alpha(200)
            };
            ui.painter().rect_filled(btn, CornerRadius::same(7), fill);
            ui.painter().rect_stroke(
                btn,
                CornerRadius::same(7),
                Stroke::new(1.0, t::BORDER_STRONG),
                StrokeKind::Inside,
            );
            let galley = ui.painter().layout_no_wrap(
                label.to_owned(),
                t::plex_semibold(12.0),
                if btn_resp.hovered() { t::BG } else { t::TEXT },
            );
            ui.painter().galley(
                egui::pos2(
                    btn.center().x - galley.size().x / 2.0,
                    btn.center().y - galley.size().y / 2.0,
                ),
                galley,
                t::TEXT,
            );
            if btn_resp.clicked() {
                action = CardAction::Update;
            }
        }
        if installed || g.store == Store::Manual {
            resp.context_menu(|ui| {
                if installed
                    && ui
                        .add_enabled(!self.running, egui::Button::new(label))
                        .clicked()
                {
                    action = CardAction::Update;
                    ui.close();
                }
                if !self.running
                    && g.store == Store::Manual
                    && ui
                        .button(l("Forget this game", "Убрать из списка"))
                        .clicked()
                {
                    action = CardAction::Forget;
                    ui.close();
                }
            });
        }
        action
    }

    fn poll_app_update(&mut self, ctx: &egui::Context) {
        let l = language(self.settings.language);
        let result = match &self.app_update {
            AppUpdate::Checking(rx) => rx.try_recv().map(|r| r.map(AppUpdate::Checked)),
            AppUpdate::Downloading(rx) => rx.try_recv().map(|r| {
                r.and_then(|pending| {
                    self.restart_tx.send(pending).map_err(|_| {
                        anyhow::anyhow!(l(
                            "Cannot schedule restart",
                            "Не удалось запланировать перезапуск"
                        ))
                    })?;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    Ok(AppUpdate::Restarting)
                })
            }),
            _ => return,
        };
        self.app_update = match result {
            Ok(Ok(next)) => next,
            Ok(Err(e)) => AppUpdate::Failed(format!("{e:#}")),
            Err(TryRecvError::Disconnected) => {
                AppUpdate::Failed(l("Update task stopped", "Обновление прервано").into())
            }
            Err(TryRecvError::Empty) => return,
        };
    }

    fn app_update_controls(&mut self, ui: &mut egui::Ui) {
        let l = language(self.settings.language);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(crate::APP_TITLE).font(t::plex_semibold(13.0)));
            if matches!(self.app_update, AppUpdate::Checking(_)) {
                ui.spinner();
                ui.label(l("Checking GitHub…", "Проверка GitHub…"));
            } else if ui
                .button(l("Check for updates", "Проверить обновления"))
                .clicked()
            {
                self.app_update = AppUpdate::Checking(update_job(ui.ctx(), app_update::check));
            }
        });
        match &self.app_update {
            AppUpdate::Checked(Check::Available(update)) => {
                let ready = !self.running
                    && !self.statistics.busy()
                    && self.update_queue.is_empty()
                    && !self.confirm_remove
                    && self.profile.is_none();
                let text = format!(
                    "{} {}",
                    l("Update and restart", "Обновить и перезапустить"),
                    update.tag
                );
                ui.label(l(
                    "The current EXE will be backed up next to the app.",
                    "Резервная копия EXE останется рядом с приложением.",
                ));
                if ui.add_enabled(ready, egui::Button::new(text)).clicked() {
                    let update = update.clone();
                    self.app_update =
                        AppUpdate::Downloading(update_job(ui.ctx(), move || update.download()));
                }
            }
            AppUpdate::Checked(Check::Current) => {
                ui.label(l("No newer version available.", "Новых версий нет."));
            }
            AppUpdate::Checked(Check::Unpublished) => {
                ui.label(l(
                    "No public release available on GitHub.",
                    "На GitHub пока нет доступного публичного релиза.",
                ));
            }
            AppUpdate::Failed(error) => {
                ui.colored_label(
                    t::WARN,
                    l(
                        "Update failed. Try again.",
                        "Не удалось выполнить обновление. Попробуй ещё раз.",
                    ),
                );
                ui.label(error);
            }
            _ => {}
        }
    }

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(language(self.settings.language)("Language", "Язык"));
            for lang in Language::ALL {
                ui.selectable_value(&mut self.settings.language, lang, lang.name());
            }
        });
        let l = language(self.settings.language);
        ui.label(
            RichText::new(l("Settings", "Настройки"))
                .font(t::sora(16.0))
                .color(t::TEXT),
        );

        ui.add_space(12.);
        self.app_update_controls(ui);
        #[cfg(frameview_sdk)]
        {
            ui.add_space(12.);
            let ready = !self.running && !self.statistics.busy() && self.update_queue.is_empty();
            self.statistics
                .setup
                .ui(ui, self.settings.language, true, ready);
        }
        ui.add_space(14.);
        ui.label(RichText::new("NVIDIA Latewarp 310.7").font(t::plex_semibold(13.0)));
        ui.label(l("Automatic download from skuza-oss/vodka-runtimes on GitHub, or choose nvngx_latewarp.dll from THE FINALS. Both sources use the same SHA-256 check.","Загрузить из skuza-oss/vodka-runtimes на GitHub или выбрать nvngx_latewarp.dll из THE FINALS. В обоих случаях проверяется SHA-256."));
        ui.horizontal_wrapped(|ui| {
            if ui.button(l("Choose DLL…", "Выбрать DLL…")).clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Latewarp", &["dll"])
                    .pick_file()
                {
                    self.settings.runtime = Some(path);
                }
            }
            if ui.button(l("Automatic", "Автоматически")).clicked() {
                self.settings.runtime = None;
            }
            ui.label(
                RichText::new(
                    self.settings
                        .runtime
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| {
                            l("Automatic download", "Автоматическая загрузка").into()
                        }),
                )
                .font(t::mono(12.0)),
            );
        });
        ui.add_space(14.);
        ui.label(
            RichText::new(l(
                "Reflex2Warp defaults for new installations",
                "Reflex2Warp при первой установке",
            ))
            .font(t::plex_semibold(13.0)),
        );
        ui.label(l(
            "Existing Reflex2Warp settings take priority. Change them in Setup → Mod settings.",
            "Приоритет у настроек игры. Изменить их можно в разделе «Установка → Настройки мода».",
        ));
        ui.checkbox(
            &mut self.settings.in_game,
            l(
                "Present in the game's frames (recommended with Frame Generation)",
                "Вывод в кадрах игры (рекомендуется при генерации кадров)",
            ),
        );
        ui.add(
            egui::Slider::new(&mut self.settings.latency, 0..=100)
                .text(l("Latency reduction", "Снижение задержки"))
                .suffix("%"),
        );
        ui.label(l(
            "Higher values can stretch the edges of the image during fast turns.",
            "При высоких значениях края изображения могут растягиваться в поворотах.",
        ));
        ui.add_space(14.);
        ui.checkbox(
            &mut self.settings.sort_newest,
            l(
                "Sort newest games first",
                "Сначала недавно установленные игры",
            ),
        );
        if ui
            .button(l("Reset defaults", "Сбросить настройки"))
            .clicked()
        {
            self.settings = Settings {
                language: self.settings.language,
                profiles: std::mem::take(&mut self.settings.profiles),
                compatibility: std::mem::take(&mut self.settings.compatibility),
                ..Settings::default()
            };
        }
        ui.add_space(12.);
        ui.collapsing(l("Local compatibility notes","Совместимость игр"),|ui|{
            ui.label(l("The Witcher 3 DX12 · 4K, DLSS FG ×2, RTX 5070 Ti","Ведьмак 3 DX12 · 4K, DLSS FG ×2, RTX 5070 Ti"));
            ui.label(l("Reflex2Warp 0.7.3 kept the HUD stable. MFG Unlock 1.13.0 showed distortion. Both averaged about 75 FPS.","Reflex2Warp 0.7.3 лучше удерживал интерфейс. С MFG Unlock 1.13.0 он искажался. Оба мода дали около 75 FPS."));
            ui.separator();
            ui.label(l("Your notes are saved locally in Mod settings.","Твои заметки сохраняются локально в настройках мода."));
            for (key,note) in &self.settings.compatibility {
                if !note.is_empty(){ui.monospace(key);ui.label(note);}
            }
        });
    }
}
/// The stores' own marks (Simple Icons, CC0 1.0), white PNGs tinted at paint time.
const STORE_ICON_PNG: [(Store, &[u8]); 6] = [
    (Store::Steam, include_bytes!("../assets/store-steam.png")),
    (Store::Xbox, include_bytes!("../assets/store-xbox.png")),
    (Store::Epic, include_bytes!("../assets/store-epic.png")),
    (Store::Gog, include_bytes!("../assets/store-gog.png")),
    (Store::Ea, include_bytes!("../assets/store-ea.png")),
    (
        Store::Ubisoft,
        include_bytes!("../assets/store-ubisoft.png"),
    ),
];

fn load_icon(
    ctx: &egui::Context,
    name: impl Into<String>,
    png: &[u8],
) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(png).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    let ci = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
    Some(ctx.load_texture(name, ci, egui::TextureOptions::LINEAR))
}

fn load_store_icons(ctx: &egui::Context) -> HashMap<Store, egui::TextureHandle> {
    STORE_ICON_PNG
        .iter()
        .filter_map(|(store, png)| {
            let icon = load_icon(ctx, format!("store-{}", store.label()), png)?;
            Some((*store, icon))
        })
        .collect()
}

fn store_mark(
    ui: &egui::Ui,
    icons: &HashMap<Store, egui::TextureHandle>,
    r: egui::Rect,
    store: Store,
    color: Color32,
) {
    if let Some(tex) = icons.get(&store) {
        egui::Image::from_texture(tex)
            .fit_to_exact_size(r.size())
            .tint(color)
            .paint_at(ui, r);
    }
}

fn about_page(ui: &mut egui::Ui, lang: Language) {
    let l = language(lang);
    ui.label(RichText::new(crate::APP_TITLE).font(t::sora(16.0)));
    ui.label(l(
        "Independent fork of DLSS5oneclick by Faisal Bahashwan (MIT).",
        "Независимый форк DLSS5oneclick от Faisal Bahashwan (MIT).",
    ));
    ui.hyperlink_to(
        l("Original project", "Исходный проект"),
        "https://github.com/faisalkindi/DLSS5oneclick",
    );
    ui.add_space(12.);
    ui.hyperlink_to(
        l("Reflex2Warp by JeanueOW", "Reflex2Warp от JeanueOW"),
        "https://github.com/JeanueOW/reflex2warp/releases",
    );
    ui.hyperlink_to(
        l("MFG Unlock by mavismmg", "MFG Unlock от mavismmg"),
        "https://github.com/mavismmg/MFGAdaUnlock-RenoDx/releases",
    );
    ui.hyperlink_to(
        l(
            "ReShade 6.8.0 with full add-on support",
            "ReShade 6.8.0 с поддержкой аддонов",
        ),
        "https://reshade.me/",
    );
    ui.hyperlink_to(
        l(
            "NVIDIA Latewarp 310.7 · download source",
            "NVIDIA Latewarp 310.7 · источник загрузки",
        ),
        "https://github.com/skuza-oss/vodka-runtimes/releases/tag/latewarp-310.7",
    );
    ui.add_space(12.);
    ui.label(l("For offline single-player games only. Compatibility depends on the game’s camera and DLSS integration.","Только для одиночных офлайн-игр. Совместимость зависит от камеры и реализации DLSS."));
    ui.label(l("Reflex2Warp uses F8 to toggle and F9 to calibrate. MFG Unlock uses Latency → Frame Warp and requires a restart after enabling.","Reflex2Warp переключается по F8, калибровка по F9. Для MFG Unlock открой Latency → Frame Warp и перезапусти игру после включения."));
    ui.label(l("Stable releases are checked on GitHub at startup. Choose an update in Setup to install it.","При запуске проверяются стабильные версии на GitHub. Обновления доступны в разделе «Установка»."));
}
impl App {
    fn setup_page(&mut self, ui: &mut egui::Ui) {
        let l = language(self.settings.language);
        ui.spacing_mut().item_spacing.y = 12.0;
        // The setup panel was designed at 720 px; keep it from stretching,
        // and give it that width to lay out in even when the window is
        // narrower — the scroll area is what makes the rest reachable (#64).
        ui.set_max_width(860.0);
        ui.set_min_width(720.0);
        self.setup_path(ui);

        let status = self.status.as_ref().and_then(|r| r.as_ref().ok()).cloned();
        let st = status.as_deref();
        let active = st.map(installer::backend).unwrap_or_default();
        let mut selected = self.settings.backend.unwrap_or(active);
        let mut update = None;
        let mut switching = false;
        if let Some(s) = st {
            self.setup_game_details(ui, s);
            if s.recovery_pending {
                ui.colored_label(t::WARN, l(
                    "An operation was interrupted. Close the game and restore the previous files before retrying.",
                    "Операция прервалась. Закрой игру и восстанови прежние файлы перед повторной попыткой.",
                ));
                if ui
                    .add_enabled(
                        !self.running,
                        egui::Button::new(l(
                            "Restore previous files",
                            "Восстановить прежние файлы",
                        )),
                    )
                    .clicked()
                {
                    self.start(None);
                }
                self.setup_progress(ui, false);
                self.setup_log(ui);
                return;
            }
            update = self.setup_backend(ui, s, &mut selected);
            switching = (s.addon || s.mfg) && active != selected;
            self.setup_profile(ui, s, selected, switching);
            for p in &s.problems {
                ui.label(RichText::new(p).color(t::WARN));
            }
        } else if let Some(Err(e)) = &self.status {
            ui.label(RichText::new(e).color(t::WARN));
        }

        self.setup_components(ui, st, active);
        self.setup_actions(ui, st, selected, switching, update);
        self.setup_progress(ui, st.is_some_and(GameStatus::complete));
        self.setup_log(ui);

        let hint = if selected == Backend::Mfg {
            l(
                "Enable DLSS Super Resolution. Ctrl + Home opens MFG Unlock. Check Latency → Frame Warp and move the mouse to calibrate.",
                "Включи DLSS Super Resolution. Ctrl + Home открывает MFG Unlock. Проверь Latency → Frame Warp и подвигай мышью для калибровки.",
            )
        } else {
            l(
                "Enable DLSS Super Resolution and use borderless or windowed mode. Home → Add-ons → Reflex2Warp shows live status.",
                "Включи DLSS Super Resolution и оконный режим или режим без рамки. Статус доступен в Home → Add-ons → Reflex2Warp.",
            )
        };
        ui.label(RichText::new(hint).font(t::plex(11.0)).color(t::TEXT_DIM));
    }

    fn setup_path(&mut self, ui: &mut egui::Ui) {
        let l = language(self.settings.language);
        ui.add_enabled_ui(!self.running && !self.confirm_remove, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let btn_w = 2.0 * 96.0 + 8.0;
                let field_w = ui.available_width() - btn_w - 8.0;
                Frame::new()
                    .fill(t::BG)
                    .stroke(Stroke::new(1.0, t::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(12, 0))
                    .show(ui, |ui| {
                        ui.set_min_height(40.0);
                        ui.set_width(field_w - 24.0);
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut self.exe_text)
                                    .frame(Frame::NONE)
                                    .font(t::mono(12.0))
                                    .text_color(t::TEXT_SOFT)
                                    .hint_text(
                                        RichText::new(l(
                                            "Game folder or the game's .exe",
                                            "Папка игры или файл .exe",
                                        ))
                                        .color(t::TEXT_DIM),
                                    )
                                    .desired_width(f32::INFINITY),
                            );
                            if r.changed() {
                                self.refresh();
                            }
                        });
                    });
                if ui
                    .add_sized(
                        [96.0, 40.0],
                        egui::Button::new(l("Game folder…", "Папка игры…")),
                    )
                    .clicked()
                {
                    let mut dlg = rfd::FileDialog::new()
                        .set_title(l("Pick the game's install folder", "Выбери папку игры"));
                    if let Some(d) = self.resolved_exe.as_deref().and_then(Path::parent) {
                        dlg = dlg.set_directory(d);
                    }
                    if let Some(p) = dlg.pick_folder() {
                        self.exe_text = p.to_string_lossy().into_owned();
                        self.refresh();
                    }
                }
                if ui
                    .add_sized([96.0, 40.0], egui::Button::new("Exe…"))
                    .clicked()
                {
                    let mut dlg = rfd::FileDialog::new()
                        .add_filter(l("Executables", "Программы"), &["exe", "bin"]);
                    if let Some(d) = self.resolved_exe.as_deref().and_then(Path::parent) {
                        dlg = dlg.set_directory(d);
                    }
                    if let Some(p) = dlg.pick_file() {
                        self.exe_text = p.to_string_lossy().into_owned();
                        self.refresh();
                    }
                }
            });

            // ── game exe line ─────────────────────────────────
            if let Some(exe) = self.resolved_exe.clone() {
                let base = self.input_path();
                let short = |p: &PathBuf| -> String {
                    p.strip_prefix(&base)
                        .ok()
                        .filter(|r| !r.as_os_str().is_empty())
                        .map(|r| r.to_string_lossy().into_owned())
                        .unwrap_or_else(|| {
                            p.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        })
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(
                        RichText::new(l("Game exe", "Файл игры"))
                            .font(t::plex(12.0))
                            .color(t::TEXT_MUTED),
                    );
                    if self.candidates.len() > 1 {
                        let mut pick = exe.clone();
                        egui::ComboBox::from_id_salt("exe_pick")
                            .selected_text(RichText::new(short(&pick)).font(t::mono(11.5)))
                            .show_ui(ui, |ui| {
                                for c in &self.candidates {
                                    ui.selectable_value(&mut pick, c.clone(), short(c));
                                }
                            });
                        if pick != exe {
                            self.reset_choices();
                            self.resolved_exe = Some(pick);
                            self.inspect_resolved();
                        }
                    } else {
                        chip(ui, &short(&exe), t::TEXT_SOFT, false);
                    }
                });
            }
        });
    }

    fn setup_game_details(&mut self, ui: &mut egui::Ui, s: &GameStatus) {
        let l = language(self.settings.language);
        ui.horizontal_wrapped(|ui| {
            chip(
                ui,
                &format!("{}{}", s.bitness, l("-bit", " бит")),
                t::TEXT_SOFT,
                false,
            );
            chip(ui, s.api.label(), t::TEXT_SOFT, false);
            if let Some((g, _)) = &s.gpu {
                chip(ui, &g.name, t::TEXT_SOFT, false);
            }
            if s.api == game::Api::Unknown
                && ui
                    .add_enabled(
                        !self.running,
                        egui::Checkbox::new(
                            &mut self.confirm_dx12,
                            l("I run this game in DX12", "Запускаю в DX12"),
                        ),
                    )
                    .changed()
            {
                self.inspect_resolved();
            }
        });
        if s.dlss_dirs.len() > 1 {
            ui.add_enabled_ui(!self.running && !s.installed, |ui| {
                let mut choice = s.dlss.clone();
                egui::ComboBox::from_id_salt("dlss")
                    .selected_text(l("Select active DLSS folder", "Выбери папку DLSS"))
                    .show_ui(ui, |ui| {
                        for p in &s.dlss_dirs {
                            ui.selectable_value(
                                &mut choice,
                                Some(p.clone()),
                                p.display().to_string(),
                            );
                        }
                    });
                if choice != s.dlss {
                    self.dlss_choice = choice;
                    self.inspect_resolved();
                }
            });
        }
        if let Some(d) = &s.dlss {
            ui.label(
                RichText::new(format!(
                    "{}  {}",
                    l("DLSS folder", "Папка DLSS"),
                    d.display()
                ))
                .font(t::mono(11.5))
                .color(t::TEXT_OFF),
            );
        }
    }

    fn setup_backend(
        &mut self,
        ui: &mut egui::Ui,
        s: &GameStatus,
        selected: &mut Backend,
    ) -> Option<Release> {
        let l = language(self.settings.language);
        let mut update = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("FRAME WARP")
                    .font(t::plex_semibold(11.))
                    .color(t::TEXT_MUTED),
            );
            ui.add_enabled_ui(!self.running && !self.confirm_remove, |ui| {
                for b in [Backend::Warp, Backend::Mfg] {
                    if ui.selectable_value(selected, b, b.label()).clicked() {
                        self.settings.backend = Some(b);
                    }
                }
            });
            let r = s.manifest.current(*selected);
            ui.label(RichText::new(&r.tag).font(t::mono(11.5)).color(t::TEXT_OFF));
            match self.latest.get(selected) {
                Some(Ok(new)) if new.newer_than(&r) => {
                    update = Some(new.clone());
                    chip(
                        ui,
                        &format!("{} {}", new.tag, l("available", "доступна")),
                        t::ACCENT,
                        true,
                    );
                }
                Some(Ok(_)) => {
                    ui.label(
                        RichText::new(l("Latest stable", "Актуальная версия"))
                            .font(t::plex(12.))
                            .color(t::TEXT_DIM),
                    );
                }
                Some(Err(e)) => {
                    ui.label(
                        RichText::new(l("GitHub check failed", "Ошибка проверки GitHub"))
                            .color(t::WARN),
                    )
                    .on_hover_text(e);
                }
                None => {
                    ui.label(l("Checking GitHub…", "Проверка GitHub…"));
                }
            }
        });
        update
    }

    fn setup_profile(
        &mut self,
        ui: &mut egui::Ui,
        s: &GameStatus,
        selected: Backend,
        switching: bool,
    ) {
        let l = language(self.settings.language);
        let note = if selected == Backend::Mfg {
            l(
                "Experimental mouse correction. Some games may show HUD distortion. Restart after changing Frame Warp.",
                "Возможны искажения игрового интерфейса. После изменения Frame Warp перезапусти игру.",
            )
        } else {
            l(
                "F8 toggles Frame Warp. With frame generation, try In the game's frames.",
                "F8 переключает Frame Warp. При генерации кадров попробуй вывод в кадрах игры.",
            )
        };
        ui.label(RichText::new(note).font(t::plex(12.)).color(t::TEXT_OFF));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.running && !self.confirm_remove && (s.addon || s.mfg) && !switching,
                    egui::Button::new(l("Mod settings", "Настройки мода")),
                )
                .clicked()
            {
                match crate::profile::Profile::open(&s.exe, selected) {
                    Ok(profile) => self.profile = Some(profile),
                    Err(e) => self.last_error = Some(format!("{e:#}")),
                }
            }
            if !switching {
                if let Some(old) = s.manifest.rollback_available(selected) {
                    if ui
                        .add_enabled(
                            !self.running && !self.confirm_remove && s.problems.is_empty(),
                            egui::Button::new(format!(
                                "{} {}",
                                l("Roll back to", "Откатить до"),
                                old.tag
                            )),
                        )
                        .clicked()
                    {
                        self.settings.rollback = true;
                        self.start(None);
                    }
                }
            }
            if switching {
                ui.label(l(
                    "Switch first to edit this mod.",
                    "Переключи мод, чтобы изменить его настройки.",
                ));
            } else if s.addon || s.mfg {
                ui.label(
                    RichText::new(l(
                        "Per-game profile · Close the game before saving",
                        "Профиль игры · Перед записью закрой игру",
                    ))
                    .font(t::plex(12.))
                    .color(t::TEXT_OFF),
                );
            }
        });
        if s.reshade {
            ui.label(
                RichText::new(l(
                    "Reusing existing ReShade. Full add-on support is required.",
                    "Будет использован установленный ReShade. Нужна полная поддержка аддонов.",
                ))
                .font(t::plex(12.))
                .color(t::TEXT_OFF),
            );
        }
    }

    fn setup_components(&self, ui: &mut egui::Ui, st: Option<&GameStatus>, active: Backend) {
        let l = language(self.settings.language);
        ui.label(
            RichText::new(l("WHAT IS IN THE GAME FOLDER", "КОМПОНЕНТЫ В ПАПКЕ ИГРЫ"))
                .font(t::plex_semibold(11.0))
                .color(t::TEXT_MUTED),
        );
        let gap = 24.0;
        let tile_h = 44.0;
        let row_w = ui.available_width();
        let col_w = ((row_w - gap) / 2.0).floor();
        let tiles = component_tiles(active, self.settings.language);
        for row in tiles.chunks(2) {
            let (row_rect, _) =
                ui.allocate_exact_size(Vec2::new(row_w, tile_h), egui::Sense::hover());
            for (i, tl) in row.iter().enumerate() {
                let x = row_rect.left() + i as f32 * (col_w + gap);
                let rect = egui::Rect::from_min_size(
                    egui::pos2(x, row_rect.top()),
                    Vec2::new(col_w, tile_h),
                );
                tile(ui, rect, tl, st, self.settings.language);
            }
        }
    }

    fn setup_actions(
        &mut self,
        ui: &mut egui::Ui,
        st: Option<&GameStatus>,
        selected: Backend,
        switching: bool,
        update: Option<Release>,
    ) {
        let l = language(self.settings.language);
        let complete = st.is_some_and(GameStatus::complete);
        let can_run =
            st.is_some_and(|s| s.problems.is_empty()) && !self.running && !self.confirm_remove;
        if let Some(r) = update {
            ui.horizontal_wrapped(|ui| {
                let action = if switching {
                    l("Switch to", "Перейти на")
                } else if complete {
                    l("Update to", "Обновить до")
                } else {
                    l("Install", "Установить")
                };
                if ui
                    .add_enabled(
                        can_run,
                        egui::Button::new(format!("{action} {} {}", selected.label(), r.tag)),
                    )
                    .clicked()
                {
                    self.settings.release = Some(r);
                    self.start(None);
                }
                ui.label(l(
                    "GitHub release · SHA-256 verified on download",
                    "Версия с GitHub · Проверка SHA-256 при загрузке",
                ));
            });
        }
        let button = |label: &'static str, width| {
            egui::Button::new(
                RichText::new(label)
                    .font(t::plex_medium(13.0))
                    .color(t::TEXT_OFF),
            )
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, t::BORDER_STRONG))
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(width, 42.0))
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let install = egui::Button::new(
                RichText::new(if switching {
                    format!("{} {}", l("Switch to", "Перейти на"), selected.label())
                } else if complete || st.is_some_and(GameStatus::managed_mod) {
                    format!("{} {}", l("Repair", "Восстановить"), selected.label())
                } else {
                    l("Install Reflex 2", "Установить Reflex 2").into()
                })
                .font(t::plex_semibold(14.0))
                .color(t::BG),
            )
            .fill(t::ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(180.0, 42.0));
            if ui.add_enabled(can_run, install).clicked() {
                self.start(None);
            }
            let remove = button(l("Remove", "Удалить"), 90.0);
            if ui
                .add_enabled(
                    st.is_some_and(|s| s.installed || s.mfg || s.addon) && !self.running,
                    remove,
                )
                .clicked()
            {
                if let Some(st) = st {
                    match installer::manual_files(st) {
                        Ok(files) => {
                            self.manual = files;
                            self.include_manual = false;
                            self.confirm_remove = true;
                        }
                        Err(e) => self.last_error = Some(format!("{e:#}")),
                    }
                }
            }
            let diag = button(l("Diagnose", "Диагностика"), 96.0);
            if ui
                .add_enabled(st.is_some() && !self.running, diag)
                .on_hover_text(l(
                    "Check component hashes and recent Frame Warp entries in ReShade.log.",
                    "Проверить файлы и последние записи Frame Warp в ReShade.log.",
                ))
                .clicked()
            {
                self.run_diagnose();
            }
            let report = button(l("Save report", "Сохранить отчёт"), 110.0);
            if ui
                .add_enabled(st.is_some() && !self.running, report)
                .on_hover_text(l(
                    "Save game paths, component checks and recent Frame Warp log entries as text.",
                    "Сохранить пути игры, результаты проверки и последние записи Frame Warp.",
                ))
                .clicked()
            {
                self.save_report();
            }
        });
    }

    fn setup_progress(&self, ui: &mut egui::Ui, complete: bool) {
        if !self.progress_msg.is_empty() {
            ui.label(&self.progress_msg);
        }
        // ── progress ──────────────────────────────────────
        let (bar, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(bar, CornerRadius::same(2), t::BORDER);
        let frac = if self.running {
            self.progress as f32 / 100.0
        } else if self.progress == 100 || complete {
            1.0
        } else {
            0.0
        };
        if frac > 0.0 {
            let mut fill = bar;
            fill.set_width(bar.width() * frac);
            ui.painter()
                .rect_filled(fill, CornerRadius::same(2), t::ACCENT);
        }
    }

    fn setup_log(&mut self, ui: &mut egui::Ui) {
        let l = language(self.settings.language);
        let hint_h = 34.0;
        let fails = self
            .log
            .iter()
            .filter(|l| matches!(l, LogLine::Fail(_)))
            .count();
        let oks = self
            .log
            .iter()
            .filter(|l| matches!(l, LogLine::Ok(_) | LogLine::Step(_)))
            .count();
        let summary = if self.log.is_empty() {
            l("Install log — empty", "Журнал пуст").to_owned()
        } else if fails > 0 {
            format!(
                "{} {} · {} {}",
                l("Errors", "Ошибок"),
                fails,
                l("Steps", "Шагов"),
                oks
            )
        } else {
            format!("{} · {}", l("Log lines", "Строк в журнале"), self.log.len())
        };
        ui.horizontal(|ui| {
            let arrow = if self.log_expanded { "▾" } else { "▸" };
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(format!("{arrow} {summary}"))
                            .font(t::plex_medium(12.0))
                            .color(if fails == 0 { t::TEXT_MUTED } else { t::DANGER }),
                    )
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::NONE),
                )
                .clicked()
            {
                self.log_expanded = !self.log_expanded;
            }
        });
        if self.log_expanded {
            let log_h = (ui.available_height() - hint_h - 12.0).max(80.0);
            Frame::new()
                .fill(t::BG)
                .stroke(Stroke::new(1.0, t::BORDER))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_height(log_h - 20.0);
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(fails == 0)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.set_width(ui.available_width());
                            // Failures first so they are not buried under ok lines.
                            let failures =
                                self.log.iter().filter(|l| matches!(l, LogLine::Fail(_)));
                            let others = self.log.iter().filter(|l| !matches!(l, LogLine::Fail(_)));
                            for l in failures.chain(others) {
                                Self::log_line(ui, l);
                            }
                        });
                });
        } else if fails > 0 {
            ui.label(
                RichText::new(
                    self.log
                        .iter()
                        .filter_map(|l| match l {
                            LogLine::Fail(s) => Some(s.as_str()),
                            _ => None,
                        })
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" · "),
                )
                .font(t::mono(11.0))
                .color(t::DANGER),
            );
        }
    }

    fn log_line(ui: &mut egui::Ui, l: &LogLine) {
        match l {
            LogLine::Step(s) => {
                let (idx, rest) = s.split_once(' ').unwrap_or(("", s));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(RichText::new(idx).font(t::mono(11.5)).color(t::TEXT_DIM));
                    ui.label(RichText::new(rest).font(t::mono(11.5)).color(t::TEXT_MUTED));
                });
            }
            LogLine::Ok(s) => {
                ui.label(
                    RichText::new(format!("      {s}"))
                        .font(t::mono(11.5))
                        .color(t::ACCENT),
                );
            }
            LogLine::Fail(s) => {
                ui.label(
                    RichText::new(format!("      {s}"))
                        .font(t::mono(11.5))
                        .color(t::DANGER),
                );
            }
            LogLine::Plain(s) => {
                ui.label(RichText::new(s).font(t::mono(11.5)).color(t::TEXT));
            }
        }
    }
}
impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.statistics.save(storage);
        storage.set_string("exe", self.exe_text.clone());
        if let Ok(data) = serde_json::to_string(&self.settings) {
            storage.set_string("settings", data);
        }
        storage.set_string(
            "tip_dismissed",
            if self.tip_dismissed { "1" } else { "0" }.into(),
        );
    }

    // eframe calls logic even when the game covers a minimized launcher.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.running
            && self.progress >= installer::WRITING_FILES
            && ctx.input(|i| i.viewport().close_requested())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.last_error = Some(
                language(self.settings.language)(
                    "Wait for the file operation to finish before closing.",
                    "Дождись завершения операции с файлами перед закрытием.",
                )
                .into(),
            );
        }
        self.statistics.poll(ctx);
        self.statistics.flush_changes(frame.storage_mut());
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let l = language(self.settings.language);
        self.poll_app_update(ui.ctx());
        if matches!(
            self.app_update,
            AppUpdate::Downloading(_) | AppUpdate::Restarting
        ) {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(l(
                        "Downloading and verifying the update…",
                        "Загрузка и проверка обновления…",
                    ));
                });
            });
            return;
        }
        self.pump();
        while let Ok((b, r)) = self.release_rx.try_recv() {
            self.latest.insert(b, r);
        }
        if let Some(i) = self.pending_refresh.take() {
            self.refresh_one(i, ui.ctx());
        }
        self.step_update_queue();
        if let Some(rx) = &self.meta_one_rx {
            if let Ok((i, m)) = rx.try_recv() {
                if let Some(g) = self.games.get(i) {
                    let mut cache = load_meta_cache();
                    cache.insert(cache_key(&g.dir), m.clone());
                    save_meta_cache(&cache);
                }
                self.meta.insert(i, m);
                self.meta_one_rx = None;
            }
        }
        if self.running || !self.update_queue.is_empty() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }

        self.pump_library(ui.ctx());
        if self.scanning || self.meta_one_rx.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(120));
        }

        // ── top ribbon: logo · Games / Setup / About · status ────────
        egui::Panel::top("ribbon")
            .frame(
                Frame::new()
                    .fill(t::HEADER)
                    .inner_margin(Margin {
                        left: 20,
                        right: 24,
                        top: 10,
                        bottom: 10,
                    })
                    .stroke(Stroke::new(1.0, t::BORDER)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::hover());
                    logo::paint_mark(ui.painter(), rect, t::ACCENT, t::BG);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new("Reflex 2").font(t::sora(16.0)).color(t::TEXT));
                        ui.label(
                            RichText::new("ONECLICK")
                                .font(t::plex_semibold(9.0))
                                .color(t::TEXT_MUTED),
                        );
                    });
                    ui.add_space(22.0);

                    let tab_padding = if ui.available_width() < 550. {
                        12.
                    } else {
                        32.
                    };
                    for (page, label, enabled) in [
                        (Page::Games, l("Games", "Игры"), true),
                        (Page::Setup, l("Setup", "Установка"), true),
                        (Page::Statistics, l("Statistics", "Статистика"), true),
                        (Page::Settings, l("Settings", "Настройки"), true),
                        (Page::About, l("About", "О проекте"), true),
                    ] {
                        let active = self.page == page;
                        let galley = ui.painter().layout_no_wrap(
                            label.to_owned(),
                            t::plex_medium(13.5),
                            t::TEXT,
                        );
                        let size = Vec2::new(galley.size().x + tab_padding, 36.0);
                        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
                        if active {
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(10), t::TILE);
                            ui.painter().rect_stroke(
                                rect,
                                CornerRadius::same(10),
                                Stroke::new(1.0, t::BORDER_STRONG),
                                StrokeKind::Inside,
                            );
                        } else if resp.hovered() && enabled {
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(10), t::PANEL);
                        }
                        let color = if !enabled {
                            t::TEXT_DIM
                        } else if active {
                            t::TEXT
                        } else {
                            t::TEXT_OFF
                        };
                        ui.painter()
                            .galley(rect.center() - galley.size() / 2.0, galley, color);
                        if page == Page::Games && !self.games.is_empty() {
                            ui.painter().circle_filled(
                                rect.right_top() + Vec2::new(-9.0, 9.0),
                                2.5,
                                t::ACCENT,
                            );
                        }
                        if resp.clicked() && enabled && !self.confirm_remove {
                            if page == Page::Setup && !self.running {
                                self.inspect_resolved();
                            }
                            if page == Page::Statistics {
                                if let Some(exe) = &self.resolved_exe {
                                    self.statistics.refresh(exe);
                                }
                            }
                            self.page = page;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if ui.available_width() > 230. {
                            // ── Ko-fi (rightmost) ────────────────────
                            if self.kofi_icon.is_none() {
                                self.kofi_icon = load_icon(
                                    ui.ctx(),
                                    "kofi",
                                    include_bytes!("../assets/kofi.png"),
                                );
                            }
                            let label = l("Support original author", "Автору DLSS5OneClick");
                            let galley = ui.painter().layout_no_wrap(
                                label.to_owned(),
                                t::plex_semibold(12.5),
                                Color32::WHITE,
                            );
                            let size = Vec2::new(galley.size().x + 46.0, 36.0);
                            let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
                            let fill = if resp.hovered() {
                                Color32::from_rgb(0xff, 0x74, 0x71)
                            } else {
                                KOFI_RED
                            };
                            ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
                            if let Some(tex) = &self.kofi_icon {
                                let icon = egui::Rect::from_center_size(
                                    rect.left_center() + Vec2::new(20.0, 0.0),
                                    Vec2::splat(18.0),
                                );
                                egui::Image::from_texture(tex)
                                    .fit_to_exact_size(icon.size())
                                    .paint_at(ui, icon);
                            }
                            ui.painter().galley(
                                egui::pos2(
                                    rect.left() + 36.0,
                                    rect.center().y - galley.size().y / 2.0,
                                ),
                                galley,
                                Color32::WHITE,
                            );
                            if resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                ui.ctx().open_url(egui::OpenUrl::new_tab(KOFI_URL));
                            }
                        }
                        // In a narrow window these used to be drawn over the
                        // page tabs — "About" and "Ready" on the same pixels.
                        // Decoration goes first, the tabs stay reachable (#64).
                        if ui.available_width() > 116.0 {
                            chip(
                                ui,
                                concat!("v", env!("CARGO_PKG_VERSION")),
                                t::TEXT_DIM,
                                false,
                            );
                        }
                        if ui.available_width() > 130.0 {
                            chip(ui, "FRAME WARP", t::ACCENT, true);
                        }
                        if ui.available_width() > 64.0 {
                            let (r, _) =
                                ui.allocate_exact_size(Vec2::new(64.0, 20.0), egui::Sense::hover());
                            ui.painter().circle_filled(
                                r.left_center() + Vec2::new(5.0, 0.0),
                                3.5,
                                t::ACCENT,
                            );
                            ui.painter().text(
                                r.left_center() + Vec2::new(14.0, 0.0),
                                egui::Align2::LEFT_CENTER,
                                if self.running {
                                    l("Busy", "Занято")
                                } else {
                                    l("Ready", "Готово")
                                },
                                t::plex_semibold(12.0),
                                t::TEXT,
                            );
                        }
                    });
                });
            });

        if !self.tip_dismissed {
            egui::Panel::top("first_run_tip")
                .frame(
                    Frame::new()
                        .fill(t::TILE)
                        .inner_margin(Margin {
                            left: 18,
                            right: 18,
                            top: 10,
                            bottom: 10,
                        })
                        .stroke(Stroke::new(1.0, t::BORDER)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        // Reserve space for the button before wrapping the tip.
                        let tip_w = (ui.available_width() - 92.0).max(120.0);
                        ui.vertical(|ui| {
                            ui.set_max_width(tip_w);
                            ui.label(
                                RichText::new(l("Quick tip","Перед установкой"))
                                    .font(t::plex_semibold(13.0))
                                    .color(t::TEXT),
                            );
                            ui.label(
                                RichText::new(
l("Choose an offline single-player game with DirectX 12 and DLSS Super Resolution. Close the game before installing. Avoid games with anti-cheat.","Выбери одиночную офлайн-игру с DirectX 12 и DLSS Super Resolution. Закрой её перед установкой. Не используй мод в играх с античитом."),
                                )
                                .font(t::plex(12.0))
                                .color(t::TEXT_SOFT),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                            if ui.button(l("Got it","Понятно")).clicked() {
                                self.tip_dismissed = true;
                            }
                        });
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(Frame::new().fill(t::PANEL).inner_margin(Margin {
                left: 24,
                right: 28,
                top: 18,
                bottom: 14,
            }))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 12.0;
                match self.page {
                    Page::Games => {
                        self.games_page(ui);
                        return;
                    }
                    Page::Statistics => {
                        egui::ScrollArea::both()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                self.statistics.page(
                                    ui,
                                    self.resolved_exe.as_deref(),
                                    self.status
                                        .as_ref()
                                        .and_then(|r| r.as_ref().ok())
                                        .filter(|s| s.addon || s.mfg)
                                        .map(|s| installer::backend(s)),
                                    self.settings.language,
                                    !self.running && self.update_queue.is_empty(),
                                );
                                self.statistics.flush_changes(_frame.storage_mut());
                            });
                        return;
                    }
                    Page::Settings => {
                        // Same fix Setup got: on a 768 px screen the Save /
                        // Apply / Reset row is below the edge, and there was no
                        // way to reach it (#64).
                        egui::ScrollArea::both()
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.settings_page(ui));
                        return;
                    }
                    Page::About => {
                        egui::ScrollArea::vertical()
                            .show(ui, |ui| about_page(ui, self.settings.language));
                        return;
                    }
                    Page::Setup => {}
                }
                // Everything below scrolls: on a 768 px-tall screen the button row
                // and the log fell off the bottom with no way to reach them (#64).
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.setup_page(ui));
            });

        // ── dialogs ───────────────────────────────────────────────
        if let Some(profile) = &mut self.profile {
            if crate::profile_ui::editor(ui.ctx(), profile, &mut self.settings) {
                self.profile = None;
                self.inspect_resolved();
            }
        }
        if self.confirm_remove {
            egui::Window::new(RichText::new(l("Remove Reflex 2 files","Удаление Reflex 2")).font(t::sora(14.0)))
                .collapsible(false).resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ui.ctx(), |ui| {
                    ui.set_max_width(470.);
                    ui.label(l("Keep settings. ReShade can be removed only if managed and unused by other add-ons.","Настройки сохранятся. Удалить можно только установленный приложением ReShade, если он не нужен другим модам."));
                    if !self.manual.is_empty(){
                        ui.label(RichText::new(l("Verified manual files will be backed up before removal.","Перед удалением проверенных ручных файлов будет создана резервная копия.")).color(t::WARN));
                        for name in &self.manual {ui.monospace(*name);}
                        ui.checkbox(&mut self.include_manual,l("Include these manual files","Удалить и эти файлы"));
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.add_enabled_ui(self.manual.is_empty() || self.include_manual, |ui| {
                        if ui.button(l("Remove","Удалить")).clicked() { self.confirm_remove = false; self.start(Some(false)); }
                        if ui.button(l("Remove incl. ReShade","Удалить вместе с ReShade")).clicked() { self.confirm_remove = false; self.start(Some(true)); }
                        });
                        if ui.button(l("Cancel","Отмена")).clicked() { self.confirm_remove = false; }
                    });
                });
        }
        if let Some(err) = self.last_error.clone() {
            egui::Window::new(RichText::new("Reflex2OneClick").font(t::sora(14.0)))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ui.ctx(), |ui| {
                    ui.set_max_width(480.0);
                    ui.label(RichText::new(&err).color(t::DANGER));
                    if ui.button("OK").clicked() {
                        self.last_error = None;
                    }
                });
        }
    }
}

#[cfg(windows)]
fn setup_window_drag(window: &dyn raw_window_handle::HasWindowHandle) {
    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::InvalidateRect,
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    };

    unsafe extern "system" fn on_drag(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        id: usize,
        dragging: usize,
    ) -> LRESULT {
        match msg {
            WM_ENTERSIZEMOVE | WM_EXITSIZEMOVE => {
                let active = msg == WM_ENTERSIZEMOVE;
                SetWindowSubclass(hwnd, Some(on_drag), id, active as usize);
                if !active {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            WM_WINDOWPOSCHANGED if dragging != 0 && lp != 0 => {
                // WM_WINDOWPOSCHANGED supplies a WINDOWPOS valid for this call.
                let flags = (*(lp as *const WINDOWPOS)).flags;
                // winit emits Moved here, making egui present a frame for every step.
                // Keep native move handling. Resize and DPI changes still go through winit.
                if flags
                    & (SWP_NOMOVE | SWP_NOSIZE | SWP_HIDEWINDOW | SWP_SHOWWINDOW | SWP_FRAMECHANGED)
                    == SWP_NOSIZE
                {
                    return DefWindowProcW(hwnd, msg, wp, lp);
                }
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(on_drag), id);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return;
    };
    // Installed on the UI thread. Ref data is a per-window flag, never a pointer to App.
    unsafe {
        SetWindowSubclass(win.hwnd.get() as _, Some(on_drag), 1, 0);
    }
}

pub fn run() -> eframe::Result {
    let instance = match installer::gui_lock() {
        Ok(instance) => instance,
        Err(e) => {
            crate::report_gui_error(&format!("{e:#}"));
            return Ok(());
        }
    };
    let (restart_tx, restart_rx) = channel();
    let mut viewport = egui::ViewportBuilder::default()
        // Keep the existing settings directory across future version changes.
        .with_app_id("Reflex2OneClick 0.3.0")
        .with_inner_size([1100.0, 780.0])
        // A 1366x768 screen has ~730 px of usable height once the taskbar and the
        // title bar are gone, so a 620 px floor left the window unshrinkable there
        // and the buttons unreachable (#64). Everything scrolls now, so this can go
        // as small as the layout itself needs.
        .with_min_inner_size([640.0, 420.0])
        .with_title(crate::APP_TITLE);
    if let Some(icon) = logo::icon_data() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        concat!("Reflex2OneClick ", env!("CARGO_PKG_VERSION")),
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, restart_tx)))),
    )?;
    // Let eframe finish saving settings before the new process starts.
    drop(instance);
    if let Ok(pending) = restart_rx.try_recv() {
        if let Err(e) = pending.install() {
            crate::report_gui_error(&format!("Reflex2OneClick update failed.\n{e:#}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_labels_follow_the_selected_mod_and_language() {
        let warp = component_tiles(Backend::Warp, Language::Russian);
        assert_eq!(warp[1].detail, game::ADDON);
        assert_eq!(warp[2].title, "Ввод мыши");
        assert_eq!(warp[2].detail, game::HELPER);
        assert!(!warp[2].optional);
        let mfg = component_tiles(Backend::Mfg, Language::English);
        assert_eq!(mfg[1].detail, game::MFG);
        assert_eq!(mfg[2].title, "Frame Warp settings");
        assert_eq!(mfg[2].detail, Backend::Mfg.ini());
        assert!(mfg[2].optional);
    }

    #[test]
    fn installer_status_handles_completion_and_disconnection_in_russian() {
        let mut app = App::from_storage(None, channel().1, channel().0);
        app.settings.language = Language::Russian;
        for success in [true, false] {
            let (tx, rx) = channel();
            app.rx = Some(rx);
            app.running = true;
            if success {
                tx.send(Msg::Finished(Ok(String::new()))).unwrap();
            }
            drop(tx);
            app.pump();
            assert!(!app.running);
            assert_eq!(
                app.progress_msg,
                if success {
                    "Готово."
                } else {
                    "Ошибка."
                }
            );
            assert_eq!(app.last_error.is_some(), !success);
        }
    }

    #[test]
    fn app_update_stays_idle_until_requested_and_handles_missing_releases() {
        let ctx = egui::Context::default();
        t::install(&ctx);
        for lang in Language::ALL {
            let (restart_tx, restart_rx) = channel();
            let mut app = App::from_storage(None, channel().1, restart_tx);
            app.settings.language = lang;
            let mut frame = ctx.run_ui(Default::default(), |ui| app.settings_page(ui));
            frame.textures_delta.clear();
            assert!(matches!(app.app_update, AppUpdate::Idle));
            let label = language(lang)("Check for updates", "Проверить обновления");
            assert!(frame
                .shapes
                .iter()
                .any(|s| { matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label) }));
            let (tx, rx) = channel();
            app.app_update = AppUpdate::Checking(rx);
            tx.send(Ok(Check::Unpublished)).unwrap();
            app.poll_app_update(&ctx);
            assert!(matches!(
                app.app_update,
                AppUpdate::Checked(Check::Unpublished)
            ));
            assert!(restart_rx.try_recv().is_err());
        }
    }

    #[test]
    fn interrupted_setup_offers_recovery_instead_of_install_or_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = game::testutil::make_pe(&tmp.path().join("demo.exe"), game::PE_X64);
        let mut st = game::inspect(&exe).unwrap();
        st.recovery_pending = true;
        let mut app = App::from_storage(None, channel().1, channel().0);
        app.status = Some(Ok(Arc::new(st)));
        let ctx = egui::Context::default();
        t::install(&ctx);
        for lang in Language::ALL {
            app.settings.language = lang;
            let mut frame = ctx.run_ui(Default::default(), |ui| app.setup_page(ui));
            frame.textures_delta.clear();
            let has = |s: &str| {
                frame.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text()==s))
            };
            let l = language(lang);
            assert!(has(l(
                "Restore previous files",
                "Восстановить прежние файлы"
            )));
            assert!(
                !has(l("Remove", "Удалить")) && !has(l("Install Reflex 2", "Установить Reflex 2"))
            );
        }
    }

    #[test]
    fn batch_repair_keeps_visible_order_and_skips_complete_games() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = game::testutil::make_pe(&tmp.path().join("demo.exe"), game::PE_X64);
        let mut st = game::inspect(&exe).unwrap();
        st.problems.clear();
        st.installed = true;
        st.mfg = true;
        let missing = meta_from_status(&st);
        st.reshade = true;
        st.latewarp = true;
        let ready = meta_from_status(&st);
        let meta = HashMap::from([
            (0, missing.clone()),
            (1, ready),
            (2, missing.clone()),
            (3, missing),
        ]);
        assert_eq!(repair_queue(&[3, 1, 4, 0], &meta), [3, 0]);
    }

    #[test]
    fn queued_repair_skips_a_removed_mod() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let exe = game::testutil::make_pe_importing(&dir.join("demo.exe"), "d3d12.dll", &[]);
        game::testutil::make_pe(&dir.join(game::DLSS_DLL), game::PE_X64);
        let mut st = game::inspect(&exe).unwrap();
        st.installed = true;
        st.addon = true;
        st.problems.clear();
        let mut app = App::from_storage(None, channel().1, channel().0);
        app.meta.insert(0, meta_from_status(&st));
        app.games.push(game_at(dir.to_str().unwrap()));
        app.update_queue = repair_queue(&[0], &app.meta);
        assert_eq!(app.update_queue, [0]);
        app.step_update_queue();
        assert!(!app.running);
        assert_eq!(app.page, Page::Games);
        assert_eq!(app.resolved_exe, Some(exe));
    }

    #[test]
    fn setup_renders_both_mods_and_refreshes_external_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let exe = game::testutil::make_pe_importing(&dir.join("demo.exe"), "d3d12.dll", &[]);
        game::testutil::make_pe(&dir.join(game::DLSS_DLL), game::PE_X64);
        std::fs::write(dir.join(game::MFG), []).unwrap();
        let mut app = App::from_storage(None, channel().1, channel().0);
        app.exe_text = exe.display().to_string();
        app.refresh();
        let ctx = egui::Context::default();
        t::install(&ctx);
        app.log.push(LogLine::Fail("Test".into()));
        std::fs::write(dir.join("MFGAdaUnlock.ini"), "[FrameWarp]").unwrap();
        for lang in Language::ALL {
            app.settings.language = lang;
            for b in [Backend::Mfg, Backend::Warp] {
                app.settings.backend = Some(b);
                app.log_expanded = b == Backend::Mfg;
                let mut frame = ctx.run_ui(Default::default(), |ui| app.setup_page(ui));
                frame.textures_delta.clear();
                let label = language(lang)("Mod settings", "Настройки мода");
                assert!(frame.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)
                }));
                assert!(!app.status.as_ref().unwrap().as_ref().unwrap().mfg_ini);
            }
        }
        app.inspect_resolved();
        assert!(app.status.as_ref().unwrap().as_ref().unwrap().mfg_ini);
    }

    #[test]
    fn a_long_title_is_shortened_with_an_ellipsis() {
        // Fake metrics: every character is 10 wide.
        let measure = |t: &str| t.chars().count() as f32 * 10.0;

        assert_eq!(truncate_to_fit("Spore", 100.0, measure), "Spore");

        let long = "The Witcher 3: Wild Hunt - Game of the Year Edition";
        let out = truncate_to_fit(long, 100.0, measure);
        assert!(out.ends_with('\u{2026}'), "{out}");
        assert!(measure(&out) <= 100.0, "{out}");
        assert!(long.starts_with(out.trim_end_matches('\u{2026}')), "{out}");

        // Multi-byte titles must not be cut through a character.
        let jp = "ファイナルファンタジー";
        let out = truncate_to_fit(jp, 45.0, measure);
        assert!(measure(&out) <= 45.0, "{out}");
        assert!(jp.starts_with(out.trim_end_matches('\u{2026}')), "{out}");
    }
    fn game_at(dir: &str) -> library::Game {
        library::Game {
            title: dir.to_owned(),
            store: Store::Steam,
            dir: PathBuf::from(dir),
            exe_hint: None,
            installed: std::time::SystemTime::UNIX_EPOCH,
            poster: library::Poster::SteamCdn(0),
        }
    }

    #[test]
    fn library_order_tracks_sort_search_and_installs() {
        let mut app = App::from_storage(None, channel().1, channel().0);
        app.games = vec![game_at("Beta"), game_at("alpha"), game_at("Demo")];
        app.games[0].installed += std::time::Duration::from_secs(1);
        app.games[2].store = Store::Epic;
        app.settings.sort_newest = false;
        let steam = Some(Store::Steam);
        assert_eq!(app.game_sections()[&steam], [1, 0]);
        app.settings.sort_newest = true;
        assert_eq!(app.game_sections()[&steam], [0, 1]);
        app.search = "  ALP ".into();
        assert_eq!(app.game_sections(), HashMap::from([(steam, vec![1])]));
        app.search.clear();

        let tmp = tempfile::tempdir().unwrap();
        let exe = game::testutil::make_pe_importing(&tmp.path().join("demo.exe"), "d3d12.dll", &[]);
        let mut meta = meta_from_status(&game::inspect(&exe).unwrap());
        meta.installed = true;
        app.meta.insert(0, meta);
        let groups = app.game_sections();
        assert_eq!(groups[&None], [0]);
        assert_eq!(groups[&steam], [1]);
        assert_eq!(groups[&Some(Store::Epic)], [2]);
    }

    #[test]
    fn posters_are_loaded_in_batches_even_with_multiple_layout_passes() {
        let mut app = App::from_storage(None, channel().1, channel().0);
        let (tx, rx) = channel();
        app.poster_rx = Some(rx);
        for i in 0..POSTERS_PER_FRAME + 1 {
            tx.send((i, Some(egui::ColorImage::filled([2, 2], Color32::WHITE))))
                .unwrap();
        }
        let ctx = egui::Context::default();
        let mut frame = ctx.run_ui(Default::default(), |_| {
            app.pump_library(&ctx);
            if ctx.current_pass_index() == 0 {
                ctx.request_discard("test second pass");
            }
        });
        frame.textures_delta.clear();
        assert_eq!(app.posters.len(), POSTERS_PER_FRAME);
        let mut frame = ctx.run_ui(Default::default(), |_| app.pump_library(&ctx));
        frame.textures_delta.clear();
        assert_eq!(app.posters.len(), POSTERS_PER_FRAME + 1);
    }

    #[test]
    fn the_card_for_an_exe_is_found_by_its_folder() {
        let games = [
            game_at(r"D:\SteamLibrary\steamapps\common\Game"),
            game_at(r"D:\SteamLibrary\steamapps\common\Game Two"),
            game_at(r"D:\SteamLibrary\steamapps\common\Game\Sub"),
        ];
        let at = |p: &str| card_for_exe(Path::new(p), &games);
        assert_eq!(
            at(r"d:\steamlibrary\steamapps\common\game\bin\win64\g.exe"),
            Some(0)
        );
        assert_eq!(
            at(r"D:\SteamLibrary\steamapps\common\Game Two\g.exe"),
            Some(1)
        );
        assert_eq!(
            at(r"D:\SteamLibrary\steamapps\common\Game\Sub\x.exe"),
            Some(2)
        );
        assert_eq!(at(r"D:\SteamLibrary\steamapps\common\Gamer\g.exe"), None);
        assert_eq!(at(r"E:\elsewhere\g.exe"), None);
    }
}
