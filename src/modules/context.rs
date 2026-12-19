use crate::config::{AppPolicy, Config};
use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::Threading::*,
        UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*},
    },
    core::PWSTR,
};

#[derive(Clone, Default)]
pub struct InvocationContext {
    pub target_hwnd: HWND,
    pub process_name: String,
    pub open_cursor_pos: POINT,
}
impl InvocationContext {
    pub fn capture() -> Result<Self> {
        let target_hwnd = unsafe { GetForegroundWindow() };
        Ok(Self {
            target_hwnd,
            process_name: process_name(target_hwnd),
            open_cursor_pos: cursor_pos()?,
        })
    }
    pub fn policy<'a>(&self, cfg: &'a Config) -> Option<&'a AppPolicy> {
        policy(cfg, &self.process_name)
    }
}
pub fn policy<'a>(cfg: &'a Config, name: &str) -> Option<&'a AppPolicy> {
    cfg.app_profiles
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, p)| p)
}
pub fn cursor_pos() -> Result<POINT> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p)? };
    Ok(p)
}
pub fn process_path(hwnd: HWND) -> Result<String> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?;
        let mut buf = vec![0; 32768];
        let mut len = buf.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result?;
        Ok(String::from_utf16_lossy(&buf[..len as usize]))
    }
}
pub fn process_name(hwnd: HWND) -> String {
    // Protected system windows can deny PROCESS_QUERY_LIMITED_INFORMATION.
    process_path(hwnd)
        .ok()
        .and_then(|p| p.rsplit('\\').next().map(str::to_lowercase))
        .unwrap_or_default()
}
pub fn window_at_point(point: POINT, fallback: HWND) -> HWND {
    let window = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
    if window.is_invalid() {
        fallback
    } else {
        window
    }
}
pub fn shell_window(hwnd: HWND) -> bool {
    let mut buf = [0; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    matches!(
        String::from_utf16_lossy(&buf[..len]).as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}
pub fn monitor_info(m: HMONITOR) -> Result<MONITORINFO> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(m, &mut info).ok()? };
    Ok(info)
}
pub fn screen(p: POINT) -> Result<(RECT, u32)> {
    let m = unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) };
    let mut x = 0;
    let mut y = 0;
    unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.context("显示器 DPI")?;
    Ok((monitor_info(m)?.rcMonitor, x))
}
pub fn fullscreen(hwnd: HWND) -> bool {
    if hwnd.is_invalid() || shell_window(hwnd) {
        return false;
    }
    unsafe {
        let state = SHQueryUserNotificationState();
        if hwnd == GetForegroundWindow()
            && matches!(
                state,
                Ok(QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE)
            )
        {
            return true;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let Ok(info) = monitor_info(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) else {
            return false;
        };
        covers_monitor(r, info.rcMonitor, IsZoomed(hwnd).as_bool())
    }
}

fn covers_monitor(window: RECT, monitor: RECT, maximized: bool) -> bool {
    !maximized
        && window.left <= monitor.left
        && window.top <= monitor.top
        && window.right >= monitor.right
        && window.bottom >= monitor.bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_geometry_requires_unmaximized_monitor_coverage() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert!(covers_monitor(monitor, monitor, false));
        assert!(!covers_monitor(monitor, monitor, true));
        assert!(!covers_monitor(
            RECT {
                left: 0,
                top: 0,
                right: 1919,
                bottom: 1080,
            },
            monitor,
            false
        ));
    }
}
