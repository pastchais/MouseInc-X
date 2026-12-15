use crate::{enhance, gesture};
use anyhow::Result;
use std::cell::Cell;
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

thread_local! {
    static RADIAL_VISIBLE: Cell<bool> = const { Cell::new(false) };
}

pub fn set_radial_visible(visible: bool) {
    RADIAL_VISIBLE.with(|c| c.set(visible));
}

unsafe extern "system" fn shared_hook_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code < 0 {
        return unsafe { CallNextHookEx(None, code, w, l) };
    }
    let msg = w.0 as u32;
    if !matches!(
        msg,
        WM_RBUTTONDOWN
            | WM_RBUTTONUP
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_MBUTTONDOWN
            | WM_MBUTTONUP
            | WM_MOUSEMOVE
            | WM_MOUSEWHEEL
    ) {
        return unsafe { CallNextHookEx(None, code, w, l) };
    }
    let info = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
    if info.flags & LLMHF_INJECTED != 0 || RADIAL_VISIBLE.with(Cell::get) {
        return unsafe { CallNextHookEx(None, code, w, l) };
    }

    // Priority 1: WindowEnhance Alt+Drag / Alt+Resize
    if enhance::window_enhance::on_drag_hook(msg, info) {
        return LRESULT(1);
    }
    // Priority 2: MouseGesture (right-button gestures & right-hold wheel switch)
    if gesture::on_mouse_hook(msg, info) {
        return LRESULT(1);
    }
    // Priority 3: WheelEdge (screen edge scroll / middle click)
    if enhance::wheel_edge::on_mouse_hook(msg, info) {
        return LRESULT(1);
    }
    // Priority 4: WindowEnhance wheel-through & natural scroll
    if enhance::window_enhance::on_wheel_hook(msg, info) {
        return LRESULT(1);
    }

    unsafe { CallNextHookEx(None, code, w, l) }
}

/// Single shared low-level mouse hook owned by the daemon.
/// Installed strictly when at least one hook-dependent module
/// (`MouseGesture`, `WheelEdge`, `WindowEnhance`) is running.
#[derive(Default)]
pub struct MouseHook {
    hook: Option<HHOOK>,
}

impl MouseHook {
    pub fn sync(&mut self, needed: bool) -> Result<()> {
        if needed && self.hook.is_none() {
            unsafe {
                let module = GetModuleHandleW(None)?;
                let hook =
                    SetWindowsHookExW(WH_MOUSE_LL, Some(shared_hook_proc), Some(module.into()), 0)?;
                self.hook = Some(hook);
            }
        } else if !needed {
            self.disable();
        }
        Ok(())
    }

    pub fn disable(&mut self) {
        if let Some(hook) = self.hook.take() {
            unsafe {
                let _ = UnhookWindowsHookEx(hook);
            }
        }
    }

    pub fn hooked(&self) -> bool {
        self.hook.is_some()
    }
}

impl Drop for MouseHook {
    fn drop(&mut self) {
        self.disable();
    }
}
