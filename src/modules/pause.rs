use super::context::{self, ProcessStamp};
use crate::config::FullscreenPauseConfig;
use crate::ipc::{TemporaryPause, TemporaryStatus};
use anyhow::{Result, ensure};
use std::{
    cell::{Cell, RefCell},
    time::{Duration, Instant},
};
use windows::Win32::Foundation::HWND;

struct FullscreenRule {
    resumed: Option<isize>,
    excluded: Vec<String>,
}

thread_local! {
    static PAUSED_PID: Cell<Option<u32>> = const { Cell::new(None) };
    static INPUT_RULE: RefCell<Option<FullscreenRule>> = const { RefCell::new(None) };
}

fn blocks_input(window: isize, check: impl FnOnce(&[String]) -> bool) -> bool {
    INPUT_RULE.with_borrow(|rule| {
        rule.as_ref()
            .is_some_and(|rule| rule.resumed != Some(window) && check(&rule.excluded))
    })
}

pub fn fullscreen_blocks_input(window: HWND) -> bool {
    if PAUSED_PID
        .get()
        .is_some_and(|pid| context::window_pid(window) == pid)
    {
        return true;
    }
    blocks_input(window.0 as isize, |excluded| {
        super::context::fullscreen_matches(window, excluded)
    })
}

/// 全局暂停状态机：独立记录手动暂停、全屏自动暂停与桌面练习原因。
/// 只有全部生效的暂停原因解除后，交互模块才会恢复运行。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PauseState {
    pub manual: bool,
    until: Option<Instant>,
    process: Option<ProcessStamp>,
    in_process: bool,
    pub fullscreen: bool,
    /// 当 `auto_resume == false` 且离开全屏时锁存，直到用户手动恢复。
    pub fullscreen_latched: bool,
    pub practice_owner: Option<u64>,
    /// 用户在当前全屏窗口内主动点击「恢复」时临时放行该窗口，切窗后清除。
    fullscreen_override_hwnd: Option<isize>,
}

impl PauseState {
    pub fn temporary_active(self) -> bool {
        self.until.is_some() || self.in_process
    }

    pub fn watches_process(self) -> bool {
        self.process.is_some()
    }

    pub fn temporary_status(self, now: Instant) -> TemporaryStatus {
        TemporaryStatus {
            minutes: self.until.map(|until| {
                until
                    .saturating_duration_since(now)
                    .as_millis()
                    .div_ceil(60_000) as u8
            }),
            process: self.process.map(|stamp| {
                context::query_process_path_by_pid(stamp.pid)
                    .ok()
                    .and_then(|path| path.rsplit('\\').next().map(str::to_owned))
                    .unwrap_or_else(|| format!("PID {}", stamp.pid))
            }),
            in_process: self.in_process,
        }
    }

    pub fn set_temporary(&mut self, request: TemporaryPause, now: Instant, pid: u32) -> Result<()> {
        match request {
            TemporaryPause::Minutes(minutes) => {
                ensure!(
                    matches!(minutes, 5 | 15 | 60),
                    "仅支持暂停 5、15 或 60 分钟"
                );
                self.until = Some(now + Duration::from_secs(u64::from(minutes) * 60));
            }
            TemporaryPause::UntilExit(stamp) => {
                ensure!(
                    stamp.pid != std::process::id() && stamp.current(),
                    "目标程序已退出或不可访问"
                );
                self.process = Some(stamp);
                self.in_process = stamp.pid == pid;
            }
            TemporaryPause::CancelTimer => self.until = None,
            TemporaryPause::CancelProcess => {
                self.process = None;
                self.in_process = false;
            }
        }
        Ok(())
    }

    pub fn refresh_temporary(&mut self, now: Instant, pid: u32, check_exit: bool) {
        if self.until.is_some_and(|until| now >= until) {
            self.until = None;
        }
        if let Some(stamp) = self.process {
            let active = stamp.pid == pid;
            if (check_exit || active && !self.in_process) && !stamp.current() {
                self.process = None;
            }
            self.in_process = active && self.process.is_some();
        }
    }

    pub fn next_check(self, now: Instant) -> Option<u32> {
        let deadline = self
            .until
            .map(|until| until.saturating_duration_since(now).as_millis().max(10) as u32);
        if self.watches_process() {
            Some(deadline.unwrap_or(2000).min(2000))
        } else {
            deadline
        }
    }

    pub fn resumed_window(&self) -> Option<isize> {
        self.fullscreen_override_hwnd
    }

    pub fn sync_input_rule(&self, config: &FullscreenPauseConfig) {
        PAUSED_PID.set(self.process.map(|stamp| stamp.pid));
        INPUT_RULE.set(config.enabled.then(|| FullscreenRule {
            resumed: self.fullscreen_override_hwnd,
            excluded: config.excluded_apps.clone(),
        }));
    }

    /// 任意暂停原因生效时，交互类模块（手势、边缘滚轮、触发角、圆盘、拖拽暂存、划词、键帽等）暂停。
    pub fn interactive_paused(&self) -> bool {
        self.manual
            || self.temporary_active()
            || self.fullscreen
            || self.fullscreen_latched
            || self.practice_owner.is_some()
    }

    /// 供托盘、设置中心状态胶囊与旧版兼容字段使用的综合暂停状态。
    pub fn is_paused(&self) -> bool {
        self.interactive_paused()
    }

    /// 剪贴板监听仅在用户显式手动暂停时停用；全屏暂停与桌面练习绝不清空用户剪贴板历史。
    pub fn clipboard_paused(&self) -> bool {
        self.manual
    }

    /// 托盘悬浮提示文案分类：仅全屏自动暂停单独标注，手动/锁存/练习统一显示「已暂停」。
    pub fn tray_pause_label(&self) -> Option<&'static str> {
        if !self.interactive_paused() {
            return None;
        }
        if self.manual {
            Some("已暂停")
        } else if self.until.is_some() {
            Some("限时暂停")
        } else if self.in_process {
            Some("当前程序已暂停")
        } else if self.fullscreen && self.practice_owner.is_none() {
            Some("全屏自动暂停")
        } else {
            Some("已暂停")
        }
    }

    /// 更新当前前台窗口的全屏状态。返回是否引起了有效暂停态变化。
    pub fn update_fullscreen(
        &mut self,
        enabled: bool,
        auto_resume: bool,
        foreground_hwnd: isize,
        is_fullscreen: bool,
    ) -> bool {
        let before = self.interactive_paused();
        if !enabled {
            self.fullscreen = false;
            self.fullscreen_latched = false;
            self.fullscreen_override_hwnd = None;
            return before != self.interactive_paused();
        }

        if let Some(override_hwnd) = self.fullscreen_override_hwnd
            && (!is_fullscreen || foreground_hwnd != override_hwnd)
        {
            self.fullscreen_override_hwnd = None;
        }

        let effective_fullscreen =
            is_fullscreen && self.fullscreen_override_hwnd != Some(foreground_hwnd);

        if effective_fullscreen {
            self.fullscreen = true;
            self.fullscreen_latched = false;
        } else if self.fullscreen {
            self.fullscreen = false;
            if !auto_resume && !self.manual {
                self.fullscreen_latched = true;
            }
        }
        before != self.interactive_paused()
    }

    /// 切换手动暂停状态（托盘菜单 / PauseAll 热键）。
    pub fn toggle_manual(&mut self, current_fullscreen_hwnd: Option<isize>) {
        if self.manual || self.temporary_active() || self.fullscreen_latched || self.fullscreen {
            self.set_manual(false, current_fullscreen_hwnd);
        } else {
            self.set_manual(true, current_fullscreen_hwnd);
        }
    }

    /// 显式设置手动暂停或恢复。
    pub fn set_manual(&mut self, paused: bool, current_fullscreen_hwnd: Option<isize>) {
        if paused {
            self.manual = true;
            self.fullscreen_latched = false;
            self.fullscreen_override_hwnd = None;
        } else {
            self.manual = false;
            self.until = None;
            if self.in_process {
                self.process = None;
                self.in_process = false;
            }
            self.fullscreen_latched = false;
            if self.fullscreen {
                self.fullscreen = false;
                self.fullscreen_override_hwnd = current_fullscreen_hwnd;
            }
        }
    }

    pub fn set_practice(&mut self, owner: Option<u64>) {
        self.practice_owner = owner;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_pause_expires_only_its_own_reason() -> Result<()> {
        let now = Instant::now();
        for minutes in [5, 15, 60] {
            let mut state = PauseState::default();
            state.set_temporary(TemporaryPause::Minutes(minutes), now, 0)?;
            let duration = Duration::from_secs(u64::from(minutes) * 60);
            assert!(state.interactive_paused());
            assert_eq!(state.next_check(now), Some(duration.as_millis() as u32));
            assert_eq!(state.temporary_status(now).minutes, Some(minutes));
            state.refresh_temporary(now + duration - Duration::from_millis(1), 0, true);
            assert!(state.interactive_paused());
            for (manual, fullscreen, practice) in [
                (true, false, false),
                (false, true, false),
                (false, false, true),
                (false, false, false),
            ] {
                let mut current = state;
                if manual {
                    current.set_manual(true, None);
                }
                current.update_fullscreen(true, true, 35, fullscreen);
                current.set_practice(practice.then_some(7));
                current.refresh_temporary(now + duration, 0, true);
                assert_eq!(
                    current.interactive_paused(),
                    manual || fullscreen || practice
                );
                assert_eq!(current.next_check(now), None);
                assert_eq!(current.clipboard_paused(), manual);
            }
        }
        let mut state = PauseState::default();
        assert!(
            state
                .set_temporary(TemporaryPause::Minutes(0), now, 0)
                .is_err()
        );
        state.set_temporary(TemporaryPause::Minutes(5), now, 0)?;
        state.set_temporary(TemporaryPause::Minutes(15), now, 0)?;
        state.refresh_temporary(now + Duration::from_secs(300), 0, true);
        assert_eq!(
            state
                .temporary_status(now + Duration::from_secs(300))
                .minutes,
            Some(10)
        );
        state.set_temporary(TemporaryPause::CancelTimer, now, 0)?;
        assert!(!state.interactive_paused());
        Ok(())
    }

    #[test]
    fn process_pause_is_instance_scoped_and_ends_on_exit() -> Result<()> {
        use std::os::windows::process::CommandExt;
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/D", "/Q"])
            .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()?;
        let stamp = ProcessStamp::read(child.id())?;
        let now = Instant::now();
        let mut state = PauseState::default();
        state.set_temporary(TemporaryPause::UntilExit(stamp), now, 0)?;
        assert!(!state.interactive_paused());
        state.refresh_temporary(now, child.id(), false);
        assert!(state.interactive_paused());
        state.refresh_temporary(now, std::process::id(), false);
        assert!(!state.interactive_paused());
        state.set_manual(true, None);
        drop(child.stdin.take());
        child.wait()?;
        state.refresh_temporary(now, stamp.pid, true);
        assert!(!state.watches_process());
        assert!(state.interactive_paused());
        assert!(
            state
                .set_temporary(TemporaryPause::UntilExit(stamp), now, 0)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn all_input_paths_honor_resume_until_window_changes_or_leaves_fullscreen() {
        let mut state = PauseState::default();
        let mut config = FullscreenPauseConfig {
            excluded_apps: vec!["ignored.exe".into()],
            ..Default::default()
        };
        state.update_fullscreen(true, true, 100, true);
        state.set_manual(false, Some(100));
        state.sync_input_rule(&config);
        assert!(!blocks_input(100, |_| panic!()));
        assert!(blocks_input(200, |apps| apps == ["ignored.exe"]));
        assert!(!state.update_fullscreen(true, true, 100, false));
        state.sync_input_rule(&config);
        assert!(blocks_input(100, |_| true));
        config.enabled = false;
        state.sync_input_rule(&config);
        assert!(!blocks_input(200, |_| panic!()));
    }

    #[test]
    fn manual_pause_survives_fullscreen_enter_and_exit() {
        let mut state = PauseState::default();
        state.set_manual(true, None);
        assert!(state.interactive_paused());
        assert!(state.clipboard_paused());

        state.update_fullscreen(true, true, 100, true);
        assert!(state.manual);
        assert!(state.fullscreen);
        assert!(state.interactive_paused());

        state.update_fullscreen(true, true, 200, false);
        assert!(state.manual);
        assert!(!state.fullscreen);
        assert!(state.interactive_paused());
    }

    #[test]
    fn fullscreen_pause_respects_auto_resume_and_preserves_clipboard() {
        let mut state = PauseState::default();
        assert!(state.update_fullscreen(true, true, 100, true));
        assert!(state.fullscreen);
        assert!(state.interactive_paused());
        assert!(!state.clipboard_paused());

        assert!(state.update_fullscreen(true, true, 200, false));
        assert!(!state.fullscreen);
        assert!(!state.interactive_paused());

        // auto_resume == false 时退出全屏保持锁存暂停，直至手动恢复。
        assert!(state.update_fullscreen(true, false, 100, true));
        assert!(!state.update_fullscreen(true, false, 200, false));
        assert!(!state.fullscreen);
        assert!(state.fullscreen_latched);
        assert!(state.interactive_paused());

        state.set_manual(false, None);
        assert!(!state.fullscreen_latched);
        assert!(!state.interactive_paused());
    }

    #[test]
    fn manual_resume_during_fullscreen_overrides_only_current_window() {
        let mut state = PauseState::default();
        state.update_fullscreen(true, true, 100, true);
        assert!(state.interactive_paused());

        state.set_manual(false, Some(100));
        assert!(!state.interactive_paused());

        // 停留在同一全屏窗口时维持用户显式恢复。
        state.update_fullscreen(true, true, 100, true);
        assert!(!state.interactive_paused());

        // 切换到另一个全屏窗口后重新自动暂停。
        state.update_fullscreen(true, true, 200, true);
        assert!(state.interactive_paused());

        // 禁用全局全屏暂停开关后立刻恢复。
        state.update_fullscreen(false, true, 200, true);
        assert!(!state.interactive_paused());
    }

    #[test]
    fn tray_label_distinguishes_fullscreen_from_other_pause_reasons() {
        let normal = PauseState::default();
        assert_eq!(normal.tray_pause_label(), None);

        let mut fullscreen = PauseState::default();
        fullscreen.update_fullscreen(true, true, 10, true);
        assert_eq!(fullscreen.tray_pause_label(), Some("全屏自动暂停"));

        let mut manual_and_fullscreen = fullscreen;
        manual_and_fullscreen.set_manual(true, None);
        assert_eq!(manual_and_fullscreen.tray_pause_label(), Some("已暂停"));

        let mut latched = PauseState::default();
        latched.update_fullscreen(true, false, 10, true);
        latched.update_fullscreen(true, false, 20, false);
        assert!(latched.fullscreen_latched);
        assert_eq!(latched.tray_pause_label(), Some("已暂停"));

        let mut practice = PauseState::default();
        practice.set_practice(Some(42));
        assert_eq!(practice.tray_pause_label(), Some("已暂停"));

        let mut practice_fullscreen = fullscreen;
        practice_fullscreen.set_practice(Some(42));
        assert_eq!(practice_fullscreen.tray_pause_label(), Some("已暂停"));
    }
}
