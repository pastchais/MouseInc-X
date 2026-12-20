use super::{Canvas, Chord, Filter, Fonts, TICK, Wait, animations_enabled};
use crate::{config::Config, presentation::shortcuts::Keys, theme::BrandPalette};
use anyhow::Result;
use gpui_kit::{Keystroke, Modifiers};
use std::time::{Duration, Instant};
use windows::Win32::{Foundation::RECT, UI::Input::KeyboardAndMouse::*};

#[derive(Default)]
pub(crate) struct Trial {
    keys: Keys,
    fonts: Fonts,
}

pub(crate) struct Rendered {
    pub pixels: tiny_skia::Pixmap,
    pub opacity: f32,
    pub next: Option<Duration>,
}

impl Trial {
    pub fn clear(&mut self) {
        self.keys = Keys::default();
    }

    pub fn modifiers(&mut self, modifiers: &Modifiers, now: Instant) -> bool {
        let mut changed = false;
        for (key, down) in [
            (VK_LCONTROL, modifiers.control),
            (VK_LSHIFT, modifiers.shift),
            (VK_LMENU, modifiers.alt),
            (VK_LWIN, modifiers.platform),
        ] {
            changed |= self.keys.event(key, down, false, false, None, now);
        }
        changed
    }

    pub fn key(&mut self, cfg: &Config, stroke: &Keystroke, down: bool, repeat: bool) -> bool {
        let now = Instant::now();
        let changed = self.modifiers(&stroke.modifiers, now);
        // The preview never uses key_char, which can contain composed text.
        let Some(vk) = key_code(&stroke.key) else {
            return changed;
        };
        let filter = Filter::new(cfg.live_echo.scope, &cfg.demo_shortcuts);
        self.keys.event(vk, down, repeat, false, Some(filter), now) || changed
    }

    pub fn render(&mut self, cfg: &Config, sample: bool, scale: f32) -> Result<Option<Rendered>> {
        let opts = &cfg.live_echo;
        let now = Instant::now();
        let motion = animations_enabled(opts);
        let mut wait = Wait::default();
        let chord = if sample {
            Chord::sample()
        } else if let Some(chord) = self.keys.current {
            chord
        } else {
            return Ok(None);
        };
        let Some(alpha) = wait.keys(now, chord, motion, opts) else {
            self.keys.current = None;
            return Ok(None);
        };
        let rect = RECT {
            right: (440.0 * scale).round() as i32,
            bottom: (82.0 * scale).round() as i32,
            ..Default::default()
        };
        let canvas = Canvas::for_area(rect, scale, opts, BrandPalette::radial(cfg))?;
        let frame = canvas.keys(
            self.fonts.get(opts.font)?,
            chord,
            opts.position,
            motion,
            now,
        )?;
        let next = wait
            .0
            .filter(|&delay| chord.finished.is_some() || delay <= TICK);
        Ok(Some(Rendered {
            pixels: frame.pixels,
            opacity: f32::from(alpha) / 255.0,
            next,
        }))
    }
}

fn key_code(name: &str) -> Option<VIRTUAL_KEY> {
    match name {
        ";" => Some(VK_OEM_1),
        "=" | "+" => Some(VK_OEM_PLUS),
        "," => Some(VK_OEM_COMMA),
        "-" => Some(VK_OEM_MINUS),
        "." => Some(VK_OEM_PERIOD),
        "/" => Some(VK_OEM_2),
        "`" => Some(VK_OEM_3),
        "[" => Some(VK_OEM_4),
        "\\" => Some(VK_OEM_5),
        "]" => Some(VK_OEM_6),
        "'" => Some(VK_OEM_7),
        _ if name.is_ascii() && !name.contains('+') => crate::actions::hotkey_parse::parse(name)
            .ok()
            .map(|chord| VIRTUAL_KEY(chord.key)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::echo::KeyboardScope;

    #[test]
    fn local_trial_filters_text_and_releases_each_key() {
        let mut cfg = Config::default();
        cfg.live_echo.scope = KeyboardScope::Demo;
        let mut trial = Trial::default();
        let mut key = Keystroke {
            key: "v".into(),
            ..Default::default()
        };
        assert!(!trial.key(&cfg, &key, true, false));
        assert!(trial.keys.current.is_none());
        key.modifiers.control = true;
        assert!(trial.key(&cfg, &key, true, false));
        assert!(trial.key(&cfg, &key, false, false));
        assert!(trial.keys.current.unwrap().finished.is_none());
        assert!(trial.modifiers(&Modifiers::default(), Instant::now()));
        assert!(trial.keys.current.unwrap().finished.is_some());
        trial.clear();
        assert!(trial.keys.current.is_none());
        assert_eq!(trial.keys.modifier_mask(), 0);
        assert!(key_code("中文").is_none());
    }
}
