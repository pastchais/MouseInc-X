use super::WINDOW_ENHANCE_EVENT;
use crate::{
    actions::window_ops::layout,
    config::Config,
    modules::{ModuleId, context, pause::fullscreen_blocks_input},
    pointer,
    radial::overlay::Overlay,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};
use tiny_skia::{Color, Paint, PathBuilder, Pixmap, Stroke, Transform};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub const SNAP_TIMER: usize = 24;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SnapConfig {
    pub enabled: bool,
    pub columns: Vec<u8>,
    pub rows: Vec<u8>,
}

impl Default for SnapConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            columns: vec![50, 50],
            rows: vec![100],
        }
    }
}

impl SnapConfig {
    pub fn validate(&self) -> Result<()> {
        for (name, parts) in [("列宽", &self.columns), ("行高", &self.rows)] {
            ensure!(
                (1..=4).contains(&parts.len())
                    && parts.iter().all(|&p| p >= 10)
                    && parts.iter().map(|&p| u16::from(p)).sum::<u16>() == 100,
                "分屏{name}应为 1 到 4 个百分比，每项至少 10，合计为 100"
            );
        }
        ensure!(
            self.columns.len() > 1 || self.rows.len() > 1,
            "请至少划分两个窗口区域"
        );
        Ok(())
    }

    pub(crate) fn zone(&self, work: RECT, cursor: POINT, dpi: u32, shift: bool) -> Option<RECT> {
        if !self.enabled || work.left >= work.right || work.top >= work.bottom {
            return None;
        }
        let edge = (18 * dpi.max(96) / 96) as i32;
        if !shift
            && cursor.x >= work.left + edge
            && cursor.x < work.right - edge
            && cursor.y >= work.top + edge
            && cursor.y < work.bottom - edge
        {
            return None;
        }
        fn segment(parts: &[u8], min: i32, max: i32, position: i32) -> Option<(i32, i32)> {
            let position = position.clamp(min, max - 1);
            let mut start = min;
            let mut sum = 0;
            for &part in parts {
                sum += i32::from(part);
                let end = min + (max - min) * sum / 100;
                if position < end {
                    return Some((start, end));
                }
                start = end;
            }
            None
        }
        let (left, right) = segment(&self.columns, work.left, work.right, cursor.x)?;
        let (top, bottom) = segment(&self.rows, work.top, work.bottom, cursor.y)?;
        Some(RECT {
            left,
            top,
            right,
            bottom,
        })
    }
}

#[derive(Clone, Copy)]
enum DragMode {
    Move,
    Native,
    Resize { left: bool, top: bool },
}

#[derive(Clone, Copy)]
struct DragSession {
    hwnd: HWND,
    thread: u32,
    process: u32,
    original: Option<WINDOWPLACEMENT>,
    button_up: u32,
    start_pt: POINT,
    start_rect: RECT,
    started_maximized: bool,
    mode: DragMode,
    native_started: bool,
    last_input: Instant,
    observed_down: bool,
}

enum EnhanceEvent {
    FinishDrag(DragSession, POINT, bool),
    ForwardWheel {
        hwnd: HWND,
        delta: i16,
        pt: POINT,
        process: String,
    },
    InjectWheel {
        delta: i16,
        process: String,
    },
}

struct WindowEnhanceState {
    hwnd: HWND,
    enabled: bool,
    global_enabled: bool,
    alt_drag: bool,
    alt_resize: bool,
    wheel_through: bool,
    wheel_natural: bool,
    app_policies: Vec<(String, bool)>,
    drag: Option<DragSession>,
    pending_drag: Option<(DragSession, POINT)>,
    snap: SnapConfig,
    snap_displays: BTreeMap<String, SnapConfig>,
    accent: [u8; 3],
    preview: Option<(RECT, Overlay)>,
    waiting: Option<(DragSession, RECT, Instant)>,
    timer: bool,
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
            app_policies: vec![],
            drag: None,
            pending_drag: None,
            snap: SnapConfig::default(),
            snap_displays: BTreeMap::new(),
            accent: [24, 184, 155],
            preview: None,
            waiting: None,
            timer: false,
            events: VecDeque::new(),
        }
    }
}

impl WindowEnhanceState {
    fn snap_available(&self) -> bool {
        self.snap.enabled || self.snap_displays.values().any(|snap| snap.enabled)
    }

    fn snap_for(&self, id: &str) -> &SnapConfig {
        self.snap_displays.get(id).unwrap_or(&self.snap)
    }

    fn stop_drag(&mut self) {
        self.drag = None;
        self.pending_drag = None;
        self.waiting = None;
        self.preview = None;
        self.events
            .retain(|event| !matches!(event, EnhanceEvent::FinishDrag(..)));
        if self.timer {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), SNAP_TIMER);
            }
            self.timer = false;
        }
        crate::mouse_hook::set_active(crate::mouse_hook::WINDOW_DRAG, false);
    }

    fn drop_pending_wheel_events(&mut self) {
        self.events.retain(|event| {
            !matches!(
                event,
                EnhanceEvent::ForwardWheel { .. } | EnhanceEvent::InjectWheel { .. }
            )
        });
    }

    fn arm_timer(&mut self) -> Result<()> {
        if !self.timer {
            ensure!(
                unsafe { SetTimer(Some(self.hwnd), SNAP_TIMER, 40, None) } != 0,
                "无法启动窗口拖动计时器"
            );
            self.timer = true;
        }
        Ok(())
    }

    fn allowed(&self, process: &str) -> bool {
        if let Some((_, on)) = self
            .app_policies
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
        s.stop_drag();
        s.drop_pending_wheel_events();
        s.enabled = enabled;
        s.global_enabled = cfg.modules[&ModuleId::WindowEnhance];
        s.alt_drag = cfg.window_enhance.alt_drag;
        s.alt_resize = cfg.window_enhance.alt_resize;
        s.snap.clone_from(&cfg.window_enhance.snap);
        s.snap_displays = cfg
            .displays
            .iter()
            .filter_map(|(id, settings)| Some((id.clone(), settings.snap.clone()?)))
            .collect();
        s.accent = crate::theme::hex_rgb(crate::theme::BrandPalette::resolve(&cfg.theme).accent);
        s.wheel_through = cfg.window_enhance.wheel_through;
        s.wheel_natural = cfg.window_enhance.wheel_natural;
        s.app_policies = cfg.application_policies(ModuleId::WindowEnhance);
        if !enabled {
            s.events.clear();
        }
    });
}

pub fn cancel() {
    STATE.with_borrow_mut(WindowEnhanceState::stop_drag);
}

fn find_draggable_window(
    pt: POINT,
    require_resizable: bool,
    native: bool,
) -> Option<(HWND, RECT, u32, u32, bool)> {
    unsafe {
        let hit = WindowFromPoint(pt);
        if hit.is_invalid() {
            return None;
        }
        let root = GetAncestor(hit, GA_ROOT);
        let zoomed = !root.is_invalid() && IsZoomed(root).as_bool();
        if root.is_invalid() || context::shell_window(root) || (!native && zoomed) {
            return None;
        }
        let mut pid = 0u32;
        let thread = GetWindowThreadProcessId(root, Some(&mut pid));
        if thread == 0 || pid == 0 || pid == std::process::id() {
            return None;
        }
        let style = GetWindowLongW(root, GWL_STYLE) as u32;
        if style & WS_CHILD.0 != 0 {
            return None;
        }
        if require_resizable && (style & WS_THICKFRAME.0 == 0) {
            return None;
        }
        // 不在 WH_MOUSE_LL 内做同步 SendMessageTimeoutW(WM_NCHITTEST)；
        // 原生拖动由离钩 GetGUIThreadInfo(GUI_INMOVESIZE) 异步识别，零钩子阻塞。
        let mut rect = RECT::default();
        GetWindowRect(root, &mut rect).ok()?;
        Some((root, rect, thread, pid, zoomed))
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
                let button_up = if msg == WM_LBUTTONDOWN {
                    WM_LBUTTONUP
                } else {
                    WM_RBUTTONUP
                };
                if let Some(session) = s.drag {
                    if session.button_up != button_up {
                        return false;
                    }
                    s.stop_drag();
                }
                let is_resize = msg == WM_RBUTTONDOWN;
                let alt = pointer::down(VK_MENU.0);
                let native = !is_resize && !(alt && s.alt_drag);
                let snap = !is_resize && s.snap_available();
                if (is_resize && (!s.alt_resize || !alt)) || (native && !snap) {
                    return false;
                }
                let fg = unsafe { GetForegroundWindow() };
                if fullscreen_blocks_input(fg) {
                    return false;
                }
                let Some((target, rect, thread, process, started_maximized)) =
                    find_draggable_window(info.pt, is_resize || native, native)
                else {
                    return false;
                };
                let proc_name = context::process_name(target);
                if !s.allowed(&proc_name) {
                    return false;
                }
                let mode = if native {
                    DragMode::Native
                } else if is_resize {
                    let mid_x = (rect.left + rect.right) / 2;
                    let mid_y = (rect.top + rect.bottom) / 2;
                    DragMode::Resize {
                        left: info.pt.x < mid_x,
                        top: info.pt.y < mid_y,
                    }
                } else {
                    DragMode::Move
                };
                let original = if snap
                    && unsafe { GetWindowLongW(target, GWL_STYLE) } as u32 & WS_THICKFRAME.0 != 0
                {
                    let mut placement = WINDOWPLACEMENT {
                        length: size_of::<WINDOWPLACEMENT>() as u32,
                        ..Default::default()
                    };
                    if unsafe { GetWindowPlacement(target, &mut placement) }.is_err() {
                        return false;
                    }
                    Some(placement)
                } else {
                    None
                };
                s.waiting = None;
                s.drag = Some(DragSession {
                    hwnd: target,
                    thread,
                    process,
                    original,
                    button_up,
                    native_started: false,
                    observed_down: native,
                    last_input: Instant::now(),
                    start_pt: info.pt,
                    start_rect: rect,
                    started_maximized,
                    mode,
                });
                crate::mouse_hook::set_active(crate::mouse_hook::WINDOW_DRAG, true);
                // 原生左键按下不立即唤醒主线程，等实际移动超过阈值后再检查 GUI_INMOVESIZE。
                if !native {
                    s.wake();
                }
                !native
            }
            WM_MOUSEMOVE => {
                if let Some(session) = s.drag.as_mut() {
                    session.last_input = Instant::now();
                    if matches!(session.mode, DragMode::Native)
                        && !session.native_started
                        && info.pt.x.abs_diff(session.start_pt.x) < 5
                        && info.pt.y.abs_diff(session.start_pt.y) < 5
                    {
                        return false;
                    }
                    let session = *session;
                    if s.pending_drag.replace((session, info.pt)).is_none() {
                        s.wake();
                    }
                }
                false
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                if let Some(session) = s.drag
                    && session.button_up == msg
                {
                    s.drag = None;
                    s.pending_drag = None;
                    crate::mouse_hook::set_active(crate::mouse_hook::WINDOW_DRAG, false);
                    if matches!(session.mode, DragMode::Native)
                        && !session.native_started
                        && info.pt.x.abs_diff(session.start_pt.x) < 5
                        && info.pt.y.abs_diff(session.start_pt.y) < 5
                    {
                        return false;
                    }
                    s.events.push_back(EnhanceEvent::FinishDrag(
                        session,
                        info.pt,
                        pointer::down(VK_SHIFT.0),
                    ));
                    s.wake();
                    return !matches!(session.mode, DragMode::Native);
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
        if fullscreen_blocks_input(fg) {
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
                if s.allowed(&proc_name) {
                    s.events.push_back(EnhanceEvent::ForwardWheel {
                        hwnd: hit,
                        delta,
                        pt: info.pt,
                        process: proc_name,
                    });
                    s.wake();
                    return true;
                }
            }
        }

        if s.wheel_natural {
            let proc_name = context::process_name(fg);
            if s.allowed(&proc_name) {
                s.events.push_back(EnhanceEvent::InjectWheel {
                    delta,
                    process: proc_name,
                });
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
        DragMode::Move | DragMode::Native => {
            (r.left + dx, r.top + dy, r.right - r.left, r.bottom - r.top)
        }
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

fn same_window(session: DragSession) -> bool {
    let mut process = 0;
    let thread = unsafe { GetWindowThreadProcessId(session.hwnd, Some(&mut process)) };
    thread != 0 && thread == session.thread && process == session.process
}

fn is_border_resize(start: RECT, current: RECT, started_maximized: bool) -> bool {
    if started_maximized {
        return false;
    }
    let w_changed = (current.right - current.left) != (start.right - start.left);
    let h_changed = (current.bottom - current.top) != (start.bottom - start.top);
    (w_changed && (current.left == start.left || current.right == start.right))
        || (h_changed && (current.top == start.top || current.bottom == start.bottom))
}

fn native_moving(session: DragSession) -> Result<bool> {
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        GetGUIThreadInfo(session.thread, &mut gui)?;
    }
    if !(gui.flags.contains(GUI_INMOVESIZE) && gui.hwndMoveSize == session.hwnd) {
        return Ok(false);
    }
    let mut current = RECT::default();
    Ok(
        !(unsafe { GetWindowRect(session.hwnd, &mut current) }.is_ok()
            && is_border_resize(session.start_rect, current, session.started_maximized)),
    )
}

fn can_preview(session: DragSession) -> Result<bool> {
    if !matches!(session.mode, DragMode::Native) {
        return Ok(true);
    }
    if !native_moving(session)? {
        return Ok(false);
    }
    STATE.with_borrow_mut(|s| {
        if let Some(drag) = &mut s.drag {
            drag.native_started = true;
        }
    });
    Ok(true)
}

fn move_window(session: DragSession, cur: POINT) -> Result<()> {
    let (x, y, w, h) = compute_drag_rect(session, cur);
    let flags = match session.mode {
        DragMode::Native => return Ok(()),
        DragMode::Move => SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        DragMode::Resize { .. } => SWP_NOZORDER | SWP_NOACTIVATE,
    };
    unsafe {
        SetWindowPos(session.hwnd, None, x, y, w, h, flags)?;
    }
    Ok(())
}

fn snap_zone(session: DragSession, cur: POINT, shift: bool) -> Result<Option<RECT>> {
    if session.original.is_none()
        || (cur.x.abs_diff(session.start_pt.x) < 5 && cur.y.abs_diff(session.start_pt.y) < 5)
    {
        return Ok(None);
    }
    let display = context::display(cur)?;
    Ok(STATE.with_borrow(|state| {
        state
            .snap_for(&display.id)
            .zone(display.work, cur, display.dpi, shift)
    }))
}

fn preview(zone: Option<RECT>) -> Result<()> {
    STATE.with_borrow_mut(|s| {
        let Some(zone) = zone else {
            s.preview = None;
            return Ok(());
        };
        if s.preview
            .as_ref()
            .is_some_and(|(active, _)| *active == zone)
        {
            return Ok(());
        }
        let width = (zone.right - zone.left) as u32;
        let height = (zone.bottom - zone.top) as u32;
        ensure!(width <= 8192 && height <= 8192, "目标分区超出预览尺寸");
        let mut pixmap = Pixmap::new(width, height).context("创建吸附区域预览失败")?;
        let [r, g, b] = s.accent;
        pixmap.fill(Color::from_rgba8(r, g, b, 52));
        if let Some(rect) = tiny_skia::Rect::from_xywh(
            1.5,
            1.5,
            (width as f32 - 3.0).max(1.0),
            (height as f32 - 3.0).max(1.0),
        ) {
            let border = PathBuilder::from_rect(rect);
            let mut paint = Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color_rgba8(r, g, b, 196);
            pixmap.stroke_path(
                &border,
                &paint,
                &Stroke {
                    width: 2.5,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
        let window = match s.preview.take() {
            Some((_, previous)) => previous,
            None => Overlay::new(true)?,
        };
        window.show(&pixmap, zone.left, zone.top, 255)?;
        s.preview = Some((zone, window));
        Ok(())
    })
}

fn finish_drag(session: DragSession, cur: POINT, shift: bool) -> Result<()> {
    preview(None)?;
    if !same_window(session) || pointer::down(VK_ESCAPE.0) {
        return Ok(());
    }
    let Some(dest) = snap_zone(session, cur, shift)? else {
        return move_window(session, cur);
    };
    if matches!(session.mode, DragMode::Native) {
        if !session.native_started && !native_moving(session)? {
            return Ok(());
        }
        // 系统拖动结束后才应用分区，避免松开时被系统布局覆盖。
        return STATE.with_borrow_mut(|s| {
            s.arm_timer()?;
            s.waiting = Some((session, dest, Instant::now()));
            Ok(())
        });
    }
    layout::snap(
        session.hwnd,
        dest,
        session.original.context("缺少拖动前的窗口布局")?,
    )
}

pub fn tick() -> Result<()> {
    let (drag, waiting) = STATE.with_borrow(|s| (s.drag, s.waiting));
    if let Some((session, dest, start)) = waiting {
        if !same_window(session)
            || start.elapsed() > Duration::from_millis(600)
            || pointer::down(VK_ESCAPE.0)
        {
            cancel();
        } else if !native_moving(session)? {
            cancel();
            layout::snap(
                session.hwnd,
                dest,
                session.original.context("缺少拖动前的窗口布局")?,
            )?;
        }
        return Ok(());
    }
    let Some(session) = drag else {
        cancel();
        return Ok(());
    };
    // Alt 拖动会拦截按下消息，系统可能从未把对应按键标记为按下。
    let button = if session.button_up == WM_LBUTTONUP {
        VK_LBUTTON
    } else {
        VK_RBUTTON
    };
    let down = pointer::down(button.0);
    if pointer::down(VK_ESCAPE.0)
        || !same_window(session)
        || (!down
            && (session.observed_down || session.last_input.elapsed() >= Duration::from_secs(10)))
    {
        cancel();
        return Ok(());
    }
    if down && !session.observed_down {
        STATE.with_borrow_mut(|s| {
            if let Some(drag) = &mut s.drag {
                drag.observed_down = true;
            }
        });
    }
    if session.original.is_some() {
        let cur = context::cursor_pos()?;
        let moving = can_preview(session)?;
        let zone = if moving {
            snap_zone(session, cur, pointer::down(VK_SHIFT.0))?
        } else {
            None
        };
        preview(zone)?;
    }
    Ok(())
}

pub fn drain() -> Result<()> {
    let (drag_move, events) = STATE.with(|c| {
        let mut s = c.borrow_mut();
        (
            s.pending_drag.take(),
            s.events.drain(..).collect::<Vec<_>>(),
        )
    });
    for ev in events {
        apply_event(ev)?;
    }
    if STATE.with_borrow(|s| s.drag.is_some()) {
        STATE.with_borrow_mut(WindowEnhanceState::arm_timer)?;
    }
    if let Some((session, cur)) = drag_move {
        if !same_window(session) {
            cancel();
            return Ok(());
        }
        move_window(session, cur)?;
        if session.original.is_some() && can_preview(session)? {
            preview(snap_zone(session, cur, pointer::down(VK_SHIFT.0))?)?;
        }
    }
    Ok(())
}

fn apply_event(ev: EnhanceEvent) -> Result<()> {
    match ev {
        EnhanceEvent::FinishDrag(session, point, shift) => {
            return finish_drag(session, point, shift);
        }
        EnhanceEvent::ForwardWheel {
            hwnd,
            delta,
            pt,
            process,
        } => {
            if !STATE.with_borrow(|s| s.enabled && s.allowed(&process)) {
                return Ok(());
            }
            unsafe {
                if !IsWindow(Some(hwnd)).as_bool() {
                    return Ok(());
                }
                let mut keys = 0u16;
                if pointer::down(VK_CONTROL.0) {
                    keys |= 0x0008;
                }
                if pointer::down(VK_SHIFT.0) {
                    keys |= 0x0004;
                }
                let wp = ((delta as u16 as usize) << 16) | (keys as usize);
                let lp =
                    (((pt.y as i16 as u16 as u32) << 16) | (pt.x as i16 as u16 as u32)) as isize;
                PostMessageW(Some(hwnd), WM_MOUSEWHEEL, WPARAM(wp), LPARAM(lp))?;
            }
        }
        EnhanceEvent::InjectWheel { delta, process } => {
            if !STATE.with_borrow(|s| s.enabled && s.allowed(&process)) {
                return Ok(());
            }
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
                ensure!(
                    SendInput(&[input], size_of::<INPUT>() as i32) == 1,
                    "发送滚轮动作失败"
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_into_a_display_with_its_own_layout_uses_the_destination() {
        let mut cfg = Config::default();
        cfg.displays.entry("second".into()).or_default().snap = Some(SnapConfig {
            enabled: true,
            columns: vec![30, 70],
            rows: vec![100],
        });
        sync(true, &cfg);
        let work = RECT {
            left: -1600,
            right: 0,
            top: 0,
            bottom: 860,
        };
        let point = POINT { x: -1599, y: 300 };
        STATE.with_borrow(|state| {
            assert!(state.snap_available());
            assert!(
                state
                    .snap_for("first")
                    .zone(work, point, 144, true)
                    .is_none()
            );
            assert_eq!(
                state.snap_for("second").zone(work, point, 144, false),
                Some(RECT {
                    right: -1120,
                    ..work
                })
            );
        });
        cfg.window_enhance.snap.enabled = true;
        cfg.displays.get_mut("second").unwrap().snap = Some(SnapConfig::default());
        sync(true, &cfg);
        STATE.with_borrow(|state| {
            assert!(state.snap_for("first").enabled);
            assert!(!state.snap_for("second").enabled);
        });
        sync(false, &cfg);
    }

    #[test]
    fn runtime_application_policy_snapshot_matches_config_resolution() -> anyhow::Result<()> {
        let mut cfg = Config::default();
        cfg.set_enabled(ModuleId::WindowEnhance, true)?;
        cfg.app_profiles
            .entry("Editor.EXE".into())
            .or_default()
            .modules
            .insert(ModuleId::WindowEnhance, false);
        cfg.window_enhance.excluded_apps.push("blocked.exe".into());
        let state = WindowEnhanceState {
            global_enabled: cfg.modules[&ModuleId::WindowEnhance],
            app_policies: cfg.application_policies(ModuleId::WindowEnhance),
            ..Default::default()
        };
        for process in ["editor.exe", "blocked.exe", "other.exe", ""] {
            assert_eq!(
                state.allowed(process),
                cfg.module_policy(ModuleId::WindowEnhance, process)
                    .effective
            );
        }
        Ok(())
    }

    #[test]
    fn config_sync_discards_queued_wheel_events() {
        let mut state = WindowEnhanceState::default();
        state.events.push_back(EnhanceEvent::ForwardWheel {
            hwnd: HWND::default(),
            delta: 120,
            pt: POINT::default(),
            process: "editor.exe".into(),
        });
        state.events.push_back(EnhanceEvent::InjectWheel {
            delta: 120,
            process: "editor.exe".into(),
        });

        state.drop_pending_wheel_events();

        assert!(state.events.is_empty());
    }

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
            thread: 0,
            process: 0,
            original: None,
            native_started: false,
            observed_down: false,
            last_input: Instant::now(),
            button_up: WM_LBUTTONUP,
            start_pt: POINT { x: 200, y: 200 },
            start_rect: base,
            started_maximized: false,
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

    #[test]
    fn snap_zones_cover_percentages_and_only_snap_at_edges_without_shift() {
        let snap = SnapConfig {
            enabled: true,
            columns: vec![60, 40],
            rows: vec![50, 50],
        };
        let work = RECT {
            left: -1000,
            top: 0,
            right: 0,
            bottom: 800,
        };
        assert_eq!(
            snap.zone(work, POINT { x: -900, y: 100 }, 96, true),
            Some(RECT {
                left: -1000,
                top: 0,
                right: -400,
                bottom: 400
            })
        );
        assert_eq!(
            snap.zone(work, POINT { x: -100, y: 700 }, 144, true),
            Some(RECT {
                left: -400,
                top: 400,
                right: 0,
                bottom: 800
            })
        );
        assert!(
            snap.zone(work, POINT { x: -500, y: 400 }, 96, false)
                .is_none()
        );
        // 指针位于底部任务栏时，窗口仍应落在工作区之内。
        assert_eq!(
            snap.zone(work, POINT { x: -350, y: 825 }, 96, false),
            Some(RECT {
                left: -400,
                top: 400,
                right: 0,
                bottom: 800
            })
        );
    }

    #[test]
    fn border_resize_detection_distinguishes_titlebar_move_from_edge_resize() {
        let start = RECT {
            left: 100,
            top: 100,
            right: 600,
            bottom: 500,
        };
        // 平移窗口：宽高不变，非边框缩放
        let moved = RECT {
            left: 180,
            top: 120,
            right: 680,
            bottom: 520,
        };
        assert!(!is_border_resize(start, moved, false));
        // 拖动右边框：left 固定、width 变化 -> 识别为边框缩放
        let resized = RECT {
            left: 100,
            top: 100,
            right: 720,
            bottom: 500,
        };
        assert!(is_border_resize(start, resized, false));
        // 最大化窗口拖离标题栏还原尺寸：不算边框缩放
        assert!(!is_border_resize(start, resized, true));
    }

    #[test]
    fn snap_configuration_rejects_incomplete_or_tiny_zones() {
        let mut snap = SnapConfig::default();
        assert!(snap.validate().is_ok());
        snap.columns = vec![5, 95];
        assert!(snap.validate().is_err());
        snap.columns = vec![40, 50];
        assert!(snap.validate().is_err());
        snap.columns = vec![100];
        snap.rows = vec![100];
        assert!(snap.validate().is_err());
    }
}
