#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod actions;
mod app;
#[cfg(test)]
mod audit_windows_tests;
mod bongocat;
mod clipboard;
mod config;
mod diagnostics;
mod drag_tools;
mod enhance;
mod font_cache;
mod gesture;
mod hotkeys;
pub mod ipc;
mod mcp;
mod modules;
mod mouse_hook;
mod native_dialog;
mod pointer;
mod presentation;
mod radial;
#[cfg(any(feature = "settings-ui", test))]
#[path = "settings/search.rs"]
mod search;
mod selftest;
#[cfg(feature = "settings-ui")]
mod settings;
mod theme;
mod tray;
#[cfg(feature = "settings-ui")]
mod update;

use anyhow::{Context, Result, bail, ensure};
use std::{env, io::Write, path::PathBuf, process::ExitCode};
use windows::{
    Win32::{
        Foundation::*,
        System::{Console::*, Ole::*, Threading::CreateMutexW},
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, w},
};

struct Instance(HANDLE);
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
struct Ole;
impl Drop for Ole {
    fn drop(&mut self) {
        unsafe {
            OleUninitialize();
        }
    }
}

fn run() -> Result<()> {
    #[cfg(feature = "settings-ui")]
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--apply-update")) {
        return update::install::helper();
    }
    unsafe {
        // GPUI's embedded manifest may have selected PerMonitorV2 before main.
        let dpi = DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
        if !AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), dpi).as_bool() {
            SetProcessDpiAwarenessContext(dpi)?;
        }
    }
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(bongocat::RENDERER_ARG)) {
        return bongocat::run();
    }
    let mut args = env::args_os().skip(1);
    let mut path = None;
    let mut mode = String::new();
    #[cfg(feature = "settings-ui")]
    let mut settings_module = None;
    let mut gif_sign = None;
    let mut gif_out = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            #[cfg(feature = "settings-ui")]
            Some("--settings-module") => {
                ensure!(
                    mode == "--settings" && settings_module.is_none(),
                    "请在 --settings 后指定一个模块"
                );
                let name = args.next().context("缺少模块名称")?;
                settings_module = Some(serde_json::from_value(serde_json::Value::String(
                    name.to_string_lossy().into_owned(),
                ))?);
            }
            Some("--config") => {
                path = Some(PathBuf::from(args.next().context("缺少 --config 路径")?))
            }
            Some("--out") => gif_out = Some(PathBuf::from(args.next().context("缺少 --out 路径")?)),
            Some("--export-gesture-gif") => {
                ensure!(mode.is_empty(), "命令行模式冲突");
                mode = "--export-gesture-gif".into();
                gif_sign = Some(
                    args.next()
                        .context("缺少手势标识")?
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            Some(s @ ("--selftest" | "--validate-config" | "--settings" | "--mcp")) => {
                ensure!(mode.is_empty(), "命令行模式冲突");
                mode = s.into();
            }
            _ => bail!("未知参数 {}", arg.to_string_lossy()),
        }
    }
    let _mutex = if mode.is_empty() {
        let guard =
            Instance(unsafe { CreateMutexW(None, false, w!("Local\\MouseIncX_Daemon_Mutex"))? });
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        Some(guard)
    } else {
        None
    };
    unsafe {
        OleInitialize(None)?;
    }
    let _ole = Ole;
    if mode == "--selftest" {
        return selftest::run();
    }
    let path = config::resolve(path)?;
    if mode == "--mcp" {
        return mcp::run_stdio(path);
    }
    if mode == "--settings" {
        #[cfg(feature = "settings-ui")]
        return settings::run(path, settings_module);
        #[cfg(not(feature = "settings-ui"))]
        bail!("此构建未包含 settings-ui");
    }
    let cfg = config::load(&path)?;
    if mode == "--export-gesture-gif" {
        let sign = gif_sign.context("缺少手势标识")?;
        let tpl = cfg
            .gesture
            .templates
            .iter()
            .find(|t| t.sign.eq_ignore_ascii_case(&sign))
            .with_context(|| format!("未找到手势模板 {sign}"))?;
        let label = cfg
            .gesture
            .global_rules
            .iter()
            .find(|r| r.sign.eq_ignore_ascii_case(&sign))
            .map(|r| r.name.as_str());
        let out =
            gif_out.unwrap_or_else(|| gesture::gif_export::default_gif_path(&path, &tpl.sign));
        let pal = theme::BrandPalette::resolve(&cfg.theme);
        let bytes = gesture::gif_export::export_to_file(&out, &tpl.points, &tpl.sign, label, &pal)?;
        println!("[OK] gif={} bytes={bytes}", out.display());
        return Ok(());
    }
    if mode == "--validate-config" {
        println!(
            "[OK] config={} schema_version={} pages={} hotkey={}",
            path.display(),
            cfg.schema_version,
            cfg.radial.pages.len(),
            cfg.radial.hotkey
        );
        return Ok(());
    }
    #[cfg(feature = "settings-ui")]
    update::startup();
    app::run(path, cfg)
}
fn main() -> ExitCode {
    diagnostics::init();
    let cli = env::args_os()
        .any(|s| s == "--selftest" || s == "--validate-config" || s == "--export-gesture-gif");
    let mcp_mode = env::args_os().any(|s| s == "--mcp");
    if cli {
        unsafe {
            let handles = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
                .map(|id| (id, GetStdHandle(id).ok().filter(|h| !h.is_invalid())));
            if AttachConsole(ATTACH_PARENT_PROCESS).is_ok() {
                for (id, handle) in handles {
                    if let Some(h) = handle {
                        let _ = SetStdHandle(id, h);
                    }
                }
            }
        }
    }
    let code = match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            diagnostics::record(diagnostics::Event::StartupFailed);
            if cli
                || mcp_mode
                || env::var_os("MOUSEINC_UPDATE_PROBE").is_some()
                || env::args_os().nth(1).as_deref()
                    == Some(std::ffi::OsStr::new(bongocat::RENDERER_ARG))
            {
                eprintln!("[ERROR] {e:#}");
            } else {
                unsafe {
                    MessageBoxW(
                        None,
                        &HSTRING::from(format!("{e:#}")),
                        w!("MouseInc-X"),
                        MB_ICONERROR | MB_OK,
                    );
                }
            }
            ExitCode::FAILURE
        }
    };
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    code
}
