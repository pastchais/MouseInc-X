use crate::{
    config::{Config, MAX_EXTENSIONS, Style},
    modules::{ModuleId, context::cursor_pos},
};
use anyhow::{Result, ensure};
use windows::{
    Win32::{
        Foundation::*,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::HSTRING,
};

pub const CALLBACK: u32 = WM_APP + 1;
pub const FAST: usize = 1;
pub const SHAKE: usize = 2;
pub const RADIAL: usize = 3;
pub const GESTURE: usize = 4;
pub const PREVIEW: usize = 5;
pub const OPEN: usize = 6;
pub const MAGNIFY: usize = 7;
pub const HALO: usize = 8;
pub const BOTH: usize = 9;
pub const CONFIG: usize = 10;
pub const RELOAD: usize = 11;
pub const PAUSE: usize = 12;
pub const EXIT: usize = 13;
pub const POINTER: usize = 14;
pub const SETTINGS: usize = 15;
pub const HOTKEYS: usize = 16;
pub const WHEEL_EDGE: usize = 17;
pub const HOT_CORNER: usize = 18;
pub const WINDOW_ENHANCE: usize = 19;
pub const CLIPBOARD: usize = 20;

const EXTENSION_BASE: usize = 0x1000;

pub fn extension_index(cmd: usize) -> Option<usize> {
    cmd.checked_sub(EXTENSION_BASE)
        .filter(|&i| i < MAX_EXTENSIONS)
}

fn extension_items(cfg: &Config, paused: bool) -> impl Iterator<Item = (usize, String)> + '_ {
    // 命令号使用配置中的原始位置，关闭中间项不会改变后续项的映射。
    cfg.extensions
        .iter()
        .enumerate()
        .filter(move |(_, ext)| !paused && ext.enabled)
        .map(|(i, ext)| (EXTENSION_BASE + i, ext.name.trim().replace('&', "&&")))
}

fn copy(buf: &mut [u16], text: &str) {
    for (dst, c) in buf.iter_mut().zip(text.encode_utf16()) {
        *dst = c;
    }
    *buf.last_mut().unwrap() = 0;
}
pub struct Tray(NOTIFYICONDATAW);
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
        let tray = Self(data);
        tray.add()?;
        Ok(tray)
    }
    pub fn update_icon(&mut self, cfg: &Config) {
        if let Ok(new_icon) = crate::theme::create_hicon(32, &cfg.theme) {
            let old = std::mem::replace(&mut self.0.hIcon, new_icon);
            let mut data = self.0;
            data.uFlags = NIF_ICON;
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
                let _ = DestroyIcon(old);
            }
        }
    }
    pub fn add(&self) -> Result<()> {
        ensure!(
            unsafe { Shell_NotifyIconW(NIM_ADD, &self.0) }.as_bool(),
            "添加托盘图标失败"
        );
        Ok(())
    }
    pub fn notify(&self, message: &str) {
        let mut data = self.0;
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING;
        copy(&mut data.szInfoTitle, "MouseInc-X");
        copy(&mut data.szInfo, message);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }
    pub fn menu(&self, c: &Config, paused: bool) -> Result<usize> {
        let menu = Menu(unsafe { CreatePopupMenu()? });
        let p = &c.pointer;
        #[cfg(feature = "settings-ui")]
        {
            menu.add(SETTINGS, "打开设置中心...", false)?;
            menu.separator()?;
        }
        for id in ModuleId::AVAILABLE
            .into_iter()
            .filter(|&id| c.installed(id))
        {
            let command = match id {
                ModuleId::PointerLocator => POINTER,
                ModuleId::RadialMenu => RADIAL,
                ModuleId::MouseGesture => GESTURE,
                ModuleId::Hotkeys => HOTKEYS,
                ModuleId::WheelEdge => WHEEL_EDGE,
                ModuleId::HotCorner => HOT_CORNER,
                ModuleId::WindowEnhance => WINDOW_ENHANCE,
                ModuleId::ClipboardTools => CLIPBOARD,
                ModuleId::Keycast => continue,
            };
            let label = if id == ModuleId::RadialMenu {
                format!("{} ({})", id.label(), c.radial.hotkey)
            } else {
                id.label().to_string()
            };
            menu.add(command, &label, c.modules[&id])?;
            if id == ModuleId::PointerLocator {
                menu.add(FAST, "指针快甩放大", p.fast_move_enabled)?;
                menu.add(SHAKE, "指针摇动放大", p.shake_enabled)?;
            }
        }
        if ModuleId::AVAILABLE.into_iter().any(|id| c.installed(id)) {
            menu.separator()?;
        }
        if c.installed(ModuleId::RadialMenu) {
            menu.add(OPEN, "呼出灵控圆盘", false)?;
        }
        if c.installed(ModuleId::PointerLocator) {
            menu.add(PREVIEW, "试一下指针放大", false)?;
            menu.add(MAGNIFY, "放大指针", p.style == Style::MagnifyCursor)?;
            menu.add(HALO, "光环", p.style == Style::HaloRing)?;
            menu.add(BOTH, "放大与光环", p.style == Style::MagnifyWithHalo)?;
        }
        if c.installed(ModuleId::PointerLocator) || c.installed(ModuleId::RadialMenu) {
            menu.separator()?;
        }
        let mut extensions = extension_items(c, paused).peekable();
        if extensions.peek().is_some() {
            for (id, label) in extensions {
                menu.add(id, &label, false)?;
            }
            menu.separator()?;
        }
        menu.add(CONFIG, "打开配置文件", false)?;
        menu.add(RELOAD, "重新加载配置", false)?;
        menu.add(PAUSE, "暂停全部", paused)?;
        menu.add(EXIT, "退出", false)?;
        let pt = cursor_pos()?;
        unsafe {
            let _ = SetForegroundWindow(self.0.hWnd);
            let cmd = TrackPopupMenu(
                menu.0,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                None,
                self.0.hWnd,
                None,
            );
            PostMessageW(Some(self.0.hWnd), WM_NULL, WPARAM(0), LPARAM(0))?;
            Ok(cmd.0 as usize)
        }
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.0);
            let _ = DestroyIcon(self.0.hIcon);
        }
    }
}
struct Menu(HMENU);
impl Menu {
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
    use crate::config::{Action, Extension};

    #[test]
    fn tray_extensions_keep_original_indices_and_escape_accelerators() {
        let mut cfg = Config::default();
        for (name, enabled) in [("First", true), ("Skip", false), ("R&D", true)] {
            cfg.extensions.push(Extension {
                name: name.into(),
                enabled,
                actions: vec![Action::Delay { ms: 10 }],
            });
        }
        let items: Vec<_> = extension_items(&cfg, false)
            .map(|(cmd, name)| (extension_index(cmd), name))
            .collect();
        assert_eq!(
            items,
            [(Some(0), "First".to_owned()), (Some(2), "R&&D".to_owned())]
        );
        assert_eq!(extension_items(&cfg, true).count(), 0);
        assert_eq!(extension_index(CLIPBOARD), None);
        assert_eq!(
            extension_index(EXTENSION_BASE + MAX_EXTENSIONS - 1),
            Some(MAX_EXTENSIONS - 1)
        );
        assert_eq!(extension_index(EXTENSION_BASE + MAX_EXTENSIONS), None);
    }
}
