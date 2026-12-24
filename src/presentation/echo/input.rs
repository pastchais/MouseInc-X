use super::UPDATE;
use crate::{
    pointer,
    presentation::shortcuts::{Chord, Filter, Keys},
};
use anyhow::{Context, Result, ensure};
use std::{cell::RefCell, time::Instant};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Accessibility::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Button(u8),
    Wheel(u8),
}

#[derive(Clone, Copy)]
pub(super) struct Mouse {
    kind: Kind,
    pub point: POINT,
    pub modifiers: u8,
    pub count: u8,
    pub first: Instant,
    pub released: Option<Instant>,
    origin: POINT,
    time: u32,
    remainder: u16,
    dragged: bool,
}

impl Mouse {
    pub fn text(self) -> &'static str {
        match self.kind {
            Kind::Button(0) => "L",
            Kind::Button(1) => "R",
            Kind::Button(_) => "M",
            Kind::Wheel(0) => "↑",
            Kind::Wheel(1) => "↓",
            Kind::Wheel(2) => "←",
            Kind::Wheel(_) => "→",
        }
    }

    pub fn color(self) -> [u8; 3] {
        match self.kind {
            Kind::Button(0) => [71, 219, 168],
            Kind::Button(1) => [106, 175, 255],
            Kind::Button(_) => [255, 201, 108],
            Kind::Wheel(_) => [197, 174, 255],
        }
    }

    pub fn ripple(self) -> bool {
        matches!(self.kind, Kind::Button(_))
    }

    pub fn pressed(self) -> bool {
        matches!(self.kind, Kind::Button(_)) && self.released.is_none()
    }

    /// 滚轮方向角（屏幕坐标系，0 指向右，顺时针为正）。
    pub fn wheel_angle(self) -> Option<f32> {
        use std::f32::consts::{FRAC_PI_2, PI};
        match self.kind {
            Kind::Wheel(0) => Some(-FRAC_PI_2),
            Kind::Wheel(1) => Some(FRAC_PI_2),
            Kind::Wheel(2) => Some(PI),
            Kind::Wheel(3) => Some(0.0),
            _ => None,
        }
    }

    fn moved(&mut self, point: POINT) -> bool {
        if self.point == point {
            return false;
        }
        self.point = point;
        self.dragged |= point.x.abs_diff(self.origin.x) > 4 || point.y.abs_diff(self.origin.y) > 4;
        true
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Snapshot {
    pub keys: Option<Chord>,
    pub mouse: Option<Mouse>,
    pub invalidated: bool,
}

#[derive(Default)]
struct State {
    owner: HWND,
    target: HWND,
    allowed: bool,
    filter: Option<Filter>,
    mouse_enabled: bool,
    pending: bool,
    invalidated: bool,
    candidates: Option<Candidates>,
    keys: Keys,
    mouse: Option<Mouse>,
}

#[derive(Clone, Copy)]
struct Candidates {
    target: HWND,
    window: HWND,
    thread: u32,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

impl State {
    fn sync_mouse_hook(&self) {
        crate::mouse_hook::set_active(
            crate::mouse_hook::ECHO_MOUSE,
            self.mouse_enabled && self.mouse.is_some_and(|mouse| mouse.released.is_none()),
        );
    }

    fn wake(&mut self) {
        if !self.pending && !self.owner.is_invalid() {
            self.pending =
                unsafe { PostMessageW(Some(self.owner), UPDATE, WPARAM(0), LPARAM(0)) }.is_ok();
        }
    }

    fn clear(&mut self) {
        self.keys = Keys::default();
        self.dismiss();
    }

    fn dismiss(&mut self) {
        self.keys.current = None;
        self.mouse = None;
        self.sync_mouse_hook();
    }

    fn invalidate(&mut self) {
        self.allowed = false;
        self.invalidated = true;
        self.candidates = None;
        self.clear();
        self.wake();
    }

    fn current(&mut self) -> bool {
        if self.owner.is_invalid() {
            return false;
        }
        if self.target != unsafe { GetForegroundWindow() } {
            self.invalidate();
            return false;
        }
        self.allowed
    }

    fn ime_event(&mut self, event: u32, target: HWND, window: HWND, thread: u32) {
        // TSF can host the candidate UI on a different thread from the focused app.
        match event {
            EVENT_OBJECT_IME_SHOW | EVENT_OBJECT_IME_CHANGE if !target.is_invalid() => {
                self.candidates = Some(Candidates {
                    target,
                    window,
                    thread,
                });
                if self.keys.current.take().is_some() {
                    self.wake();
                }
            }
            EVENT_OBJECT_IME_HIDE
                if self.candidates.is_some_and(|active| {
                    active.target == target
                        && (active.thread == thread
                            || (!window.is_invalid() && active.window == window))
                }) =>
            {
                self.candidates = None
            }
            _ => {}
        }
    }

    fn button(&mut self, button: u8, down: bool, point: POINT, time: u32, now: Instant) -> bool {
        let kind = Kind::Button(button);
        if down {
            let count = self
                .mouse
                .filter(|last| {
                    let dx = unsafe { GetSystemMetrics(SM_CXDOUBLECLK) }.max(1) as u32;
                    let dy = unsafe { GetSystemMetrics(SM_CYDOUBLECLK) }.max(1) as u32;
                    last.kind == kind
                        && last.released.is_some()
                        && !last.dragged
                        && time.wrapping_sub(last.time) <= unsafe { GetDoubleClickTime() }
                        && point.x.abs_diff(last.origin.x) <= dx
                        && point.y.abs_diff(last.origin.y) <= dy
                })
                .map_or(1, |last| (last.count + 1).min(99));
            self.mouse = Some(Mouse {
                kind,
                point,
                origin: point,
                count,
                time,
                first: now,
                released: None,
                remainder: 0,
                dragged: false,
                modifiers: self.keys.modifier_mask(),
            });
            return true;
        }
        if let Some(mouse) = self.mouse.as_mut()
            && mouse.kind == kind
            && mouse.released.is_none()
        {
            mouse.moved(point);
            if mouse.dragged {
                self.mouse = None;
            } else {
                mouse.released = Some(now);
            }
            return true;
        }
        false
    }

    fn wheel(&mut self, direction: u8, delta: u16, point: POINT, time: u32, now: Instant) {
        let kind = Kind::Wheel(direction);
        let previous = self
            .mouse
            .filter(|last| last.kind == kind && time.wrapping_sub(last.time) <= 400);
        let raw = u32::from(delta) + previous.map_or(0, |last| u32::from(last.remainder));
        let count = u32::from(previous.map_or(0, |last| last.count)) + raw / WHEEL_DELTA;
        self.mouse = Some(Mouse {
            kind,
            point,
            origin: point,
            count: count.min(99) as u8,
            time,
            first: now,
            released: Some(now),
            remainder: (raw % WHEEL_DELTA) as u16,
            dragged: false,
            modifiers: self.keys.modifier_mask(),
        });
    }
}

unsafe extern "system" fn keyboard(code: i32, event: WPARAM, data: LPARAM) -> LRESULT {
    let msg = event.0 as u32;
    if code == HC_ACTION as i32
        && matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP)
    {
        let input = unsafe { &*(data.0 as *const KBDLLHOOKSTRUCT) };
        if (input.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED)).0 == 0 {
            STATE.with(|state| {
                let Ok(mut state) = state.try_borrow_mut() else {
                    return;
                };
                if !state.current() {
                    return;
                }
                let Some(key) = u16::try_from(input.vkCode).ok().map(VIRTUAL_KEY) else {
                    return;
                };
                let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
                let repeat = down && pointer::down(key.0);
                let filter = state.filter;
                let candidate_keys = state.candidates.is_some();
                if state
                    .keys
                    .event(key, down, repeat, candidate_keys, filter, Instant::now())
                {
                    state.wake();
                }
            });
        }
    }
    unsafe { CallNextHookEx(None, code, event, data) }
}

pub(super) fn observe_mouse(msg: u32, info: &MSLLHOOKSTRUCT) {
    if info.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0 {
        return;
    }
    STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        if !state.mouse_enabled
            || (msg == WM_MOUSEMOVE && !state.mouse.is_some_and(|m| m.released.is_none()))
            || !state.current()
        {
            return;
        }
        let now = Instant::now();
        let changed = match msg {
            WM_MOUSEMOVE => state.mouse.as_mut().is_some_and(|m| m.moved(info.pt)),
            WM_LBUTTONDOWN => state.button(0, true, info.pt, info.time, now),
            WM_LBUTTONUP => state.button(0, false, info.pt, info.time, now),
            WM_RBUTTONDOWN => state.button(1, true, info.pt, info.time, now),
            WM_RBUTTONUP => state.button(1, false, info.pt, info.time, now),
            WM_MBUTTONDOWN => state.button(2, true, info.pt, info.time, now),
            WM_MBUTTONUP => state.button(2, false, info.pt, info.time, now),
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let delta = (info.mouseData >> 16) as i16;
                if delta == 0 {
                    return;
                }
                let direction = if msg == WM_MOUSEWHEEL {
                    u8::from(delta < 0)
                } else {
                    2 + u8::from(delta > 0)
                };
                state.wheel(direction, delta.unsigned_abs(), info.pt, info.time, now);
                true
            }
            _ => false,
        };
        if changed {
            state.wake();
        }
        state.sync_mouse_hook();
    });
}

pub(super) fn dismiss_mouse() {
    STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        if state.mouse.take().is_some() {
            state.wake();
        }
        state.sync_mouse_hook();
    });
}

pub(super) fn claim_hotkey(vk: u16, modifiers: u32) -> bool {
    STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return false;
        };
        if state
            .keys
            .current
            .is_some_and(|chord| chord.matches_hotkey(vk, modifiers))
        {
            state.keys.current = None;
            return true;
        }
        false
    })
}

pub(super) fn right_click(point: POINT, time: u32) {
    STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        if state.mouse_enabled && state.current() {
            let now = Instant::now();
            state.button(1, true, point, time, now);
            state.button(1, false, point, time, now);
            state.wake();
            state.sync_mouse_hook();
        }
    });
}

unsafe extern "system" fn visibility_changed(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    _: i32,
    _: i32,
    thread: u32,
    _: u32,
) {
    STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        if state.owner.is_invalid() {
            return;
        }
        match event {
            EVENT_SYSTEM_FOREGROUND | EVENT_SYSTEM_DESKTOPSWITCH => state.invalidate(),
            _ => state.ime_event(event, unsafe { GetForegroundWindow() }, window, thread),
        }
    });
}

struct VisibilityHook(HWINEVENTHOOK);

impl VisibilityHook {
    fn new(first: u32, last: u32) -> Result<Self> {
        let hook = unsafe {
            SetWinEventHook(
                first,
                last,
                None,
                Some(visibility_changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        ensure!(!hook.is_invalid(), "订阅前台窗口或输入法状态失败");
        Ok(Self(hook))
    }
}

impl Drop for VisibilityHook {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWinEvent(self.0);
        }
    }
}

#[derive(Default)]
pub(super) struct Input {
    visibility: Option<[VisibilityHook; 3]>,
    keyboard: Option<HHOOK>,
}

impl Input {
    #[cfg(test)]
    pub(super) fn listening(&self) -> bool {
        self.visibility.is_some() || self.keyboard.is_some()
    }

    pub fn start(&mut self, owner: HWND) -> Result<()> {
        if self.visibility.is_none() {
            self.visibility = Some([
                VisibilityHook::new(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND)?,
                VisibilityHook::new(EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH)?,
                VisibilityHook::new(EVENT_OBJECT_IME_SHOW, EVENT_OBJECT_IME_CHANGE)?,
            ]);
        }
        STATE.with(|state| state.borrow_mut().owner = owner);
        Ok(())
    }

    pub fn refresh(
        &mut self,
        target: HWND,
        allowed: bool,
        filter: Option<Filter>,
        mouse: bool,
    ) -> Result<()> {
        let needs_keyboard = allowed && (filter.is_some_and(Filter::enabled) || mouse);
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            if state.target != target || !allowed {
                state.clear();
                state.candidates = state
                    .candidates
                    .filter(|active| allowed && active.target == target);
            }
            if needs_keyboard {
                state.keys.seed_modifiers(|key| pointer::down(key.0));
            }
            state.target = target;
            state.allowed = allowed;
            state.filter = filter;
            state.mouse_enabled = mouse;
            if !mouse {
                state.mouse = None;
            }
            state.sync_mouse_hook();
        });
        match (needs_keyboard, self.keyboard) {
            (true, None) => {
                self.keyboard = Some(
                    unsafe {
                        SetWindowsHookExW(
                            WH_KEYBOARD_LL,
                            Some(keyboard),
                            Some(GetModuleHandleW(None)?.into()),
                            0,
                        )
                    }
                    .context("启用键鼠回显的键盘监听失败")?,
                );
            }
            (false, Some(hook)) => {
                unsafe { UnhookWindowsHookEx(hook) }.context("释放键鼠回显的键盘监听失败")?;
                self.keyboard = None;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn snapshot(&self) -> Snapshot {
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.pending = false;
            Snapshot {
                keys: state.keys.current,
                mouse: state.mouse,
                invalidated: std::mem::take(&mut state.invalidated),
            }
        })
    }

    pub fn clear(&self) {
        STATE.with(|state| state.borrow_mut().clear());
    }

    pub fn dismiss(&self) {
        STATE.with(|state| state.borrow_mut().dismiss());
    }

    pub fn stop(&mut self) -> Result<()> {
        STATE.with(|state| *state.borrow_mut() = State::default());
        crate::mouse_hook::set_active(crate::mouse_hook::ECHO_MOUSE, false);
        self.visibility = None;
        if let Some(hook) = self.keyboard {
            unsafe { UnhookWindowsHookEx(hook) }.context("释放键鼠回显的键盘监听失败")?;
            self.keyboard = None;
        }
        Ok(())
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::shortcuts::KeyboardScope;

    #[test]
    fn hosted_candidate_events_only_suppress_navigation_while_visible() {
        let target = HWND(1usize as _);
        let window = HWND(2usize as _);
        let mut state = State::default();
        let filter = Some(Filter::new(KeyboardScope::Demo, &Default::default()));
        let enter = |state: &mut State| {
            state.keys.event(
                VK_RETURN,
                true,
                false,
                state.candidates.is_some(),
                filter,
                Instant::now(),
            )
        };
        assert!(enter(&mut state));
        state.ime_event(EVENT_OBJECT_IME_SHOW, target, window, 9);
        assert!(state.keys.current.is_none());
        assert!(!enter(&mut state));
        state.ime_event(EVENT_OBJECT_IME_CHANGE, target, window, 9);
        state.ime_event(EVENT_OBJECT_IME_HIDE, target, HWND::default(), 11);
        assert!(!enter(&mut state));
        state.ime_event(EVENT_OBJECT_IME_HIDE, target, window, 9);
        assert!(enter(&mut state));
        state.ime_event(EVENT_OBJECT_IME_SHOW, target, window, 9);
        state.invalidate();
        assert!(state.candidates.is_none());
        assert!(state.keys.current.is_none());
    }

    #[test]
    fn low_level_keyboard_hook_can_start_and_stop_without_input_injection() -> Result<()> {
        let owner = unsafe { GetForegroundWindow() };
        let target = unsafe { GetForegroundWindow() };
        let filter = Some(Filter::new(KeyboardScope::Demo, &Default::default()));
        let mut input = Input::default();
        input.start(owner)?;
        input.refresh(target, true, filter, false)?;
        assert!(
            input.keyboard.is_some(),
            "keyboard hook should be installed"
        );
        input.stop()?;
        assert!(!input.listening());
        Ok(())
    }

    #[test]
    fn precision_wheel_accumulates_within_one_direction() {
        let mut state = State::default();
        let pt = POINT::default();
        let now = Instant::now();
        state.wheel(0, 60, pt, 10, now);
        assert_eq!(state.mouse.unwrap().count, 0);
        state.wheel(0, 300, pt, 20, now);
        assert_eq!(state.mouse.unwrap().count, 3);
        state.wheel(1, 120, pt, 30, now);
        assert_eq!(state.mouse.unwrap().count, 1);
        assert_eq!(state.mouse.unwrap().text(), "↓");
    }

    #[test]
    fn observed_drag_clears_on_release() {
        let mut state = State::default();
        let pt = POINT::default();
        let moved = POINT { x: 25, y: 25 };
        let now = Instant::now();
        assert!(state.button(0, true, pt, 10, now));
        state.mouse.as_mut().unwrap().moved(moved);
        assert!(state.mouse.unwrap().released.is_none());
        assert!(state.button(0, false, moved, 20, now));
        assert!(state.mouse.is_none());
    }

    #[test]
    fn opening_radial_clears_drag_without_waiting_for_button_release() {
        let input = Input::default();
        let now = Instant::now();
        let filter = Some(Filter::new(KeyboardScope::Demo, &Default::default()));
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state
                .keys
                .event(VK_LCONTROL, true, false, false, filter, now);
            state.keys.event(VK_C, true, false, false, filter, now);
            state.button(0, true, POINT::default(), 10, now);
            state.mouse.as_mut().unwrap().moved(POINT { x: 25, y: 25 });
        });
        assert!(input.snapshot().mouse.unwrap().released.is_none());
        dismiss_mouse();
        let snapshot = input.snapshot();
        assert!(snapshot.mouse.is_none());
        assert!(snapshot.keys.is_some());
    }

    #[test]
    fn claiming_hotkey_requires_matching_key_and_win32_modifiers() {
        let input = Input::default();
        let now = Instant::now();
        let filter = Some(Filter::new(KeyboardScope::Demo, &Default::default()));
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state
                .keys
                .event(VK_LCONTROL, true, false, false, filter, now);
            state.keys.event(VK_C, true, false, false, filter, now);
            state.button(0, true, POINT::default(), 10, now);
        });

        assert!(!claim_hotkey(VK_V.0, MOD_CONTROL.0));
        assert!(!claim_hotkey(VK_C.0, MOD_ALT.0));
        assert!(!claim_hotkey(VK_C.0, (MOD_CONTROL | MOD_SHIFT).0));
        assert!(input.snapshot().keys.is_some());
        assert!(claim_hotkey(VK_C.0, MOD_CONTROL.0));
        let snapshot = input.snapshot();
        assert!(snapshot.keys.is_none());
        assert!(snapshot.mouse.is_some());

        STATE.with(|state| {
            let mut state = state.borrow_mut();
            assert!(state.keys.event(VK_V, true, false, false, filter, now));
        });
    }
}
