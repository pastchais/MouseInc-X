use super::WINDOW_ENHANCE_EVENT;
use crate::{
    config::Config,
    modules::{ModuleId, context},
    pointer,
};
use std::{cell::RefCell, collections::VecDeque};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy)]
enum DragMode {
    Move,
    Resize { left: bool, top: bool },
}

#[derive(Clone, Copy)]
struct DragSession {
    hwnd: HWND,
    button_up: u32,
    start_pt: POINT,
    start_rect: RECT,
    mode: DragMode,
}

enum EnhanceEvent {
    ApplyDrag(DragSession, POINT),
    ForwardWheel { hwnd: HWND, delta: i16, pt: POINT },
    InjectWheel(i16),
}

struct WindowEnhanceState {
    hwnd: HWND,
    enabled: bool,
    global_enabled: bool,
    alt_drag: bool,
    alt_resize: bool,
    wheel_through: bool,
    wheel_natural: bool,
    pause_in_fullscreen: bool,
    excluded_apps: Vec<String>,
    app_overrides: Vec<(String, bool)>,
    drag: Option<DragSession>,
    pending_drag: Option<(DragSession, POINT)>,
    events: VecDeque<EnhanceEvent>,
}

impl Default for WindowEnhanceState {
    fn default() -> Self {
        Self {
            hwnd: HWND::default(),
            enabled: false,
            global_enabled: false,
            alt_drag: true,
            alt_resize: true,
            wheel_through: false,
            wheel_natural: false,
            pause_in_fullscreen: true,
            excluded_apps: vec![],
            app_overrides: vec![],
            drag: None,
            pending_drag: None,
            events: VecDeque::new(),
        }
    }
}

impl WindowEnhanceState {
    fn allowed(&self, process: &str) -> bool {
        if self
            .excluded_apps
            .iter()
            .any(|a| a.eq_ignore_ascii_case(process))
        {
            return false;
        }
        if let Some((_, on)) = self
            .app_overrides
            .iter()
            .find(|(app, _)| app.eq_ignore_ascii_case(process))
        {
            return *on;
        }
        self.global_enabled
    }

    fn wake(&self) {
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WINDOW_ENHANCE_EVENT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

thread_local! {
    static STATE: RefCell<WindowEnhanceState> = RefCell::new(WindowEnhanceState::default());
}

pub fn init(hwnd: HWND) {
    STATE.with(|c| c.borrow_mut().hwnd = hwnd);
}

pub fn sync(enabled: bool, cfg: &Config) {
    STATE.with(|c| {
        let mut s = c.borrow_mut();
        s.enabled = enabled;
        s.global_enabled = cfg.modules[&ModuleId::WindowEnhance];
        s.alt_drag = cfg.window_enhance.alt_drag;
        s.alt_resize = cfg.window_enhance.alt_resize;
        s.wheel_through = cfg.window_enhance.wheel_through;
        s.wheel_natural = cfg.window_enhance.wheel_natural;
        s.pause_in_fullscreen = cfg.window_enhance.pause_in_fullscreen;
        s.excluded_apps = cfg.window_enhance.excluded_apps.clone();
        s.app_overrides = cfg
            .app_profiles
            .iter()
            .filter_map(|(app, policy)| {
                policy
                    .modules
                    .get(&ModuleId::WindowEnhance)
                    .map(|&on| (app.clone(), on))
            })
            .collect();
        if !enabled {
            s.drag = None;
            s.pending_drag = None;
            s.events.clear();
        }
    });
}

pub fn cancel() {
    STATE.with(|c| {
        let mut s = c.borrow_mut();
        s.drag = None;
        s.pending_drag = None;
    });
}

fn find_draggable_window(pt: POINT, require_resizable: bool) -> Option<(HWND, RECT)> {
    unsafe {
        let hit = WindowFromPoint(pt);
        if hit.is_invalid() {
            return None;
        }
        let root = GetAncestor(hit, GA_ROOT);
        if root.is_invalid() || context::shell_window(root) || IsZoomed(root).as_bool() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(root, Some(&mut pid));
        if pid == std::process::id() {
            return None;
        }
        let style = GetWindowLongW(root, GWL_STYLE) as u32;
        if style & WS_CHILD.0 != 0 {
            return None;
        }
        if require_resizable && (style & WS_THICKFRAME.0 == 0) {
            return None;
        }
        let mut rect = RECT::default();
        GetWindowRect(root, &mut rect).ok()?;
        Some((root, rect))
    }
}

pub fn on_drag_hook(msg: u32, info: &MSLLHOOKSTRUCT) -> bool {
    STATE.with(|cell| {
        let Ok(mut s) = cell.try_borrow_mut() else {
            return false;
        };
        if !s.enabled {
            return false;
        }
        match msg {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                if s.drag.is_some() || !pointer::down(VK_MENU.0) {
                    return false;
                }
                let is_resize = msg == WM_RBUTTONDOWN;
                if (is_resize && !s.alt_resize) || (!is_resize && !s.alt_drag) {
                    return false;
                }
                let fg = unsafe { GetForegroundWindow() };
                if s.pause_in_fullscreen && context::fullscreen(fg) {
                    return false;
                }
                let Some((target, rect)) = find_draggable_window(info.pt, is_resize) else {
                    return false;
                };
                let proc_name = context::process_name(target);
                if !proc_name.is_empty() && !s.allowed(&proc_name) {
                    return false;
                }
                let mode = if is_resize {
                    let mid_x = (rect.left + rect.right) / 2;
                    let mid_y = (rect.top + rect.bottom) / 2;
                    DragMode::Resize {
                        left: info.pt.x < mid_x,
                        top: info.pt.y < mid_y,
                    }
                } else {
                    DragMode::Move
                };
                s.drag = Some(DragSession {
                    hwnd: target,
                    button_up: if is_resize {
                        WM_RBUTTONUP
                    } else {
                        WM_LBUTTONUP
                    },
                    start_pt: info.pt,
                    start_rect: rect,
                    mode,
                });
                true
            }
            WM_MOUSEMOVE => {
                if let Some(session) = s.drag {
                    s.pending_drag = Some((session, info.pt));
                    s.wake();
                }
                false
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                if let Some(session) = s.drag
                    && session.button_up == msg
                {
                    s.drag = None;
                    s.pending_drag = None;
                    return true;
                }
                false
            }
            _ => false,
        }
    })
}

pub fn on_wheel_hook(msg: u32, info: &MSLLHOOKSTRUCT) -> bool {
    if msg != WM_MOUSEWHEEL {
        return false;
    }
    STATE.with(|cell| {
        let Ok(mut s) = cell.try_borrow_mut() else {
            return false;
        };
        if !s.enabled || (!s.wheel_through && !s.wheel_natural) {
            return false;
        }
        let fg = unsafe { GetForegroundWindow() };
        if s.pause_in_fullscreen && context::fullscreen(fg) {
            return false;
        }
        let raw_delta = (info.mouseData >> 16) as i16;
        if raw_delta == 0 {
            return false;
        }
        let delta = if s.wheel_natural {
            raw_delta.saturating_neg()
        } else {
            raw_delta
        };

        if s.wheel_through {
            let hit = unsafe { WindowFromPoint(info.pt) };
            let root = unsafe { GetAncestor(hit, GA_ROOT) };
            if !hit.is_invalid() && !root.is_invalid() && root != fg && !context::shell_window(root)
            {
                let proc_name = context::process_name(root);
                if proc_name.is_empty() || s.allowed(&proc_name) {
                    s.events.push_back(EnhanceEvent::ForwardWheel {
                        hwnd: hit,
                        delta,
                        pt: info.pt,
                    });
                    s.wake();
                    return true;
                }
            }
        }

        if s.wheel_natural {
            let proc_name = context::process_name(fg);
            if proc_name.is_empty() || s.allowed(&proc_name) {
                s.events.push_back(EnhanceEvent::InjectWheel(delta));
                s.wake();
                return true;
            }
        }
        false
    })
}

fn compute_drag_rect(session: DragSession, cur: POINT) -> (i32, i32, i32, i32) {
    let dx = cur.x - session.start_pt.x;
    let dy = cur.y - session.start_pt.y;
    let r = session.start_rect;
    match session.mode {
        DragMode::Move => (r.left + dx, r.top + dy, r.right - r.left, r.bottom - r.top),
        DragMode::Resize { left, top } => {
            const MIN_W: i32 = 220;
            const MIN_H: i32 = 140;
            let (new_l, new_r) = if left {
                let l = (r.left + dx).min(r.right - MIN_W);
                (l, r.right)
            } else {
                let right = (r.right + dx).max(r.left + MIN_W);
                (r.left, right)
            };
            let (new_t, new_b) = if top {
                let t = (r.top + dy).min(r.bottom - MIN_H);
                (t, r.bottom)
            } else {
                let bottom = (r.bottom + dy).max(r.top + MIN_H);
                (r.top, bottom)
            };
            (new_l, new_t, new_r - new_l, new_b - new_t)
        }
    }
}

pub fn drain() {
    let (drag_move, events) = STATE.with(|c| {
        let mut s = c.borrow_mut();
        (
            s.pending_drag.take(),
            s.events.drain(..).collect::<Vec<_>>(),
        )
    });
    if let Some((session, cur)) = drag_move {
        apply_event(EnhanceEvent::ApplyDrag(session, cur));
    }
    for ev in events {
        apply_event(ev);
    }
}

fn apply_event(ev: EnhanceEvent) {
    match ev {
        EnhanceEvent::ApplyDrag(session, cur) => unsafe {
            if !IsWindow(Some(session.hwnd)).as_bool() {
                return;
            }
            let (x, y, w, h) = compute_drag_rect(session, cur);
            let flags = match session.mode {
                DragMode::Move => SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                DragMode::Resize { .. } => SWP_NOZORDER | SWP_NOACTIVATE,
            };
            let _ = SetWindowPos(session.hwnd, None, x, y, w, h, flags);
        },
        EnhanceEvent::ForwardWheel { hwnd, delta, pt } => unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return;
            }
            let mut keys = 0u16;
            if pointer::down(VK_CONTROL.0) {
                keys |= 0x0008;
            }
            if pointer::down(VK_SHIFT.0) {
                keys |= 0x0004;
            }
            let wp = ((delta as u16 as usize) << 16) | (keys as usize);
            let lp = (((pt.y as i16 as u16 as u32) << 16) | (pt.x as i16 as u16 as u32)) as isize;
            let _ = PostMessageW(Some(hwnd), WM_MOUSEWHEEL, WPARAM(wp), LPARAM(lp));
        },
        EnhanceEvent::InjectWheel(delta) => {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        mouseData: delta as i32 as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        ..Default::default()
                    },
                },
            };
            unsafe {
                let _ = SendInput(&[input], size_of::<INPUT>() as i32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_move_and_quadrant_resize_clamp_minimums() {
        let base = RECT {
            left: 100,
            top: 100,
            right: 500,
            bottom: 400,
        };
        let move_sess = DragSession {
            hwnd: HWND::default(),
            button_up: WM_LBUTTONUP,
            start_pt: POINT { x: 200, y: 200 },
            start_rect: base,
            mode: DragMode::Move,
        };
        assert_eq!(
            compute_drag_rect(move_sess, POINT { x: 240, y: 170 }),
            (140, 70, 400, 300)
        );

        let resize_br = DragSession {
            mode: DragMode::Resize {
                left: false,
                top: false,
            },
            ..move_sess
        };
        // Shrinking beyond min clamps to 220x140
        assert_eq!(
            compute_drag_rect(resize_br, POINT { x: -500, y: -500 }),
            (100, 100, 220, 140)
        );

        let resize_tl = DragSession {
            mode: DragMode::Resize {
                left: true,
                top: true,
            },
            ..move_sess
        };
        assert_eq!(
            compute_drag_rect(resize_tl, POINT { x: 150, y: 160 }),
            (50, 60, 450, 340)
        );
    }
}
