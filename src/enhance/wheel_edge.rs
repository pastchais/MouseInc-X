use super::WHEEL_EDGE_EVENT;
use crate::{
    config::{Action, Config, EdgeBinding},
    modules::{
        ModuleId,
        context::{self, InvocationContext},
    },
};
use std::{cell::RefCell, collections::VecDeque};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    UI::WindowsAndMessaging::*,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeInput {
    Up,
    Down,
    Press,
}

pub fn detect_edge(x: i32, y: i32, monitor: RECT, edge_px: i32) -> Option<Edge> {
    let px = edge_px.max(1);
    if x < monitor.left + px {
        Some(Edge::Left)
    } else if x >= monitor.right - px {
        Some(Edge::Right)
    } else if y < monitor.top + px {
        Some(Edge::Top)
    } else if y >= monitor.bottom - px {
        Some(Edge::Bottom)
    } else {
        None
    }
}

struct EdgeMask {
    up: bool,
    down: bool,
    press: bool,
}

impl EdgeMask {
    fn from_binding(b: &EdgeBinding) -> Self {
        Self {
            up: b.valid && !b.up_actions.is_empty(),
            down: b.valid && !b.down_actions.is_empty(),
            press: b.valid && !b.press_actions.is_empty(),
        }
    }
    fn has(&self, input: EdgeInput) -> bool {
        match input {
            EdgeInput::Up => self.up,
            EdgeInput::Down => self.down,
            EdgeInput::Press => self.press,
        }
    }
}

struct EdgeHookState {
    hwnd: HWND,
    enabled: bool,
    global_enabled: bool,
    edge_width_dp: u32,
    pause_in_fullscreen: bool,
    excluded_apps: Vec<String>,
    app_overrides: Vec<(String, bool)>,
    left: EdgeMask,
    right: EdgeMask,
    top: EdgeMask,
    bottom: EdgeMask,
    swallow_mbutton_up: bool,
    events: VecDeque<(Edge, EdgeInput, POINT)>,
}

impl Default for EdgeHookState {
    fn default() -> Self {
        let empty = EdgeMask {
            up: false,
            down: false,
            press: false,
        };
        Self {
            hwnd: HWND::default(),
            enabled: false,
            global_enabled: false,
            edge_width_dp: 8,
            pause_in_fullscreen: true,
            excluded_apps: vec![],
            app_overrides: vec![],
            left: EdgeMask { ..empty },
            right: EdgeMask { ..empty },
            top: EdgeMask { ..empty },
            bottom: empty,
            swallow_mbutton_up: false,
            events: VecDeque::new(),
        }
    }
}

impl EdgeHookState {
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

    fn mask(&self, edge: Edge) -> &EdgeMask {
        match edge {
            Edge::Left => &self.left,
            Edge::Right => &self.right,
            Edge::Top => &self.top,
            Edge::Bottom => &self.bottom,
        }
    }
}

thread_local! {
    static STATE: RefCell<EdgeHookState> = RefCell::new(EdgeHookState::default());
}

pub fn init(hwnd: HWND) {
    STATE.with(|c| c.borrow_mut().hwnd = hwnd);
}

pub fn sync(enabled: bool, cfg: &Config) {
    STATE.with(|c| {
        let mut s = c.borrow_mut();
        s.enabled = enabled;
        s.global_enabled = cfg.modules[&ModuleId::WheelEdge];
        s.edge_width_dp = cfg.wheel_edge.edge_width_dp;
        s.pause_in_fullscreen = cfg.wheel_edge.pause_in_fullscreen;
        s.excluded_apps = cfg.wheel_edge.excluded_apps.clone();
        s.app_overrides = cfg
            .app_profiles
            .iter()
            .filter_map(|(app, policy)| {
                policy
                    .modules
                    .get(&ModuleId::WheelEdge)
                    .map(|&on| (app.clone(), on))
            })
            .collect();
        s.left = EdgeMask::from_binding(&cfg.wheel_edge.left);
        s.right = EdgeMask::from_binding(&cfg.wheel_edge.right);
        s.top = EdgeMask::from_binding(&cfg.wheel_edge.top);
        s.bottom = EdgeMask::from_binding(&cfg.wheel_edge.bottom);
        if !enabled {
            s.swallow_mbutton_up = false;
            s.events.clear();
        }
    });
}

pub fn on_mouse_hook(msg: u32, info: &MSLLHOOKSTRUCT) -> bool {
    if msg == WM_MBUTTONUP {
        return STATE.with(|cell| {
            let Ok(mut s) = cell.try_borrow_mut() else {
                return false;
            };
            if s.swallow_mbutton_up {
                s.swallow_mbutton_up = false;
                return true;
            }
            false
        });
    }
    let input = match msg {
        WM_MOUSEWHEEL => {
            let delta = (info.mouseData >> 16) as i16;
            if delta > 0 {
                EdgeInput::Up
            } else if delta < 0 {
                EdgeInput::Down
            } else {
                return false;
            }
        }
        WM_MBUTTONDOWN => EdgeInput::Press,
        _ => return false,
    };
    STATE.with(|cell| {
        let Ok(mut s) = cell.try_borrow_mut() else {
            return false;
        };
        if !s.enabled {
            return false;
        }
        let Ok((monitor, dpi)) = context::screen(info.pt) else {
            return false;
        };
        let edge_px = (s.edge_width_dp as f32 * (dpi as f32 / 96.0).max(1.0)).round() as i32;
        let Some(edge) = detect_edge(info.pt.x, info.pt.y, monitor, edge_px) else {
            return false;
        };
        if !s.mask(edge).has(input) {
            return false;
        }
        let fg = context::window_at_point(info.pt, unsafe { GetForegroundWindow() });
        if s.pause_in_fullscreen && context::fullscreen(fg) {
            return false;
        }
        let proc_name = context::process_name(fg);
        if !proc_name.is_empty() && !s.allowed(&proc_name) {
            return false;
        }
        if msg == WM_MBUTTONDOWN {
            s.swallow_mbutton_up = true;
        }
        s.events.push_back((edge, input, info.pt));
        if !s.hwnd.is_invalid() {
            unsafe {
                let _ = PostMessageW(Some(s.hwnd), WHEEL_EDGE_EVENT, WPARAM(0), LPARAM(0));
            }
        }
        true
    })
}

pub fn drain(cfg: &Config) -> Vec<(InvocationContext, Vec<Action>)> {
    let pending: Vec<_> = STATE.with(|c| c.borrow_mut().events.drain(..).collect());
    let mut out = Vec::new();
    for (edge, input, pt) in pending {
        let binding = match edge {
            Edge::Left => &cfg.wheel_edge.left,
            Edge::Right => &cfg.wheel_edge.right,
            Edge::Top => &cfg.wheel_edge.top,
            Edge::Bottom => &cfg.wheel_edge.bottom,
        };
        if !binding.valid {
            continue;
        }
        let actions = match input {
            EdgeInput::Up => &binding.up_actions,
            EdgeInput::Down => &binding.down_actions,
            EdgeInput::Press => &binding.press_actions,
        };
        if actions.is_empty() {
            continue;
        }
        if let Ok(mut ctx) = InvocationContext::capture() {
            ctx.open_cursor_pos = pt;
            out.push((ctx, actions.clone()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_edges_across_primary_and_negative_monitors() {
        let primary = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(detect_edge(0, 500, primary, 8), Some(Edge::Left));
        assert_eq!(detect_edge(7, 500, primary, 8), Some(Edge::Left));
        assert_eq!(detect_edge(8, 500, primary, 8), None);
        assert_eq!(detect_edge(1919, 500, primary, 8), Some(Edge::Right));
        assert_eq!(detect_edge(1912, 500, primary, 8), Some(Edge::Right));
        assert_eq!(detect_edge(1911, 500, primary, 8), None);
        assert_eq!(detect_edge(900, 0, primary, 12), Some(Edge::Top));
        assert_eq!(detect_edge(900, 1079, primary, 12), Some(Edge::Bottom));

        let left_monitor = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(detect_edge(-1915, 300, left_monitor, 8), Some(Edge::Left));
        assert_eq!(detect_edge(-1, 300, left_monitor, 8), Some(Edge::Right));
        assert_eq!(detect_edge(-960, 500, left_monitor, 8), None);
    }
}
