//! Strictly non-stealing background Windows operations for Agent MCP tools.
//! Never moves the user's physical mouse cursor, never calls SetForegroundWindow,
//! and never injects raw keyboard/mouse input into the active user window.

use crate::modules::context;
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::Value;
use std::{os::windows::process::CommandExt, process::Command};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::Threading::CREATE_NO_WINDOW,
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
    },
    core::{BOOL, HSTRING, PCWSTR},
};

#[derive(Clone, Debug, Serialize)]
pub struct WindowSummary {
    pub hwnd: isize,
    pub title: String,
    pub process_name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub minimized: bool,
    pub topmost: bool,
    pub active: bool,
}

pub fn list_windows() -> Result<Vec<WindowSummary>> {
    struct Ctx {
        fg: HWND,
        out: Vec<WindowSummary>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || context::shell_window(hwnd) {
                return TRUE;
            }
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return TRUE;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let got = GetWindowTextW(hwnd, &mut buf);
            let title = String::from_utf16_lossy(&buf[..got as usize])
                .trim()
                .to_owned();
            if title.is_empty() {
                return TRUE;
            }
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return TRUE;
            }
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            if width <= 0 || height <= 0 {
                return TRUE;
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let ctx = &mut *(lp.0 as *mut Ctx);
            ctx.out.push(WindowSummary {
                hwnd: hwnd.0 as isize,
                title,
                process_name: context::process_name(hwnd),
                x: rect.left,
                y: rect.top,
                width,
                height,
                minimized: IsIconic(hwnd).as_bool(),
                topmost: ex & WS_EX_TOPMOST.0 != 0,
                active: hwnd == ctx.fg,
            });
            TRUE
        }
    }
    let mut ctx = Ctx {
        fg: unsafe { GetForegroundWindow() },
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM((&raw mut ctx) as isize));
    }
    Ok(ctx.out)
}

pub fn resolve_target_hwnd(hwnd: Option<isize>, process_name: Option<&str>) -> Result<HWND> {
    if let Some(raw) = hwnd {
        let h = HWND(raw as *mut _);
        ensure!(unsafe { IsWindow(Some(h)).as_bool() }, "目标窗口句柄无效");
        ensure!(!context::shell_window(h), "禁止操作桌面或任务栏外壳窗口");
        return Ok(h);
    }
    let name = process_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("请提供 hwnd 或 process_name")?;
    let windows = list_windows()?;
    let found = windows
        .into_iter()
        .find(|w| w.process_name.eq_ignore_ascii_case(name))
        .with_context(|| format!("未找到进程 {name} 的可见窗口"))?;
    Ok(HWND(found.hwnd as *mut _))
}

pub fn control_window(
    hwnd: Option<isize>,
    process_name: Option<&str>,
    op: &str,
    params: &Value,
) -> Result<String> {
    let target = resolve_target_hwnd(hwnd, process_name)?;
    unsafe {
        match op {
            "toggle_topmost" => {
                let ex = GetWindowLongW(target, GWL_EXSTYLE) as u32;
                let next = ex & WS_EX_TOPMOST.0 == 0;
                SetWindowPos(
                    target,
                    Some(if next { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )?;
                Ok(if next {
                    "已后台置顶"
                } else {
                    "已取消置顶"
                }
                .into())
            }
            "set_topmost" => {
                let on = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .context("set_topmost 需要布尔参数 enabled")?;
                SetWindowPos(
                    target,
                    Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )?;
                Ok(if on {
                    "已后台置顶"
                } else {
                    "已取消置顶"
                }
                .into())
            }
            "set_opacity" => {
                let alpha = params
                    .get("alpha")
                    .and_then(Value::as_u64)
                    .context("set_opacity 需要整数 alpha (50..=255)")?;
                ensure!((50..=255).contains(&alpha), "alpha 必须在 50..=255 之间");
                let ex = GetWindowLongW(target, GWL_EXSTYLE) as u32;
                SetWindowLongW(target, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0) as i32);
                SetLayeredWindowAttributes(target, COLORREF(0), alpha as u8, LWA_ALPHA)?;
                Ok(format!("已将透明度设为 {alpha}/255（不抢焦点）"))
            }
            "minimize" => {
                let _ = ShowWindowAsync(target, SW_SHOWMINNOACTIVE);
                Ok("已后台最小化".into())
            }
            "restore_inactive" => {
                let _ = ShowWindowAsync(target, SW_SHOWNOACTIVATE);
                Ok("已后台还原显示（未抢夺焦点）".into())
            }
            "move_resize" => {
                let mut rect = RECT::default();
                GetWindowRect(target, &mut rect)?;
                let x = params
                    .get("x")
                    .and_then(Value::as_i64)
                    .map(|v| v as i32)
                    .unwrap_or(rect.left);
                let y = params
                    .get("y")
                    .and_then(Value::as_i64)
                    .map(|v| v as i32)
                    .unwrap_or(rect.top);
                let w = params
                    .get("width")
                    .and_then(Value::as_i64)
                    .map(|v| v as i32)
                    .unwrap_or(rect.right - rect.left);
                let h = params
                    .get("height")
                    .and_then(Value::as_i64)
                    .map(|v| v as i32)
                    .unwrap_or(rect.bottom - rect.top);
                ensure!(w >= 120 && h >= 80, "目标尺寸不能小于 120x80");
                SetWindowPos(target, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE)?;
                Ok(format!("已后台调整窗口位置尺寸至 ({x},{y}) {w}x{h}"))
            }
            "move_to_next_monitor" => {
                let mut rect = RECT::default();
                GetWindowRect(target, &mut rect)?;
                let cur = MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST);
                let mut list: Vec<HMONITOR> = Vec::new();
                unsafe extern "system" fn mon_cb(
                    h: HMONITOR,
                    _: HDC,
                    _: *mut RECT,
                    lp: LPARAM,
                ) -> BOOL {
                    unsafe {
                        (*(lp.0 as *mut Vec<HMONITOR>)).push(h);
                    }
                    TRUE
                }
                let _ =
                    EnumDisplayMonitors(None, None, Some(mon_cb), LPARAM((&raw mut list) as isize));
                ensure!(list.len() > 1, "当前仅有单个显示器");
                let idx = list.iter().position(|&m| m == cur).unwrap_or(0);
                let next = list[(idx + 1) % list.len()];
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                ensure!(
                    GetMonitorInfoW(next, &mut info).as_bool(),
                    "读取目标显示器失败"
                );
                let w = (rect.right - rect.left).min(info.rcWork.right - info.rcWork.left);
                let h = (rect.bottom - rect.top).min(info.rcWork.bottom - info.rcWork.top);
                let x = info.rcWork.left + ((info.rcWork.right - info.rcWork.left) - w) / 2;
                let y = info.rcWork.top + ((info.rcWork.bottom - info.rcWork.top) - h) / 2;
                SetWindowPos(target, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE)?;
                Ok("已后台迁移至下一显示器（未抢焦点）".into())
            }
            "close" => {
                PostMessageW(Some(target), WM_CLOSE, WPARAM(0), LPARAM(0))?;
                Ok("已投递后台关闭消息 WM_CLOSE".into())
            }
            "post_message" => {
                let msg = params
                    .get("msg")
                    .and_then(Value::as_u64)
                    .context("post_message 需要整数 msg")? as u32;
                let wp = params.get("wparam").and_then(Value::as_u64).unwrap_or(0) as usize;
                let lp = params.get("lparam").and_then(Value::as_i64).unwrap_or(0) as isize;
                PostMessageW(Some(target), msg, WPARAM(wp), LPARAM(lp))?;
                Ok(format!("已异步投递窗口消息 msg={msg}"))
            }
            other => bail!(
                "不支持的后台窗口操作 {other}（支持: toggle_topmost, set_topmost, set_opacity, minimize, restore_inactive, move_resize, move_to_next_monitor, close, post_message）"
            ),
        }
    }
}

pub fn launch_background(path: &str, args: &str, hidden: bool) -> Result<String> {
    let target = path.trim();
    ensure!(!target.is_empty() && !target.contains('\0'), "启动路径无效");
    ensure!(!args.contains('\0'), "启动参数包含无效的 NUL 字符");
    if hidden {
        let mut command = Command::new(target);
        if !args.trim().is_empty() {
            command.raw_arg(args);
        }
        command
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .with_context(|| format!("后台静默启动失败: {target}"))?;
        return Ok(format!("已后台静默执行（无窗口、不抢焦点）: {target}"));
    }
    let op = HSTRING::from("open");
    let file = HSTRING::from(target);
    let parms = HSTRING::from(args);
    let res = unsafe {
        ShellExecuteW(
            None,
            &op,
            &file,
            if args.trim().is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(parms.as_ptr())
            },
            PCWSTR::null(),
            SW_SHOWMINNOACTIVE,
        )
    };
    ensure!(
        res.0 as isize > 32,
        "后台最小化启动 {target} 失败（错误码 {}）",
        res.0 as isize
    );
    Ok(format!("已后台最小化启动（不抢焦点）: {target}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env, fs,
        path::PathBuf,
        sync::Mutex,
        thread,
        time::{Duration, Instant},
    };

    const CAPTURE_PATH: &str = "MOUSEINC_LAUNCH_TEST_CAPTURE_PATH";
    static LAUNCH_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn hidden_launch_resolves_program_names_and_reports_os_errors() -> Result<()> {
        launch_background("cmd.exe", "/D /C exit 0", true)?;
        let directory = tempfile::tempdir()?;
        let missing = directory.path().join("missing program.exe");
        let error = launch_background(&missing.to_string_lossy(), "", true).unwrap_err();
        assert!(error.to_string().contains(&missing.display().to_string()));
        assert!(
            error
                .chain()
                .any(|cause| cause.downcast_ref::<std::io::Error>().is_some())
        );
        Ok(())
    }

    #[test]
    fn both_launch_modes_reject_invalid_arguments_before_starting() {
        for hidden in [false, true] {
            assert!(launch_background("", "", hidden).is_err());
            assert!(launch_background("cmd.exe\0ignored", "", hidden).is_err());
            assert!(launch_background("cmd.exe", "/C exit 0\0ignored", hidden).is_err());
        }
    }

    #[test]
    #[ignore = "Child-process fixture: requires argument capture marker and output path."]
    fn capture_child_arguments() {
        let arguments: Vec<_> = env::args().collect();
        let Some(marker) = arguments
            .iter()
            .position(|argument| argument == "--mouseinc-capture-child")
        else {
            panic!("argument capture child fixture requires --mouseinc-capture-child");
        };
        let output = env::var_os(CAPTURE_PATH)
            .map(PathBuf::from)
            .expect("argument capture child fixture requires MOUSEINC_LAUNCH_TEST_CAPTURE_PATH");
        fs::write(
            output,
            serde_json::to_vec(&arguments[marker + 1..]).expect("serialize child arguments"),
        )
        .expect("write child arguments");
    }

    #[test]
    fn hidden_launch_preserves_path_and_special_arguments() -> Result<()> {
        let _lock = LAUNCH_TEST_LOCK.lock().unwrap();
        let dir = tempfile::tempdir()?;
        let executable = dir.path().join("child process fixture.exe");
        let capture = dir.path().join("captured-arguments.json");
        fs::copy(env::current_exe()?, &executable)?;

        let before = env::var_os(CAPTURE_PATH);
        unsafe { env::set_var(CAPTURE_PATH, &capture) };
        let payload = "value with spaces &|<>^%";
        let arguments = format!(
            "--ignored --exact actions::background::tests::capture_child_arguments --nocapture -- --mouseinc-capture-child \"{payload}\""
        );
        let launch = launch_background(&executable.display().to_string(), &arguments, true);
        unsafe {
            match before {
                Some(value) => env::set_var(CAPTURE_PATH, value),
                None => env::remove_var(CAPTURE_PATH),
            }
        }
        launch?;

        let deadline = Instant::now() + Duration::from_secs(3);
        while !capture.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            capture.exists(),
            "launch did not pass the target path to the child process"
        );
        let actual: Vec<String> = serde_json::from_slice(&fs::read(capture)?)?;
        assert_eq!(actual, [payload.to_owned()]);
        Ok(())
    }
}
