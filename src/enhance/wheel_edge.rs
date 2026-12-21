mod device;

use super::WHEEL_EDGE_EVENT;
use crate::{
    actions::{launcher, volume},
    config::{Action, Config, EdgeBinding, VolumeOp},
    gesture::trigger,
    modules::{
        ModuleId,
        context::{self, InvocationContext},
    },
};
use anyhow::Result;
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

#[derive(Default)]
struct EdgeMask {
    up: bool,
    down: bool,
    press: bool,
    volume_up: bool,
    volume_down: bool,
}

impl EdgeMask {
    fn from_binding(b: &EdgeBinding) -> Self {
        fn volume(actions: &[Action]) -> bool {
            matches!(
                actions,
                [Action::SystemVolume {
                    op: VolumeOp::Up | VolumeOp::Down
                }]
            )
        }
        Self {
            up: b.valid && !b.up_actions.is_empty(),
            down: b.valid && !b.down_actions.is_empty(),
            press: b.valid && !b.press_actions.is_empty(),
            volume_up: volume(&b.up_actions),
            volume_down: volume(&b.down_actions),
        }
    }
    fn accumulates(&self, input: EdgeInput) -> bool {
        match input {
            EdgeInput::Up => self.volume_up,
            EdgeInput::Down => self.volume_down,
            EdgeInput::Press => false,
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

#[derive(Default)]
struct WheelDelta {
    target: Option<(HWND, Target, RECT)>,
    last_time: u32,
    remainder: i32,
}

impl WheelDelta {
    fn push(&mut self, target: (HWND, Target, RECT), time: u32, delta: i16) -> u32 {
        if self.target != Some(target) || time.wrapping_sub(self.last_time) > 500 {
            self.remainder = 0;
        }
        self.target = Some(target);
        self.last_time = time;
        self.remainder += i32::from(delta);
        let steps = self.remainder.unsigned_abs() / WHEEL_DELTA;
        self.remainder %= WHEEL_DELTA as i32;
        steps
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Binding(Edge),
    Application,
    Brightness,
    Taskbar,
}

struct Event {
    target: Target,
    input: EdgeInput,
    point: POINT,
    foreground: HWND,
    steps: i16,
}

fn over_taskbar(point: POINT) -> bool {
    let mut class = [0u16; 64];
    let root = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
    let count = unsafe { GetClassNameW(root, &mut class) } as usize;
    let name = &class[..count];
    name.iter().copied().eq("Shell_TrayWnd".encode_utf16())
        || name
            .iter()
            .copied()
            .eq("Shell_SecondaryTrayWnd".encode_utf16())
}

struct EdgeHookState {
    hwnd: HWND,
    enabled: bool,
    global_enabled: bool,
    app_volume: bool,
    monitor_brightness: bool,
    taskbar_switch: bool,
    edge_width_dp: u32,
    pause_in_fullscreen: bool,
    fullscreen_excluded: Vec<String>,
    app_policies: Vec<(String, bool)>,
    left: EdgeMask,
    right: EdgeMask,
    top: EdgeMask,
    bottom: EdgeMask,
    swallow_mbutton_up: bool,
    wheel: WheelDelta,
    events: VecDeque<Event>,
    worker: Option<device::Worker>,
    windows: Vec<HWND>,
}

impl Default for EdgeHookState {
    fn default() -> Self {
        Self {
            hwnd: HWND::default(),
            enabled: false,
            global_enabled: false,
            app_volume: false,
            monitor_brightness: false,
            taskbar_switch: false,
            edge_width_dp: 8,
            pause_in_fullscreen: true,
            fullscreen_excluded: vec![],
            app_policies: vec![],
            left: EdgeMask::default(),
            right: EdgeMask::default(),
            top: EdgeMask::default(),
            bottom: EdgeMask::default(),
            swallow_mbutton_up: false,
            wheel: WheelDelta::default(),
            events: VecDeque::new(),
            worker: None,
            windows: Vec::new(),
        }
    }
}

impl EdgeHookState {
    fn target(
        &self,
        edge: Option<Edge>,
        input: EdgeInput,
        modifiers: u8,
        taskbar: bool,
    ) -> Option<Target> {
        if input != EdgeInput::Press {
            match modifiers {
                0 if self.taskbar_switch && taskbar => return Some(Target::Taskbar),
                trigger::CTRL if self.app_volume && edge.is_some() => {
                    return Some(Target::Application);
                }
                trigger::SHIFT if self.monitor_brightness && edge.is_some() => {
                    return Some(Target::Brightness);
                }
                _ => {}
            }
        }
        let edge = edge?;
        self.mask(edge).has(input).then_some(Target::Binding(edge))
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
        s.app_volume = cfg.wheel_edge.app_volume;
        s.monitor_brightness = cfg.wheel_edge.monitor_brightness;
        s.taskbar_switch = cfg.wheel_edge.taskbar_switch;
        s.edge_width_dp = cfg.wheel_edge.edge_width_dp;
        s.pause_in_fullscreen = cfg.fullscreen_pause.enabled;
        s.fullscreen_excluded = cfg.fullscreen_pause.excluded_apps.clone();
        s.app_policies = cfg.application_policies(ModuleId::WheelEdge);
        s.left = EdgeMask::from_binding(&cfg.wheel_edge.left);
        s.right = EdgeMask::from_binding(&cfg.wheel_edge.right);
        s.top = EdgeMask::from_binding(&cfg.wheel_edge.top);
        s.bottom = EdgeMask::from_binding(&cfg.wheel_edge.bottom);
        s.wheel = WheelDelta::default();
        s.events.clear();
        s.worker = None;
        s.windows.clear();
        if !enabled {
            s.swallow_mbutton_up = false;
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
            s.wheel = WheelDelta::default();
            return false;
        };
        let edge_px = (s.edge_width_dp as f32 * (dpi as f32 / 96.0).max(1.0)).round() as i32;
        let edge = detect_edge(info.pt.x, info.pt.y, monitor, edge_px);
        let modifiers = if s.taskbar_switch || s.app_volume || s.monitor_brightness {
            trigger::modifiers()
        } else {
            0
        };
        let taskbar =
            s.taskbar_switch && msg == WM_MOUSEWHEEL && modifiers == 0 && over_taskbar(info.pt);
        let Some(target) = s.target(edge, input, modifiers, taskbar) else {
            s.wheel = WheelDelta::default();
            return false;
        };
        let fg = context::window_at_point(info.pt, unsafe { GetForegroundWindow() });
        if s.pause_in_fullscreen && context::fullscreen_matches(fg, &s.fullscreen_excluded) {
            s.wheel = WheelDelta::default();
            return false;
        }
        let proc_name = context::process_name(fg);
        if !s.allowed(&proc_name) {
            s.wheel = WheelDelta::default();
            return false;
        }
        // 多动作绑定仍按原事件执行，避免一条消息重复运行其他命令。
        let steps = if !matches!(target, Target::Binding(edge) if !s.mask(edge).accumulates(input))
        {
            s.wheel.push(
                (fg, target, monitor),
                info.time,
                (info.mouseData >> 16) as i16,
            )
        } else {
            s.wheel = WheelDelta::default();
            1
        };
        if steps == 0 {
            return true;
        }
        if s.hwnd.is_invalid()
            || unsafe { PostMessageW(Some(s.hwnd), WHEEL_EDGE_EVENT, WPARAM(0), LPARAM(0)) }
                .is_err()
        {
            return false;
        }
        if msg == WM_MBUTTONDOWN {
            s.swallow_mbutton_up = true;
        }
        let steps = if input == EdgeInput::Down {
            -(steps as i16)
        } else {
            steps as i16
        };
        s.events.push_back(Event {
            target,
            input,
            point: info.pt,
            foreground: fg,
            steps,
        });
        true
    })
}

fn cycle(order: &mut Vec<HWND>, visible: Vec<HWND>, current: HWND, steps: i16) -> Option<HWND> {
    // 激活窗口会改变 Z 序。保留已知顺序，避免连续滚动只在两个窗口间来回切换。
    order.retain(|window| visible.contains(window));
    for hwnd in visible {
        if !order.contains(&hwnd) {
            order.push(hwnd);
        }
    }
    if order.is_empty() {
        return None;
    }
    let start = order
        .iter()
        .position(|&window| window == current)
        .map_or(if steps > 0 { 0 } else { -1 }, |i| i as isize);
    let next = (start - isize::from(steps)).rem_euclid(order.len() as isize);
    Some(order[next as usize])
}

pub fn drain(cfg: &Config) -> Result<Vec<(InvocationContext, Vec<Action>)>> {
    let (owner, replies, events) = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let owner = state.hwnd;
        let mut replies = Vec::new();
        while let Some(reply) = state.worker.as_mut().and_then(device::Worker::take) {
            replies.push(reply);
        }
        let events: Vec<Event> = state.events.drain(..).collect();
        (owner, replies, events)
    });
    let mut first_err: Option<anyhow::Error> = None;
    for (point, result) in replies {
        match result {
            Ok((title, progress)) => {
                if let Err(err) = volume::show_percent(owner, point, &title, progress, cfg)
                    && first_err.is_none()
                {
                    first_err = Some(err);
                }
            }
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    let mut out = Vec::new();
    for event in events {
        let Event {
            target,
            input,
            point,
            foreground,
            steps,
        } = event;
        let edge = match target {
            Target::Taskbar => {
                let visible = launcher::windows()?;
                let current = unsafe { GetForegroundWindow() };
                let next = STATE
                    .with(|cell| cycle(&mut cell.borrow_mut().windows, visible, current, steps));
                if let Some(next) = next
                    && next != current
                {
                    launcher::activate(next)?;
                }
                continue;
            }
            Target::Application | Target::Brightness => {
                let command = if target == Target::Application {
                    if foreground != unsafe { GetForegroundWindow() } {
                        continue;
                    }
                    let mut pid = 0;
                    unsafe { GetWindowThreadProcessId(foreground, Some(&mut pid)) };
                    device::Command::Volume(pid, cfg.wheel_edge.volume.step_percent)
                } else {
                    device::brightness(point)?
                };
                STATE.with(|cell| {
                    let mut state = cell.borrow_mut();
                    if state.worker.is_none() {
                        state.worker = Some(device::Worker::start(owner)?);
                    }
                    state.worker.as_mut().unwrap().submit(command, point, steps)
                })?;
                continue;
            }
            Target::Binding(edge) => edge,
        };
        let steps = steps.abs();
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
        let mut ctx = InvocationContext::capture()?;
        ctx.open_cursor_pos = point;
        let actions = match actions.as_slice() {
            [Action::SystemVolume { op: VolumeOp::Up }] if steps > 1 => {
                vec![Action::SystemVolume {
                    op: VolumeOp::WheelSteps(steps),
                }]
            }
            [Action::SystemVolume { op: VolumeOp::Down }] if steps > 1 => {
                vec![Action::SystemVolume {
                    op: VolumeOp::WheelSteps(-steps),
                }]
            }
            _ => actions.clone(),
        };
        out.push((ctx, actions));
    }
    if let Some(err) = first_err
        && out.is_empty()
    {
        return Err(err);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_application_policy_snapshot_matches_config_resolution() -> anyhow::Result<()> {
        let mut cfg = Config::default();
        cfg.set_enabled(ModuleId::WheelEdge, false)?;
        cfg.app_profiles
            .entry("Editor.EXE".into())
            .or_default()
            .modules
            .insert(ModuleId::WheelEdge, true);
        cfg.wheel_edge.excluded_apps.push("blocked.exe".into());
        let state = EdgeHookState {
            global_enabled: cfg.modules[&ModuleId::WheelEdge],
            app_policies: cfg.application_policies(ModuleId::WheelEdge),
            ..Default::default()
        };
        for process in ["editor.exe", "blocked.exe", "other.exe"] {
            assert_eq!(
                state.allowed(process),
                cfg.module_policy(ModuleId::WheelEdge, process).effective
            );
        }
        Ok(())
    }

    #[test]
    fn precision_wheel_accumulates_signed_deltas_per_target() {
        let mut wheel = WheelDelta::default();
        let target = (
            HWND::default(),
            Target::Binding(Edge::Left),
            RECT::default(),
        );
        assert_eq!(wheel.push(target, 10, 30), 0);
        assert_eq!(wheel.push(target, 20, 60), 0);
        assert_eq!(wheel.push(target, 30, -30), 0);
        assert_eq!(wheel.push(target, 40, 60), 1);
        assert_eq!(wheel.push(target, 50, -300), 2);
        assert_eq!(wheel.push(target, 60, -60), 1);
        assert_eq!(wheel.push(target, 70, 90), 0);
        assert_eq!(wheel.push(target, 600, 30), 0);
        assert_eq!(
            wheel.push((target.0, Target::Binding(Edge::Right), target.2), 610, 90),
            0
        );
        assert_eq!(
            wheel.push((target.0, Target::Brightness, target.2), 640, 30),
            0
        );
    }

    #[test]
    fn only_single_volume_bindings_change_scroll_granularity() {
        let mut edge = Config::default().wheel_edge.left;
        let mask = EdgeMask::from_binding(&edge);
        assert!(mask.accumulates(EdgeInput::Up));
        assert!(mask.accumulates(EdgeInput::Down));
        assert!(!mask.accumulates(EdgeInput::Press));
        edge.up_actions.push(Action::Delay { ms: 20 });
        edge.down_actions = vec![Action::SendKeys {
            keys: "VolumeDown".into(),
        }];
        let mask = EdgeMask::from_binding(&edge);
        assert!(!mask.accumulates(EdgeInput::Up));
        assert!(!mask.accumulates(EdgeInput::Down));
    }

    #[test]
    fn optional_wheel_targets_only_match_their_exact_modifiers() {
        let state = EdgeHookState {
            app_volume: true,
            monitor_brightness: true,
            taskbar_switch: true,
            left: EdgeMask::from_binding(&Config::default().wheel_edge.left),
            ..Default::default()
        };

        assert_eq!(
            state.target(Some(Edge::Left), EdgeInput::Up, trigger::CTRL, false),
            Some(Target::Application)
        );
        assert_eq!(
            state.target(Some(Edge::Right), EdgeInput::Down, trigger::SHIFT, false),
            Some(Target::Brightness)
        );
        assert_eq!(
            state.target(None, EdgeInput::Up, 0, true),
            Some(Target::Taskbar)
        );
        assert_eq!(
            state.target(Some(Edge::Left), EdgeInput::Press, trigger::CTRL, false),
            Some(Target::Binding(Edge::Left))
        );
        assert_eq!(
            state.target(
                Some(Edge::Left),
                EdgeInput::Up,
                trigger::CTRL | trigger::SHIFT,
                false
            ),
            Some(Target::Binding(Edge::Left))
        );
    }

    #[test]
    fn window_cycle_uses_stable_order_and_signed_scroll_steps() {
        let mut tokens = [1u8, 2, 3];
        let [first, second, third] = tokens
            .each_mut()
            .map(|n| HWND(std::ptr::from_mut(n).cast()));
        let mut order = vec![first, second, third];
        assert_eq!(
            cycle(&mut order, vec![first, second, third], second, 1),
            Some(first)
        );
        assert_eq!(
            cycle(&mut order, vec![first, second, third], second, -1),
            Some(third)
        );
        assert_eq!(
            cycle(&mut order, vec![first, third], second, -1),
            Some(first)
        );
    }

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

    #[test]
    fn drain_processes_all_queued_events_without_stranding() -> Result<()> {
        let mut cfg = Config::default();
        cfg.wheel_edge.volume.osd_mode = crate::config::VolumeOsdMode::Off;
        sync(true, &cfg);
        STATE.with_borrow_mut(|s| {
            s.events.push_back(Event {
                target: Target::Binding(Edge::Left),
                input: EdgeInput::Up,
                point: POINT { x: 2, y: 100 },
                foreground: HWND::default(),
                steps: 1,
            });
            s.events.push_back(Event {
                target: Target::Binding(Edge::Left),
                input: EdgeInput::Down,
                point: POINT { x: 2, y: 100 },
                foreground: HWND::default(),
                steps: -2,
            });
        });
        let drained = drain(&cfg)?;
        assert_eq!(drained.len(), 2);
        assert!(STATE.with_borrow(|s| s.events.is_empty()));
        sync(false, &cfg);
        Ok(())
    }
}
