mod device;

use super::WHEEL_EDGE_EVENT;
use crate::{
    actions::{launcher, volume},
    config::{Action, Config, EdgeBinding, VolumeOp, WheelEdgeConfig},
    gesture::trigger,
    modules::{
        ModuleId,
        context::{self, InvocationContext},
        pause::fullscreen_blocks_input,
    },
};
use anyhow::Result;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};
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

pub fn for_display<'a>(cfg: &'a Config, id: &str) -> &'a WheelEdgeConfig {
    cfg.displays
        .get(id)
        .and_then(|settings| settings.wheel_edge.as_ref())
        .unwrap_or(&cfg.wheel_edge)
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

impl Target {
    fn window(self, foreground: HWND, at_pointer: impl FnOnce(HWND) -> HWND) -> HWND {
        match self {
            Target::Application => foreground,
            _ => at_pointer(foreground),
        }
    }
}

struct Event {
    target: Target,
    display: Rc<str>,
    input: EdgeInput,
    point: POINT,
    foreground: HWND,
    process: u32,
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

#[derive(Default)]
struct WheelSettings {
    app_volume: bool,
    monitor_brightness: bool,
    taskbar_switch: bool,
    edge_width_dp: u32,
    left: EdgeMask,
    right: EdgeMask,
    top: EdgeMask,
    bottom: EdgeMask,
}

#[derive(Default)]
struct EdgeHookState {
    hwnd: HWND,
    enabled: bool,
    global_enabled: bool,
    app_policies: Vec<(String, bool)>,
    global: WheelSettings,
    displays: BTreeMap<String, WheelSettings>,
    swallow_mbutton_up: bool,
    wheel: WheelDelta,
    events: VecDeque<Event>,
    worker: Option<device::Worker>,
    windows: Vec<HWND>,
}

impl WheelSettings {
    fn from_config(options: &WheelEdgeConfig) -> Self {
        Self {
            app_volume: options.app_volume,
            monitor_brightness: options.monitor_brightness,
            taskbar_switch: options.taskbar_switch,
            edge_width_dp: options.edge_width_dp,
            left: EdgeMask::from_binding(&options.left),
            right: EdgeMask::from_binding(&options.right),
            top: EdgeMask::from_binding(&options.top),
            bottom: EdgeMask::from_binding(&options.bottom),
        }
    }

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

    fn mask(&self, edge: Edge) -> &EdgeMask {
        match edge {
            Edge::Left => &self.left,
            Edge::Right => &self.right,
            Edge::Top => &self.top,
            Edge::Bottom => &self.bottom,
        }
    }
}

impl EdgeHookState {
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

    fn settings(&self, id: &str) -> &WheelSettings {
        self.displays.get(id).unwrap_or(&self.global)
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
        s.global = WheelSettings::from_config(&cfg.wheel_edge);
        s.displays = cfg
            .displays
            .iter()
            .filter_map(|(id, settings)| {
                let options = settings.wheel_edge.as_ref()?;
                Some((id.clone(), WheelSettings::from_config(options)))
            })
            .collect();
        s.app_policies = cfg.application_policies(ModuleId::WheelEdge);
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
        let Ok(display) = context::display(info.pt) else {
            s.wheel = WheelDelta::default();
            return false;
        };
        let settings = s.settings(&display.id);
        let scale = (display.dpi as f32 / 96.0).max(1.0);
        let edge_px = (settings.edge_width_dp as f32 * scale).round() as i32;
        let edge = detect_edge(info.pt.x, info.pt.y, display.screen, edge_px);
        let modifiers = if settings.taskbar_switch || settings.app_volume || settings.monitor_brightness {
            trigger::modifiers()
        } else {
            0
        };
        let taskbar =
            settings.taskbar_switch && msg == WM_MOUSEWHEEL && modifiers == 0 && over_taskbar(info.pt);
        let Some(target) = settings.target(edge, input, modifiers, taskbar) else {
            s.wheel = WheelDelta::default();
            return false;
        };
        let foreground = unsafe { GetForegroundWindow() };
        let fg = target.window(foreground, |active| {
            context::window_at_point(info.pt, active)
        });
        if fg.is_invalid() || fullscreen_blocks_input(fg) {
            s.wheel = WheelDelta::default();
            return false;
        }
        let proc_name = context::process_name(fg);
        if !s.allowed(&proc_name) {
            s.wheel = WheelDelta::default();
            return false;
        }
        let mut process = 0;
        if target == Target::Application {
            unsafe { GetWindowThreadProcessId(fg, Some(&mut process)) };
            if process == 0 {
                s.wheel = WheelDelta::default();
                return false;
            }
        }
        // 多动作绑定仍按原事件执行，避免一条消息重复运行其他命令。
        let steps = if !matches!(target, Target::Binding(edge) if !settings.mask(edge).accumulates(input))
        {
            s.wheel.push(
                (fg, target, display.screen),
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
            display: display.id,
            input,
            point: info.pt,
            foreground: fg,
            process,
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
    for reply in replies {
        match reply.result {
            Ok((title, progress)) => {
                if let Err(err) = volume::show_percent(
                    owner,
                    reply.point,
                    &title,
                    progress,
                    reply.sound_device.as_deref(),
                    cfg,
                ) && first_err.is_none()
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
            display,
            input,
            point,
            foreground,
            process,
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
                    device::Command::Volume {
                        window: foreground.0 as isize,
                        process,
                        step: cfg.wheel_edge.volume.step_percent,
                    }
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
        let settings = for_display(cfg, &display);
        let binding = match edge {
            Edge::Left => &settings.left,
            Edge::Right => &settings.right,
            Edge::Top => &settings.top,
            Edge::Bottom => &settings.bottom,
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
    fn application_volume_uses_foreground_across_windows_and_screens() {
        let app = HWND(100usize as _);
        let desktop = HWND(200usize as _);
        assert_eq!(Target::Application.window(app, |_| panic!()), app);
        assert_eq!(Target::Brightness.window(app, |_| desktop), desktop);
        assert_eq!(
            Target::Binding(Edge::Left).window(app, |_| desktop),
            desktop
        );
    }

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
        let state = WheelSettings {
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
        let mut secondary = cfg.wheel_edge.clone();
        secondary.app_volume = true;
        secondary.monitor_brightness = true;
        secondary.taskbar_switch = true;
        secondary.edge_width_dp = 24;
        secondary.left.down_actions = vec![Action::Delay { ms: 33 }];
        cfg.displays
            .entry("secondary".into())
            .or_default()
            .wheel_edge = Some(secondary);
        sync(true, &cfg);
        STATE.with_borrow_mut(|s| {
            let primary = s.settings("primary");
            assert_eq!(primary.edge_width_dp, cfg.wheel_edge.edge_width_dp);
            assert!(primary.left.accumulates(EdgeInput::Down));
            let secondary = s.settings("secondary");
            assert_eq!(secondary.edge_width_dp, 24);
            assert!(!secondary.left.accumulates(EdgeInput::Down));
            assert!(
                secondary.app_volume && secondary.monitor_brightness && secondary.taskbar_switch
            );
            s.events.push_back(Event {
                target: Target::Binding(Edge::Left),
                display: "primary".into(),
                input: EdgeInput::Up,
                point: POINT { x: 2, y: 100 },
                foreground: HWND::default(),
                process: 0,
                steps: 1,
            });
            s.events.push_back(Event {
                target: Target::Binding(Edge::Left),
                display: "secondary".into(),
                input: EdgeInput::Down,
                point: POINT { x: 2, y: 100 },
                foreground: HWND::default(),
                process: 0,
                steps: -2,
            });
        });
        let drained = drain(&cfg)?;
        assert_eq!(drained.len(), 2);
        assert!(matches!(
            drained[0].1.as_slice(),
            [Action::SystemVolume { op: VolumeOp::Up }]
        ));
        assert!(matches!(
            drained[1].1.as_slice(),
            [Action::Delay { ms: 33 }]
        ));
        assert!(STATE.with_borrow(|s| s.events.is_empty()));
        sync(false, &cfg);
        Ok(())
    }
}
