use super::SideShortcut;
use crate::{
    config::{Action, Config},
    gesture::trigger::{self, Button},
    modules::{
        ModuleId,
        context::{self, InvocationContext},
        pause::fullscreen_blocks_input,
    },
    pointer,
};
use anyhow::{Result, ensure};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{GetDoubleClickTime, INPUT, SendInput, VK_ESCAPE},
        WindowsAndMessaging::{
            GetForegroundWindow, KillTimer, MSLLHOOKSTRUCT, PostMessageW, SetTimer, WM_APP,
            WM_XBUTTONDOWN, WM_XBUTTONUP,
        },
    },
};

pub const EVENT: u32 = WM_APP + 43;
pub const TIMER: usize = 43;
const HOLD: Duration = Duration::from_millis(500);

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Pressed {
        context: InvocationContext,
        start: Instant,
        second: bool,
    },
    Waiting {
        context: InvocationContext,
        deadline: Instant,
    },
    Consumed,
}

#[derive(Default)]
struct Binding {
    single: Option<SideShortcut>,
    double: Option<SideShortcut>,
    hold: Option<SideShortcut>,
    phase: Phase,
}

struct Fired {
    context: InvocationContext,
    button: Button,
    rule: Option<SideShortcut>,
}

fn actions_for(cfg: &Config, shortcut: SideShortcut) -> Option<&[Action]> {
    cfg.hotkeys
        .rules
        .iter()
        .find(|rule| {
            rule.valid
                && !rule.actions.is_empty()
                && SideShortcut::parse(&rule.keys) == Some(shortcut)
        })
        .map(|rule| rule.actions.as_slice())
}

impl Binding {
    fn press(&mut self, context: InvocationContext, now: Instant) {
        if matches!(self.phase, Phase::Pressed { .. } | Phase::Consumed) {
            return;
        }
        let second = matches!(self.phase, Phase::Waiting { .. });
        self.phase = Phase::Pressed {
            context,
            start: now,
            second,
        };
    }

    fn release(
        &mut self,
        now: Instant,
        interval: Duration,
    ) -> Option<(InvocationContext, Option<SideShortcut>)> {
        let Phase::Pressed {
            context, second, ..
        } = std::mem::take(&mut self.phase)
        else {
            return None;
        };
        if second {
            return Some((context, self.double));
        }
        if self.double.is_some() {
            self.phase = Phase::Waiting {
                context,
                deadline: now + interval,
            };
            return None;
        }
        Some((context, self.single))
    }

    fn advance(
        &mut self,
        now: Instant,
        foreground: HWND,
        cancelled: bool,
    ) -> Option<(InvocationContext, Option<SideShortcut>)> {
        match &self.phase {
            Phase::Pressed { context, start, .. } => {
                if cancelled || context.target_hwnd != foreground {
                    self.phase = Phase::Consumed;
                } else if self.hold.is_some() && now.duration_since(*start) >= HOLD {
                    let fired = (context.clone(), self.hold);
                    self.phase = Phase::Consumed;
                    return Some(fired);
                }
            }
            Phase::Waiting { context, deadline } => {
                if cancelled || context.target_hwnd != foreground {
                    self.phase = Phase::Idle;
                } else if now >= *deadline {
                    let fired = (context.clone(), self.single);
                    self.phase = Phase::Idle;
                    return Some(fired);
                }
            }
            Phase::Idle | Phase::Consumed => {}
        }
        None
    }
}

#[derive(Default)]
struct State {
    owner: HWND,
    buttons: BTreeMap<Button, Binding>,
    global: bool,
    policies: Vec<(String, bool)>,
    ready: Vec<Fired>,
    timer: bool,
}

impl State {
    fn cancel(&mut self) {
        if self.timer {
            let _ = unsafe { KillTimer(Some(self.owner), TIMER) };
            self.timer = false;
        }
        for binding in self.buttons.values_mut() {
            binding.phase = Phase::Idle;
        }
        self.ready.clear();
    }

    fn allowed(&self, process: &str) -> bool {
        self.policies
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(process))
            .map_or(self.global, |(_, enabled)| *enabled)
    }

    fn advance(&mut self, now: Instant, foreground: HWND, cancelled: bool) {
        for (&button, binding) in &mut self.buttons {
            if let Some((context, rule)) = binding.advance(now, foreground, cancelled) {
                self.ready.push(Fired {
                    context,
                    button,
                    rule,
                });
            }
        }
    }

    fn update_timer(&mut self) -> Result<()> {
        let needed = self
            .buttons
            .values()
            .any(|binding| matches!(binding.phase, Phase::Pressed { .. } | Phase::Waiting { .. }));
        if needed && !self.timer {
            if unsafe { SetTimer(Some(self.owner), TIMER, 16, None) } == 0 {
                self.cancel();
                anyhow::bail!("无法启动侧键识别计时器");
            }
            self.timer = true;
        } else if !needed && self.timer {
            let _ = unsafe { KillTimer(Some(self.owner), TIMER) };
            self.timer = false;
        }
        Ok(())
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

pub fn sync(owner: HWND, enabled: bool, cfg: &Config) -> bool {
    STATE.with_borrow_mut(|state| {
        state.cancel();
        state.buttons.clear();
        state.policies.clear();
        state.owner = owner;
        if !enabled || owner.is_invalid() || !cfg.needs_listener(ModuleId::Hotkeys) {
            return false;
        }
        for rule in &cfg.hotkeys.rules {
            if !rule.valid || rule.actions.is_empty() {
                continue;
            }
            let Some(shortcut) = SideShortcut::parse(&rule.keys) else {
                continue;
            };
            let binding = state.buttons.entry(shortcut.button()).or_default();
            use SideShortcut::*;
            match shortcut {
                X1 | X2 => binding.single = Some(shortcut),
                X1Double | X2Double => binding.double = Some(shortcut),
                X1Hold | X2Hold => binding.hold = Some(shortcut),
            }
        }
        if state.buttons.is_empty() {
            return false;
        }
        state.global = cfg.modules[&ModuleId::Hotkeys];
        state.policies = cfg.application_policies(ModuleId::Hotkeys);
        true
    })
}

pub fn cancel() {
    STATE.with_borrow_mut(State::cancel);
}

pub fn needed() -> bool {
    STATE.with_borrow(|state| !state.buttons.is_empty())
}

pub fn on_mouse_hook(msg: u32, info: &MSLLHOOKSTRUCT) -> bool {
    if !matches!(msg, WM_XBUTTONDOWN | WM_XBUTTONUP) {
        return false;
    }
    let Some(button) = Button::event(msg, info.mouseData) else {
        return false;
    };
    STATE.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return false;
        };
        let Some(binding) = state.buttons.get(&button) else {
            return false;
        };
        let pressed = matches!(binding.phase, Phase::Pressed { .. } | Phase::Consumed);
        if msg == WM_XBUTTONUP && !pressed {
            return false;
        }
        let foreground = unsafe { GetForegroundWindow() };
        let now = Instant::now();
        let cancelled = pointer::down(VK_ESCAPE.0) || trigger::modifiers() != 0;
        if msg == WM_XBUTTONDOWN && !pressed {
            if cancelled
                || foreground.is_invalid()
                || fullscreen_blocks_input(foreground)
                || context::is_elevated(foreground)
            {
                return false;
            }
            let process_name = context::process_name(foreground);
            if !state.allowed(&process_name) {
                return false;
            }
            state.advance(now, foreground, false);
            let context = InvocationContext {
                target_hwnd: foreground,
                process_name,
                open_cursor_pos: info.pt,
            };
            state.buttons.get_mut(&button).unwrap().press(context, now);
        } else if msg == WM_XBUTTONUP {
            state.advance(now, foreground, cancelled);
            let interval = Duration::from_millis(unsafe { GetDoubleClickTime() } as u64);
            if let Some((context, rule)) = state
                .buttons
                .get_mut(&button)
                .unwrap()
                .release(now, interval)
            {
                state.ready.push(Fired {
                    context,
                    button,
                    rule,
                });
            }
        } else {
            return true;
        }
        if unsafe { PostMessageW(Some(state.owner), EVENT, WPARAM(0), LPARAM(0)) }.is_err() {
            state.cancel();
            return false;
        }
        true
    })
}

pub fn drain(cfg: &Config) -> Result<Vec<(InvocationContext, Vec<Action>)>> {
    let foreground = unsafe { GetForegroundWindow() };
    let cancelled = foreground.is_invalid()
        || pointer::down(VK_ESCAPE.0)
        || trigger::modifiers() != 0
        || fullscreen_blocks_input(foreground);
    let ready = STATE.with_borrow_mut(|state| -> Result<_> {
        state.advance(Instant::now(), foreground, cancelled);
        state.update_timer()?;
        Ok(std::mem::take(&mut state.ready))
    })?;
    let mut commands = Vec::new();
    for Fired {
        context,
        button,
        rule,
    } in ready
    {
        if cancelled
            || context.target_hwnd != foreground
            || !cfg.enabled_for(ModuleId::Hotkeys, &context.process_name)
        {
            continue;
        }
        if let Some(shortcut) = rule {
            if let Some(actions) = actions_for(cfg, shortcut) {
                commands.push((context, actions.to_vec()));
            }
        } else {
            let inputs = button.click();
            let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
            ensure!(sent as usize == inputs.len(), "侧键原生单击重放失败");
        }
    }
    Ok(commands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HotkeyRule;

    const DOUBLE: Duration = Duration::from_millis(300);

    fn context(window: usize) -> InvocationContext {
        InvocationContext {
            target_hwnd: HWND(window as _),
            ..Default::default()
        }
    }

    fn all_actions() -> Binding {
        Binding {
            single: Some(SideShortcut::X1),
            double: Some(SideShortcut::X1Double),
            hold: Some(SideShortcut::X1Hold),
            ..Default::default()
        }
    }

    #[test]
    fn single_waits_only_when_double_is_bound() {
        let now = Instant::now();
        let foreground = context(1).target_hwnd;
        let mut binding = all_actions();
        binding.press(context(1), now);
        assert!(binding.release(now, DOUBLE).is_none());
        assert!(
            binding
                .advance(now + DOUBLE / 2, foreground, false)
                .is_none()
        );
        assert_eq!(
            binding.advance(now + DOUBLE, foreground, false).unwrap().1,
            Some(SideShortcut::X1)
        );
        assert!(binding.advance(now + HOLD, foreground, false).is_none());
        binding.double = None;
        binding.press(context(1), now);
        assert_eq!(
            binding.release(now, DOUBLE).unwrap().1,
            Some(SideShortcut::X1)
        );
    }

    #[test]
    fn double_suppresses_both_singles_and_late_hold() {
        let now = Instant::now();
        let foreground = context(1).target_hwnd;
        let mut binding = all_actions();
        binding.press(context(1), now);
        assert!(binding.release(now, DOUBLE).is_none());
        let again = now + DOUBLE / 2;
        assert!(binding.advance(again, foreground, false).is_none());
        binding.press(context(1), again);
        assert_eq!(
            binding.release(again, DOUBLE).unwrap().1,
            Some(SideShortcut::X1Double)
        );
        assert!(binding.advance(again + HOLD, foreground, false).is_none());
    }

    #[test]
    fn hold_fires_once_despite_repeat_down_and_consumes_release() {
        let now = Instant::now();
        let foreground = context(1).target_hwnd;
        let mut binding = all_actions();
        binding.press(context(1), now);
        binding.press(context(1), now + HOLD / 2);
        assert!(binding.advance(now + HOLD / 2, foreground, false).is_none());
        assert_eq!(
            binding.advance(now + HOLD, foreground, false).unwrap().1,
            Some(SideShortcut::X1Hold)
        );
        binding.press(context(1), now + HOLD);
        assert!(binding.advance(now + HOLD * 2, foreground, false).is_none());
        assert!(binding.release(now + HOLD * 2, DOUBLE).is_none());
        assert!(matches!(binding.phase, Phase::Idle));
    }

    #[test]
    fn unbound_single_replays_native_click_only_after_recognition() {
        let now = Instant::now();
        let foreground = context(1).target_hwnd;
        let mut binding = all_actions();
        binding.single = None;
        binding.press(context(1), now);
        assert!(binding.release(now, DOUBLE).is_none());
        let (target, rule) = binding.advance(now + DOUBLE, foreground, false).unwrap();
        assert_eq!(target.target_hwnd, foreground);
        assert_eq!(rule, None);
        binding.double = None;
        binding.press(context(1), now);
        assert_eq!(binding.release(now, DOUBLE).unwrap().1, None);
    }

    #[test]
    fn cancellation_and_focus_changes_discard_pending_actions() {
        let now = Instant::now();
        for (foreground, cancelled) in [
            (context(2).target_hwnd, false),
            (context(1).target_hwnd, true),
        ] {
            let mut binding = all_actions();
            binding.press(context(1), now);
            assert!(binding.advance(now + HOLD, foreground, cancelled).is_none());
            assert!(binding.release(now + HOLD, DOUBLE).is_none());
            binding.press(context(1), now);
            assert!(binding.release(now, DOUBLE).is_none());
            assert!(
                binding
                    .advance(now + DOUBLE, foreground, cancelled)
                    .is_none()
            );
            assert!(matches!(binding.phase, Phase::Idle));
        }
    }

    #[test]
    fn sync_filters_invalid_rules_and_releases_disabled_apps() {
        let mut cfg = Config::default();
        let owner = HWND(1usize as _);
        cfg.modules.insert(ModuleId::Hotkeys, true);
        cfg.hotkeys.excluded_apps = vec!["ignored.exe".into()];
        cfg.hotkeys.rules = vec![HotkeyRule {
            name: "侧键".into(),
            keys: "X1".into(),
            valid: false,
            actions: vec![Action::Delay { ms: 5 }],
        }];
        assert!(!sync(owner, true, &cfg));
        cfg.hotkeys.rules[0].valid = true;
        assert!(sync(owner, true, &cfg));
        STATE.with_borrow_mut(|state| {
            assert!(state.allowed("editor.exe"));
            assert!(!state.allowed("IGNORED.EXE"));
            assert!(!state.allowed(""));
            assert!(!state.buttons.contains_key(&Button::X2));
            let now = Instant::now();
            state
                .buttons
                .get_mut(&Button::X1)
                .unwrap()
                .press(context(1), now);
        });
        assert!(!sync(owner, false, &cfg));
        STATE.with_borrow(|state| assert!(state.buttons.is_empty()));
        cfg.hotkeys.rules[0].actions.clear();
        assert!(!sync(owner, true, &cfg));
    }

    #[test]
    fn pending_shortcut_uses_current_binding_after_reorder_or_disable() {
        let mut cfg = Config::default();
        cfg.hotkeys.rules[0].keys = "X2Hold".into();
        cfg.hotkeys.rules[0].actions = vec![Action::Delay { ms: 42 }];
        cfg.hotkeys.rules.swap(0, 1);
        let shortcut = SideShortcut::X2Hold;
        assert_eq!(
            actions_for(&cfg, shortcut).unwrap(),
            &[Action::Delay { ms: 42 }]
        );
        cfg.hotkeys.rules[1].valid = false;
        assert!(actions_for(&cfg, shortcut).is_none());
        cfg.hotkeys.rules[1].valid = true;
        cfg.hotkeys.rules[1].keys = "X1".into();
        assert!(actions_for(&cfg, shortcut).is_none());
    }
}
