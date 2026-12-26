macro_rules! icon {
    ($path:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d=""#,
            $path,
            r#""/></svg>"#
        ).as_bytes()
    };
}

mod gesture_canvas;
mod gif_player;
mod legacy;
mod maintenance;
mod palette;
mod practice;
mod radial_canvas;
mod schemes;
mod setup;
mod shell;
mod startup;
mod state;
mod views;
use crate::{
    config::{self, Config, ThemeConfig},
    ipc::{self, Reply, Request},
    modules::ModuleId,
    search::{self, PAGES, Position},
    theme::BrandPalette,
};
use anyhow::{Result, bail, ensure};
use gpui_kit::{
    component::{
        ActiveTheme, Icon, Theme, ThemeMode, TitleBar,
        button::*,
        input::{Input, InputEvent, InputState},
        slider::{Slider, SliderEvent, SliderState},
        switch::Switch,
    },
    *,
};
use palette::SearchPalette;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use setup::Setup;
use shell::*;
use state::*;
use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

const TITLE: &str = "MouseInc-X 设置中心";

fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

const UI_FONT: &str = "Segoe UI Variable";
const UI_FONT_STACK: [&str; 4] = [UI_FONT, "Microsoft YaHei UI", "Microsoft YaHei", "Segoe UI"];
const MONO_FONT: &str = "Cascadia Mono";
const MONO_FONT_STACK: [&str; 3] = [MONO_FONT, "Consolas", "Cascadia Code"];

// 字体栈只返回本机已安装的字体；首选 Segoe UI Variable，中文回退到微软雅黑 UI。
pub(crate) fn resolve_fonts(fonts: &[String]) -> (String, Vec<String>, String) {
    let installed = |name: &str| fonts.iter().any(|font| font == name);
    let family = UI_FONT_STACK
        .into_iter()
        .find(|name| installed(name))
        .unwrap_or("Microsoft YaHei")
        .to_owned();
    let fallbacks = UI_FONT_STACK
        .into_iter()
        .filter(|name| *name != family && installed(name))
        .map(str::to_owned)
        .collect();
    let mono = MONO_FONT_STACK
        .into_iter()
        .find(|name| installed(name))
        .unwrap_or("Consolas")
        .to_owned();
    (family, fallbacks, mono)
}

pub(crate) fn tabular_digits() -> FontFeatures {
    use std::sync::Arc;
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

pub fn apply_theme(cfg: &ThemeConfig, cx: &mut App) {
    let pal = BrandPalette::resolve(cfg);
    crate::theme::set_active_palette(pal);
    Theme::change(
        if pal.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
    let fonts = cx.text_system().all_font_names();
    let (family, _, mono) = resolve_fonts(&fonts);
    Theme::update(cx, |t| {
        t.font_family = family.into();
        t.mono_font_family = mono.into();
        t.radius = px(pal.radius);
        t.radius_lg = px(pal.radius + 2.0);
        t.shadow = false;
        t.focus_ring = true;
        t.colors.background = color(pal.bg);
        t.colors.foreground = color(pal.fg);
        t.colors.sidebar = color(pal.sidebar);
        t.colors.title_bar = color(pal.sidebar);
        t.colors.title_bar_border = color(pal.border);
        t.colors.sidebar_foreground = color(pal.fg);
        t.colors.sidebar_accent = color(pal.nav_active_bg);
        t.colors.sidebar_accent_foreground = color(pal.nav_active_fg);
        t.colors.sidebar_border = color(pal.border);
        t.colors.sidebar_primary = color(pal.accent);
        t.colors.sidebar_primary_foreground = color(pal.accent_fg);
        t.colors.border = color(pal.border);
        // In gpui-component, `colors.input` is the border color of Input / Select controls.
        t.colors.input = color(pal.border);
        t.colors.ring = color(pal.accent);
        t.colors.caret = color(pal.accent);
        t.colors.selection = color(pal.accent).opacity(0.28);
        t.colors.popover = color(pal.popover);
        t.colors.popover_foreground = color(pal.fg);
        t.colors.muted = color(pal.card);
        t.colors.muted_foreground = color(pal.muted);
        t.colors.accent = color(pal.hover);
        t.colors.accent_foreground = color(pal.fg);
        t.colors.primary = color(pal.accent);
        t.colors.primary_hover = color(pal.accent_hover);
        t.colors.primary_active = color(pal.accent_active);
        t.colors.primary_foreground = color(pal.accent_fg);
        t.colors.button = color(pal.card);
        t.colors.button_hover = color(pal.hover);
        t.colors.button_active = color(pal.nav_active_bg);
        t.colors.button_foreground = color(pal.fg);
        t.colors.button_primary = color(pal.accent);
        t.colors.button_primary_hover = color(pal.accent_hover);
        t.colors.button_primary_active = color(pal.accent_active);
        t.colors.button_primary_foreground = color(pal.accent_fg);
        t.colors.button_secondary = color(pal.card);
        t.colors.button_secondary_hover = color(pal.hover);
        t.colors.button_secondary_active = color(pal.nav_active_bg);
        t.colors.button_secondary_foreground = color(pal.fg);
        t.colors.secondary = color(pal.card);
        t.colors.secondary_hover = color(pal.hover);
        t.colors.secondary_active = color(pal.nav_active_bg);
        t.colors.secondary_foreground = color(pal.fg);
        t.colors.list = color(pal.card);
        t.colors.list_hover = color(pal.hover);
        t.colors.list_active = color(pal.nav_active_bg);
        t.colors.list_active_border = color(pal.accent);
        t.colors.slider_bar = color(pal.accent);
        t.colors.slider_thumb = color(if pal.dark { 0xf8fafc } else { 0xffffff });
        t.colors.progress_bar = color(pal.accent);
        t.colors.switch = color(pal.switch_off);
        t.colors.danger = color(if pal.dark { 0xff8980 } else { 0xb91c1c });
        t.colors.danger_hover = color(0xdc2626);
        t.colors.danger_active = color(0xb91c1c);
        t.colors.danger_foreground = color(0xffffff);
        t.colors.button_danger = color(0xef4444);
        t.colors.button_danger_hover = color(0xdc2626);
        t.colors.button_danger_active = color(0xb91c1c);
        t.colors.button_danger_foreground = color(0xffffff);
    });
}

const OPEN_MODULE: windows::core::PCWSTR = windows::core::w!("MouseIncX.Settings.OpenModule.v1");

pub(crate) fn request_module(hwnd: windows::Win32::Foundation::HWND, id: ModuleId) -> Result<()> {
    use windows::Win32::{Foundation::HANDLE, UI::WindowsAndMessaging::SetPropW};
    // 只传递非零模块序号，跨进程不传指针。
    let index = ModuleId::AVAILABLE
        .iter()
        .position(|&module| module == id)
        .expect("内置模块索引");
    unsafe { SetPropW(hwnd, OPEN_MODULE, Some(HANDLE((index + 1) as _)))? };
    Ok(())
}

pub(crate) fn mark_window_identity(win: &Window, path: &std::path::Path) -> Result<()> {
    use windows::Win32::UI::WindowsAndMessaging::SetPropW;
    let handle = HasWindowHandle::window_handle(win)
        .map_err(|error| anyhow::anyhow!("获取设置中心窗口句柄失败：{error}"))?;
    let RawWindowHandle::Win32(window) = handle.as_raw() else {
        anyhow::bail!("设置中心窗口类型无效");
    };
    let hwnd = windows::Win32::Foundation::HWND(window.hwnd.get() as *mut _);
    let key = windows::core::HSTRING::from(format!(
        "MouseIncX.Settings.v1.{}.{}",
        env!("CARGO_PKG_VERSION"),
        crate::ipc::pipe_name(path)?
    ));
    unsafe {
        SetPropW(
            hwnd,
            &key,
            Some(windows::Win32::Foundation::HANDLE(std::process::id() as _)),
        )?;
    }
    Ok(())
}

fn take_module(hwnd: windows::Win32::Foundation::HWND) -> Option<ModuleId> {
    use windows::Win32::UI::WindowsAndMessaging::RemovePropW;
    let index = unsafe { RemovePropW(hwnd, OPEN_MODULE) }.ok()?.0 as usize;
    ModuleId::AVAILABLE.get(index.checked_sub(1)?).copied()
}

#[cfg(test)]
pub(crate) fn check_module_navigation(hwnd: windows::Win32::Foundation::HWND) -> Result<()> {
    for id in ModuleId::AVAILABLE {
        request_module(hwnd, id)?;
        assert_eq!(take_module(hwnd), Some(id));
        assert_eq!(take_module(hwnd), None);
        let target = search::module_target(id);
        if let search::Target::Enhancement { tab, .. } = target {
            assert_eq!(search::enhancement_module(tab), Some(id));
        } else {
            assert_eq!(PAGES[target.view()], id.label());
        }
    }
    Ok(())
}

pub fn run(path: PathBuf, module: Option<ModuleId>) -> Result<()> {
    use windows::{
        Win32::{
            Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
            System::Threading::CreateMutexW,
            UI::WindowsAndMessaging::*,
        },
        core::{HSTRING, w},
    };
    let _single = crate::Instance(unsafe {
        CreateMutexW(None, false, w!("Local\\MouseIncX_Settings_Mutex"))?
    });
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        for _ in 0..60 {
            if let Ok(hwnd) = unsafe { FindWindowW(None, &HSTRING::from(TITLE)) } {
                let owner = crate::modules::context::process_path(hwnd)?;
                ensure!(
                    config::storage::paths_equal(
                        std::path::Path::new(&owner),
                        &std::env::current_exe()?
                    ),
                    "另一个版本的设置中心仍在运行。请先关闭旧设置窗口，再从当前托盘打开设置中心。"
                );
                if let Some(id) = module {
                    request_module(hwnd, id)?;
                }
                unsafe {
                    if IsIconic(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    let _ = SetForegroundWindow(hwnd);
                }
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        bail!("已有设置中心正在启动，请稍后重试")
    }
    let foreground = views::app_rules::foreground_app();
    let cfg = config::load(&path)?;
    let name = ipc::pipe_name(&path)?;
    let failure = std::rc::Rc::new(std::cell::RefCell::new(None));
    let result = failure.clone();
    gpui_kit::application()
        .with_assets(assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            apply_theme(&cfg.theme, cx);
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let opts = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(TITLE.into()),
                    ..TitleBar::title_bar_options()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1160.), px(750.)),
                    cx,
                ))),
                window_min_size: Some(size(px(920.), px(620.))),
                ..TitleBar::window_options()
            };
            let mark_failure = failure.clone();
            if let Err(e) = gpui_kit::open_window(opts, cx, move |win, cx| {
                if let Err(error) = mark_window_identity(win, &path) {
                    *mark_failure.borrow_mut() = Some(error);
                    cx.quit();
                }
                cx.new(|cx| {
                    let mut settings = Settings::new(path, name, cfg, foreground, win, cx);
                    if let Some(id) = module {
                        settings.open_module(id);
                    }
                    settings
                })
            }) {
                *failure.borrow_mut() = Some(e);
                cx.quit();
            }
        });
    match result.take() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
use gpui_kit::prelude::FluentBuilder;
