use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const REPEAT_GAP: Duration = Duration::from_millis(450);
const CTRL: u8 = 1;
const SHIFT: u8 = 2;
const ALT: u8 = 4;
const WIN: u8 = 8;
const RIGHT_ALT: u8 = 1 << 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Shortcut {
    Save,
    Undo,
    Redo,
    Find,
    Copy,
    Cut,
    Paste,
    SelectAll,
}

impl Shortcut {
    pub const ALL: [Self; 8] = [
        Self::Save,
        Self::Undo,
        Self::Redo,
        Self::Find,
        Self::Copy,
        Self::Cut,
        Self::Paste,
        Self::SelectAll,
    ];

    pub fn keys(self) -> &'static str {
        match self {
            Self::Save => "Ctrl + S",
            Self::Undo => "Ctrl + Z",
            Self::Redo => "Ctrl + Y",
            Self::Find => "Ctrl + F",
            Self::Copy => "Ctrl + C",
            Self::Cut => "Ctrl + X",
            Self::Paste => "Ctrl + V",
            Self::SelectAll => "Ctrl + A",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Save => "保存",
            Self::Undo => "撤销",
            Self::Redo => "重做",
            Self::Find => "查找",
            Self::Copy => "复制",
            Self::Cut => "剪切",
            Self::Paste => "粘贴",
            Self::SelectAll => "全选",
        }
    }

    fn vk(self) -> VIRTUAL_KEY {
        match self {
            Self::Save => VK_S,
            Self::Undo => VK_Z,
            Self::Redo => VK_Y,
            Self::Find => VK_F,
            Self::Copy => VK_C,
            Self::Cut => VK_X,
            Self::Paste => VK_V,
            Self::SelectAll => VK_A,
        }
    }

    pub fn configured(keys: &str) -> Option<Self> {
        let chord = crate::actions::hotkey_parse::parse(keys).ok()?;
        Self::ALL
            .into_iter()
            .find(|s| chord.modifiers == MOD_CONTROL.0 && s.vk().0 == chord.key)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyboardScope {
    Demo,
    #[default]
    Custom,
}

#[derive(Clone, Copy)]
pub(super) struct Filter {
    scope: KeyboardScope,
    selected: [bool; 8],
}

impl Filter {
    pub fn for_config(cfg: &crate::config::Config) -> Self {
        let scope = if cfg.recording_privacy.is_some() {
            KeyboardScope::Custom
        } else {
            cfg.live_echo.scope
        };
        Self::new(scope, &cfg.demo_shortcuts)
    }

    pub fn new(scope: KeyboardScope, selected: &BTreeSet<Shortcut>) -> Self {
        Self {
            scope,
            selected: Shortcut::ALL.map(|shortcut| selected.contains(&shortcut)),
        }
    }

    pub fn enabled(self) -> bool {
        self.scope == KeyboardScope::Demo || self.selected.into_iter().any(|selected| selected)
    }

    fn allows(self, key: VIRTUAL_KEY, mods: u8, candidates: bool) -> bool {
        if candidates {
            return false;
        }
        if self.scope == KeyboardScope::Custom {
            return mods == CTRL
                && Shortcut::ALL
                    .into_iter()
                    .zip(self.selected)
                    .any(|(shortcut, selected)| selected && key == shortcut.vk());
        }
        if mods & (CTRL | ALT | WIN) != 0 || (VK_F1.0..=VK_F12.0).contains(&key.0) {
            return true;
        }
        matches!(
            key,
            VK_LEFT
                | VK_UP
                | VK_RIGHT
                | VK_DOWN
                | VK_TAB
                | VK_RETURN
                | VK_ESCAPE
                | VK_HOME
                | VK_END
                | VK_PRIOR
                | VK_NEXT
                | VK_INSERT
                | VK_DELETE
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Label {
    Named(&'static str),
    Letter(char),
    Function(u16),
}

impl Label {
    pub fn text(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Named(name) => name.into(),
            Self::Letter(ch) => ch.to_string().into(),
            Self::Function(n) => format!("F{n}").into(),
        }
    }
}

fn key_label(key: VIRTUAL_KEY) -> Option<Label> {
    let label = match key {
        VK_LEFT => "←",
        VK_UP => "↑",
        VK_RIGHT => "→",
        VK_DOWN => "↓",
        VK_TAB => "Tab",
        VK_RETURN => "Enter",
        VK_ESCAPE => "Esc",
        VK_HOME => "Home",
        VK_END => "End",
        VK_PRIOR => "PgUp",
        VK_NEXT => "PgDn",
        VK_INSERT => "Ins",
        VK_DELETE => "Del",
        VK_BACK => "Backspace",
        VK_SPACE => "Space",
        VK_OEM_1 => ";",
        VK_OEM_PLUS => "=",
        VK_OEM_COMMA => ",",
        VK_OEM_MINUS => "−",
        VK_OEM_PERIOD => ".",
        VK_OEM_2 => "/",
        VK_OEM_3 => "`",
        VK_OEM_4 => "[",
        VK_OEM_5 => "\\",
        VK_OEM_6 => "]",
        VK_OEM_7 => "'",
        VIRTUAL_KEY(code @ (0x30..=0x39 | 0x41..=0x5a)) => {
            return Some(Label::Letter(char::from(code as u8)));
        }
        VIRTUAL_KEY(code) if (VK_F1.0..=VK_F12.0).contains(&code) => {
            return Some(Label::Function(code - VK_F1.0 + 1));
        }
        _ => return None,
    };
    Some(Label::Named(label))
}

pub(super) fn modifier_labels(mask: u8) -> impl Iterator<Item = (u8, &'static str)> {
    [(CTRL, "Ctrl"), (SHIFT, "Shift"), (ALT, "Alt"), (WIN, "Win")]
        .into_iter()
        .filter(move |(flag, _)| mask & flag != 0)
}

fn physical_modifier(key: VIRTUAL_KEY) -> Option<u8> {
    let bit = match key {
        VK_CONTROL | VK_LCONTROL => 0,
        VK_RCONTROL => 1,
        VK_SHIFT | VK_LSHIFT => 2,
        VK_RSHIFT => 3,
        VK_MENU | VK_LMENU => 4,
        VK_RMENU => 5,
        VK_LWIN => 6,
        VK_RWIN => 7,
        _ => return None,
    };
    Some(1 << bit)
}

#[derive(Clone, Copy)]
pub(super) struct Chord {
    key: VIRTUAL_KEY,
    pub label: Label,
    pub modifiers: u8,
    pub pressed: u8,
    pub count: u8,
    pub key_up: Option<Instant>,
    pub modifier_up: [Option<Instant>; 4],
    pub finished: Option<Instant>,
}

impl Chord {
    pub fn matches_hotkey(self, vk: u16, modifiers: u32) -> bool {
        if self.key.0 != vk {
            return false;
        }
        let expected = [
            (CTRL, MOD_CONTROL),
            (SHIFT, MOD_SHIFT),
            (ALT, MOD_ALT),
            (WIN, MOD_WIN),
        ]
        .into_iter()
        .filter(|(flag, _)| self.modifiers & flag != 0)
        .fold(0, |mask, (_, flag)| mask | flag.0);
        expected == modifiers
    }

    #[cfg(feature = "settings-ui")]
    pub fn sample() -> Self {
        Self {
            key: VK_P,
            label: Label::Letter('P'),
            modifiers: CTRL | SHIFT,
            pressed: CTRL | SHIFT,
            count: 1,
            key_up: None,
            modifier_up: [None; 4],
            finished: None,
        }
    }

    fn finish_if_released(&mut self, now: Instant) {
        if self.key_up.is_some() && self.pressed == 0 {
            self.finished.get_or_insert(now);
        }
    }
}

#[derive(Default)]
pub(super) struct Keys {
    modifiers: u8,
    pub current: Option<Chord>,
}

impl Keys {
    pub fn seed_modifiers(&mut self, mut down: impl FnMut(VIRTUAL_KEY) -> bool) {
        self.modifiers = [
            VK_LCONTROL,
            VK_RCONTROL,
            VK_LSHIFT,
            VK_RSHIFT,
            VK_LMENU,
            VK_RMENU,
            VK_LWIN,
            VK_RWIN,
        ]
        .into_iter()
        .filter(|&key| down(key))
        .filter_map(physical_modifier)
        .fold(0, |mask, bit| mask | bit);
    }

    pub fn modifier_mask(&self) -> u8 {
        let mask = self.modifiers;
        (u8::from(mask & 0x03 != 0) * CTRL)
            | (u8::from(mask & 0x0c != 0) * SHIFT)
            | (u8::from(mask & 0x30 != 0) * ALT)
            | (u8::from(mask & 0xc0 != 0) * WIN)
    }

    pub fn event(
        &mut self,
        key: VIRTUAL_KEY,
        down: bool,
        repeat: bool,
        candidates: bool,
        filter: Option<Filter>,
        now: Instant,
    ) -> bool {
        if let Some(bit) = physical_modifier(key) {
            if down {
                self.modifiers |= bit;
            } else {
                self.modifiers &= !bit;
            }
            let current = self.modifier_mask();
            let Some(chord) = self.current.as_mut() else {
                return false;
            };
            let released = chord.pressed & !current;
            if released == 0 {
                return false;
            }
            chord.pressed &= !released;
            for (flag, _) in modifier_labels(released) {
                chord.modifier_up[flag.trailing_zeros() as usize] = Some(now);
            }
            chord.finish_if_released(now);
            return true;
        }
        if !down {
            if let Some(chord) = self.current.as_mut()
                && chord.key_up.is_none()
                && chord.key == key
            {
                chord.key_up = Some(now);
                chord.finish_if_released(now);
                return true;
            }
            return false;
        }
        if repeat
            || self
                .current
                .is_some_and(|chord| chord.key_up.is_none() && chord.key == key)
        {
            return false;
        }
        let modifiers = self.modifier_mask();
        let label = filter
            .filter(|filter| {
                self.modifiers & RIGHT_ALT == 0 && filter.allows(key, modifiers, candidates)
            })
            .and_then(|_| key_label(key));
        let Some(label) = label else {
            return self.current.take().is_some();
        };
        let count = self
            .current
            .filter(|chord| {
                chord.key == key
                    && chord.modifiers == modifiers
                    && chord
                        .key_up
                        .is_some_and(|up| now.saturating_duration_since(up) <= REPEAT_GAP)
            })
            .map_or(1, |chord| (chord.count + 1).min(99));
        self.current = Some(Chord {
            key,
            label,
            modifiers,
            pressed: modifiers,
            count,
            key_up: None,
            modifier_up: [None; 4],
            finished: None,
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_privacy_restricts_demo_to_allowed_shortcuts() {
        let mut cfg = crate::config::Config::default();
        cfg.live_echo.scope = KeyboardScope::Demo;
        cfg.recording_privacy = Some(Default::default());
        assert!(!Filter::for_config(&cfg).enabled());
        cfg.demo_shortcuts.insert(Shortcut::Save);
        let filter = Filter::for_config(&cfg);
        assert!(filter.allows(VK_S, CTRL, false));
        assert!(!filter.allows(VK_S, CTRL, true));
        assert!(!filter.allows(VK_V, CTRL, false));
        assert!(!filter.allows(VK_A, 0, false));
        assert!(!filter.allows(VK_F1, 0, false));
        cfg.recording_privacy = None;
        assert!(Filter::for_config(&cfg).allows(VK_F1, 0, false));
    }

    #[test]
    fn filters_ordinary_text_and_preserves_the_custom_schema() {
        let custom = Filter::new(KeyboardScope::Custom, &BTreeSet::from([Shortcut::Save]));
        let demo = Filter::new(KeyboardScope::Demo, &BTreeSet::new());
        for command in Shortcut::ALL {
            assert_eq!(Shortcut::configured(command.keys()), Some(command));
            assert_eq!(
                custom.allows(command.vk(), CTRL, false),
                command == Shortcut::Save
            );
            assert!(!demo.allows(command.vk(), SHIFT, false));
        }
        assert!(!custom.allows(VK_S, CTRL | SHIFT, false));
        assert!(!custom.allows(VK_S, CTRL, true));
        assert!(!demo.allows(VK_F1, 0, true));
        assert!(!demo.allows(VK_S, CTRL, true));
        for key in [
            VK_RETURN, VK_TAB, VK_ESCAPE, VK_LEFT, VK_UP, VK_RIGHT, VK_DOWN,
        ] {
            assert!(demo.allows(key, 0, false));
            assert!(!demo.allows(key, 0, true));
        }
    }

    #[test]
    fn seeded_control_participates_in_first_chord_and_releases_normally() {
        let filter = Some(Filter::new(
            KeyboardScope::Custom,
            &BTreeSet::from([Shortcut::Paste]),
        ));
        let mut keys = Keys::default();
        let now = Instant::now();
        keys.event(VK_LSHIFT, true, false, false, filter, now);
        keys.seed_modifiers(|key| key == VK_RCONTROL);
        assert!(keys.event(VK_V, true, false, false, filter, now));
        assert_eq!(keys.current.unwrap().pressed, CTRL);
        keys.event(VK_V, false, false, false, filter, now);
        assert!(keys.event(VK_RCONTROL, false, false, false, filter, now));
        assert_eq!(keys.current.unwrap().finished, Some(now));
    }

    #[test]
    fn seeded_right_alt_still_suppresses_altgr_typing() {
        let mut keys = Keys::default();
        let filter = Some(Filter::new(KeyboardScope::Demo, &BTreeSet::new()));
        keys.seed_modifiers(|key| matches!(key, VK_LCONTROL | VK_RMENU));
        assert!(!keys.event(VK_E, true, false, false, filter, Instant::now()));
        assert!(keys.current.is_none());
    }

    #[test]
    fn modifier_stays_pressed_between_chords() {
        let mut keys = Keys::default();
        let filter = Some(Filter::new(KeyboardScope::Demo, &BTreeSet::new()));
        let now = Instant::now();
        for (key, down) in [(VK_LCONTROL, true), (VK_C, true), (VK_C, false)] {
            keys.event(key, down, false, false, filter, now);
        }
        assert_eq!(keys.current.unwrap().pressed, CTRL);
        assert!(keys.current.unwrap().finished.is_none());
        keys.event(VK_V, true, false, false, filter, now);
        assert_eq!(keys.current.unwrap().label, Label::Letter('V'));
        keys.event(VK_LCONTROL, false, false, false, filter, now);
        keys.event(VK_V, false, false, false, filter, now);
        assert_eq!(keys.current.unwrap().finished, Some(now));
    }

    #[test]
    fn actual_represses_increment_count_and_auto_repeat_does_not() {
        let mut keys = Keys::default();
        let filter = Some(Filter::new(KeyboardScope::Demo, &BTreeSet::new()));
        let now = Instant::now();
        assert!(keys.event(VK_RIGHT, true, false, false, filter, now));
        assert!(!keys.event(VK_RIGHT, true, true, false, filter, now));
        assert_eq!(keys.current.unwrap().count, 1);
        for count in [2, 3] {
            keys.event(VK_RIGHT, false, false, false, filter, now);
            keys.event(VK_RIGHT, true, false, false, filter, now);
            assert_eq!(keys.current.unwrap().count, count);
        }
    }
}
