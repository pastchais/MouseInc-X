use crate::config::{AppPolicy, Config};
use anyhow::{Context, Result};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Security::{
            GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation,
            TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel,
        },
        System::{SystemServices::SECURITY_MANDATORY_HIGH_RID, Threading::*},
        UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{BOOL, PWSTR},
};

const PROCESS_CACHE_TTL: Duration = Duration::from_millis(500);
const ELEVATED_CACHE_TTL: Duration = Duration::from_secs(2);
const DISPLAY_CACHE_TTL: Duration = Duration::from_millis(500);
const CACHE_CAPACITY: usize = 32;

struct ProcessCacheEntry {
    hwnd: isize,
    pid: u32,
    path: Option<String>,
    at: Instant,
}

struct ElevatedCacheEntry {
    pid: u32,
    elevated: bool,
    at: Instant,
}

thread_local! {
    static PROCESS_CACHE: RefCell<Vec<ProcessCacheEntry>> = const { RefCell::new(Vec::new()) };
    static ELEVATED_CACHE: RefCell<Vec<ElevatedCacheEntry>> = const { RefCell::new(Vec::new()) };
    static LAST_DISPLAY: RefCell<Option<(Display, Instant)>> = const { RefCell::new(None) };
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct ProcessStamp {
    pub pid: u32,
    created: u64,
}

impl ProcessStamp {
    pub fn read(pid: u32) -> Result<Self> {
        anyhow::ensure!(pid != 0, "无效进程 ID");
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        unsafe {
            let handle = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )?;
            let result = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
            let running = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
            let _ = CloseHandle(handle);
            result?;
            anyhow::ensure!(running, "目标程序已退出");
        }
        Ok(Self {
            pid,
            created: (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime),
        })
    }

    pub fn current(self) -> bool {
        Self::read(self.pid).is_ok_and(|live| live == self)
    }
}

pub(crate) fn window_pid(window: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

pub(crate) fn query_process_path_by_pid(pid: u32) -> Result<String> {
    anyhow::ensure!(pid != 0, "无效进程 ID");
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?;
        let mut stack = [0u16; 512];
        let mut len = stack.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(stack.as_mut_ptr()),
            &mut len,
        );
        if result.is_ok() {
            let _ = CloseHandle(process);
            return Ok(String::from_utf16_lossy(&stack[..len as usize]));
        }
        let err = result.unwrap_err();
        if err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult() {
            let _ = CloseHandle(process);
            return Err(err.into());
        }
        let mut heap = vec![0u16; 32768];
        let mut heap_len = heap.len() as u32;
        let fallback = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(heap.as_mut_ptr()),
            &mut heap_len,
        );
        let _ = CloseHandle(process);
        fallback?;
        Ok(String::from_utf16_lossy(&heap[..heap_len as usize]))
    }
}

pub fn process_path(hwnd: HWND) -> Result<String> {
    if hwnd.is_invalid() {
        anyhow::bail!("无效窗口句柄");
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        anyhow::bail!("无法获取窗口所属进程");
    }
    let now = Instant::now();
    let key_hwnd = hwnd.0 as isize;
    let cached = PROCESS_CACHE.with(|cell| {
        let cache = cell.borrow();
        cache
            .iter()
            .find(|e| {
                e.hwnd == key_hwnd && e.pid == pid && now.duration_since(e.at) <= PROCESS_CACHE_TTL
            })
            .map(|e| e.path.clone())
    });
    if let Some(hit) = cached {
        return hit.ok_or_else(|| anyhow::anyhow!("无法访问目标进程路径"));
    }
    let queried = query_process_path_by_pid(pid);
    let stored = queried.as_ref().ok().cloned();
    PROCESS_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(entry) = cache
            .iter_mut()
            .find(|e| e.hwnd == key_hwnd && e.pid == pid)
        {
            entry.path = stored;
            entry.at = now;
        } else {
            if cache.len() >= CACHE_CAPACITY {
                cache.remove(0);
            }
            cache.push(ProcessCacheEntry {
                hwnd: key_hwnd,
                pid,
                path: stored,
                at: now,
            });
        }
    });
    queried
}

pub fn process_name(hwnd: HWND) -> String {
    // Protected system windows can deny PROCESS_QUERY_LIMITED_INFORMATION.
    process_path(hwnd)
        .ok()
        .and_then(|p| p.rsplit('\\').next().map(str::to_lowercase))
        .unwrap_or_default()
}

fn token_integrity_rid(process: HANDLE) -> Result<u32, windows::core::Error> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed);
        let mut buf = vec![0u8; (needed as usize).max(size_of::<TOKEN_MANDATORY_LABEL>())];
        let res = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            buf.len() as u32,
            &mut needed,
        );
        let _ = CloseHandle(token);
        res?;
        let label = &*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>());
        let sid = label.Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return Ok(0);
        }
        Ok(*GetSidSubAuthority(sid, u32::from(count - 1)))
    }
}

fn current_integrity_rid() -> u32 {
    static CURRENT_RID: OnceLock<u32> = OnceLock::new();
    *CURRENT_RID
        .get_or_init(|| token_integrity_rid(unsafe { GetCurrentProcess() }).unwrap_or(0x2000))
}

fn query_pid_elevated(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    let self_rid = current_integrity_rid();
    let access_denied = ERROR_ACCESS_DENIED.to_hresult();
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(process) => {
                let res = token_integrity_rid(process);
                let _ = CloseHandle(process);
                match res {
                    Ok(target_rid) => target_rid > self_rid,
                    Err(err) => {
                        err.code() == access_denied && self_rid < SECURITY_MANDATORY_HIGH_RID as u32
                    }
                }
            }
            Err(err) => err.code() == access_denied,
        }
    }
}

/// 检测目标窗口所属进程的完整性级别是否高于当前进程（UIPI 提权窗口）。
pub fn is_elevated(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    let now = Instant::now();
    if let Some(hit) = ELEVATED_CACHE.with(|cell| {
        cell.borrow()
            .iter()
            .find(|e| e.pid == pid && now.duration_since(e.at) <= ELEVATED_CACHE_TTL)
            .map(|e| e.elevated)
    }) {
        return hit;
    }
    let elevated = query_pid_elevated(pid);
    ELEVATED_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(entry) = cache.iter_mut().find(|e| e.pid == pid) {
            entry.elevated = elevated;
            entry.at = now;
        } else {
            if cache.len() >= CACHE_CAPACITY {
                cache.remove(0);
            }
            cache.push(ElevatedCacheEntry {
                pid,
                elevated,
                at: now,
            });
        }
    });
    elevated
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

#[derive(Clone)]
pub struct Display {
    pub id: Rc<str>,
    pub screen: RECT,
    pub work: RECT,
    pub dpi: u32,
}

pub fn monitor_handles() -> Result<Vec<HMONITOR>> {
    unsafe extern "system" fn add(handle: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        unsafe { (*(data.0 as *mut Vec<HMONITOR>)).push(handle) };
        true.into()
    }
    let mut handles = Vec::<HMONITOR>::new();
    unsafe {
        EnumDisplayMonitors(None, None, Some(add), LPARAM((&raw mut handles) as isize)).ok()?;
    }
    Ok(handles)
}

pub fn monitor_device(handle: HMONITOR) -> Result<(String, MONITORINFO)> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo).ok()? };
    let end = info
        .szDevice
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(info.szDevice.len());
    Ok((String::from_utf16(&info.szDevice[..end])?, info.monitorInfo))
}

pub fn invalidate_display() {
    LAST_DISPLAY.with_borrow_mut(Option::take);
}

#[cfg(feature = "settings-ui")]
pub fn named_display(name: &str) -> Result<Display> {
    for handle in monitor_handles()? {
        let (id, info) = monitor_device(handle)?;
        if id == name {
            return read_display(handle, id, info);
        }
    }
    anyhow::bail!("所选显示器已断开，请重新选择显示器")
}

pub fn display(point: POINT) -> Result<Display> {
    let cached = LAST_DISPLAY.with_borrow(|cache| {
        let (display, at) = cache.as_ref()?;
        let screen = display.screen;
        ((screen.left..screen.right).contains(&point.x)
            && (screen.top..screen.bottom).contains(&point.y)
            && at.elapsed() < DISPLAY_CACHE_TTL)
            .then(|| display.clone())
    });
    if let Some(display) = cached {
        return Ok(display);
    }
    let handle = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let (id, info) = monitor_device(handle)?;
    let display = read_display(handle, id, info)?;
    LAST_DISPLAY.set(Some((display.clone(), Instant::now())));
    Ok(display)
}

fn read_display(handle: HMONITOR, id: String, info: MONITORINFO) -> Result<Display> {
    let mut dpi = 0;
    let mut vertical_dpi = 0;
    unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi, &mut vertical_dpi) }
        .context("显示器 DPI")?;
    Ok(Display {
        id: id.into(),
        screen: info.rcMonitor,
        work: info.rcWork,
        dpi,
    })
}

pub fn screen(point: POINT) -> Result<(RECT, u32)> {
    let display = display(point)?;
    Ok((display.screen, display.dpi))
}
pub fn process_excluded(process: &str, excluded_apps: &[String]) -> bool {
    if process.is_empty() {
        return false;
    }
    let bytes = process.as_bytes();
    let stem = if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe") {
        &process[..process.len() - 4]
    } else {
        process
    };
    excluded_apps.iter().any(|entry| {
        let trimmed = entry.trim();
        !trimmed.is_empty()
            && (trimmed.eq_ignore_ascii_case(process) || trimmed.eq_ignore_ascii_case(stem))
    })
}

pub fn fullscreen_matches(hwnd: HWND, excluded_apps: &[String]) -> bool {
    if hwnd.is_invalid() || shell_window(hwnd) {
        return false;
    }
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return false;
        }
        if !excluded_apps.is_empty() {
            let name = process_name(hwnd);
            if process_excluded(&name, excluded_apps) {
                return false;
            }
        }
        let state = SHQueryUserNotificationState();
        if hwnd == GetForegroundWindow()
            && matches!(
                state,
                Ok(QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE)
            )
        {
            return true;
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let Ok(info) = monitor_info(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) else {
            return false;
        };
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let has_caption = (style & WS_CAPTION.0) == WS_CAPTION.0;
        covers_monitor(r, info.rcMonitor, IsZoomed(hwnd).as_bool(), has_caption)
    }
}

fn covers_monitor(window: RECT, monitor: RECT, maximized: bool, has_caption: bool) -> bool {
    let covers = window.left <= monitor.left
        && window.top <= monitor.top
        && window.right >= monitor.right
        && window.bottom >= monitor.bottom;
    covers && (!maximized || !has_caption)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_geometry_distinguishes_normal_maximized_from_borderless_fullscreen() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        // 普通无边框全屏或 F11 全屏。
        assert!(covers_monitor(monitor, monitor, false, false));
        assert!(covers_monitor(monitor, monitor, false, true));
        // 带 WS_MAXIMIZE 但无标题栏的无边框全屏游戏 / 播放器。
        assert!(covers_monitor(monitor, monitor, true, false));
        // 普通最大化桌面窗口（含标题栏）不应误判为全屏。
        assert!(!covers_monitor(monitor, monitor, true, true));
        assert!(!covers_monitor(
            RECT {
                left: 0,
                top: 0,
                right: 1919,
                bottom: 1080,
            },
            monitor,
            false,
            false
        ));
    }

    #[test]
    fn fullscreen_exception_matching_is_case_and_extension_tolerant() {
        let excluded = vec!["mpv.exe".into(), "Code".into()];
        assert!(process_excluded("MPV.EXE", &excluded));
        assert!(process_excluded("MPV.Exe", &excluded));
        assert!(process_excluded("code.exe", &excluded));
        assert!(process_excluded("Code.Exe", &excluded));
        assert!(!process_excluded("chrome.exe", &excluded));
        assert!(!process_excluded("", &excluded));
    }

    #[test]
    fn own_process_is_not_elevated_relative_to_self() {
        assert!(!query_pid_elevated(0));
        assert!(!query_pid_elevated(std::process::id()));
        assert!(!is_elevated(HWND::default()));
        assert!(current_integrity_rid() > 0);
    }

    #[test]
    fn stack_buffer_queries_current_executable_path() {
        let path = query_process_path_by_pid(std::process::id()).unwrap();
        assert!(!path.is_empty());
        assert!(path.to_ascii_lowercase().ends_with(".exe"));
    }
}
