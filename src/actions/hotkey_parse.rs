use anyhow::{Result, bail, ensure};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chord {
    pub modifiers: u32,
    pub key: u16,
}

impl Chord {
    pub fn modifier_keys(self) -> impl Iterator<Item = u16> {
        [(1, 0x12), (2, 0x11), (4, 0x10), (8, 0x5b)]
            .into_iter()
            .filter_map(move |(mask, vk)| (self.modifiers & mask != 0).then_some(vk))
    }
}

pub fn parse(text: &str) -> Result<Chord> {
    let mut parts = text.split('+').map(|p| p.trim().to_ascii_uppercase());
    let last = parts.next_back().unwrap_or_default();
    let mut modifiers = 0;
    for part in parts {
        let bit = match part.as_str() {
            "ALT" => 1,
            "CTRL" | "CONTROL" => 2,
            "SHIFT" => 4,
            "WIN" => 8,
            _ => bail!("无效修饰键 {text}"),
        };
        ensure!(modifiers & bit == 0, "重复修饰键 {text}");
        modifiers |= bit;
    }
    let key = match last.as_str() {
        "SPACE" => 32,
        "TAB" => 9,
        "ENTER" => 13,
        "ESC" | "ESCAPE" => 27,
        "BACKSPACE" => 8,
        "DELETE" | "DEL" => 46,
        "INSERT" | "INS" => 45,
        "BACK" | "BROWSERBACK" => 166,
        "FORWARD" | "BROWSERFORWARD" => 167,
        "PRTSC" | "PRINTSCREEN" => 44,
        "LEFT" => 37,
        "UP" => 38,
        "RIGHT" => 39,
        "DOWN" => 40,
        "HOME" => 36,
        "END" => 35,
        "PAGEUP" | "PGUP" => 33,
        "PAGEDOWN" | "PGDN" => 34,
        "WIN" => 91,
        "VOLUMEMUTE" => 173,
        "VOLUMEDOWN" => 174,
        "VOLUMEUP" => 175,
        "MEDIANEXTTRACK" => 176,
        "MEDIAPREVTRACK" => 177,
        "MEDIAPLAYPAUSE" => 179,
        s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => s.as_bytes()[0] as u16,
        s if s.starts_with('F') => {
            let n = s[1..].parse::<u16>()?;
            ensure!((1..=24).contains(&n), "无效功能键 {s}");
            111 + n
        }
        _ => bail!("无效快捷键 {text}"),
    };
    Ok(Chord { modifiers, key })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hotkeys() {
        for (s, m, k) in [
            ("Alt+Space", 1, 32),
            ("Ctrl+Shift+T", 6, 84),
            ("Win+Shift+S", 12, 83),
            ("Alt+F4", 1, 115),
            ("VolumeMute", 0, 173),
            ("MediaPlayPause", 0, 179),
        ] {
            assert_eq!(
                parse(s).unwrap(),
                Chord {
                    modifiers: m,
                    key: k
                }
            );
        }
    }
    #[test]
    fn invalid() {
        for s in ["", "F25", "Alt+", "Ctrl+ctrl+K", "Alt+Z+X", "Ctrl++A"] {
            assert!(parse(s).is_err());
        }
    }
    #[test]
    fn legacy_key_aliases() {
        for (alias, key) in [
            ("PGUP", 33),
            ("PAGEUP", 33),
            ("PGDN", 34),
            ("PAGEDOWN", 34),
            ("DEL", 46),
            ("DELETE", 46),
            ("INS", 45),
            ("INSERT", 45),
            ("BACK", 166),
            ("BROWSERBACK", 166),
            ("FORWARD", 167),
            ("BROWSERFORWARD", 167),
            ("PRTSC", 44),
            ("PRINTSCREEN", 44),
            ("WIN", 91),
        ] {
            assert_eq!(parse(alias).unwrap().key, key, "{alias}");
        }
    }
}
