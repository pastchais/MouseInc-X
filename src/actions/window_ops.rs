use crate::{
    config::WindowOp,
    modules::context::{monitor_info, process_name, process_path, shell_window},
};
use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*},
    core::BOOL,
};

pub(crate) mod layout;
#[cfg(feature = "settings-ui")]
pub(crate) mod snapshot;

unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    unsafe {
        (*(data.0 as *mut Vec<HMONITOR>)).push(m);
    }
    true.into()
}
fn move_next(hwnd: HWND) -> Result<()> {
    let mut monitors: Vec<HMONITOR> = vec![];
    unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM((&raw mut monitors) as isize),
        )
        .ok()?;
        ensure!(monitors.len() > 1, "只检测到一台显示器");
        let m = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let i = monitors
            .iter()
            .position(|&v| v == m)
            .context("显示器已断开")?;
        let src = monitor_info(m)?.rcWork;
        let dst = monitor_info(monitors[(i + 1) % monitors.len()])?.rcWork;
        let maximized = IsZoomed(hwnd).as_bool();
        if maximized {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let moved = (|| -> Result<()> {
            let mut r = RECT::default();
            GetWindowRect(hwnd, &mut r)?;
            let w = (r.right - r.left).min(dst.right - dst.left);
            let h = (r.bottom - r.top).min(dst.bottom - dst.top);
            let x = (dst.left + r.left - src.left).clamp(dst.left, dst.right - w);
            let y = (dst.top + r.top - src.top).clamp(dst.top, dst.bottom - h);
            SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE)?;
            Ok(())
        })();
        if maximized {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
        moved
    }
}
fn opacity(hwnd: HWND, style: u32) -> Result<()> {
    let mut alpha = 255;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
    let mut key = COLORREF(0);
    unsafe {
        if style & WS_EX_LAYERED.0 != 0 {
            GetLayeredWindowAttributes(hwnd, Some(&mut key), Some(&mut alpha), Some(&mut flags))?;
        } else {
            SetLastError(ERROR_SUCCESS);
            if SetWindowLongW(hwnd, GWL_EXSTYLE, (style | WS_EX_LAYERED.0) as i32) == 0
                && GetLastError() != ERROR_SUCCESS
            {
                return Err(windows::core::Error::from_thread().into());
            }
        }
        let next = match alpha {
            217 => 179,
            179 => 255,
            _ => 217,
        };
        SetLayeredWindowAttributes(hwnd, key, next, flags | LWA_ALPHA)?;
        if next == 255 && (flags.0 & LWA_COLORKEY.0) == 0 {
            let cleaned = style & !WS_EX_LAYERED.0;
            SetLastError(ERROR_SUCCESS);
            if SetWindowLongW(hwnd, GWL_EXSTYLE, cleaned as i32) == 0
                && GetLastError() != ERROR_SUCCESS
            {
                return Err(windows::core::Error::from_thread().into());
            }
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    Ok(())
}
pub fn run(hwnd: HWND, op: WindowOp) -> Result<()> {
    unsafe {
        ensure!(IsWindow(Some(hwnd)).as_bool(), "原前台窗口已关闭");
        ensure!(
            op == WindowOp::LocateExecutable || !shell_window(hwnd),
            "不能对桌面或任务栏执行窗口操作"
        );
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        match op {
            WindowOp::ToggleTopMost => {
                let order = if style & WS_EX_TOPMOST.0 == 0 {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                };
                SetWindowPos(
                    hwnd,
                    Some(order),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )?;
            }
            WindowOp::Minimize => {
                let _ = ShowWindowAsync(hwnd, SW_MINIMIZE);
            }
            WindowOp::ToggleMaximize => {
                let _ = ShowWindowAsync(
                    hwnd,
                    if IsZoomed(hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    },
                );
            }
            WindowOp::Close => PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))?,
            WindowOp::CloseSimilar => close_similar(hwnd)?,
            WindowOp::LocateExecutable => super::launcher::shell(
                "explorer.exe",
                &format!("/select,\"{}\"", process_path(hwnd)?),
                "",
                false,
            )?,
            WindowOp::MoveToNextMonitor => move_next(hwnd)?,
            WindowOp::LeftHalf
            | WindowOp::RightHalf
            | WindowOp::Center
            | WindowOp::RestoreLayout => {
                layout::apply(hwnd, op)?;
            }
            WindowOp::CycleOpacity => opacity(hwnd, style)?,
        }
    }
    Ok(())
}

unsafe extern "system" fn collect_similar(candidate: HWND, data: LPARAM) -> BOOL {
    unsafe {
        let (target, process, windows) = &mut *(data.0 as *mut (HWND, String, Vec<HWND>));
        if candidate == *target || !IsWindowVisible(candidate).as_bool() || shell_window(candidate)
        {
            return true.into();
        }
        if process_name(candidate).eq_ignore_ascii_case(process) {
            windows.push(candidate);
        }
        true.into()
    }
}
fn close_similar(hwnd: HWND) -> Result<()> {
    let process = process_name(hwnd);
    ensure!(!process.is_empty(), "无法识别目标窗口所属进程");
    let mut state = (hwnd, process, vec![]);
    unsafe {
        EnumWindows(Some(collect_similar), LPARAM(&mut state as *mut _ as isize))
            .ok()
            .ok_or_else(|| anyhow::anyhow!("枚举窗口失败"))?;
    }
    for window in state.2 {
        unsafe {
            PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0))?;
        }
    }
    Ok(())
}
