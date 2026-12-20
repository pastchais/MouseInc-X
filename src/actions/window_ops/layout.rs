use super::*;
use std::{cell::RefCell, collections::VecDeque};

#[derive(Clone, Copy, PartialEq)]
struct WindowId {
    hwnd: HWND,
    process: u32,
    thread: u32,
}

#[derive(Default)]
struct History(VecDeque<(WindowId, WINDOWPLACEMENT)>);

impl History {
    fn previous(&self, id: WindowId) -> Option<WINDOWPLACEMENT> {
        self.0.iter().find(|(key, _)| *key == id).map(|(_, p)| *p)
    }

    fn commit(&mut self, id: WindowId, previous: Option<WINDOWPLACEMENT>) {
        self.0.retain(|(key, _)| key.hwnd != id.hwnd);
        if let Some(placement) = previous {
            self.0.push_front((id, placement));
            self.0.truncate(64);
        }
    }
}

thread_local! {
    static HISTORY: RefCell<History> = RefCell::new(History::default());
}

fn target(work: RECT, normal: RECT, op: WindowOp) -> Result<RECT> {
    let width = work.right - work.left;
    let height = work.bottom - work.top;
    ensure!(width >= 2 && height > 0, "目标显示器工作区无效");
    let middle = work.left + width / 2;
    match op {
        WindowOp::LeftHalf => Ok(RECT {
            right: middle,
            ..work
        }),
        WindowOp::RightHalf => Ok(RECT {
            left: middle,
            ..work
        }),
        WindowOp::Center => {
            let w = (normal.right - normal.left).min(width);
            let h = (normal.bottom - normal.top).min(height);
            ensure!(w > 0 && h > 0, "窗口还原尺寸无效");
            let left = work.left + (width - w) / 2;
            let top = work.top + (height - h) / 2;
            Ok(RECT {
                left,
                top,
                right: left + w,
                bottom: top + h,
            })
        }
        _ => anyhow::bail!("未知窗口布局"),
    }
}

fn restore(hwnd: HWND, mut previous: WINDOWPLACEMENT) -> Result<()> {
    // Windows has no non-activating maximize command. A delayed action can outlive its foreground window.
    if previous.showCmd == SW_SHOWMAXIMIZED.0 as u32 {
        ensure!(
            unsafe { GetForegroundWindow() } == hwnd,
            "请切回目标窗口再恢复最大化"
        );
    } else {
        previous.showCmd = SW_SHOWNOACTIVATE.0 as u32;
    }
    unsafe { SetWindowPlacement(hwnd, &previous)? };
    Ok(())
}

fn move_to(hwnd: HWND, dest: RECT, maximized: bool) -> Result<()> {
    unsafe {
        if maximized {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            ensure!(!IsZoomed(hwnd).as_bool(), "窗口无法退出最大化");
        }
        SetWindowPos(
            hwnd,
            None,
            dest.left,
            dest.top,
            dest.right - dest.left,
            dest.bottom - dest.top,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )?;
        let mut actual = RECT::default();
        GetWindowRect(hwnd, &mut actual)?;
        ensure!(actual == dest, "目标应用限制了窗口位置或尺寸");
    }
    Ok(())
}

fn try_change(
    apply: impl FnOnce() -> Result<()>,
    rollback: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if let Err(error) = apply() {
        rollback().with_context(|| format!("调整布局失败（{error:#}），回滚也失败"))?;
        return Err(error);
    }
    Ok(())
}

pub(crate) fn snap(hwnd: HWND, dest: RECT, original: WINDOWPLACEMENT) -> Result<()> {
    let mut process = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
    ensure!(thread != 0 && process != 0, "吸附目标已关闭");
    let id = WindowId {
        hwnd,
        process,
        thread,
    };
    let mut current = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe {
        GetWindowPlacement(hwnd, &mut current)?;
        ensure!(!IsIconic(hwnd).as_bool(), "窗口已最小化，取消吸附");
    }
    let maximized = current.showCmd == SW_SHOWMAXIMIZED.0 as u32;
    try_change(|| move_to(hwnd, dest, maximized), || restore(hwnd, current))?;
    HISTORY.with_borrow_mut(|history| history.commit(id, Some(original)));
    Ok(())
}

pub(super) fn apply(hwnd: HWND, op: WindowOp) -> Result<()> {
    let mut process = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
    ensure!(thread != 0 && process != 0, "目标窗口已关闭");
    let id = WindowId {
        hwnd,
        process,
        thread,
    };
    let mut before = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe {
        GetWindowPlacement(hwnd, &mut before)?;
        ensure!(!IsIconic(hwnd).as_bool(), "请先还原最小化窗口");
    }
    if op == WindowOp::RestoreLayout {
        let previous = HISTORY
            .with_borrow(|history| history.previous(id))
            .context("此窗口没有可恢复的布局")?;
        try_change(|| restore(hwnd, previous), || restore(hwnd, before))?;
        HISTORY.with_borrow_mut(|history| history.commit(id, None));
        return Ok(());
    }
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    // rcNormalPosition uses workspace coordinates. Only its size is needed for centering.
    let dest = target(monitor_info(monitor)?.rcWork, before.rcNormalPosition, op)?;
    let maximized = before.showCmd == SW_SHOWMAXIMIZED.0 as u32;
    if !maximized {
        let mut current = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut current)? };
        if current == dest {
            return Ok(());
        }
    }
    try_change(|| move_to(hwnd, dest, maximized), || restore(hwnd, before))?;
    HISTORY.with_borrow_mut(|history| history.commit(id, Some(before)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_tile_an_odd_secondary_work_area() -> Result<()> {
        let work = RECT {
            left: -1921,
            top: -44,
            right: 0,
            bottom: 996,
        };
        let left = target(work, work, WindowOp::LeftHalf)?;
        let right = target(work, work, WindowOp::RightHalf)?;
        assert_eq!(
            left,
            RECT {
                right: -961,
                ..work
            }
        );
        assert_eq!(
            right,
            RECT {
                left: left.right,
                ..work
            }
        );
        Ok(())
    }

    #[test]
    fn center_preserves_normal_size_and_fits_oversized_windows() -> Result<()> {
        let work = RECT {
            left: 1920,
            top: 40,
            right: 2920,
            bottom: 840,
        };
        let normal = RECT {
            left: -600,
            top: 0,
            right: 0,
            bottom: 1200,
        };
        let dest = target(work, normal, WindowOp::Center)?;
        assert_eq!(
            dest,
            RECT {
                left: 2120,
                right: 2720,
                ..work
            }
        );
        assert_eq!(target(work, dest, WindowOp::Center)?, dest);
        Ok(())
    }

    #[test]
    fn history_only_keeps_the_last_success_for_the_same_window_owner() {
        let id = WindowId {
            hwnd: HWND::default(),
            process: 1,
            thread: 2,
        };
        let mut history = History::default();
        let maximized = WINDOWPLACEMENT {
            showCmd: SW_SHOWMAXIMIZED.0 as u32,
            ..Default::default()
        };
        history.commit(id, Some(maximized));
        assert_eq!(history.previous(id), Some(maximized));
        assert!(history.previous(WindowId { process: 9, ..id }).is_none());
        let normal = WINDOWPLACEMENT {
            showCmd: SW_SHOWNORMAL.0 as u32,
            ..Default::default()
        };
        history.commit(id, Some(normal));
        assert_eq!(history.previous(id), Some(normal));
        history.commit(id, None);
        assert!(history.previous(id).is_none());
    }

    #[test]
    fn failed_move_rolls_back_and_reports_both_errors() {
        let mut rolled_back = false;
        let result = try_change(
            || anyhow::bail!("拒绝移动"),
            || {
                rolled_back = true;
                anyhow::bail!("窗口已关闭")
            },
        );
        assert!(rolled_back);
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("拒绝移动") && error.contains("窗口已关闭"));
    }
}
