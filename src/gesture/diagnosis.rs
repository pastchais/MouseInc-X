use super::{Button, Route, bindings, resolver, trigger};
use crate::{
    config::Config,
    hotkeys::{SideShortcut, side::active_shortcut},
    modules::ModuleId,
    mouse_hook::{BeforeGesture, before_gesture},
};

#[derive(Debug, PartialEq, Eq)]
pub enum GestureRoute {
    Blocked(&'static str),
    Unbound,
    Empty,
    Active {
        group: Option<String>,
        wheel_only: bool,
    },
}

#[derive(Debug)]
pub struct Report {
    pub first: Option<BeforeGesture>,
    pub sides: Vec<(usize, SideShortcut)>,
    pub invalid_side: bool,
    pub gesture: GestureRoute,
}

pub fn inspect(cfg: &Config, app: &str, button: Button, modifiers: u8) -> Report {
    let mut sides = Vec::new();
    if modifiers == 0 && matches!(button, Button::X1 | Button::X2) {
        for (index, rule) in cfg.hotkeys.rules.iter().enumerate() {
            if let Some(key) = active_shortcut(rule)
                && key.button() == button
                && !sides.iter().any(|&(_, existing)| existing == key)
            {
                sides.push((index, key));
            }
        }
    }
    let first = before_gesture(
        || {
            button == Button::Right
                && modifiers & trigger::ALT != 0
                && cfg.window_enhance.alt_resize
                && cfg.enabled_for(ModuleId::WindowEnhance, app)
        },
        || !sides.is_empty() && cfg.enabled_for(ModuleId::Hotkeys, app),
    );
    let gesture = if let Some(reason) = resolver::blocked_reason(cfg, app) {
        GestureRoute::Blocked(reason)
    } else {
        let routes = trigger::routes(&cfg.gesture);
        let route = routes[button as usize]
            .get(usize::from(modifiers))
            .copied()
            .unwrap_or_default();
        match route {
            Route::Native => GestureRoute::Unbound,
            Route::Auto | Route::Group(_) => {
                let scope = if let Route::Group(index) = route {
                    Some(index)
                } else {
                    None
                };
                let active = bindings(cfg, app, scope);
                if active.takes(button) {
                    GestureRoute::Active {
                        group: scope.map(|index| cfg.gesture.app_groups[index - 1].name.clone()),
                        wheel_only: !active.can_draw,
                    }
                } else {
                    GestureRoute::Empty
                }
            }
        }
    };
    Report {
        first,
        invalid_side: sides
            .first()
            .is_some_and(|(_, key)| key.conflicts_with_gesture(cfg)),
        sides,
        gesture,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Action, HotkeyRule};

    fn config() -> anyhow::Result<Config> {
        let mut cfg = Config::default();
        for id in [
            ModuleId::MouseGesture,
            ModuleId::WindowEnhance,
            ModuleId::Hotkeys,
        ] {
            cfg.set_enabled(id, true)?;
        }
        cfg.window_enhance.alt_resize = true;
        cfg.gesture.triggers = vec![
            trigger::Trigger {
                modifiers: trigger::ALT,
                ..Default::default()
            },
            trigger::Trigger {
                button: Button::X1,
                ..Default::default()
            },
            trigger::Trigger {
                button: Button::X1,
                modifiers: trigger::CTRL,
                ..Default::default()
            },
        ];
        Ok(cfg)
    }

    #[test]
    fn resize_is_conditional_and_respects_per_application_policy() -> anyhow::Result<()> {
        let mut cfg = config()?;
        let report = inspect(&cfg, "a.exe", Button::Right, trigger::ALT);
        assert_eq!(report.first, Some(BeforeGesture::Window));
        assert!(matches!(report.gesture, GestureRoute::Active { .. }));
        cfg.app_profiles
            .entry("A.exe".into())
            .or_default()
            .modules
            .insert(ModuleId::WindowEnhance, false);
        assert_eq!(
            inspect(&cfg, "a.exe", Button::Right, trigger::ALT).first,
            None
        );
        cfg.gesture.excluded_apps.push("a.exe".into());
        assert_eq!(
            inspect(&cfg, "a.exe", Button::Right, trigger::ALT).gesture,
            GestureRoute::Blocked("已排除")
        );
        assert_eq!(
            inspect(&cfg, "b.exe", Button::Right, trigger::ALT).first,
            Some(BeforeGesture::Window)
        );
        Ok(())
    }

    #[test]
    fn any_active_side_binding_preempts_only_unmodified_gestures() -> anyhow::Result<()> {
        let mut cfg = config()?;
        cfg.hotkeys.rules = ["X1", "X1Double", "X1Hold"]
            .map(|key| HotkeyRule {
                keys: key.into(),
                name: key.into(),
                valid: true,
                actions: vec![Action::SendKeys {
                    keys: "Ctrl+W".into(),
                }],
            })
            .to_vec();
        let report = inspect(&cfg, "edit.exe", Button::X1, 0);
        assert_eq!(report.first, Some(BeforeGesture::Side));
        assert_eq!(report.sides.len(), 3);
        assert!(report.invalid_side);
        cfg.hotkeys.rules[0].valid = false;
        cfg.hotkeys.rules[1].actions.clear();
        let held = inspect(&cfg, "edit.exe", Button::X1, 0);
        assert_eq!(held.sides, [(2, SideShortcut::X1Hold)]);
        assert_eq!(held.first, Some(BeforeGesture::Side));
        assert_eq!(
            inspect(&cfg, "edit.exe", Button::X1, trigger::CTRL).first,
            None
        );
        cfg.hotkeys.excluded_apps.push("EDIT.exe".into());
        assert_eq!(inspect(&cfg, "edit.exe", Button::X1, 0).first, None);
        cfg.gesture.templates.clear();
        assert!(!inspect(&cfg, "edit.exe", Button::X1, trigger::CTRL).invalid_side);
        assert_eq!(
            inspect(&cfg, "edit.exe", Button::X1, 0).gesture,
            GestureRoute::Empty
        );
        assert_eq!(
            inspect(&cfg, "edit.exe", Button::X2, 0).gesture,
            GestureRoute::Unbound
        );
        Ok(())
    }
}
