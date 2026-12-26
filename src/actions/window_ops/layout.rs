use super::*;
use std::{cell::RefCell, collections::VecDeque};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};

const DWM_TOLERANCE_PX: i32 = 16;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct FrameInsets {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl FrameInsets {
    fn for_window(hwnd: HWND) -> Self {
        let mut win = RECT::default();
        let mut ext = RECT::default();
        unsafe {
            if GetWindowRect(hwnd, &mut win).is_err()
                || DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_EXTENDED_FRAME_BOUNDS,
                    (&raw mut ext).cast(),
                    size_of::<RECT>() as u32,
                )
                .is_err()
            {
                return Self::default();
            }
        }
        Self {
            left: (ext.left - win.left).clamp(0, 32),
            top: (ext.top - win.top).clamp(0, 32),
            right: (win.right - ext.right).clamp(0, 32),
            bottom: (win.bottom - ext.bottom).clamp(0, 32),
        }
    }

    fn expand(self, visible: RECT) -> RECT {
        RECT {
            left: visible.left - self.left,
            top: visible.top - self.top,
            right: visible.right + self.right,
            bottom: visible.bottom + self.bottom,
        }
    }
}

fn rect_within_tolerance(actual: RECT, expected: RECT, tol: i32) -> bool {
    (actual.left - expected.left).abs() <= tol
        && (actual.top - expected.top).abs() <= tol
        && (actual.right - expected.right).abs() <= tol
        && (actual.bottom - expected.bottom).abs() <= tol
}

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

#[cfg(feature = "settings-ui")]
pub(crate) fn window_frame_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    let dwm = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        )
    };
    if dwm.is_err() || rect.right <= rect.left || rect.bottom <= rect.top {
        rect = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut rect).ok()? };
    }
    (rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
}

fn normalize_window(hwnd: HWND) -> Result<()> {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        ensure!(
            !IsZoomed(hwnd).as_bool() && !IsIconic(hwnd).as_bool(),
            "窗口无法还原"
        );
    }
    Ok(())
}

fn position_outer(hwnd: HWND, outer: RECT) -> Result<RECT> {
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            outer.left,
            outer.top,
            outer.right - outer.left,
            outer.bottom - outer.top,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )?;
        let mut actual = RECT::default();
        GetWindowRect(hwnd, &mut actual)?;
        Ok(actual)
    }
}

#[cfg(feature = "settings-ui")]
pub(super) fn restore_outer(hwnd: HWND, outer: RECT) -> Result<()> {
    if unsafe { IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() } {
        normalize_window(hwnd)?;
    }
    let actual = position_outer(hwnd, outer)?;
    ensure!(
        rect_within_tolerance(actual, outer, DWM_TOLERANCE_PX),
        "目标应用限制了窗口位置或尺寸"
    );
    Ok(())
}

fn move_to(hwnd: HWND, dest: RECT, maximized: bool) -> Result<()> {
    if maximized {
        normalize_window(hwnd)?;
    }
    let outer = FrameInsets::for_window(hwnd).expand(dest);
    let actual = position_outer(hwnd, outer)?;
    if rect_within_tolerance(actual, outer, DWM_TOLERANCE_PX)
        || rect_within_tolerance(actual, dest, DWM_TOLERANCE_PX)
    {
        return Ok(());
    }
    let mut visible = actual;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut visible).cast(),
            size_of::<RECT>() as u32,
        )?;
    }
    ensure!(
        rect_within_tolerance(visible, dest, DWM_TOLERANCE_PX),
        "目标应用限制了窗口位置或尺寸"
    );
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
        let outer = FrameInsets::for_window(hwnd).expand(dest);
        if rect_within_tolerance(current, outer, 2) || rect_within_tolerance(current, dest, 2) {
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
    fn dwm_border_insets_expand_and_tolerance_accepts_invisible_frame() {
        let dest = RECT {
            left: 0,
            top: 0,
            right: 960,
            bottom: 1040,
        };
        let insets = FrameInsets {
            left: 7,
            top: 0,
            right: 7,
            bottom: 7,
        };
        let outer = insets.expand(dest);
        assert_eq!(
            outer,
            RECT {
                left: -7,
                top: 0,
                right: 967,
                bottom: 1047,
            }
        );
        assert!(rect_within_tolerance(outer, dest, DWM_TOLERANCE_PX));
        assert!(!rect_within_tolerance(
            RECT {
                right: 1200,
                ..dest
            },
            dest,
            DWM_TOLERANCE_PX
        ));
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
