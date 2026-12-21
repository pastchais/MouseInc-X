mod extensions;

use crate::{
    config::{Config, TrayPin},
    modules::context::cursor_pos,
};
use anyhow::{Result, ensure};
pub use extensions::{ExtensionPicker, Selection};
use windows::{
    Win32::{
        Foundation::*,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::HSTRING,
};

pub const CALLBACK: u32 = WM_APP + 1;
const CONFIG: usize = 100;
const RELOAD: usize = 101;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Settings,
    OpenConfig,
    ReloadConfig,
    Pin(TrayPin),
    Extensions,
    Pause,
    Exit,
}

fn items(cfg: &Config, paused: bool) -> Vec<(Command, &'static str, bool)> {
    let mut items = vec![(Command::Settings, "打开设置中心…", false)];
    if !paused {
        items.extend(
            cfg.tray_pins
                .iter()
                .copied()
                .filter(|p| cfg.tray_pin_available(*p))
                .map(|pin| {
                    let checked =
                        matches!(pin, TrayPin::ToggleModule { module } if cfg.modules[&module]);
                    (Command::Pin(pin), pin.label(), checked)
                }),
        );
        if extensions::enabled(cfg).next().is_some() {
            items.push((Command::Extensions, "扩展快捷面板…", false));
        }
    }
    items.push((
        Command::Pause,
        if paused {
            "恢复 MouseInc-X"
        } else {
            "暂停 MouseInc-X"
        },
        false,
    ));
    items.push((Command::Exit, "退出", false));
    items
}

fn copy(buf: &mut [u16], text: &str) {
    buf.fill(0);
    for (dst, c) in buf.iter_mut().zip(text.encode_utf16()) {
        *dst = c;
    }
    *buf.last_mut().unwrap() = 0;
}

fn tooltip_text(pause_label: Option<&str>) -> String {
    match pause_label {
        Some(label) => format!("MouseInc-X（{label}）"),
        None => "MouseInc-X".to_string(),
    }
}

pub struct Tray {
    data: NOTIFYICONDATAW,
}

impl Tray {
    pub fn new(hwnd: HWND, cfg: &Config) -> Result<Self> {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: CALLBACK,
            hIcon: crate::theme::create_hicon(32, &cfg.theme)?,
            ..Default::default()
        };
        copy(&mut data.szTip, "MouseInc-X");
        let tray = Self { data };
        tray.add()?;
        Ok(tray)
    }
    pub fn update_icon(&mut self, cfg: &Config) {
        if let Err(error) = self.replace_icon(cfg) {
            self.notify(&format!("刷新托盘图标失败，{error:#}"));
        }
    }

    pub fn update_tooltip(&mut self, pause_label: Option<&str>) {
        let tip = tooltip_text(pause_label);
        copy(&mut self.data.szTip, &tip);
        let mut next = self.data;
        next.uFlags = NIF_TIP;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &next);
        }
    }

    fn replace_icon(&mut self, cfg: &Config) -> Result<()> {
        let mut next = self.data;
        next.hIcon = crate::theme::create_hicon(32, &cfg.theme)?;
        // 仅在系统接受更新后替换缓存。Explorer 重启时 add 会重用完整回调和状态。
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &next) }.as_bool() {
            unsafe {
                let _ = DestroyIcon(next.hIcon);
            }
            anyhow::bail!("Windows 未能更新托盘状态");
        }
        let old = std::mem::replace(&mut self.data, next);
        unsafe {
            let _ = DestroyIcon(old.hIcon);
        }
        Ok(())
    }

    pub fn add(&self) -> Result<()> {
        ensure!(
            unsafe { Shell_NotifyIconW(NIM_ADD, &self.data) }.as_bool(),
            "添加托盘图标失败"
        );
        Ok(())
    }
    pub fn notify(&self, message: &str) {
        let mut data = self.data;
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING;
        copy(&mut data.szInfoTitle, "MouseInc-X");
        copy(&mut data.szInfo, message);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }
    pub fn menu(&self, cfg: &Config, paused: bool) -> Result<Option<Command>> {
        let menu = Menu(unsafe { CreatePopupMenu()? });
        let items = items(cfg, paused);
        for (index, &(command, label, checked)) in items.iter().enumerate() {
            if index == 1 || (index > 1 && command == Command::Pause) {
                menu.separator()?;
            }
            if command == Command::Settings && !cfg!(feature = "settings-ui") {
                let config = Menu(unsafe { CreatePopupMenu()? });
                config.add(CONFIG, "打开配置文件", false)?;
                config.add(RELOAD, "重新加载配置", false)?;
                menu.submenu("配置", config)?;
            } else {
                menu.add(index + 1, label, checked)?;
            }
        }
        let pt = cursor_pos()?;
        unsafe {
            let _ = SetForegroundWindow(self.data.hWnd);
            let cmd = TrackPopupMenu(
                menu.0,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                None,
                self.data.hWnd,
                None,
            );
            PostMessageW(Some(self.data.hWnd), WM_NULL, WPARAM(0), LPARAM(0))?;
            Ok(match cmd.0 as usize {
                0 => None,
                CONFIG => Some(Command::OpenConfig),
                RELOAD => Some(Command::ReloadConfig),
                item => items.get(item - 1).map(|entry| entry.0),
            })
        }
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data);
            let _ = DestroyIcon(self.data.hIcon);
        }
    }
}
struct Menu(HMENU);
impl Menu {
    fn submenu(&self, label: &str, submenu: Self) -> Result<()> {
        unsafe {
            AppendMenuW(
                self.0,
                MF_POPUP,
                submenu.0.0 as usize,
                &HSTRING::from(label),
            )?
        };
        // The parent menu owns the submenu after AppendMenuW succeeds.
        std::mem::forget(submenu);
        Ok(())
    }

    fn add(&self, id: usize, label: &str, checked: bool) -> Result<()> {
        let flags = if checked { MF_CHECKED } else { MF_STRING };
        unsafe {
            AppendMenuW(self.0, flags, id, &HSTRING::from(label))?;
        }
        Ok(())
    }
    fn separator(&self) -> Result<()> {
        unsafe {
            AppendMenuW(self.0, MF_SEPARATOR, 0, None)?;
        }
        Ok(())
    }
}
impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::{Action, Extension, MAX_EXTENSIONS},
        modules::ModuleId,
    };

    #[test]
    fn menu_stays_compact_and_resume_restores_pins() -> Result<()> {
        let mut cfg = Config::default();
        assert_eq!(items(&cfg, false).len(), 3);
        cfg.tray_pins = vec![
            TrayPin::ToggleModule {
                module: ModuleId::LiveEcho,
            },
            TrayPin::OpenRadial,
        ];
        for index in 0..MAX_EXTENSIONS {
            cfg.extensions.push(Extension {
                name: format!("扩展 {index}"),
                enabled: true,
                actions: vec![Action::Delay { ms: 10 }],
            });
        }
        let normal = items(&cfg, false);
        assert_eq!(normal.len(), 6);
        assert_eq!(normal[1].0, Command::Pin(cfg.tray_pins[0]));
        assert_eq!(normal[2].0, Command::Pin(cfg.tray_pins[1]));
        assert_eq!(normal[3].0, Command::Extensions);
        let paused = items(&cfg, true);
        assert_eq!(paused.len(), 3);
        assert_eq!(paused[1].1, "恢复 MouseInc-X");
        assert_eq!(items(&cfg, false), normal);
        cfg.set_installed(ModuleId::LiveEcho, false)?;
        assert_eq!(cfg.tray_pins, [TrayPin::OpenRadial]);
        assert_eq!(items(&cfg, false).len(), 5);
        Ok(())
    }

    #[test]
    fn tooltip_reflects_each_pause_reason() {
        assert_eq!(tooltip_text(None), "MouseInc-X");
        assert_eq!(tooltip_text(Some("已暂停")), "MouseInc-X（已暂停）");
        assert_eq!(
            tooltip_text(Some("全屏自动暂停")),
            "MouseInc-X（全屏自动暂停）"
        );
    }
}
