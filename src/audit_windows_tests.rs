#![cfg(windows)]

use std::{
    fs,
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{
            DataExchange::{CloseClipboard, GetOpenClipboardWindow, OpenClipboard},
            Threading::{GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources},
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, HWND_MESSAGE, SendMessageW, WM_USER, WS_POPUP,
        },
    },
    core::w,
};

fn gui_resources() -> (u32, u32) {
    unsafe {
        (
            GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS),
            GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS),
        )
    }
}

pub(crate) fn resource_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().unwrap()
}

pub(crate) fn clipboard_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap()
}

fn message_window() -> Result<HWND> {
    unsafe {
        Ok(CreateWindowExW(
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
        )?)
    }
}

struct ClipboardChild(Child);

impl Drop for ClipboardChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "Child-process fixture: requires clipboard owner handshake paths."]
fn clipboard_lock_child_process() -> Result<()> {
    let ready = std::env::var_os("MOUSEINC_AUDIT_CLIPBOARD_READY")
        .context("clipboard child fixture requires MOUSEINC_AUDIT_CLIPBOARD_READY")?;
    let release = std::env::var_os("MOUSEINC_AUDIT_CLIPBOARD_RELEASE")
        .context("clipboard child fixture requires MOUSEINC_AUDIT_CLIPBOARD_RELEASE")?;
    let owner = message_window()?;
    unsafe { OpenClipboard(Some(owner))? };
    fs::write(ready, b"locked")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !std::path::Path::new(&release).exists() && Instant::now() < deadline {
        sleep(Duration::from_millis(10));
    }
    unsafe {
        CloseClipboard()?;
        DestroyWindow(owner)?;
    }
    Ok(())
}

#[test]
fn clipboard_busy_fails_within_existing_retry_window_and_recovers() -> Result<()> {
    let _resource_lock = resource_test_lock();
    let _lock = clipboard_test_lock();
    let directory = tempfile::tempdir()?;
    let ready = directory.path().join("clipboard-ready");
    let release = directory.path().join("clipboard-release");
    let owner = message_window()?;
    let mut presentation = crate::presentation::Presentation::new(owner);
    presentation.sync(&crate::config::Config::default(), true)?;
    let mut child = ClipboardChild(
        Command::new(std::env::current_exe()?)
            .args([
                "--ignored",
                "--exact",
                "audit_windows_tests::clipboard_lock_child_process",
            ])
            .env("MOUSEINC_AUDIT_CLIPBOARD_READY", &ready)
            .env("MOUSEINC_AUDIT_CLIPBOARD_RELEASE", &release)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let ready_deadline = Instant::now() + Duration::from_secs(2);
    while !ready.exists() && Instant::now() < ready_deadline {
        if let Some(status) = child.0.try_wait()? {
            anyhow::bail!("clipboard-holder child exited before acquiring clipboard: {status}");
        }
        sleep(Duration::from_millis(5));
    }
    anyhow::ensure!(
        ready.exists(),
        "clipboard-holder child did not acquire clipboard"
    );
    anyhow::ensure!(
        !unsafe { GetOpenClipboardWindow()? }.is_invalid(),
        "clipboard owner window is not visible to the parent process"
    );

    let start = Instant::now();
    let result = crate::actions::selection::clipboard_text(owner);
    let elapsed = start.elapsed();
    anyhow::ensure!(
        result.is_err(),
        "clipboard read succeeded while another process owned it"
    );
    anyhow::ensure!(
        elapsed < Duration::from_millis(500),
        "clipboard retry exceeded watchdog"
    );

    fs::write(&release, b"release")?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = child.0.try_wait()? {
            anyhow::ensure!(status.success(), "clipboard-holder child failed: {status}");
            break;
        }
        if Instant::now() >= deadline {
            anyhow::bail!("clipboard-holder child ignored release request");
        }
        sleep(Duration::from_millis(5));
    }
    unsafe { OpenClipboard(None)? };
    unsafe { CloseClipboard()? };
    drop(presentation);
    unsafe { DestroyWindow(owner)? };
    Ok(())
}

#[test]
fn clipboard_wait_dispatches_pending_hook_thread_messages() -> Result<()> {
    let _resource_lock = resource_test_lock();
    let owner = message_window()?;
    let owner_raw = owner.0 as isize;
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let owner = HWND(owner_raw as *mut _);
        let result = unsafe { SendMessageW(owner, WM_USER + 1, Some(WPARAM(1)), Some(LPARAM(2))) };
        let _ = sender.send(result);
    });
    crate::actions::selection::wait_hook_messages(Duration::from_millis(20));
    assert!(
        receiver.recv_timeout(Duration::from_secs(1)).is_ok(),
        "hook-thread wait must dispatch a pending sent message"
    );
    worker.join().unwrap();
    unsafe { DestroyWindow(owner)? };
    Ok(())
}

#[test]
fn invalid_hwnd_input_is_rejected_before_send_input() -> Result<()> {
    let invalid = HWND::default();
    let ctx = crate::modules::context::InvocationContext {
        target_hwnd: invalid,
        ..Default::default()
    };
    let chord = crate::actions::execute(
        invalid,
        &ctx,
        &crate::config::Action::SendKeys {
            keys: "Ctrl+C".into(),
        },
        &crate::config::Config::default(),
    );
    assert!(
        chord.is_err(),
        "invalid target must not report SendInput success"
    );
    Ok(())
}

#[test]
fn invalid_hwnd_window_action_returns_an_error() -> Result<()> {
    let ctx = crate::modules::context::InvocationContext::default();
    let result = crate::actions::execute(
        HWND::default(),
        &ctx,
        &crate::config::Action::WindowOp {
            op: crate::config::WindowOp::Close,
        },
        &crate::config::Config::default(),
    );
    assert!(
        result.is_err(),
        "closed HWND must not report a window action success"
    );
    Ok(())
}

#[test]
fn live_echo_visibility_hooks_start_and_stop_without_blocking() -> Result<()> {
    let owner = message_window()?;
    let result = (|| {
        let mut presentation = crate::presentation::Presentation::new(owner);
        presentation.sync(&crate::config::Config::default(), true)?;
        assert!(presentation.active());
        drop(presentation);
        Ok(())
    })();
    unsafe { DestroyWindow(owner)? };
    result
}

#[test]
fn hicon_create_destroy_keeps_gui_resources_near_baseline() -> Result<()> {
    let _lock = resource_test_lock();
    let cfg = crate::config::Config::default();
    let before = gui_resources();
    for _ in 0..32 {
        let icon = crate::theme::create_hicon(32, &cfg.theme)?;
        unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyIcon(icon)? };
    }
    let after = gui_resources();
    assert!(
        after.0 <= before.0 + 4,
        "GDI resources grew from {} to {}",
        before.0,
        after.0
    );
    assert!(
        after.1 <= before.1 + 4,
        "USER resources grew from {} to {}",
        before.1,
        after.1
    );
    Ok(())
}

#[test]
fn hicon_resources_do_not_grow_after_repeated_batches() -> Result<()> {
    let _lock = resource_test_lock();
    let cfg = crate::config::Config::default();
    let before = gui_resources();
    for _ in 0..16 {
        for _ in 0..8 {
            let icon = crate::theme::create_hicon(16, &cfg.theme)?;
            unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyIcon(icon)? };
        }
    }
    let after = gui_resources();
    assert!(
        after.0 <= before.0 + 4,
        "GDI resources grew across batches: {before:?} -> {after:?}"
    );
    assert!(
        after.1 <= before.1 + 4,
        "USER resources grew across batches: {before:?} -> {after:?}"
    );
    Ok(())
}
