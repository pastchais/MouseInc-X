use crate::{
    config::{Action, RadialItem},
    modules::context,
};
use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        System::{
            Com::*,
            Threading::{AttachThreadInput, GetCurrentThreadId},
        },
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{BOOL, HSTRING, Interface, PCWSTR, w},
};

pub fn shell(path: &str, args: &str, dir: &str, admin: bool) -> Result<()> {
    let op = if admin { w!("runas") } else { PCWSTR::null() };
    let dir = HSTRING::from(dir);
    let cwd = if dir.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(dir.as_ptr())
    };
    let code = unsafe {
        ShellExecuteW(
            None,
            op,
            &HSTRING::from(path),
            &HSTRING::from(args),
            cwd,
            SW_SHOWNORMAL,
        )
    }
    .0 as isize;
    ensure!(code > 32, "ShellExecuteW 失败，错误码 {code}");
    Ok(())
}
unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> BOOL {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let mut cloaked = 0u32;
        if !IsWindowVisible(hwnd).as_bool()
            || pid == std::process::id()
            || context::shell_window(hwnd)
            || GetWindowTextLengthW(hwnd) == 0
            || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
            || (DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4).is_ok()
                && cloaked != 0)
        {
            return true.into();
        }
        (*(param.0 as *mut Vec<HWND>)).push(hwnd);
        true.into()
    }
}
pub(crate) fn windows() -> Result<Vec<HWND>> {
    let mut list = Vec::new();
    unsafe {
        EnumWindows(Some(collect), LPARAM((&raw mut list) as isize))?;
    }
    Ok(list)
}
pub fn active() -> Result<Vec<RadialItem>> {
    let mut items = vec![];
    for hwnd in windows()?.into_iter().take(6) {
        let mut title = [0; 512];
        let n = unsafe { GetWindowTextW(hwnd, &mut title) } as usize;
        items.push(RadialItem::Window {
            label: String::from_utf16_lossy(&title[..n]),
            hwnd: hwnd.0 as isize,
            path: context::process_path(hwnd).unwrap_or_default(),
        });
    }
    Ok(items)
}
pub fn activate(hwnd: HWND) -> Result<()> {
    unsafe {
        ensure!(IsWindow(Some(hwnd)).as_bool(), "目标窗口已关闭");
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if SetForegroundWindow(hwnd).as_bool() {
            return Ok(());
        }
        let cur = GetCurrentThreadId();
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let tgt_tid = GetWindowThreadProcessId(hwnd, None);
        let attach_fg =
            fg_tid != 0 && fg_tid != cur && AttachThreadInput(cur, fg_tid, true).as_bool();
        let attach_tgt = tgt_tid != 0
            && tgt_tid != cur
            && tgt_tid != fg_tid
            && AttachThreadInput(cur, tgt_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let ok = SetForegroundWindow(hwnd).as_bool();
        if attach_tgt {
            let _ = AttachThreadInput(cur, tgt_tid, false);
        }
        if attach_fg {
            let _ = AttachThreadInput(cur, fg_tid, false);
        }
        ensure!(ok, "系统拒绝切换前台窗口");
    }
    Ok(())
}
fn shortcut(path: &str) -> Result<String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let file: IPersistFile = link.cast()?;
        file.Load(&HSTRING::from(path), STGM_READ)?;
        let mut buffer = vec![0; 32768];
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0)?;
        let end = buffer
            .iter()
            .position(|&c| c == 0)
            .context("无效快捷方式")?;
        Ok(String::from_utf16_lossy(&buffer[..end]))
    }
}
pub fn launch(a: &Action) -> Result<()> {
    let Action::LaunchOrSwitch {
        path,
        args,
        working_dir,
        admin,
        switch_if_running,
        toggle_minimize,
        process_name,
    } = a
    else {
        unreachable!()
    };
    if *switch_if_running {
        let target = if let Some(name) = process_name {
            name.clone()
        } else if path.to_lowercase().ends_with(".lnk") {
            shortcut(path)?
        } else {
            path.clone()
        };
        let name = target.rsplit(['\\', '/']).next().unwrap_or_default();
        if !name.is_empty() && !std::path::Path::new(&target).is_dir() {
            for hwnd in windows()? {
                if context::process_name(hwnd).eq_ignore_ascii_case(name) {
                    if *toggle_minimize && unsafe { GetForegroundWindow() } == hwnd {
                        unsafe {
                            let _ = ShowWindowAsync(hwnd, SW_MINIMIZE);
                        }
                        return Ok(());
                    }
                    return activate(hwnd);
                }
            }
        }
    }
    let path = super::expand_environment(path);
    let args = super::expand_environment(args);
    let working_dir = super::expand_environment(working_dir);
    shell(&path, &args, &working_dir, *admin)
}
