use super::hotkey_parse::parse;
use crate::pointer::down;
use anyhow::{Result, ensure};
use windows::Win32::{
    Foundation::HWND,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::GetForegroundWindow},
};

fn key(vk: u16, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS::default();
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if matches!(vk,33..=40|44..=46|91|92|163|165..=167|173..=179) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
fn release_modifiers() -> Vec<INPUT> {
    let mut events = Vec::new();
    for (generic, left, right) in [(18, 164, 165), (17, 162, 163), (16, 160, 161), (0, 91, 92)] {
        let count = events.len();
        for vk in [left, right] {
            if down(vk) {
                events.push(key(vk, true));
            }
        }
        if generic != 0 && events.len() == count && down(generic) {
            events.push(key(generic, true));
        }
    }
    events
}
fn send(target: HWND, events: &[INPUT]) -> Result<()> {
    ensure!(
        !target.is_invalid() && unsafe { GetForegroundWindow() } == target,
        "前台窗口已变化，取消发送"
    );
    let sent = unsafe { SendInput(events, size_of::<INPUT>() as i32) };
    ensure!(
        sent as usize == events.len(),
        "SendInput 仅发送 {sent}/{}，请检查目标权限",
        events.len()
    );
    Ok(())
}
pub(super) fn media_key(vk: u16, repeat: usize) -> Result<()> {
    let mut events = release_modifiers();
    for _ in 0..repeat {
        events.extend([key(vk, false), key(vk, true)]);
    }
    let sent = unsafe { SendInput(&events, size_of::<INPUT>() as i32) };
    ensure!(sent as usize == events.len(), "发送系统音量按键失败");
    Ok(())
}

pub fn chord(target: HWND, text: &str) -> Result<()> {
    let chord = parse(text)?;
    let mut events = release_modifiers();
    let mods: Vec<_> = chord.modifier_keys().collect();
    events.extend(mods.iter().map(|&vk| key(vk, false)));
    events.extend([key(chord.key, false), key(chord.key, true)]);
    events.extend(mods.iter().rev().map(|&vk| key(vk, true)));
    send(target, &events)
}
pub fn unicode(target: HWND, text: &str) -> Result<()> {
    let mut events = release_modifiers();
    for unit in text.encode_utf16() {
        for flags in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
            events.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wScan: unit,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            });
        }
    }
    if !events.is_empty() {
        send(target, &events)?;
    }
    Ok(())
}
