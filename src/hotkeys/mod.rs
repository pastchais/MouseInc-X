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
    registered: Vec<(i32, usize)>,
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
        for (id, _) in self.registered.drain(..) {
            unsafe {
                let _ = UnregisterHotKey(Some(self.hwnd), id);
            }
        }
        self.conflicts.clear();
    }

    pub fn sync(&mut self, enabled: bool, cfg: &Config) {
        self.disable();
        if !enabled {
            return;
        }
        for (idx, rule) in cfg.hotkeys.rules.iter().enumerate() {
            if !rule.valid {
                continue;
            }
            let Ok(chord) = parse(&rule.keys) else {
                self.conflicts
                    .push(format!("{}（{}）：快捷键格式无效", rule.name, rule.keys));
                continue;
            };
            let id = BASE_ID + idx as i32;
            let res = unsafe {
                RegisterHotKey(
                    Some(self.hwnd),
                    id,
                    HOT_KEY_MODIFIERS(chord.modifiers) | MOD_NOREPEAT,
                    chord.key as u32,
                )
            };
            if res.is_ok() {
                self.registered.push((id, idx));
            } else {
                self.conflicts.push(format!(
                    "{}（{}）注册失败，可能已被占用",
                    rule.name, rule.keys
                ));
            }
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
        let &(_, idx) = self.registered.iter().find(|&&(reg_id, _)| reg_id == id)?;
        let rule = cfg.hotkeys.rules.get(idx)?;
        if !rule.valid || rule.actions.is_empty() {
            return None;
        }
        let ctx = InvocationContext::capture().ok()?;
        let is_pause = rule.actions.iter().any(|a| {
            matches!(
                a,
                Action::Internal {
                    command: Internal::PauseAll
                }
            )
        });
        if !is_pause {
            if !ctx.process_name.is_empty()
                && (!cfg.enabled_for(ModuleId::Hotkeys, &ctx.process_name)
                    || cfg
                        .hotkeys
                        .excluded_apps
                        .iter()
                        .any(|a| a.eq_ignore_ascii_case(&ctx.process_name)))
            {
                return None;
            }
            if cfg.hotkeys.pause_in_fullscreen && context::fullscreen(ctx.target_hwnd) {
                return None;
            }
        }
        Some((ctx, rule.actions.clone()))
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
            actions: vec![],
        }];
        hk.sync(false, &cfg);
        assert_eq!(hk.registered_count(), 0);
        assert!(hk.conflicts().is_empty());

        hk.sync(true, &cfg);
        assert_eq!(hk.registered_count(), 0);
        assert_eq!(hk.conflicts().len(), 1);
        assert!(hk.conflicts()[0].contains("坏热键"));

        hk.disable();
        assert!(hk.conflicts().is_empty());
    }
}
