//! 暂存舱拖出：原生 OLE 拖拽源与系统剪贴板写入。
//! 默认只提供 COPY；仅当拖出内容含文件且按住 Shift 时升级为 MOVE。
use super::stage::{Filter, ItemKind, StagedItem};
use crate::actions::launcher;
use anyhow::{Context, Result, bail, ensure};
use std::{
    cell::Cell,
    ffi::OsStr,
    mem::ManuallyDrop,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    rc::Rc,
    thread::sleep,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{
            DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_DVASPECT,
            DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED, E_NOTIMPL, E_OUTOFMEMORY, HANDLE, HGLOBAL,
            HWND, OLE_E_ADVISENOTSUPPORTED, POINT,
        },
        System::{
            Com::{
                DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject,
                IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0,
                TYMED_HGLOBAL,
            },
            DataExchange::{
                EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::{
                CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE,
                DROPEFFECT_NONE, DoDragDrop, IDropSource, IDropSource_Impl,
            },
            SystemServices::{MK_LBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS},
        },
        UI::Shell::{
            CFSTR_PREFERREDDROPEFFECT, DROPFILES, ILCreateFromPathW, ILFree, SHCreateStdEnumFmtEtc,
            SHOpenFolderAndSelectItems,
        },
    },
    core::{BOOL, HRESULT, Ref, implement, w},
};

thread_local! {
    static INTERNAL: Cell<bool> = const { Cell::new(false) };
}

/// 暂存舱自身正发起 OLE 拖出时，投放区必须拒绝接收自家投放，避免条目被拖回原处。
pub(super) fn internal_drag() -> bool {
    INTERNAL.with(Cell::get)
}

struct InternalGuard;

impl InternalGuard {
    fn enter() -> Self {
        INTERNAL.with(|flag| flag.set(true));
        Self
    }
}

impl Drop for InternalGuard {
    fn drop(&mut self) {
        INTERNAL.with(|flag| flag.set(false));
    }
}

/// 拖出效果策略：只有含可移动文件且按住 Shift 时才允许 MOVE，避免同盘误移动原文件。
fn preferred_effect(shift: bool, movable: bool) -> u32 {
    if movable && shift {
        DROPEFFECT_MOVE.0
    } else {
        DROPEFFECT_COPY.0
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

fn global_from_bytes(bytes: &[u8]) -> Result<HGLOBAL> {
    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) }?;
    let dst = unsafe { GlobalLock(handle) };
    if dst.is_null() {
        unsafe {
            let _ = windows::Win32::Foundation::GlobalFree(Some(handle));
        }
        bail!("无法分配剪贴板内存");
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(handle);
    }
    Ok(handle)
}

fn hdrop_bytes(files: &[PathBuf]) -> Vec<u8> {
    let mut units = Vec::new();
    for file in files {
        units.extend(file.as_os_str().encode_wide());
        units.push(0);
    }
    units.push(0);
    let mut bytes = vec![0u8; size_of::<DROPFILES>() + units.len() * 2];
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        pt: POINT::default(),
        fNC: BOOL(0),
        fWide: BOOL(1),
    };
    unsafe {
        std::ptr::write_unaligned(bytes.as_mut_ptr().cast::<DROPFILES>(), header);
        let out = bytes.as_mut_ptr().add(size_of::<DROPFILES>()).cast::<u16>();
        std::ptr::copy_nonoverlapping(units.as_ptr(), out, units.len());
    }
    bytes
}

fn text_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn preferred_bytes(value: u32) -> Vec<u8> {
    value.to_le_bytes().to_vec()
}

fn format_etc(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    }
}

fn text_categories(items: &[&StagedItem]) -> u8 {
    items
        .iter()
        .filter(|item| !item.is_file())
        .fold(0, |mask, item| mask | item.kind.category().content_mask())
}

#[derive(Clone, Copy, Debug)]
pub(super) struct DragOutcome {
    pub effect: DROPEFFECT,
    pub delivered_mask: u8,
}

#[implement(IDataObject)]
struct DataObject {
    files: Vec<PathBuf>,
    text: Option<String>,
    url: Option<String>,
    link_format: u16,
    preferred_format: u16,
    preferred: Rc<Cell<u32>>,
    text_categories: u8,
    delivered: Rc<Cell<u8>>,
}

impl DataObject {
    fn supports(&self, id: u16) -> bool {
        (id == CF_HDROP.0 && !self.files.is_empty())
            || (id == CF_UNICODETEXT.0 && self.text.is_some())
            || (id == self.link_format && self.url.is_some())
            || id == self.preferred_format
    }

    fn bytes(&self, format: &FORMATETC) -> Result<Vec<u8>, HRESULT> {
        if format.dwAspect != DVASPECT_CONTENT.0 {
            return Err(DV_E_DVASPECT);
        }
        if format.lindex != -1 {
            return Err(DV_E_LINDEX);
        }
        if format.tymed & TYMED_HGLOBAL.0 as u32 == 0 {
            return Err(DV_E_TYMED);
        }
        if !self.supports(format.cfFormat) {
            return Err(DV_E_FORMATETC);
        }
        if format.cfFormat == CF_HDROP.0 {
            return Ok(hdrop_bytes(&self.files));
        }
        if format.cfFormat == CF_UNICODETEXT.0 {
            return Ok(text_bytes(self.text.as_deref().unwrap_or_default()));
        }
        if format.cfFormat == self.link_format {
            return Ok(text_bytes(self.url.as_deref().unwrap_or_default()));
        }
        Ok(preferred_bytes(self.preferred.get()))
    }

    fn record_delivered(&self, format: u16) {
        let mask = if format == CF_HDROP.0 {
            Filter::Files.content_mask()
        } else if format == CF_UNICODETEXT.0 {
            self.text_categories
        } else if format == self.link_format && self.url.is_some() {
            Filter::Links.content_mask()
        } else {
            0
        };
        self.delivered.set(self.delivered.get() | mask);
    }
}

impl IDataObject_Impl for DataObject_Impl {
    fn GetData(&self, format: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        if format.is_null() {
            return Err(DV_E_FORMATETC.into());
        }
        let format = unsafe { &*format };
        let bytes = self
            .bytes(format)
            .map_err(windows::core::Error::from_hresult)?;
        let handle = match global_from_bytes(&bytes) {
            Ok(handle) => handle,
            Err(_) => return Err(E_OUTOFMEMORY.into()),
        };
        self.record_delivered(format.cfFormat);
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: handle },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        if format.is_null() {
            return DV_E_FORMATETC;
        }
        let format = unsafe { &*format };
        match self.bytes(format) {
            Ok(_) => HRESULT(0),
            Err(hr) => hr,
        }
    }

    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let mut formats = Vec::new();
        if !self.files.is_empty() {
            formats.push(format_etc(CF_HDROP.0));
        }
        if self.text.is_some() {
            formats.push(format_etc(CF_UNICODETEXT.0));
        }
        if self.url.is_some() {
            formats.push(format_etc(self.link_format));
        }
        formats.push(format_etc(self.preferred_format));
        unsafe { SHCreateStdEnumFmtEtc(&formats) }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows::core::Result<()> {
        Err(DV_E_FORMATETC.into())
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
        DV_E_FORMATETC
    }

    fn SetData(
        &self,
        _: *const FORMATETC,
        _: *const STGMEDIUM,
        _: BOOL,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn DAdvise(
        &self,
        _: *const FORMATETC,
        _: u32,
        _: Ref<'_, IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> windows::core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

#[implement(IDropSource)]
struct DropSource {
    preferred: Rc<Cell<u32>>,
    movable: bool,
}

impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        if keys.0 & MK_LBUTTON.0 == 0 {
            return DRAGDROP_S_DROP;
        }
        self.preferred
            .set(preferred_effect(keys.0 & MK_SHIFT.0 != 0, self.movable));
        HRESULT(0)
    }

    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn register_format(name: windows::core::PCWSTR) -> Result<u16> {
    let id = unsafe { RegisterClipboardFormatW(name) } as u16;
    ensure!(id != 0, "无法注册拖拽格式");
    Ok(id)
}

/// 用系统 OLE 发起拖拽；返回实际落点效果（COPY / MOVE / NONE）。
pub(super) fn drag(items: &[&StagedItem]) -> Result<DragOutcome> {
    let live: Vec<&StagedItem> = items.iter().copied().filter(|item| !item.missing).collect();
    ensure!(!live.is_empty(), "没有可拖出的项目");
    let files: Vec<PathBuf> = live
        .iter()
        .filter_map(|item| item.path().map(Path::to_path_buf))
        .collect();
    let movable = !files.is_empty();
    let text = {
        let lines: Vec<String> = live
            .iter()
            .filter(|item| !item.is_file())
            .map(|item| item.plain_text())
            .collect();
        (!lines.is_empty()).then(|| lines.join("\r\n"))
    };
    let text_categories = text_categories(&live);
    let url = match live.as_slice() {
        [item] => match &item.kind {
            ItemKind::Link(url) => Some(url.as_str().to_owned()),
            _ => None,
        },
        _ => None,
    };
    let link_format = if url.is_some() {
        register_format(w!("UniformResourceLocatorW"))?
    } else {
        u16::MAX
    };
    let preferred_format = register_format(CFSTR_PREFERREDDROPEFFECT)?;
    let preferred = Rc::new(Cell::new(DROPEFFECT_COPY.0));
    let delivered = Rc::new(Cell::new(0));
    let data: IDataObject = DataObject {
        files,
        text,
        url,
        link_format,
        preferred_format,
        preferred: preferred.clone(),
        text_categories,
        delivered: delivered.clone(),
    }
    .into();
    let source: IDropSource = DropSource { preferred, movable }.into();
    let allowed = if movable {
        DROPEFFECT_COPY | DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    };
    let mut effect = DROPEFFECT_NONE;
    let hr = {
        let _guard = InternalGuard::enter();
        unsafe { DoDragDrop(&data, &source, allowed, &mut effect) }
    };
    if hr == DRAGDROP_S_CANCEL || hr == DRAGDROP_S_DROP || hr.is_ok() {
        let effect = if hr == DRAGDROP_S_CANCEL {
            DROPEFFECT_NONE
        } else {
            effect
        };
        return Ok(DragOutcome {
            effect,
            delivered_mask: delivered.get(),
        });
    }
    Err(windows::core::Error::from_hresult(hr).into())
}

struct Clipboard;

impl Clipboard {
    fn open(owner: HWND) -> Result<Self> {
        let start = Instant::now();
        loop {
            match unsafe { OpenClipboard(Some(owner)) } {
                Ok(()) => return Ok(Self),
                Err(error) if start.elapsed() >= Duration::from_millis(60) => {
                    return Err(error.into());
                }
                _ => sleep(Duration::from_millis(3)),
            }
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::System::DataExchange::CloseClipboard();
        }
    }
}

fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> Result<()> {
    let handle = global_from_bytes(bytes)?;
    if let Err(error) = unsafe { SetClipboardData(format, Some(HANDLE(handle.0))) } {
        unsafe {
            let _ = windows::Win32::Foundation::GlobalFree(Some(handle));
        }
        return Err(error.into());
    }
    Ok(())
}

pub(super) fn copy_items(owner: HWND, items: &[&StagedItem]) -> Result<()> {
    let live: Vec<&StagedItem> = items.iter().copied().filter(|item| !item.missing).collect();
    ensure!(!live.is_empty(), "没有可复制的项目");
    let files: Vec<PathBuf> = live
        .iter()
        .filter_map(|item| item.path().map(Path::to_path_buf))
        .collect();
    let lines: Vec<String> = live
        .iter()
        .filter(|item| !item.is_file())
        .map(|item| item.plain_text())
        .collect();
    ensure!(!files.is_empty() || !lines.is_empty(), "没有可复制的项目");
    let preferred_format = register_format(CFSTR_PREFERREDDROPEFFECT)?;
    let _clipboard = Clipboard::open(owner)?;
    unsafe { EmptyClipboard()? };
    // 只有文件时不要写入空文本，避免粘贴到微信等应用时抢走文件内容。
    if !lines.is_empty() {
        set_clipboard_bytes(CF_UNICODETEXT.0 as u32, &text_bytes(&lines.join("\r\n")))?;
    }
    if !files.is_empty() {
        set_clipboard_bytes(CF_HDROP.0 as u32, &hdrop_bytes(&files))?;
    }
    set_clipboard_bytes(preferred_format as u32, &preferred_bytes(DROPEFFECT_COPY.0))?;
    Ok(())
}

pub(super) fn open_file(path: &Path, reveal: bool) -> Result<()> {
    if !reveal {
        return launcher::shell(&path.to_string_lossy(), "", "", false);
    }
    let buffer = wide(path.as_os_str());
    let pidl = unsafe { ILCreateFromPathW(windows::core::PCWSTR(buffer.as_ptr())) };
    if pidl.is_null() {
        bail!("无法定位文件：{}", path.display());
    }
    let result = unsafe { SHOpenFolderAndSelectItems(pidl, None, 0) };
    unsafe { ILFree(Some(pidl)) };
    result.context("无法打开文件资源管理器")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_is_default_and_shift_only_moves_files() {
        assert_eq!(preferred_effect(false, true), DROPEFFECT_COPY.0);
        assert_eq!(preferred_effect(false, false), DROPEFFECT_COPY.0);
        assert_eq!(preferred_effect(true, false), DROPEFFECT_COPY.0);
        assert_eq!(preferred_effect(true, true), DROPEFFECT_MOVE.0);
    }

    #[test]
    fn hdrop_contains_wide_double_null_path_list() {
        let bytes = hdrop_bytes(&[PathBuf::from(r"C:\a\b.txt"), PathBuf::from(r"C:\c")]);
        let header = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<DROPFILES>()) };
        assert!(header.fWide.as_bool());
        assert_eq!(header.pFiles as usize, size_of::<DROPFILES>());
        let body = &bytes[size_of::<DROPFILES>()..];
        let (pairs, _) = body.as_chunks::<2>();
        let units: Vec<u16> = pairs
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let text = String::from_utf16_lossy(&units[..units.len() - 1]);
        assert_eq!(text, "C:\\a\\b.txt\0C:\\c\0");
        assert_eq!(*units.last().unwrap(), 0);
    }

    #[test]
    fn text_delivery_tracks_link_and_text_categories() {
        let text = StagedItem {
            id: 1,
            kind: ItemKind::Text("notes".into()),
            missing: false,
            locked: false,
        };
        let link = StagedItem {
            id: 2,
            kind: ItemKind::from_dropped_text("https://example.org".into(), true).unwrap(),
            missing: false,
            locked: false,
        };
        assert_eq!(
            text_categories(&[&text, &link]),
            Filter::Text.content_mask() | Filter::Links.content_mask()
        );
    }

    #[test]
    fn data_object_records_requested_content_formats() {
        let delivered = Rc::new(Cell::new(0));
        let data = DataObject {
            files: vec![PathBuf::from("file.txt")],
            text: Some("notes".into()),
            url: Some("https://example.org".into()),
            link_format: 0xC001,
            preferred_format: 0xC002,
            preferred: Rc::new(Cell::new(DROPEFFECT_COPY.0)),
            text_categories: Filter::Text.content_mask() | Filter::Links.content_mask(),
            delivered: delivered.clone(),
        };
        data.record_delivered(CF_HDROP.0);
        data.record_delivered(CF_UNICODETEXT.0);
        data.record_delivered(data.link_format);
        data.record_delivered(data.preferred_format);
        assert_eq!(
            delivered.get(),
            Filter::Files.content_mask()
                | Filter::Text.content_mask()
                | Filter::Links.content_mask()
        );
    }
}
