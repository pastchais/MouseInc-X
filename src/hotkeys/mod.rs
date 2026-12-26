pub mod side;

use crate::{
    actions::hotkey_parse::parse,
    config::{Action, Config, Internal},
    modules::{ModuleId, context::InvocationContext},
};
use windows::Win32::{
    Foundation::HWND,
    UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    },
};

pub const BASE_ID: i32 = 0x5100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SideShortcut {
    X1,
    X1Double,
    X1Hold,
    X2,
    X2Double,
    X2Hold,
}

impl SideShortcut {
    pub const ALL: [Self; 6] = [
        Self::X1,
        Self::X1Double,
        Self::X1Hold,
        Self::X2,
        Self::X2Double,
        Self::X2Hold,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::X1 => "X1",
            Self::X1Double => "X1Double",
            Self::X1Hold => "X1Hold",
            Self::X2 => "X2",
            Self::X2Double => "X2Double",
            Self::X2Hold => "X2Hold",
        }
    }

    pub fn parse(keys: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|entry| keys.trim().eq_ignore_ascii_case(entry.key()))
    }

    pub fn button(self) -> crate::gesture::trigger::Button {
        use crate::gesture::trigger::Button;
        match self {
            Self::X1 | Self::X1Double | Self::X1Hold => Button::X1,
            Self::X2 | Self::X2Double | Self::X2Hold => Button::X2,
        }
    }

    pub(crate) fn conflicts_with_gesture(self, cfg: &Config) -> bool {
        cfg.needs_listener(ModuleId::MouseGesture)
            && cfg.needs_listener(ModuleId::Hotkeys)
            && cfg.gesture.triggers.iter().any(|trigger| {
                trigger.enabled && trigger.modifiers == 0 && trigger.button == self.button()
            })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::X1 => "侧键 X1 单击",
            Self::X1Double => "侧键 X1 双击",
            Self::X1Hold => "侧键 X1 长按",
            Self::X2 => "侧键 X2 单击",
            Self::X2Double => "侧键 X2 双击",
            Self::X2Hold => "侧键 X2 长按",
        }
    }
}

pub(crate) fn registration_message(name: &str, keys: &str, invalid: bool) -> String {
    let reason = if invalid {
        "快捷键格式无效"
    } else {
        "注册失败，可能已被占用"
    };
    format!("{name}（{keys}）{reason}")
}

pub struct Hotkeys {
    hwnd: HWND,
    registered: Vec<i32>,
    conflicts: Vec<String>,
}

impl Hotkeys {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            registered: Vec::new(),
            conflicts: Vec::new(),
        }
    }

    pub fn disable(&mut self) {
        for id in self.registered.drain(..) {
            unsafe {
                let _ = UnregisterHotKey(Some(self.hwnd), id);
            }
        }
        self.conflicts.clear();
    }

    pub fn sync(&mut self, enabled: bool, pause_only: bool, cfg: &Config) {
        self.disable();
        if enabled {
            for (idx, rule) in cfg
                .hotkeys
                .rules
                .iter()
                .enumerate()
                .filter(|(_, rule)| rule.valid && !rule.actions.is_empty())
            {
                if SideShortcut::parse(&rule.keys).is_some()
                    || (pause_only && !is_pause_command(&rule.actions))
                {
                    continue;
                }
                self.register(BASE_ID + idx as i32, &rule.name, &rule.keys);
            }
        }
    }

    fn register(&mut self, id: i32, name: &str, keys: &str) {
        let Ok(chord) = parse(keys) else {
            self.conflicts.push(registration_message(name, keys, true));
            return;
        };
        let res = unsafe {
            RegisterHotKey(
                Some(self.hwnd),
                id,
                HOT_KEY_MODIFIERS(chord.modifiers) | MOD_NOREPEAT,
                chord.key as u32,
            )
        };
        if res.is_ok() {
            self.registered.push(id);
        } else {
            self.conflicts.push(registration_message(name, keys, false));
        }
    }

    pub fn conflicts(&self) -> &[String] {
        &self.conflicts
    }

    #[cfg(test)]
    pub fn registered_count(&self) -> usize {
        self.registered.len()
    }

    pub fn handle(&self, id: i32, cfg: &Config) -> Option<(InvocationContext, Vec<Action>)> {
        if !self.registered.contains(&id) {
            return None;
        }
        let idx = usize::try_from(id.checked_sub(BASE_ID)?).ok()?;
        let rule = cfg.hotkeys.rules.get(idx)?;
        if !rule.valid || rule.actions.is_empty() {
            return None;
        }
        let ctx = InvocationContext::capture().ok()?;
        let is_pause = is_pause_command(&rule.actions);
        if !is_pause && !cfg.enabled_for(ModuleId::Hotkeys, &ctx.process_name) {
            return None;
        }
        Some((ctx, rule.actions.clone()))
    }
}

pub fn is_pause_command(actions: &[Action]) -> bool {
    match actions {
        [
            Action::Internal {
                command: Internal::PauseAll,
            },
        ] => true,
        [Action::Sequence { steps }] => is_pause_command(steps),
        _ => false,
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        self.disable();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HotkeyRule;

    #[test]
    fn disabled_or_invalid_hotkeys_do_not_register_and_report_conflicts() {
        let mut hk = Hotkeys::new(HWND::default());
        let mut cfg = Config::default();
        cfg.hotkeys.rules = vec![HotkeyRule {
            name: "坏热键".into(),
            keys: "InvalidKey+???".into(),
            valid: true,
            actions: vec![Action::Internal {
                command: Internal::OpenSettings,
            }],
        }];
        hk.sync(false, false, &cfg);
        assert_eq!(hk.registered_count(), 0);
        assert!(hk.conflicts().is_empty());

        hk.sync(true, false, &cfg);
        assert_eq!(hk.registered_count(), 0);
        assert_eq!(hk.conflicts().len(), 1);
        assert!(hk.conflicts()[0].contains("坏热键"));

        cfg.hotkeys.rules[0].actions.clear();
        hk.sync(true, false, &cfg);
        assert!(hk.conflicts().is_empty());
        assert_eq!(hk.registered_count(), 0);
        hk.disable();
        assert!(hk.conflicts().is_empty());
    }

    #[test]
    fn side_shortcuts_are_separate_from_keyboard_chords_and_gesture_triggers() -> anyhow::Result<()>
    {
        use crate::config::validate;
        use crate::gesture::trigger::{Button, Trigger};
        let mut cfg = Config::default();
        cfg.set_enabled(ModuleId::Hotkeys, true)?;
        cfg.set_enabled(ModuleId::MouseGesture, true)?;
        cfg.hotkeys.rules = SideShortcut::ALL
            .into_iter()
            .map(|key| HotkeyRule {
                name: key.label().into(),
                keys: key.key().into(),
                valid: true,
                actions: vec![Action::Internal {
                    command: Internal::OpenSettings,
                }],
            })
            .collect();
        validate(&cfg)?;
        let mut hotkeys = Hotkeys::new(HWND::default());
        hotkeys.sync(true, false, &cfg);
        assert_eq!(hotkeys.registered_count(), 0);
        assert!(hotkeys.conflicts().is_empty());
        cfg.hotkeys.rules.push(cfg.hotkeys.rules[0].clone());
        assert!(validate(&cfg).is_err());
        cfg.hotkeys.rules.last_mut().unwrap().valid = false;
        cfg.gesture.triggers.push(Trigger {
            button: Button::X1,
            ..Default::default()
        });
        assert!(validate(&cfg).is_err());
        cfg.gesture.triggers.last_mut().unwrap().modifiers = crate::gesture::trigger::ALT;
        validate(&cfg)
    }

    #[test]
    fn only_a_standalone_pause_can_interrupt_a_sequence() {
        let pause = Action::Internal {
            command: Internal::PauseAll,
        };
        assert!(is_pause_command(std::slice::from_ref(&pause)));
        assert!(is_pause_command(&[Action::Sequence {
            steps: vec![pause.clone()]
        }]));
        assert!(!is_pause_command(&[pause, Action::Delay { ms: 100 }]));
        assert!(!is_pause_command(&[]));
    }
}
