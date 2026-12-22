use crate::{config::GestureConfig, pointer};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use windows::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Button {
    #[default]
    Right,
    Middle,
    X1,
    X2,
}

impl Button {
    pub(crate) fn event(msg: u32, mouse_data: u32) -> Option<Self> {
        match msg {
            WM_RBUTTONDOWN | WM_RBUTTONUP => Some(Self::Right),
            WM_MBUTTONDOWN | WM_MBUTTONUP => Some(Self::Middle),
            WM_XBUTTONDOWN | WM_XBUTTONUP => match (mouse_data >> 16) as u16 {
                XBUTTON1 => Some(Self::X1),
                XBUTTON2 => Some(Self::X2),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn click(self) -> [INPUT; 2] {
        let (down, up, data) = match self {
            Self::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
            Self::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
            Self::X1 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON1),
            Self::X2 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON2),
        };
        [down, up].map(|flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: flags,
                    mouseData: u32::from(data),
                    ..Default::default()
                },
            },
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Trigger {
    pub enabled: bool,
    pub button: Button,
    pub modifiers: u8,
    pub group: Option<String>,
}

impl Default for Trigger {
    fn default() -> Self {
        Self {
            enabled: true,
            button: Button::Right,
            modifiers: 0,
            group: None,
        }
    }
}

pub const CTRL: u8 = 1;
pub const SHIFT: u8 = 2;
pub const ALT: u8 = 4;
pub const WIN: u8 = 8;

pub(crate) fn modifiers() -> u8 {
    let mut mask = 0;
    for (key, flag) in [(VK_CONTROL, CTRL), (VK_SHIFT, SHIFT), (VK_MENU, ALT)] {
        if pointer::down(key.0) {
            mask |= flag;
        }
    }
    if pointer::down(VK_LWIN.0) || pointer::down(VK_RWIN.0) {
        mask |= WIN;
    }
    mask
}

impl GestureConfig {
    pub fn validate_triggers(&self) -> Result<()> {
        let mut used = BTreeSet::new();
        for trigger in &self.triggers {
            ensure!(trigger.modifiers <= 15, "手势修饰键组合无效");
            ensure!(
                used.insert((trigger.button, trigger.modifiers)),
                "同一手势按键组合只能配置一次"
            );
            if let Some(name) = &trigger.group {
                let count = self.app_groups.iter().filter(|g| g.name == *name).count();
                ensure!(count == 1, "手势组「{name}」不存在或名称重复");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Route {
    #[default]
    Native,
    Auto,
    Group(usize),
}

pub(super) fn routes(cfg: &GestureConfig) -> [[Route; 16]; 4] {
    let mut out = [[Route::Native; 16]; 4];
    for trigger in &cfg.triggers {
        if !trigger.enabled || trigger.modifiers > 15 {
            continue;
        }
        let route = match &trigger.group {
            Some(name) => cfg
                .app_groups
                .iter()
                .position(|group| &group.name == name)
                .map_or(Route::Native, |i| Route::Group(i + 1)),
            None => Route::Auto,
        };
        out[trigger.button as usize][trigger.modifiers as usize] = route;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_right_trigger_matches_plain_right_only_and_explicit_combos_work() -> Result<()> {
        let mut cfg: GestureConfig = serde_json::from_str("{}")?;
        let default_routes = routes(&cfg);
        assert_eq!(default_routes[Button::Right as usize][0], Route::Auto);
        for (mask, route) in default_routes[Button::Right as usize]
            .iter()
            .enumerate()
            .skip(1)
        {
            assert_eq!(
                *route,
                Route::Native,
                "mask {mask} must not be implicitly captured"
            );
        }
        assert_eq!(default_routes[Button::Middle as usize], [Route::Native; 16]);
        cfg.triggers.push(Trigger {
            enabled: true,
            modifiers: CTRL,
            ..Default::default()
        });
        cfg.triggers.push(Trigger {
            button: Button::X2,
            modifiers: CTRL | SHIFT,
            ..Default::default()
        });
        cfg.validate_triggers()?;
        let now = routes(&cfg);
        assert_eq!(now[Button::Right as usize][0], Route::Auto);
        assert_eq!(now[Button::Right as usize][CTRL as usize], Route::Auto);
        assert_eq!(now[Button::Right as usize][SHIFT as usize], Route::Native);
        assert_eq!(now[Button::Right as usize][ALT as usize], Route::Native);
        assert_eq!(now[Button::X2 as usize][CTRL as usize], Route::Native);
        assert_eq!(
            now[Button::X2 as usize][(CTRL | SHIFT) as usize],
            Route::Auto
        );
        cfg.triggers.push(Trigger::default());
        assert!(cfg.validate_triggers().is_err());
        Ok(())
    }
}
