use super::{EVENT, stage::ItemKind};
use anyhow::{Context, Result, ensure};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    rc::Rc,
};
use windows::{
    Win32::{
        Foundation::{HGLOBAL, HWND, LPARAM, POINTL, WPARAM},
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, TYMED_HGLOBAL},
            DataExchange::RegisterClipboardFormatW,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{
                CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK,
                DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium,
                RevokeDragDrop,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::{
            Shell::{DragQueryFileW, HDROP},
            WindowsAndMessaging::PostMessageW,
        },
    },
    core::{Ref, implement, w},
};

fn format(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    }
}

struct Medium(STGMEDIUM);

impl Drop for Medium {
    fn drop(&mut self) {
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

fn read_files(handle: HGLOBAL) -> Result<Vec<ItemKind>> {
    let hdrop = HDROP(handle.0);
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    ensure!((1..=128).contains(&count), "每次可投放 1 至 128 个文件");
    let mut items = Vec::with_capacity(count as usize);
    for index in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, index, None) };
        ensure!((1..=32767).contains(&len), "文件路径长度无效");
        let mut buf = vec![0u16; len as usize + 1];
        let copied = unsafe { DragQueryFileW(hdrop, index, Some(&mut buf)) };
        ensure!(copied == len, "无法读取拖拽的文件路径");
        let path = PathBuf::from(OsString::from_wide(&buf[..copied as usize]));
        ensure!(path.is_absolute(), "请选择含有完整路径的文件");
        items.push(ItemKind::File(path));
    }
    Ok(items)
}

fn read_text(handle: HGLOBAL) -> Result<String> {
    let size = unsafe { GlobalSize(handle) };
    ensure!(
        (2..=131072).contains(&size) && size.is_multiple_of(2),
        "拖拽文字长度无效"
    );
    let data = unsafe { GlobalLock(handle) }.cast::<u16>();
    ensure!(!data.is_null(), "无法读取拖拽文字");
    let units = unsafe { std::slice::from_raw_parts(data, size / 2) };
    let text = String::from_utf16(units.split(|&c| c == 0).next().unwrap_or_default());
    unsafe {
        let _ = GlobalUnlock(handle);
    }
    text.context("拖拽文字的编码无效")
}

fn read(data: &IDataObject, id: u16) -> Result<Vec<ItemKind>> {
    let medium = Medium(unsafe { data.GetData(&format(id)) }.context("来源应用未提供拖拽内容")?);
    ensure!(
        medium.0.tymed == TYMED_HGLOBAL.0 as u32,
        "不支持这种投放格式"
    );
    let handle = unsafe { medium.0.u.hGlobal };
    ensure!(!handle.is_invalid(), "拖拽内容无效");
    if id == CF_HDROP.0 {
        return read_files(handle);
    }
    let kind = ItemKind::from_dropped_text(read_text(handle)?, id != CF_UNICODETEXT.0)?;
    Ok(vec![kind])
}

type Outcome = Rc<RefCell<VecDeque<Result<Vec<ItemKind>>>>>;

#[implement(IDropTarget)]
struct Receiver {
    owner: HWND,
    link_format: u16,
    accepted: Cell<Option<u16>>,
    result: Outcome,
}

fn negotiate(effect: *mut DROPEFFECT, supported: bool) -> bool {
    let Some(effect) = (unsafe { effect.as_mut() }) else {
        return false;
    };
    // 暂存舱只保存引用，绝不向来源协商 MOVE，防止原文件被来源应用删除。
    *effect = if supported && effect.0 & DROPEFFECT_COPY.0 != 0 {
        DROPEFFECT_COPY
    } else if supported && effect.0 & DROPEFFECT_LINK.0 != 0 {
        DROPEFFECT_LINK
    } else {
        DROPEFFECT_NONE
    };
    *effect != DROPEFFECT_NONE
}

impl IDropTarget_Impl for Receiver_Impl {
    fn DragEnter(
        &self,
        data: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows_core::Result<()> {
        let data = data.ok()?;
        if super::drag_source::internal_drag() {
            self.accepted.set(None);
            negotiate(effect, false);
            return Ok(());
        }
        let accepted = [CF_HDROP.0, self.link_format, CF_UNICODETEXT.0]
            .into_iter()
            .find(|&format_id| unsafe { data.QueryGetData(&format(format_id)) }.is_ok());
        self.accepted.set(accepted);
        negotiate(effect, accepted.is_some());
        Ok(())
    }

    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows_core::Result<()> {
        let accepted = self.accepted.get().is_some() && !super::drag_source::internal_drag();
        negotiate(effect, accepted);
        Ok(())
    }

    fn DragLeave(&self) -> windows_core::Result<()> {
        self.accepted.set(None);
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows_core::Result<()> {
        let Some(id) = self.accepted.take() else {
            negotiate(effect, false);
            return Ok(());
        };
        if super::drag_source::internal_drag() || !negotiate(effect, true) {
            return Ok(());
        }
        let result = read(data.ok()?, id);
        if result.is_err() {
            negotiate(effect, false);
        }
        self.result.borrow_mut().push_back(result);
        unsafe { PostMessageW(Some(self.owner), EVENT, WPARAM(0), LPARAM(0)) }
    }
}

pub(super) struct Target {
    window: HWND,
    result: Outcome,
}

impl Target {
    /// 投放窗口由暂存舱浮层提供；Target 只负责在它上面注册 OLE 投放。
    pub fn new(window: HWND, owner: HWND) -> Result<Self> {
        let result = Outcome::default();
        let link_format = unsafe { RegisterClipboardFormatW(w!("UniformResourceLocatorW")) } as u16;
        ensure!(link_format != 0, "无法注册网页链接投放格式");
        let receiver: IDropTarget = Receiver {
            owner,
            link_format,
            accepted: Cell::new(None),
            result: result.clone(),
        }
        .into();
        unsafe { RegisterDragDrop(window, &receiver) }.context("注册系统拖拽投放区失败")?;
        Ok(Self { window, result })
    }

    pub fn take(&self) -> Option<Result<Vec<ItemKind>>> {
        self.result.borrow_mut().pop_front()
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        self.result.borrow_mut().clear();
        unsafe {
            let _ = RevokeDragDrop(self.window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{
        Win32::{
            System::Ole::{DROPEFFECT_MOVE, OleInitialize, OleUninitialize},
            UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, WS_POPUP},
        },
        core::w,
    };

    #[test]
    fn never_negotiates_a_move_with_the_file_source() {
        let mut effect = DROPEFFECT_MOVE;
        assert!(!negotiate(&mut effect, true));
        assert_eq!(effect, DROPEFFECT_NONE);
        effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        assert!(negotiate(&mut effect, true));
        assert_eq!(effect, DROPEFFECT_COPY);
    }

    #[test]
    fn queued_drop_results_keep_fifo_order() {
        let result = Outcome::default();
        result
            .borrow_mut()
            .push_back(Ok(vec![ItemKind::Text("first".into())]));
        result
            .borrow_mut()
            .push_back(Ok(vec![ItemKind::Text("second".into())]));
        assert!(matches!(
            result.borrow_mut().pop_front(),
            Some(Ok(items)) if items == vec![ItemKind::Text("first".into())]
        ));
        assert!(matches!(
            result.borrow_mut().pop_front(),
            Some(Ok(items)) if items == vec![ItemKind::Text("second".into())]
        ));
        assert!(result.borrow().is_empty());
    }

    #[test]
    fn ole_drop_target_registration_can_be_released_and_repeated() -> Result<()> {
        unsafe { OleInitialize(None)? };
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("MouseInc-X audit"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )?
        };
        let result = (|| {
            let first = Target::new(hwnd, hwnd)?;
            drop(first);
            let second = Target::new(hwnd, hwnd)?;
            drop(second);
            Ok(())
        })();
        unsafe {
            let _ = DestroyWindow(hwnd);
            OleUninitialize();
        }
        result
    }

    #[test]
    fn ole_drop_target_rejects_an_invalid_window() {
        unsafe { OleInitialize(None).expect("OLE initialization failed") };
        let result = Target::new(HWND::default(), HWND::default());
        unsafe { OleUninitialize() };
        assert!(
            result.is_err(),
            "invalid HWND must not register an OLE target"
        );
    }
}
