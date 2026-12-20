use crate::config::Config;
use anyhow::{Context, Result, ensure};
use std::{cell::Cell, rc::Rc};
use windows::{
    Win32::{Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*},
    core::HSTRING,
};

const SEARCH: i32 = 100;
const RESULTS: i32 = 101;

pub(super) fn enabled(cfg: &Config) -> impl Iterator<Item = (usize, &str)> {
    cfg.extensions
        .iter()
        .enumerate()
        .filter(|(_, ext)| ext.enabled)
        .map(|(index, ext)| (index, ext.name.trim()))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Selection {
    Extension(usize),
}

struct State {
    entries: Vec<(Selection, String)>,
    result: Cell<Option<Result<Option<Selection>>>>,
}

pub struct ExtensionPicker {
    window: HWND,
    state: Rc<State>,
}

impl ExtensionPicker {
    pub fn open(owner: HWND, cfg: &Config) -> Result<Self> {
        let picker = Self::create(owner, cfg)?;
        picker.focus();
        Ok(picker)
    }

    fn create(owner: HWND, cfg: &Config) -> Result<Self> {
        let entries = enabled(cfg)
            .map(|(index, name)| (Selection::Extension(index), name.into()))
            .collect();
        Self::create_entries(owner, "扩展快捷面板", "搜索已启用的扩展", entries)
    }

    fn create_entries(
        owner: HWND,
        title: &str,
        prompt: &str,
        entries: Vec<(Selection, String)>,
    ) -> Result<Self> {
        let state = Rc::new(State {
            entries,
            result: Cell::new(None),
        });
        let template = template(title, prompt);
        let window = unsafe {
            CreateDialogIndirectParamW(
                Some(GetModuleHandleW(None)?.into()),
                template.as_ptr().cast(),
                Some(owner),
                Some(dialog_proc),
                LPARAM(Rc::as_ptr(&state) as isize),
            )
        }
        .with_context(|| format!("创建{title}失败"))?;
        let picker = Self { window, state };
        if let Some(result) = picker.take_result() {
            result?;
        }
        Ok(picker)
    }

    pub fn is_window(&self, window: HWND) -> bool {
        self.window == window
    }

    pub fn focus(&self) {
        unsafe {
            let _ = ShowWindow(self.window, SW_SHOW);
            let _ = SetForegroundWindow(self.window);
        }
    }

    pub fn message(&self, msg: &MSG) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_UP};
        let key = msg.wParam.0 as u16;
        if msg.message == WM_KEYDOWN
            && (key == VK_UP.0 || key == VK_DOWN.0)
            && unsafe { GetDlgItem(Some(self.window), SEARCH) }.ok() == Some(msg.hwnd)
        {
            let count = list(self.window, LB_GETCOUNT, 0, 0);
            if count > 0 {
                let current = list(self.window, LB_GETCURSEL, 0, 0);
                let next = current + if key == VK_UP.0 { -1 } else { 1 };
                list(
                    self.window,
                    LB_SETCURSEL,
                    next.rem_euclid(count) as usize,
                    0,
                );
            }
            return true;
        }
        unsafe { IsDialogMessageW(self.window, msg).as_bool() }
    }

    pub fn take_result(&self) -> Option<Result<Option<Selection>>> {
        self.state.result.take()
    }
}

impl Drop for ExtensionPicker {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.window);
        }
    }
}

unsafe extern "system" fn dialog_proc(
    window: HWND,
    msg: u32,
    param: WPARAM,
    data: LPARAM,
) -> isize {
    if msg == WM_INITDIALOG {
        unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, data.0) };
    }
    let id = (param.0 & 0xffff) as i32;
    let notification = (param.0 >> 16) as u32;
    if !matches!(msg, WM_INITDIALOG | WM_COMMAND | WM_CLOSE) {
        return 0;
    }
    let state = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) as *const State };
    let Some(state) = (unsafe { state.as_ref() }) else {
        return 0;
    };
    match (msg, id, notification) {
        (WM_INITDIALOG, ..) | (WM_COMMAND, SEARCH, EN_CHANGE) => {
            if let Err(error) = refresh(window, &state.entries) {
                state.result.set(Some(Err(error)));
            }
        }
        (WM_COMMAND, id, _) if id == IDOK.0 => select(window, state),
        (WM_COMMAND, RESULTS, LBN_DBLCLK) => select(window, state),
        (WM_CLOSE, ..) => state.result.set(Some(Ok(None))),
        (WM_COMMAND, id, _) if id == IDCANCEL.0 => state.result.set(Some(Ok(None))),
        _ => return 0,
    }
    1
}

fn select(window: HWND, state: &State) {
    let selected = list(window, LB_GETCURSEL, 0, 0);
    if selected >= 0 {
        let index = list(window, LB_GETITEMDATA, selected as usize, 0);
        if let Ok(index) = usize::try_from(index)
            && let Some((command, _)) = state.entries.get(index)
        {
            state.result.set(Some(Ok(Some(command.clone()))));
        }
    }
}

fn list(window: HWND, msg: u32, index: usize, value: isize) -> isize {
    unsafe { SendDlgItemMessageW(window, RESULTS, msg, WPARAM(index), LPARAM(value)).0 }
}

fn refresh(window: HWND, entries: &[(Selection, String)]) -> Result<()> {
    let mut text = [0_u16; 257];
    let len = unsafe { GetDlgItemTextW(window, SEARCH, &mut text) } as usize;
    let query = String::from_utf16_lossy(&text[..len]).trim().to_lowercase();
    list(window, LB_RESETCONTENT, 0, 0);
    for (index, (_, name)) in entries
        .iter()
        .enumerate()
        .filter(|(_, (_, name))| name.to_lowercase().contains(&query))
    {
        let name = HSTRING::from(name);
        let row = list(window, LB_ADDSTRING, 0, name.as_ptr() as isize);
        ensure!(row >= 0, "载入指令列表失败");
        ensure!(
            list(window, LB_SETITEMDATA, row as usize, index as isize) >= 0,
            "载入指令索引失败"
        );
    }
    list(window, LB_SETCURSEL, 0, 0);
    Ok(())
}

// Dialog units and native controls let Windows handle DPI, IME, Tab, Enter and Esc.
fn template(title: &str, prompt: &str) -> Vec<u32> {
    fn dword(out: &mut Vec<u16>, value: u32) {
        out.extend([value as u16, (value >> 16) as u16]);
    }
    fn text(out: &mut Vec<u16>, label: &str) {
        out.extend(label.encode_utf16().chain([0]));
    }

    let mut words = Vec::new();
    let style = WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | (DS_SETFONT | DS_CENTER) as u32;
    dword(&mut words, style);
    dword(&mut words, WS_EX_TOOLWINDOW.0);
    words.extend([5, 0, 0, 239, 174, 0, 0]);
    text(&mut words, title);
    words.push(9);
    text(&mut words, "Segoe UI");

    let tab = WS_TABSTOP.0;
    let controls = [
        (0xffff, 0x82, 0, [8, 8, 223, 11], prompt),
        (
            SEARCH as u16,
            0x81,
            tab | WS_BORDER.0 | ES_AUTOHSCROLL as u32,
            [8, 21, 223, 15],
            "",
        ),
        (
            RESULTS as u16,
            0x83,
            tab | WS_BORDER.0 | WS_VSCROLL.0 | LBS_NOTIFY as u32,
            [8, 42, 223, 103],
            "",
        ),
        (
            IDOK.0 as u16,
            0x80,
            tab | BS_DEFPUSHBUTTON as u32,
            [123, 152, 51, 14],
            "执行",
        ),
        (IDCANCEL.0 as u16, 0x80, tab, [180, 152, 51, 14], "取消"),
    ];
    for (id, class, style, rect, label) in controls {
        if !words.len().is_multiple_of(2) {
            words.push(0);
        }
        dword(&mut words, WS_CHILD.0 | WS_VISIBLE.0 | style);
        dword(&mut words, 0);
        words.extend(rect);
        words.extend([id, 0xffff, class]);
        text(&mut words, label);
        words.push(0);
    }
    words
        .chunks(2)
        .map(|x| u32::from(x[0]) | (u32::from(*x.get(1).unwrap_or(&0)) << 16))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Action, Extension, MAX_EXTENSIONS};

    #[test]
    fn picker_keeps_the_original_indices() {
        let mut cfg = Config::default();
        for (name, on) in [("First", true), ("Skip", false), (" R&D ", true)] {
            cfg.extensions.push(Extension {
                name: name.into(),
                enabled: on,
                actions: vec![Action::Delay { ms: 10 }],
            });
        }
        assert_eq!(
            enabled(&cfg).collect::<Vec<_>>(),
            [(0, "First"), (2, "R&D")]
        );
    }

    #[test]
    fn native_dialog_filters_and_selects_from_a_full_list() -> Result<()> {
        let mut cfg = Config::default();
        for index in 0..MAX_EXTENSIONS {
            cfg.extensions.push(Extension {
                name: format!("扩展 {index:03}"),
                enabled: true,
                actions: vec![Action::Delay { ms: 10 }],
            });
        }
        let picker = ExtensionPicker::create(HWND::default(), &cfg)?;
        let window = picker.window;
        #[cfg(feature = "settings-ui")]
        crate::settings::check_module_navigation(window)?;
        assert_eq!(list(window, LB_GETCOUNT, 0, 0), MAX_EXTENSIONS as isize);
        let query = HSTRING::from(format!("扩展 {:03}", MAX_EXTENSIONS - 1));
        unsafe { SetDlgItemTextW(window, SEARCH, &query)? };
        assert_eq!(list(window, LB_GETCOUNT, 0, 0), 1);
        unsafe { SendMessageW(window, WM_COMMAND, Some(WPARAM(IDOK.0 as usize)), None) };
        assert_eq!(
            picker.take_result().context("未收到执行消息")??,
            Some(Selection::Extension(MAX_EXTENSIONS - 1))
        );
        unsafe { SendMessageW(window, WM_COMMAND, Some(WPARAM(IDCANCEL.0 as usize)), None) };
        assert_eq!(picker.take_result().context("未收到取消消息")??, None);
        drop(picker);
        assert!(!unsafe { IsWindow(Some(window)) }.as_bool());
        Ok(())
    }
}
