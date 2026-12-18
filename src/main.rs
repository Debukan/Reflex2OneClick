#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_update;
mod frameview;
#[cfg(frameview_sdk)]
mod frameview_setup;
mod game;
mod gpu;
mod gui;
mod i18n;
mod installer;
mod library;
mod logo;
mod net;
mod pcgw;
mod profile;
mod profile_ui;
mod releases;
mod statistics;
mod theme;
mod warp_log;

use anyhow::{bail, Result};
use std::path::PathBuf;

const APP_TITLE: &str = concat!(
    "Reflex2OneClick ",
    env!("R2OC_LABEL"),
    " ",
    env!("CARGO_PKG_VERSION")
);

/// Read by the NVIDIA and AMD drivers from this exe's export table to choose
/// the discrete GPU for the whole process. Exported by the linker flags in
/// build.rs; the values themselves are what the drivers read (#32).
#[cfg(windows)]
#[no_mangle]
#[used]
pub static NvOptimusEnablement: u32 = 1;

#[cfg(windows)]
#[no_mangle]
#[used]
pub static AmdPowerXpressRequestHighPerformance: u32 = 1;

fn main() {
    install_panic_handler();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        if let Err(e) = gui::run() {
            let msg = format!("Could not start Reflex2OneClick: {e}");
            write_error_log(&msg);
            report_gui_error(&msg);
            std::process::exit(1);
        }
    } else {
        attach_parent_console();
        if let Err(e) = cli(args) {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
    }
}

fn cli(args: Vec<String>) -> Result<()> {
    if args == ["--version"] {
        println!("{APP_TITLE}");
        return Ok(());
    }
    if args == ["--list-games"] {
        for g in library::scan() {
            println!("{}  {}  {}", g.store.label(), g.title, g.dir.display());
        }
        return Ok(());
    }
    if args == ["--help"] {
        println!("reflex2oneclick <game.exe or folder> [--check | --diagnose | --install | --remove | --remove-all | --recover] [--dlss-dir=PATH] [--runtime=DLL] [--backend=warp|mfg] [--latest | --rollback] [--include-manual] [--api=dx12]\nreflex2oneclick --version\nreflex2oneclick --list-games\nreflex2oneclick --check-updates");
        return Ok(());
    }
    if args == ["--check-updates"] {
        for b in [releases::Backend::Warp, releases::Backend::Mfg] {
            println!(
                "{}  latest {}  bundled reference {}",
                b.label(),
                b.latest()?.tag,
                b.pinned().tag
            );
        }
        return Ok(());
    }
    let mut path = None;
    let mut mode = None;
    let mut dx12 = false;
    let mut latest = false;
    let mut manual = false;
    let mut dlss = None;
    let mut settings = installer::Settings::default();
    for a in &args {
        match a.as_str() {
            "--check" | "--diagnose" | "--install" | "--remove" | "--remove-all" | "--recover" => {
                if mode.replace(a.as_str()).is_some() {
                    bail!("Choose one action.");
                }
            }
            "--api=dx12" => dx12 = true,
            "--backend=warp" => settings.backend = Some(releases::Backend::Warp),
            "--backend=mfg" => settings.backend = Some(releases::Backend::Mfg),
            "--latest" => latest = true,
            "--include-manual" => manual = true,
            "--rollback" => settings.rollback = true,
            _ if a.starts_with("--dlss-dir=") => dlss = Some(PathBuf::from(&a[11..])),
            _ if a.starts_with("--runtime=") => settings.runtime = Some(PathBuf::from(&a[10..])),
            _ if !a.starts_with('-') && path.is_none() => path = Some(PathBuf::from(a)),
            _ => bail!("Unexpected argument {a}. See --help."),
        }
    }
    let path =
        std::path::absolute(path.ok_or_else(|| anyhow::anyhow!("Select a game. See --help."))?)?;
    let (exe, _) = game::resolve_target(&path)?;
    let st = game::inspect_with(&exe, dlss.as_deref(), dx12)?;
    if dlss.is_some() && dlss != st.dlss {
        bail!("Invalid DLSS directory for this game.");
    }
    if manual && !matches!(mode, Some("--remove" | "--remove-all")) {
        bail!("Use --include-manual with --remove or --remove-all.");
    }
    if settings.rollback && (mode != Some("--install") || latest) {
        bail!("Use --rollback with --install only.");
    }
    if latest {
        if mode != Some("--install") {
            bail!("Use --latest with --install.");
        }
        settings.release = Some(
            settings
                .backend
                .unwrap_or_else(|| installer::backend(&st))
                .latest()?,
        );
    }
    let progress = |p: u8, s: &str| println!("{p}% {s}");
    let approved = if manual {
        let files = installer::manual_files(&st)?;
        if files.is_empty() {
            bail!("No verified manual add-on to remove.");
        }
        files
    } else {
        Vec::new()
    };
    let message = match mode {
        Some("--recover") => installer::recover(&st)?,
        Some("--remove") => installer::uninstall(&st, false, &approved)?,
        Some("--remove-all") => installer::uninstall(&st, true, &approved)?,
        Some("--install") => installer::install(&st, &settings, &progress)?,
        _ => installer::diagnose(&st),
    };
    println!("{message}");
    Ok(())
}

pub(crate) fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("reflex2oneclick")
}

fn error_log_path() -> PathBuf {
    data_dir().join("gui-error.txt")
}

fn write_error_log(msg: &str) -> std::path::PathBuf {
    let log = error_log_path();
    if let Some(p) = log.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let _ = std::fs::write(
        &log,
        format!(
            "Reflex2OneClick {}
{msg}
",
            env!("CARGO_PKG_VERSION")
        ),
    );
    log
}

/// The Windows GUI has no visible stderr, so report panics in a dialog and a local log.
fn install_panic_handler() {
    std::panic::set_hook(Box::new(|info| {
        let where_ = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown location".into());
        let what = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".into());
        let msg = format!("panic at {where_}: {what}");
        eprintln!("{msg}");
        let log = write_error_log(&msg);
        report_gui_error(&format!(
            "Reflex2OneClick stopped unexpectedly.

{msg}

Written to {}
Attach that file to a GitHub issue.",
            log.display()
        ));
    }));
}

#[cfg(windows)]
fn report_gui_error(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let (t, c) = (wide(text), wide("Reflex2OneClick"));
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            t.as_ptr(),
            c.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}
#[cfg(not(windows))]
fn report_gui_error(_text: &str) {}

/// Release builds hide the console; when launched from a terminal, reattach so CLI output shows.
fn attach_parent_console() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
