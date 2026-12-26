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
    UI::WindowsAndMessaging::{MSG, PM_NOREMOVE, PeekMessageW, WM_USER},
};

pub(crate) fn wait_hook_messages(duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        let mut message = MSG::default();
        unsafe {
            let _ = PeekMessageW(&mut message, None, WM_USER, WM_USER, PM_NOREMOVE);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        sleep(remaining.min(Duration::from_millis(1)));
    }
}

fn text_units(units: &[u16]) -> &[u16] {
    &units[..units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len())]
}

fn history_candidate(units: &[u16], max_chars: usize) -> Option<String> {
    let max_units = max_chars.saturating_mul(2);
    let length = units.len().min(max_units.saturating_add(1));
    let text = text_units(&units[..length]);
    (text.len() <= max_units).then(|| String::from_utf16_lossy(text))
}

struct Clipboard;
impl Clipboard {
    fn open(owner: HWND) -> Result<Self> {
        let start = Instant::now();
        loop {
            match unsafe { OpenClipboard(Some(owner)) } {
                Ok(()) => return Ok(Self),
                Err(e) if start.elapsed() >= Duration::from_millis(60) => return Err(e.into()),
                _ => wait_hook_messages(Duration::from_millis(3)),
            }
        }
    }
    fn text(&self) -> Result<String> {
        self.read_units(|units| String::from_utf16_lossy(text_units(units)))
    }
    fn read_units<Value>(&self, read: impl FnOnce(&[u16]) -> Value) -> Result<Value> {
        unsafe {
            let h = HGLOBAL(GetClipboardData(CF_UNICODETEXT.0 as u32)?.0);
            let size = GlobalSize(h) / 2;
            let data = GlobalLock(h).cast::<u16>();
            ensure!(!data.is_null(), "剪贴板读取失败");
            let units = std::slice::from_raw_parts(data, size);
            let text = read(units);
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

fn restore_selection_clipboard(
    clipboard: &Clipboard,
    copied_sequence: u32,
    backup: Vec<Format>,
) -> Result<()> {
    if sequence() == copied_sequence {
        clipboard.restore(backup)?;
    }
    Ok(())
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
        wait_hook_messages(Duration::from_millis(3));
    }
    let copied_seq = sequence();
    let clipboard = Clipboard::open(owner)?;
    let text = clipboard.text();
    restore_selection_clipboard(&clipboard, copied_seq, backup)?;
    text.context("选区没有文本")
}
pub fn selected_text(owner: HWND, target: HWND) -> Result<String> {
    selected(owner, target)
}
pub fn clipboard_text(owner: HWND) -> Result<String> {
    Clipboard::open(owner)?.text()
}

pub fn clipboard_history_candidate(owner: HWND, max_chars: usize) -> Result<Option<String>> {
    Clipboard::open(owner)?.read_units(|units| history_candidate(units, max_chars))
}

pub(crate) fn validate_cmd_data(value: &str) -> Result<()> {
    ensure!(
        !value.chars().any(char::is_control),
        "剪贴板或选区内容包含无法安全传递给 cmd.exe 的控制字符"
    );

    Ok(())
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
    wait_hook_messages(Duration::from_millis(100));
    let clipboard = Clipboard::open(owner)?;
    if sequence() == written {
        clipboard.restore(backup)?;
    }
    sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_history_bounds_utf16_before_decoding() {
        for limit in [1, 256, 16_384] {
            for sample in ["Z", "中", "😺", " ", "\u{fffd}"] {
                for count in [limit - 1, limit, limit + 1, 2 * limit + 1] {
                    let mut units: Vec<_> = sample.repeat(count).encode_utf16().collect();
                    for padded in [false, true] {
                        if padded {
                            units.push(0);
                            units.resize(units.len() + 1024, 65);
                        }
                        let original = String::from_utf16_lossy(text_units(&units));
                        let expected = (original.chars().count() <= limit).then_some(original);
                        assert_eq!(
                            history_candidate(&units, limit)
                                .filter(|text| text.chars().count() <= limit),
                            expected
                        );
                    }
                }
            }
        }
        assert_eq!(history_candidate(&[0xd800, 0], 1).as_deref(), Some("�"));
        assert!(history_candidate(&vec![65; 4_194_304], 16_384).is_none());
    }
    use crate::{
        config::{Action, Config},
        modules::context::InvocationContext,
    };
    use std::{fs, path::Path, thread, time::Instant};

    struct ClipboardOwner(HWND);

    impl ClipboardOwner {
        fn new() -> Result<Self> {
            let window = unsafe {
                windows::Win32::UI::WindowsAndMessaging::CreateWindowExW(
                    Default::default(),
                    windows::core::w!("STATIC"),
                    windows::core::w!("MouseInc clipboard test"),
                    windows::Win32::UI::WindowsAndMessaging::WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?.into()),
                    None,
                )?
            };
            Ok(Self(window))
        }
    }

    impl Drop for ClipboardOwner {
        fn drop(&mut self) {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0);
            }
        }
    }

    fn execute_with_clipboard(command: String, text: &str) -> Result<()> {
        let completion_directory = tempfile::tempdir()?;
        let completion = completion_directory.path().join("completed");
        let _resource_lock = crate::audit_windows_tests::resource_test_lock();
        let lock = crate::audit_windows_tests::clipboard_test_lock();
        let owner = ClipboardOwner::new()?;
        let clipboard = Clipboard::open(owner.0)?;
        let backup = clipboard.write_text(text)?;
        let written = sequence();
        drop(clipboard);

        let action = Action::RunCommand {
            command: format!("{command}&type nul > \"{}\"", completion.display()),
            hidden: true,
        };
        let result = crate::actions::execute(
            owner.0,
            &InvocationContext::default(),
            &action,
            &Config::default(),
        );
        let clipboard = Clipboard::open(owner.0)?;
        if sequence() == written {
            clipboard.restore(backup)?;
        }
        drop(clipboard);
        drop(lock);
        result?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while !completion.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        ensure!(completion.exists(), "RunCommand 测试子进程没有完成");
        Ok(())
    }

    fn wait_for_output_or_marker(output: &Path, marker: &Path) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !output.exists() && !marker.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn clipboard_special_characters_are_literal_shell_data() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("clipboard-output.txt");
        let marker = dir.path().join("clipboard-injected.txt");
        let text = format!("literal & echo injected > \"{}\" & tail", marker.display());
        let command = format!("echo %clipboard% > \"{}\"", output.display());

        execute_with_clipboard(command, &text)?;
        wait_for_output_or_marker(&output, &marker);

        assert!(!marker.exists(), "clipboard data executed a second command");
        assert_eq!(fs::read_to_string(output)?.trim_end(), text);
        Ok(())
    }

    #[test]
    fn empty_clipboard_value_is_preserved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let empty_output = dir.path().join("empty.txt");
        let result = execute_with_clipboard(
            format!("echo %clipboard% > \"{}\"", empty_output.display()),
            "",
        );
        result?;
        wait_for_output_or_marker(&empty_output, &dir.path().join("unexpected-marker"));
        assert_eq!(fs::read_to_string(empty_output)?, "\r\n");
        Ok(())
    }

    #[test]
    fn failed_empty_selection_restores_an_initially_empty_clipboard() -> Result<()> {
        let _resource_lock = crate::audit_windows_tests::resource_test_lock();
        let _lock = crate::audit_windows_tests::clipboard_test_lock();
        let owner = ClipboardOwner::new()?;
        let clipboard = Clipboard::open(owner.0)?;
        let original = clipboard.snapshot()?;
        let result = (|| {
            clipboard.restore(Vec::new())?;
            let backup = clipboard.snapshot()?;
            unsafe { EmptyClipboard()? };
            let copied_sequence = sequence();
            ensure!(
                clipboard.text().is_err(),
                "复制空选区应留下没有文本的剪贴板"
            );
            restore_selection_clipboard(&clipboard, copied_sequence, backup)?;
            ensure!(clipboard.text().is_err(), "空剪贴板应保持为空");
            clipboard.write_text("新复制的文本")?;
            let newer_sequence = sequence();
            let newer_backup = clipboard.snapshot()?;
            restore_selection_clipboard(&clipboard, copied_sequence, newer_backup)?;
            ensure!(sequence() == newer_sequence, "恢复旧选区不得覆盖后续复制");
            ensure!(clipboard.text()? == "新复制的文本", "应保留后续复制的内容");
            Ok(())
        })();
        let restore = clipboard.restore(original);
        result?;
        restore?;
        Ok(())
    }

    #[test]
    fn control_clipboard_value_is_rejected_instead_of_reported_success() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("unicode.txt");
        let result = execute_with_clipboard(
            format!("echo %clipboard% > \"{}\"", output.display()),
            concat!("line", "\r", "\n", "next"),
        );
        let error = result.expect_err("control characters must be rejected explicitly");
        assert!(error.to_string().contains("控制字符"), "{error:#}");
        Ok(())
    }

    #[test]
    fn unicode_clipboard_value_is_accepted() {
        assert!(validate_cmd_data("中文用户目录🐈").is_ok());
    }

    #[test]
    fn explicit_run_command_operators_do_not_change_clipboard_data() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("explicit-shell-output.txt");
        let marker = dir.path().join("explicit-shell-injected.txt");
        let text = format!("literal & echo injected > \"{}\" & tail", marker.display());
        let command = format!(
            "echo begin > \"{}\" && echo %clipboard% >> \"{}\" && echo end >> \"{}\"",
            output.display(),
            output.display(),
            output.display()
        );

        execute_with_clipboard(command, &text)?;
        wait_for_output_or_marker(&output, &marker);

        assert!(!marker.exists(), "clipboard data executed a second command");
        assert_eq!(
            fs::read_to_string(output)?,
            format!("begin  \r\n{text}  \r\nend \r\n")
        );
        Ok(())
    }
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
