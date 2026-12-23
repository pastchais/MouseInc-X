use super::{BayEvent, Event, INPUT};
use crate::theme::{BrandPalette, hex_rgb};
use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DC_BRUSH, DEFAULT_CHARSET,
            DeleteObject, FW_NORMAL, GetStockObject, HDC, HFONT, OUT_DEFAULT_PRECIS, SetBkColor,
            SetDCBrushColor, SetTextColor,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{EM_SETLIMITTEXT, EM_SETSEL},
            Input::KeyboardAndMouse::{GetFocus, SetFocus, VK_ESCAPE, VK_RETURN},
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, w},
};

const LIMIT: usize = 256;

fn color(value: u32) -> COLORREF {
    let [red, green, blue] = hex_rgb(value);
    COLORREF(u32::from_le_bytes([red, green, blue, 0]))
}

fn post(event: BayEvent) {
    INPUT.with_borrow_mut(|input| input.post(Event::Bay(event)));
}

unsafe extern "system" fn host_proc(
    window: HWND,
    msg: u32,
    param: WPARAM,
    data: LPARAM,
    foreground: usize,
    background: usize,
) -> LRESULT {
    match msg {
        WM_COMMAND if (param.0 >> 16) as u32 == EN_CHANGE => {
            post(BayEvent::SearchChanged(window));
        }
        WM_ACTIVATE if (param.0 & 0xffff) as u32 == WA_INACTIVE => {
            post(BayEvent::SearchEnded(window, false));
        }
        WM_CLOSE => {
            post(BayEvent::SearchEnded(window, false));
            return LRESULT(0);
        }
        WM_CTLCOLOREDIT => unsafe {
            let dc = HDC(param.0 as _);
            let fill = COLORREF(background as u32);
            SetTextColor(dc, COLORREF(foreground as u32));
            SetBkColor(dc, fill);
            SetDCBrushColor(dc, fill);
            return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
        },
        _ => {}
    }
    unsafe { DefSubclassProc(window, msg, param, data) }
}

pub(super) struct Editor {
    pub window: HWND,
    pub edit: HWND,
    previous: HWND,
    font: HFONT,
}

impl Editor {
    pub fn open(
        owner: HWND,
        rect: RECT,
        unit: f32,
        palette: BrandPalette,
        query: &str,
    ) -> Result<Self> {
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let previous = GetForegroundWindow();
            let window = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("搜索暂存"),
                WS_POPUP,
                rect.left,
                rect.top,
                width,
                height,
                Some(owner),
                None,
                Some(instance),
                None,
            )
            .context("无法创建暂存搜索框")?;
            let mut editor = Self {
                window,
                edit: HWND::default(),
                previous,
                font: HFONT::default(),
            };
            editor.edit = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                &HSTRING::from(query),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                0,
                0,
                width,
                height,
                Some(window),
                None,
                Some(instance),
                None,
            )?;
            editor.font = CreateFontW(
                -(13.0 * unit).round() as i32,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Microsoft YaHei UI"),
            );
            ensure!(!editor.font.is_invalid(), "无法创建搜索字体");
            SetWindowSubclass(
                window,
                Some(host_proc),
                color(palette.fg).0 as usize,
                color(palette.input).0 as usize,
            )
            .ok()
            .context("无法接收暂存搜索消息")?;
            let edit = editor.edit;
            SendMessageW(edit, WM_SETFONT, Some(WPARAM(editor.font.0 as usize)), None);
            SendMessageW(edit, EM_SETLIMITTEXT, Some(WPARAM(LIMIT)), None);
            crate::radial::overlay::raise_topmost(window)?;
            let _ = ShowWindow(window, SW_SHOW);
            let _ = SetForegroundWindow(window);
            let _ = SetFocus(Some(edit));
            ensure!(GetFocus() == edit, "暂存搜索框未获得焦点");
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            Ok(editor)
        }
    }

    pub fn query(&self) -> String {
        let mut text = [0_u16; LIMIT + 1];
        let len = unsafe { GetWindowTextW(self.edit, &mut text) } as usize;
        String::from_utf16_lossy(&text[..len])
    }

    pub fn message(&self, msg: &MSG) -> bool {
        if msg.hwnd != self.edit && msg.hwnd != self.window {
            return false;
        }
        let key = msg.wParam.0 as u16;
        if msg.message == WM_KEYDOWN && (key == VK_RETURN.0 || key == VK_ESCAPE.0) {
            post(BayEvent::SearchEnded(self.window, key == VK_ESCAPE.0));
            return true;
        }
        unsafe {
            let _ = TranslateMessage(msg);
            DispatchMessageW(msg);
        }
        true
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            if GetForegroundWindow() == self.window && !self.previous.is_invalid() {
                let _ = SetForegroundWindow(self.previous);
            }
            let _ = DestroyWindow(self.window);
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
        }
    }
}
