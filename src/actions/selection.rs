use super::input_sim;
use anyhow::{Context, Result, bail, ensure};
use std::{
    fmt::Write,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
    thread::sleep,
    time::{Duration, Instant},
};

static INTERNAL_DEPTH: AtomicUsize = AtomicUsize::new(0);
static LAST_INTERNAL_SEQ: AtomicU64 = AtomicU64::new(u64::MAX);

struct InternalGuard {
    entered_seq: u32,
}
impl InternalGuard {
    fn enter() -> Self {
        INTERNAL_DEPTH.fetch_add(1, Ordering::SeqCst);
        Self {
            entered_seq: sequence(),
        }
    }
}
impl Drop for InternalGuard {
    fn drop(&mut self) {
        let after = sequence();
        if after != self.entered_seq {
            LAST_INTERNAL_SEQ.store(u64::from(after), Ordering::SeqCst);
        }
        INTERNAL_DEPTH.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn is_internal_op() -> bool {
    INTERNAL_DEPTH.load(Ordering::SeqCst) > 0
}

pub fn current_sequence() -> u32 {
    sequence()
}

pub fn is_internal_sequence(seq: u32) -> bool {
    LAST_INTERNAL_SEQ.load(Ordering::SeqCst) == u64::from(seq)
}
use windows::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{DataExchange::*, Memory::*, Ole::*},
};

struct Clipboard;
impl Clipboard {
    fn open(owner: HWND) -> Result<Self> {
        let start = Instant::now();
        loop {
            match unsafe { OpenClipboard(Some(owner)) } {
                Ok(()) => return Ok(Self),
                Err(e) if start.elapsed() >= Duration::from_millis(60) => return Err(e.into()),
                _ => sleep(Duration::from_millis(3)),
            }
        }
    }
    fn text(&self) -> Result<String> {
        unsafe {
            let h = HGLOBAL(GetClipboardData(CF_UNICODETEXT.0 as u32)?.0);
            let size = GlobalSize(h) / 2;
            let data = GlobalLock(h).cast::<u16>();
            ensure!(!data.is_null(), "剪贴板读取失败");
            let units = std::slice::from_raw_parts(data, size);
            let text = String::from_utf16_lossy(
                &units[..units.iter().position(|&x| x == 0).unwrap_or(size)],
            );
            let _ = GlobalUnlock(h);
            Ok(text)
        }
    }
    fn snapshot(&self) -> Result<Vec<Format>> {
        let mut formats = vec![];
        let mut id = 0;
        unsafe {
            loop {
                SetLastError(ERROR_SUCCESS);
                id = EnumClipboardFormats(id);
                if id == 0 {
                    ensure!(GetLastError() == ERROR_SUCCESS, "枚举剪贴板失败");
                    break;
                }
                // Skip Windows auto-synthesized/display/private formats that cannot be duplicated.
                if (0x200..=0x3ff).contains(&id) || matches!(id, 1 | 3 | 7 | 16 | 0x80..=0x8e) {
                    continue;
                }
                let Ok(handle) = GetClipboardData(id) else {
                    continue;
                };
                let data = OleDuplicateData(handle, CLIPBOARD_FORMAT(id as u16), GMEM_MOVEABLE);
                if data.is_invalid() {
                    continue;
                }
                formats.push(Format { id, data });
            }
        }
        Ok(formats)
    }
    fn restore(&self, mut formats: Vec<Format>) -> Result<()> {
        unsafe {
            EmptyClipboard()?;
            let mut errors = vec![];
            for f in &mut formats {
                if SetClipboardData(f.id, Some(f.data)).is_ok() {
                    f.data = HANDLE::default();
                } else {
                    errors.push(f.id);
                }
            }
            ensure!(errors.is_empty(), "未能恢复剪贴板格式 {errors:?}");
        }
        Ok(())
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}
struct Format {
    id: u32,
    data: HANDLE,
}
impl Drop for Format {
    fn drop(&mut self) {
        if self.data.is_invalid() {
            return;
        }
        unsafe {
            match self.id {
                2 | 9 | 0x82 => {
                    let _ = DeleteObject(HGDIOBJ(self.data.0));
                }
                14 | 0x8e => {
                    let _ = DeleteEnhMetaFile(Some(HENHMETAFILE(self.data.0)));
                }
                _ => {
                    let _ = GlobalFree(Some(HGLOBAL(self.data.0)));
                }
            }
        }
    }
}
fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}
fn selected(owner: HWND, target: HWND) -> Result<String> {
    let _guard = InternalGuard::enter();
    let backup = Clipboard::open(owner)?.snapshot()?;
    let before = sequence();
    input_sim::chord(target, "Ctrl+C")?;
    let start = Instant::now();
    while sequence() == before {
        if start.elapsed() >= Duration::from_millis(150) {
            bail!("150 ms 内未复制到选中文字");
        }
        sleep(Duration::from_millis(3));
    }
    let copied_seq = sequence();
    let clipboard = Clipboard::open(owner)?;
    let text = clipboard.text();
    if sequence() == copied_seq && !backup.is_empty() {
        let _ = clipboard.restore(backup);
    }
    text.context("选区没有文本")
}
pub fn selected_text(owner: HWND, target: HWND) -> Result<String> {
    selected(owner, target)
}
pub fn clipboard_text(owner: HWND) -> Result<String> {
    Clipboard::open(owner)?.text()
}
pub fn copy_text(owner: HWND, text: &str) -> Result<()> {
    Clipboard::open(owner)?.write_text(text).map(drop)
}

pub fn paste(owner: HWND, target: HWND, text: &str) -> Result<()> {
    if text.len() <= 128 && !text.contains(['\r', '\n', '\t']) {
        return input_sim::unicode(target, text);
    }
    let _guard = InternalGuard::enter();
    let clipboard = Clipboard::open(owner)?;
    let backup = clipboard.write_text(text)?;
    drop(clipboard);
    let written = sequence();
    let sent = input_sim::chord(target, "Ctrl+V");
    sleep(Duration::from_millis(100));
    let clipboard = Clipboard::open(owner)?;
    if sequence() == written {
        clipboard.restore(backup)?;
    }
    sent
}

impl Clipboard {
    fn write_text(&self, text: &str) -> Result<Vec<Format>> {
        let backup = self.snapshot()?;
        let units: Vec<_> = text.encode_utf16().chain([0]).collect();
        let data = unsafe { GlobalAlloc(GMEM_MOVEABLE, units.len() * 2)? };
        let mut format = Format {
            id: CF_UNICODETEXT.0 as u32,
            data: HANDLE(data.0),
        };
        unsafe {
            let dst = GlobalLock(data).cast::<u16>();
            ensure!(!dst.is_null(), "剪贴板分配失败");
            dst.copy_from_nonoverlapping(units.as_ptr(), units.len());
            let _ = GlobalUnlock(data);
            EmptyClipboard()?;
            if let Err(e) = SetClipboardData(format.id, Some(format.data)) {
                self.restore(backup)?;
                return Err(e.into());
            }
            format.data = HANDLE::default();
        }
        Ok(backup)
    }
}
fn encode(s: &str) -> String {
    let mut result = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            result.push(b as char);
        } else {
            write!(&mut result, "%{b:02X}").unwrap();
        }
    }
    result
}
pub fn expand(owner: HWND, target: HWND, url: &str) -> Result<String> {
    let mut result = url.to_owned();
    if result.contains("%clipboard%") {
        result = result.replace("%clipboard%", &encode(&Clipboard::open(owner)?.text()?));
    }
    if result.contains("%selection%") {
        result = result.replace("%selection%", &encode(&selected(owner, target)?));
    }
    Ok(result)
}
#[test]
fn utf8_url() {
    assert_eq!(encode("中 文+&%"), "%E4%B8%AD%20%E6%96%87%2B%26%25");
}
