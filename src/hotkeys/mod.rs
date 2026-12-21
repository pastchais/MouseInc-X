use crate::{
    actions::hotkey_parse::parse,
    config::{Action, Config, Internal},
    modules::{
        ModuleId,
        context::{self, InvocationContext},
    },
};
use windows::Win32::{
    Foundation::HWND,
    UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    },
};

pub const BASE_ID: i32 = 0x5100;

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
                .filter(|(_, r)| r.valid)
            {
                if pause_only && !rule_contains_pause_all(rule) {
                    continue;
                }
                self.register(BASE_ID + idx as i32, &rule.name, &rule.keys);
            }
        }
    }

    fn register(&mut self, id: i32, name: &str, keys: &str) {
        let Ok(chord) = parse(keys) else {
            self.conflicts
                .push(format!("{name}（{keys}）快捷键格式无效"));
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
            self.conflicts
                .push(format!("{name}（{keys}）注册失败，可能已被占用"));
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
        let is_pause = rule_contains_pause_all(rule);
        if !is_pause {
            if !cfg
                .module_policy(ModuleId::Hotkeys, &ctx.process_name)
                .effective
            {
                return None;
            }
            if cfg.fullscreen_pause.enabled
                && context::fullscreen_matches(ctx.target_hwnd, &cfg.fullscreen_pause.excluded_apps)
            {
                return None;
            }
        }
        Some((ctx, rule.actions.clone()))
    }
}

pub fn actions_contain_pause_all(actions: &[Action]) -> bool {
    actions.iter().any(|a| match a {
        Action::Internal {
            command: Internal::PauseAll,
        } => true,
        Action::Sequence { steps } => actions_contain_pause_all(steps),
        _ => false,
    })
}

fn rule_contains_pause_all(rule: &crate::config::HotkeyRule) -> bool {
    actions_contain_pause_all(&rule.actions)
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
            actions: vec![],
        }];
        hk.sync(false, false, &cfg);
        assert_eq!(hk.registered_count(), 0);
        assert!(hk.conflicts().is_empty());

        hk.sync(true, false, &cfg);
        assert_eq!(hk.registered_count(), 0);
        assert_eq!(hk.conflicts().len(), 1);
        assert!(hk.conflicts()[0].contains("坏热键"));

        hk.disable();
        assert!(hk.conflicts().is_empty());
    }
}
