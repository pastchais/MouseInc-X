pub mod background;
pub mod hotkey_parse;
mod input_sim;
pub mod launcher;
pub mod selection;
pub mod volume;
pub(crate) mod window_ops;
use crate::{
    config::*,
    modules::{ModuleId, context::InvocationContext},
};
use anyhow::Result;
use std::{os::windows::process::CommandExt, process::Command};
use windows::Win32::{Foundation::HWND, System::Threading::CREATE_NO_WINDOW};

pub fn dynamic(
    kind: DynamicMenuKind,
    cfg: &Config,
    clipboard_items: &[String],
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
    match a {
        Action::LaunchOrSwitch { .. } => launcher::launch(a),
        Action::OpenUrl { url } => {
            launcher::shell(&selection::expand(owner, target, url)?, "", "", false)
        }
        Action::SendKeys { keys } => input_sim::chord(target, keys),
        Action::SystemVolume { op } => {
            return volume::adjust(owner, ctx.open_cursor_pos, *op, cfg).map(Some);
        }
        Action::PasteSnippet { text } => selection::paste(owner, target, text),
        Action::WindowOp { op } => window_ops::run(target, *op),
        Action::Switch { hwnd } => launcher::activate(HWND(*hwnd as _)),
        Action::RunCommand { command, hidden } => {
            let mut cmd = Command::new("cmd.exe");
            let selection = if command.contains("%selection%") {
                selection::selected_text(owner, target)?
            } else {
                String::new()
            };
            let clipboard = if command.contains("%clipboard%") {
                selection::clipboard_text(owner)?
            } else {
                String::new()
            };
            let command = command
                .replace("%selection%", &selection)
                .replace("%clipboard%", &clipboard);
            let command = expand_environment(&command);
            cmd.args(["/D", "/S", "/C"])
                .raw_arg(format!("\"{command}\""));
            if *hidden {
                cmd.creation_flags(CREATE_NO_WINDOW.0);
            }
            cmd.spawn()?;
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
                &["old".into()],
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
}
