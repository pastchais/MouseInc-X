pub mod background;
pub mod hotkey_parse;
mod input_sim;
pub mod launcher;
mod run_command;
pub mod selection;
pub mod volume;
pub(crate) mod window_ops;
use crate::{
    config::*,
    modules::{
        ModuleId,
        context::{self, InvocationContext},
    },
};
use anyhow::Result;
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{GetForegroundWindow, IsWindow},
};

/// 双屏/分屏在非前景窗口上画手势时，先激活目标窗再发送按键或粘贴片段。
fn ensure_foreground(target: HWND) -> Result<()> {
    if target.is_invalid() || context::shell_window(target) {
        return Ok(());
    }
    unsafe {
        if !IsWindow(Some(target)).as_bool() || GetForegroundWindow() == target {
            return Ok(());
        }
    }
    launcher::activate(target)?;
    let start = Instant::now();
    while unsafe { GetForegroundWindow() } != target && start.elapsed() < Duration::from_millis(40)
    {
        thread::sleep(Duration::from_millis(4));
    }
    Ok(())
}

pub(crate) fn volume_op(action: &Action) -> Option<VolumeOp> {
    let keys = match action {
        Action::SystemVolume { op } => return Some(*op),
        Action::SendKeys { keys } => keys,
        _ => return None,
    };
    let chord = hotkey_parse::parse(keys).ok()?;
    if chord.modifiers != 0 {
        return None;
    }
    match chord.key {
        volume::system_keys::VOLUME_UP => Some(VolumeOp::Up),
        volume::system_keys::VOLUME_DOWN => Some(VolumeOp::Down),
        volume::system_keys::VOLUME_MUTE => Some(VolumeOp::ToggleMute),
        _ => None,
    }
}

pub fn dynamic(
    kind: DynamicMenuKind,
    cfg: &Config,
    clipboard_items: &[std::sync::Arc<String>],
    clipboard_enabled: bool,
) -> Result<Vec<Page>> {
    match kind {
        DynamicMenuKind::ActiveWindows => Ok(vec![Page {
            name: "活跃窗口".into(),
            sectors: 6,
            items: launcher::active()?,
        }]),
        DynamicMenuKind::ClipboardHistory => {
            cfg.require_installed(ModuleId::ClipboardTools)?;
            anyhow::ensure!(
                cfg.recording_privacy.is_none(),
                "录屏保护期间不显示剪贴板历史"
            );
            Ok(crate::clipboard::to_radial_pages(
                clipboard_items,
                clipboard_enabled,
            ))
        }
        DynamicMenuKind::ModuleToggles => {
            cfg.require_installed(ModuleId::RadialMenu)?;
            let items: Vec<_> = ModuleId::builtins()
                .filter(|&module| cfg.installed(module))
                .map(|module| {
                    let name = module.label();
                    let state = if cfg.modules[&module] { "开" } else { "关" };
                    item(&format!("{name}·{state}"), Action::ToggleModule { module })
                })
                .collect();
            Ok(items
                .chunks(6)
                .map(|chunk| Page {
                    name: "模块开关".into(),
                    sectors: 6,
                    items: chunk.to_vec(),
                })
                .collect())
        }
    }
}
pub fn execute(
    owner: HWND,
    ctx: &InvocationContext,
    a: &Action,
    cfg: &Config,
) -> Result<Option<volume::Change>> {
    let target = ctx.target_hwnd;
    if let Some(op) = volume_op(a) {
        return volume::adjust(owner, ctx.open_cursor_pos, op, cfg);
    }
    match a {
        Action::LaunchOrSwitch { .. } => launcher::launch(a),
        Action::OpenUrl { url } => {
            if url.contains("%selection%") {
                ensure_foreground(target)?;
            }
            launcher::shell(&selection::expand(owner, target, url)?, "", "", false)
        }
        Action::SendKeys { keys } => {
            ensure_foreground(target)?;
            input_sim::chord(target, keys)
        }
        Action::PasteSnippet { text } => {
            ensure_foreground(target)?;
            selection::paste(owner, target, text)
        }
        Action::WindowOp { op } => window_ops::run(target, *op),
        Action::Switch { hwnd } => launcher::activate(HWND(*hwnd as _)),
        Action::RunCommand { command, hidden } => {
            let selection = if command.contains("%selection%") {
                ensure_foreground(target)?;
                Some(selection::selected_text(owner, target)?)
            } else {
                None
            };
            let clipboard = if command.contains("%clipboard%") {
                Some(selection::clipboard_text(owner)?)
            } else {
                None
            };
            run_command::prepare_for_action(
                command,
                selection.as_deref(),
                clipboard.as_deref(),
                *hidden,
            )?
            .spawn()?;
            Ok(())
        }
        Action::PostMessage {
            msg,
            wparam,
            lparam,
        } => {
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(target),
                    *msg,
                    windows::Win32::Foundation::WPARAM(*wparam),
                    windows::Win32::Foundation::LPARAM(*lparam),
                )?;
            }
            Ok(())
        }
        Action::LegacyUnsupported { note, .. } => anyhow::bail!("旧版动作暂不支持：{note}"),
        _ => unreachable!("control and scheduling actions handled by App"),
    }?;
    Ok(None)
}

pub fn expand_environment(command: &str) -> String {
    let bytes = command.as_bytes();
    let mut out = String::with_capacity(command.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(rel) = command[i + 1..].find('%')
        {
            let name = &command[i + 1..i + 1 + rel];
            if !name.is_empty()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && let Some((_, val)) = std::env::vars().find(|(k, _)| k.eq_ignore_ascii_case(name))
            {
                out.push_str(&val);
                i += rel + 2;
                continue;
            }
        }
        let ch = command[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, thread};

    #[test]
    fn dynamic_pages_exclude_uninstalled_and_companion_modules() -> Result<()> {
        let mut cfg = Config::default();
        cfg.set_installed(ModuleId::BongoCat, true)?;
        cfg.set_enabled(ModuleId::BongoCat, true)?;
        for module in ModuleId::builtins() {
            if module != ModuleId::RadialMenu {
                cfg.set_installed(module, false)?;
            }
        }
        let pages = dynamic(DynamicMenuKind::ModuleToggles, &cfg, &[], false)?;
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].items.len(), 1);
        assert_eq!(pages[0].items[0].label(), "灵控圆盘·开");
        assert!(
            dynamic(
                DynamicMenuKind::ClipboardHistory,
                &cfg,
                &[std::sync::Arc::new("old".into())],
                true
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn expands_windows_environment_variables_case_insensitively() {
        let before = std::env::var("MOUSEINC_X_TEST_VALUE").ok();
        unsafe { std::env::set_var("MOUSEINC_X_TEST_VALUE", "value with spaces") };
        assert_eq!(
            expand_environment("%mouseinc_x_test_value%/%%"),
            "value with spaces/%%"
        );
        match before {
            Some(value) => unsafe { std::env::set_var("MOUSEINC_X_TEST_VALUE", value) },
            None => unsafe { std::env::remove_var("MOUSEINC_X_TEST_VALUE") },
        }
    }

    #[test]
    fn run_command_executes_a_regular_template() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("run-command-output.txt");
        let command = format!("echo expected-value > \"{}\"", output.display());
        let action = Action::RunCommand {
            command,
            hidden: true,
        };

        execute(
            HWND::default(),
            &InvocationContext::default(),
            &action,
            &Config::default(),
        )?;

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut text = String::new();
        while Instant::now() < deadline {
            if let Ok(content) = fs::read_to_string(&output) {
                text = content;
                if text.contains('\n') {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(text.trim_end(), "expected-value");
        Ok(())
    }
}
