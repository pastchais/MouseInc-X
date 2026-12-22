use crate::{enhance, gesture, hotkeys::side, presentation::echo};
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
    let was_visible = RADIAL_VISIBLE.with(|c| c.replace(visible));
    if visible && !was_visible {
        echo::dismiss_mouse();
        side::cancel();
        crate::drag_tools::cancel();
        enhance::window_enhance::cancel();
    }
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
            | WM_XBUTTONDOWN
            | WM_XBUTTONUP
            | WM_MOUSEMOVE
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
    ) {
        return unsafe { CallNextHookEx(None, code, w, l) };
    }
    let info = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
    if info.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0
        || RADIAL_VISIBLE.with(Cell::get)
    {
        return unsafe { CallNextHookEx(None, code, w, l) };
    }
    if msg == WM_XBUTTONUP && side::on_mouse_hook(msg, info) {
        return LRESULT(1);
    }

    // Priority 0: DragTools Bay / SelectionBar hit priority & click-summon during drag
    match crate::drag_tools::on_mouse_hook(msg, info) {
        crate::drag_tools::HookAction::Consume => return LRESULT(1),
        crate::drag_tools::HookAction::BypassToTarget => {
            echo::observe_mouse(msg, info);
            return unsafe { CallNextHookEx(None, code, w, l) };
        }
        crate::drag_tools::HookAction::Continue => {}
    }

    // Priority 1: WindowEnhance Alt+Drag / Alt+Resize
    if enhance::window_enhance::on_drag_hook(msg, info) {
        return LRESULT(1);
    }
    if msg == WM_XBUTTONDOWN && side::on_mouse_hook(msg, info) {
        return LRESULT(1);
    }
    // Priority 2: MouseGesture (right-button gestures & right-hold wheel switch)
    match gesture::on_mouse_hook(msg, info) {
        gesture::HookResult::Consume => return LRESULT(1),
        gesture::HookResult::PassThrough => {
            crate::drag_tools::observe_mouse(msg, info);
            echo::observe_mouse(msg, info);
            return unsafe { CallNextHookEx(None, code, w, l) };
        }
        gesture::HookResult::Continue => {}
    }
    // Priority 3: WheelEdge (screen edge scroll / middle click)
    if enhance::wheel_edge::on_mouse_hook(msg, info) {
        return LRESULT(1);
    }
    // Priority 4: WindowEnhance wheel-through & natural scroll
    let handled_wheel = enhance::window_enhance::on_wheel_hook(msg, info);
    crate::drag_tools::observe_mouse(msg, info);
    echo::observe_mouse(msg, info);
    if handled_wheel {
        return LRESULT(1);
    }

    unsafe { CallNextHookEx(None, code, w, l) }
}

/// Single shared low-level mouse hook owned by the daemon.
/// Installed strictly when at least one hook-dependent module
/// (`MouseGesture`, `WheelEdge`, `WindowEnhance`, or mouse feedback) is running.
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
        side::cancel();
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
