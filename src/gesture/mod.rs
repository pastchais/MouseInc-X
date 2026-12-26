#[cfg(any(feature = "settings-ui", test))]
pub mod diagnosis;
#[cfg(any(feature = "settings-ui", test))]
pub mod edit;
pub mod gif_export;
pub mod overlay;
pub mod recognizer;
pub mod resolver;
pub mod trigger;

use crate::{
    config::{Action, Config, GestureConfig},
    modules::{
        ModuleId,
        context::{self, InvocationContext},
        pause::fullscreen_blocks_input,
    },
    presentation::Source,
};
use anyhow::{Context, Result, ensure};
use overlay::{GestureOverlay, parse_hex_color, pick_random_color};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Instant,
};
use tiny_skia::Color;
use trigger::{Button, Route};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub const EVENT: u32 = WM_APP + 18;
pub const TIMER: usize = 14;
const MAX_POINTS: usize = 2048;

enum GestureEvent {
    Down(InvocationContext, Route, HWND),
    Start(POINT, POINT),
    Move(POINT),
    Wheel(Rc<[Action]>),
    ReplayClick(Button, POINT, u32),
    Finish(POINT),
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    PassThrough,
    Tracking { start: POINT, wheel_used: bool },
    Drawing { last: POINT },
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookResult {
    Continue,
    Consume,
    PassThrough,
}

type WheelBindings = [Option<Rc<[Action]>>; 2];

#[derive(Default)]
struct Bindings {
    can_draw: bool,
    wheel: WheelBindings,
}

impl Bindings {
    fn takes(&self, button: Button) -> bool {
        self.can_draw || (button == Button::Right && self.wheel.iter().any(Option::is_some))
    }
}

fn bindings(cfg: &Config, name: &str, scope: Option<usize>) -> Bindings {
    fn has_effect(cfg: &Config, actions: &[Action]) -> Option<bool> {
        let mut active = false;
        for action in actions {
            match action {
                Action::LegacyUnsupported { .. } => return None,
                Action::ToggleModule { module } if !cfg.installed(*module) => return None,
                Action::Sequence { steps } => active |= has_effect(cfg, steps)?,
                Action::Delay { .. } => {}
                _ => active = true,
            }
        }
        Some(active)
    }

    let mut rules = if let Some(scope) = scope {
        resolver::resolve_scope(cfg, scope)
    } else if name.is_empty() {
        resolver::resolve(cfg, None)
    } else {
        resolver::configured(cfg, name)
    };
    let wheel = ["WheelSwitchUp", "WheelSwitchDown"].map(|sign| {
        let actions = resolver::remove_rule(&mut rules, sign)?.rule.actions;
        (cfg.gesture.wheel_switch && has_effect(cfg, &actions)?).then(|| actions.into())
    });
    let can_draw = cfg.gesture.templates.iter().any(|template| {
        resolver::get_rule(&rules, &template.sign)
            .is_some_and(|resolved| has_effect(cfg, &resolved.rule.actions) == Some(true))
    });
    Bindings { can_draw, wheel }
}

struct HookPolicy {
    routes: [[Route; 16]; 4],
    groups: BTreeMap<usize, Bindings>,
    global: Bindings,
    apps: BTreeMap<String, Bindings>,
    start_distance_dp: u32,
    app_policies: crate::config::ListenerPolicy,
}

impl Default for HookPolicy {
    fn default() -> Self {
        Self {
            routes: [[Route::Native; 16]; 4],
            groups: BTreeMap::new(),
            global: Default::default(),
            apps: BTreeMap::new(),
            start_distance_dp: 15,
            app_policies: Default::default(),
        }
    }
}

struct HookState {
    hwnd: HWND,
    enabled: bool,
    policy: HookPolicy,
    wheel: WheelBindings,
    button: Button,
    route: Route,
    phase: Phase,
    start_threshold_px: f32,
    sample_step_px: f32,
    events: VecDeque<GestureEvent>,
    wake_pending: bool,
}

impl Default for HookState {
    fn default() -> Self {
        Self {
            hwnd: HWND::default(),
            enabled: false,
            policy: HookPolicy::default(),
            wheel: Default::default(),
            button: Button::Right,
            route: Route::Auto,
            phase: Phase::Idle,
            start_threshold_px: 15.0,
            sample_step_px: 3.0,
            events: VecDeque::new(),
            wake_pending: false,
        }
    }
}

impl HookState {
    fn begin(
        &mut self,
        ctx: InvocationContext,
        initial_fg: HWND,
        fullscreen: bool,
        elevated: bool,
        dpi_scale: f32,
    ) -> HookResult {
        if elevated || fullscreen || !self.policy.app_policies.allowed(&ctx.process_name) {
            self.phase = Phase::PassThrough;
            return HookResult::PassThrough;
        }
        self.start_threshold_px = (self.policy.start_distance_dp as f32 * dpi_scale).max(3.0);
        self.sample_step_px = (3.0 * dpi_scale).max(2.0);
        let bindings = match self.route {
            Route::Auto => self
                .policy
                .apps
                .get(&ctx.process_name.to_ascii_lowercase())
                .unwrap_or(&self.policy.global),
            Route::Group(scope) => match self.policy.groups.get(&scope) {
                Some(bindings) => bindings,
                None => return HookResult::Continue,
            },
            Route::Native => return HookResult::Continue,
        };
        // 空组和仅有滚轮动作的组不应接管中键或侧键的原生拖动。
        if !bindings.takes(self.button) {
            self.phase = Phase::Idle;
            return HookResult::Continue;
        }
        self.wheel = if self.button == Button::Right {
            bindings.wheel.clone()
        } else {
            Default::default()
        };
        self.phase = Phase::Tracking {
            start: ctx.open_cursor_pos,
            wheel_used: false,
        };
        self.push(GestureEvent::Down(ctx, self.route, initial_fg));
        HookResult::Consume
    }

    fn push(&mut self, event: GestureEvent) {
        let hwnd = self.hwnd;
        self.enqueue(event, || {
            if !hwnd.is_invalid() {
                unsafe { PostMessageW(Some(hwnd), EVENT, WPARAM(0), LPARAM(0))? };
            }
            Ok(())
        });
    }

    fn enqueue(&mut self, event: GestureEvent, wake: impl FnOnce() -> windows::core::Result<()>) {
        self.events.push_back(event);
        if self.wake_pending {
            return;
        }
        match wake() {
            Ok(()) => self.wake_pending = true,
            Err(error) => eprintln!("手势消息投递失败 {error}"),
        }
    }

    fn take_events(&mut self) -> VecDeque<GestureEvent> {
        self.wake_pending = false;
        std::mem::take(&mut self.events)
    }

    fn clear_events(&mut self) {
        self.wake_pending = false;
        self.events.clear();
    }
}

thread_local! {
    static HOOK: RefCell<HookState> = RefCell::new(HookState::default());
}

pub fn on_mouse_hook(msg: u32, info: &MSLLHOOKSTRUCT) -> HookResult {
    use HookResult::*;
    if !matches!(
        msg,
        WM_RBUTTONDOWN
            | WM_RBUTTONUP
            | WM_MOUSEMOVE
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
            | WM_LBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_MBUTTONUP
            | WM_XBUTTONDOWN
            | WM_XBUTTONUP
    ) {
        return Continue;
    }
    HOOK.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return Continue;
        };
        if !state.enabled {
            crate::mouse_hook::set_active(crate::mouse_hook::GESTURE_ACTIVE, false);
            return Continue;
        }
        let result = (|| {
            match msg {
                WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                    let Some(button) = Button::event(msg, info.mouseData) else {
                        return Continue;
                    };
                    if state.phase == Phase::PassThrough {
                        return if state.button == button {
                            PassThrough
                        } else {
                            Continue
                        };
                    }
                    if matches!(state.phase, Phase::Tracking { .. } | Phase::Drawing { .. }) {
                        if state.button != button {
                            state.phase = Phase::Cancelled;
                            state.push(GestureEvent::Cancel);
                        }
                        return Continue;
                    }
                    if state.phase == Phase::Cancelled && state.button != button {
                        return Continue;
                    }
                    let route = state.policy.routes[button as usize][trigger::modifiers() as usize];
                    if route == Route::Native {
                        return Continue;
                    }
                    state.button = button;
                    state.route = route;
                    let initial_fg = unsafe { GetForegroundWindow() };
                    let fg = context::window_at_point(info.pt, initial_fg);
                    // The settings canvas accepts right-drag too. Bypass global dispatch even
                    // on the first click, before Windows activates the settings window.
                    let target = unsafe { GetAncestor(WindowFromPoint(info.pt), GA_ROOT) };
                    if let Ok(settings) =
                        unsafe { FindWindowW(None, windows::core::w!("MouseInc-X 设置中心")) }
                        && (target == settings || fg == settings)
                    {
                        state.phase = Phase::PassThrough;
                        return PassThrough;
                    }
                    let elevated = context::is_elevated(fg);
                    let fullscreen = fullscreen_blocks_input(fg);
                    let dpi_scale = context::screen(info.pt)
                        .map(|(_, dpi)| (dpi as f32 / 96.0).max(1.0))
                        .unwrap_or(1.0);
                    state.begin(
                        InvocationContext {
                            target_hwnd: fg,
                            process_name: context::process_name(fg),
                            open_cursor_pos: info.pt,
                        },
                        initial_fg,
                        fullscreen,
                        elevated,
                        dpi_scale,
                    )
                }
                WM_MOUSEMOVE => {
                    if matches!(state.phase, Phase::Tracking { .. } | Phase::Drawing { .. })
                        && crate::pointer::down(VK_ESCAPE.0)
                    {
                        state.phase = Phase::Cancelled;
                        state.push(GestureEvent::Cancel);
                        return Continue;
                    }
                    match state.phase {
                        Phase::Tracking {
                            start,
                            wheel_used: false,
                        } => {
                            let dist =
                                ((info.pt.x - start.x) as f32).hypot((info.pt.y - start.y) as f32);
                            if dist >= state.start_threshold_px {
                                state.phase = Phase::Drawing { last: info.pt };
                                state.push(GestureEvent::Start(start, info.pt));
                            }
                        }
                        Phase::Drawing { last } => {
                            let dist =
                                ((info.pt.x - last.x) as f32).hypot((info.pt.y - last.y) as f32);
                            if dist >= state.sample_step_px {
                                state.phase = Phase::Drawing { last: info.pt };
                                state.push(GestureEvent::Move(info.pt));
                            }
                        }
                        _ => {}
                    }
                    Continue
                }
                WM_MOUSEWHEEL => {
                    if matches!(state.phase, Phase::Drawing { .. }) {
                        return Consume;
                    }
                    if state.phase == Phase::Idle || state.button != Button::Right {
                        return Continue;
                    }
                    let delta = (info.mouseData >> 16) as i16;
                    if let Phase::Tracking { wheel_used, .. } = &mut state.phase
                        && delta != 0
                    {
                        *wheel_used = true;
                        if let Some(actions) = state.wheel[usize::from(delta < 0)].clone() {
                            state.push(GestureEvent::Wheel(actions));
                            return Consume;
                        }
                    }
                    PassThrough
                }
                WM_MOUSEHWHEEL => {
                    if matches!(state.phase, Phase::Drawing { .. }) {
                        Consume
                    } else {
                        Continue
                    }
                }
                WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => {
                    let button = state.button;
                    if Button::event(msg, info.mouseData) != Some(button) {
                        return Continue;
                    }
                    state.wheel = Default::default();
                    let esc_down = crate::pointer::down(VK_ESCAPE.0);
                    match std::mem::replace(&mut state.phase, Phase::Idle) {
                        Phase::Idle => Continue,
                        Phase::PassThrough => PassThrough,
                        Phase::Tracking {
                            start,
                            wheel_used: false,
                        } => {
                            if esc_down {
                                state.push(GestureEvent::Cancel);
                            } else {
                                state.push(GestureEvent::ReplayClick(button, start, info.time));
                            }
                            Consume
                        }
                        Phase::Tracking {
                            wheel_used: true, ..
                        }
                        | Phase::Cancelled => {
                            state.push(GestureEvent::Cancel);
                            Consume
                        }
                        Phase::Drawing { .. } => {
                            if esc_down {
                                state.push(GestureEvent::Cancel);
                            } else {
                                state.push(GestureEvent::Finish(info.pt));
                            }
                            Consume
                        }
                    }
                }
                WM_LBUTTONDOWN => {
                    if !matches!(state.phase, Phase::Idle | Phase::PassThrough) {
                        state.phase = Phase::Cancelled;
                        state.push(GestureEvent::Cancel);
                    }
                    Continue
                }
                _ => Continue,
            }
        })();
        crate::mouse_hook::set_active(
            crate::mouse_hook::GESTURE_ACTIVE,
            matches!(state.phase, Phase::Tracking { .. } | Phase::Drawing { .. }),
        );
        result
    })
}

fn replay_click(button: Button, start: POINT, time: u32) -> Result<()> {
    // 规避双击竞态：若用户已开启下一轮按键按住，不再注入旧的点击松手。
    let active_again = HOOK.with(|cell| cell.borrow().phase != Phase::Idle);
    if active_again {
        return Ok(());
    }
    if let Ok(cur) = context::cursor_pos()
        && cur != start
        && cur.x.abs_diff(start.x) <= 32
        && cur.y.abs_diff(start.y) <= 32
    {
        unsafe {
            let _ = SetCursorPos(start.x, start.y);
        }
    }
    let inputs = button.click();
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    ensure!(sent as usize == inputs.len(), "手势按键点击重放失败");
    match button {
        Button::Right => crate::presentation::echo::right_click(start, time),
        Button::Middle => {
            let info = MSLLHOOKSTRUCT {
                pt: start,
                time,
                ..Default::default()
            };
            crate::presentation::echo::observe_mouse(WM_MBUTTONDOWN, &info);
            crate::presentation::echo::observe_mouse(WM_MBUTTONUP, &info);
        }
        _ => {}
    }
    Ok(())
}

struct ActiveStroke {
    ctx: InvocationContext,
    initial_fg: HWND,
    rules: BTreeMap<String, resolver::ResolvedRule>,
    points: Vec<POINT>,
    color: Color,
    last_paint_ms: Option<u64>,
    last_move: Instant,
}

fn resolve_for_stroke(
    cfg: &Config,
    ctx: &InvocationContext,
    route: Route,
) -> BTreeMap<String, resolver::ResolvedRule> {
    let app = &ctx.process_name;
    match route {
        Route::Auto => resolver::resolve(cfg, Some(app)),
        Route::Group(scope) if resolver::blocked_reason(cfg, app).is_none() => {
            resolver::resolve_scope(cfg, scope)
        }
        _ => BTreeMap::new(),
    }
}

fn stroke_direction(points: &[POINT]) -> Option<f32> {
    let tip = *points.last()?;
    let prev = points
        .iter()
        .rev()
        .skip(1)
        .find(|p| {
            let dx = (tip.x - p.x) as f32;
            let dy = (tip.y - p.y) as f32;
            dx.hypot(dy) >= 8.0
        })
        .or_else(|| points.len().checked_sub(2).map(|i| &points[i]))?;
    let dx = (tip.x - prev.x) as f32;
    let dy = (tip.y - prev.y) as f32;
    if dx == 0.0 && dy == 0.0 {
        None
    } else {
        Some(dy.atan2(dx))
    }
}

impl ActiveStroke {
    fn append(&mut self, point: POINT) {
        if self.points.last() == Some(&point) {
            return;
        }
        if self.points.len() == MAX_POINTS {
            for index in 1..MAX_POINTS / 2 {
                self.points[index] = self.points[index * 2];
            }
            self.points.truncate(MAX_POINTS / 2);
        }
        self.points.push(point);
    }

    fn still_foreground(&self) -> bool {
        self.initial_fg.is_invalid() || unsafe { GetForegroundWindow() } == self.initial_fg
    }

    fn best_match(
        &self,
        cache: &mut Option<recognizer::PreparedTemplates>,
        gesture: &GestureConfig,
    ) -> Option<recognizer::MatchCandidate> {
        let templates =
            cache.get_or_insert_with(|| recognizer::PreparedTemplates::new(&gesture.templates));
        let points: Vec<_> = self
            .points
            .iter()
            .map(|p| [p.x as f32, p.y as f32])
            .collect();
        templates.prefer_bound(&points, gesture.sensitive, |sign| {
            resolver::has_bound_rule(&self.rules, sign)
        })
    }
}

#[derive(Default)]
pub struct GestureEngine {
    hwnd: HWND,
    overlay: Option<GestureOverlay>,
    active: Option<ActiveStroke>,
    templates: Option<recognizer::PreparedTemplates>,
    pending_ctx: Option<(InvocationContext, Route, HWND)>,
    color_seed: u64,
    cancel_started: Option<Instant>,
}

impl GestureEngine {
    pub fn with_hwnd(hwnd: HWND) -> Result<Self> {
        HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            state.hwnd = hwnd;
        });
        Ok(Self {
            hwnd,
            overlay: None,
            active: None,
            templates: None,
            pending_ctx: None,
            color_seed: 0,
            cancel_started: None,
        })
    }

    pub fn sync_config(&mut self, cfg: &Config) {
        // Previews, saves and rollbacks all pass here. Rebuild only on the next stroke.
        self.templates = None;
        HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            let mut policy = HookPolicy {
                routes: trigger::routes(&cfg.gesture),
                start_distance_dp: cfg.gesture.start_distance,
                ..Default::default()
            };
            // 解析和动作校验只在配置更新时进行，钩子内只需查找已生效的方向。
            if cfg.needs_listener(ModuleId::MouseGesture) {
                policy.app_policies = cfg.listener_policy(ModuleId::MouseGesture);
                policy.global = bindings(cfg, "", None);
                for route in policy.routes.into_iter().flatten() {
                    if let Route::Group(scope) = route {
                        policy
                            .groups
                            .entry(scope)
                            .or_insert_with(|| bindings(cfg, "", Some(scope)));
                    }
                }
                for group in &cfg.gesture.app_groups {
                    for app in &group.match_apps {
                        policy
                            .apps
                            .entry(app.to_ascii_lowercase())
                            .or_insert_with(|| bindings(cfg, app, None));
                    }
                }
            }
            state.policy = policy;
        });
    }

    pub fn enable(&mut self, on: bool) -> Result<()> {
        if on && self.overlay.is_none() {
            self.overlay = Some(GestureOverlay::new()?);
        }
        HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            state.enabled = on;
            if !on {
                state.phase = Phase::Idle;
                state.wheel = Default::default();
                state.clear_events();
            }
        });
        crate::mouse_hook::set_active(crate::mouse_hook::GESTURE_ACTIVE, false);
        if !on {
            self.cancel_visuals();
            self.overlay = None;
            self.templates = None;
        }
        Ok(())
    }

    pub fn disable(&mut self) {
        let _ = self.enable(false);
    }

    pub fn cancel(&mut self) {
        self.cancel_visuals();
        HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            if !matches!(state.phase, Phase::Idle | Phase::PassThrough) {
                state.phase = Phase::Cancelled;
            }
            state.wheel = Default::default();
            state.clear_events();
        });
        crate::mouse_hook::set_active(crate::mouse_hook::GESTURE_ACTIVE, false);
    }

    /// 周期检查 Esc/前台切换取消，以及原地停顿超时后的灰退淡出。
    pub fn timeout(&mut self, cfg: &Config) {
        let esc = crate::pointer::down(VK_ESCAPE.0);
        let fg = unsafe { GetForegroundWindow() };
        self.timeout_with_state(cfg, esc, fg, Instant::now());
    }

    fn timeout_with_state(&mut self, cfg: &Config, esc: bool, current_fg: HWND, now: Instant) {
        if self.cancel_started.is_some() {
            self.tick_cancel(cfg);
            return;
        }
        let Some(stroke) = &self.active else {
            return;
        };
        if esc || (!stroke.initial_fg.is_invalid() && current_fg != stroke.initial_fg) {
            self.cancel();
            return;
        }
        let limit = std::time::Duration::from_millis(cfg.gesture.timeout_ms.clamp(100, 10000));
        if now.saturating_duration_since(stroke.last_move) < limit {
            return;
        }
        HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            if !matches!(state.phase, Phase::Idle | Phase::PassThrough) {
                state.phase = Phase::Cancelled;
            }
            state.wheel = Default::default();
            state.clear_events();
        });
        if cfg.recording_privacy.is_some() || !cfg.gesture.draw_result || self.overlay.is_none() {
            self.cancel_visuals();
            return;
        }
        self.cancel_started = Some(now);
        if let Some(overlay) = &self.overlay {
            overlay.hide_trace();
        }
        self.paint_cancelled(cfg, 1.0);
        self.arm_timer(16);
    }

    fn tick_cancel(&mut self, cfg: &Config) {
        let Some(start) = self.cancel_started else {
            return;
        };
        const DURATION: f32 = 0.20;
        let elapsed = start.elapsed().as_secs_f32();
        if elapsed >= DURATION {
            self.cancel_visuals();
            return;
        }
        let t = (elapsed / DURATION).clamp(0.0, 1.0);
        let opacity = if t < 0.25 {
            1.0
        } else {
            (1.0 - ((t - 0.25) / 0.75).powf(1.5)).clamp(0.0, 1.0)
        };
        self.paint_cancelled(cfg, opacity);
    }

    fn paint_cancelled(&mut self, cfg: &Config, opacity: f32) {
        let Some(stroke) = &self.active else {
            return;
        };
        let cursor = stroke.points.last().copied();
        let anchor = cursor.unwrap_or(stroke.points[0]);
        let direction = stroke_direction(&stroke.points);
        let accent = stroke.color;
        let Ok((monitor, dpi)) = context::screen(anchor) else {
            return;
        };
        if let Some(overlay) = &mut self.overlay {
            overlay.hide_trace();
            let spec = overlay::HudSpec {
                title: "已取消",
                subtitle: None,
                accent,
                matched: false,
                font_size: cfg.gesture.font_size,
                direction,
                cancelled: true,
                cursor,
                opacity,
            };
            if let Err(error) = overlay.draw_hud(monitor, dpi, &spec) {
                eprintln!("手势取消提示绘制失败 {error:#}");
            }
        }
    }

    fn cancel_visuals(&mut self) {
        self.active = None;
        self.pending_ctx = None;
        self.cancel_started = None;
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER);
            }
        }
        if let Some(overlay) = &self.overlay {
            overlay.hide();
        }
    }

    fn arm_timer(&self, ms: u32) {
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER, ms, None);
            }
        }
    }

    fn paint_live(&mut self, cfg: &Config, now: u64) -> Result<()> {
        let draw_result = cfg.gesture.draw_result && cfg.recording_privacy.is_none();
        if !cfg.gesture.draw_trace && !draw_result {
            return Ok(());
        }
        let Some(stroke) = &mut self.active else {
            return Ok(());
        };
        if stroke
            .last_paint_ms
            .is_some_and(|last| now.saturating_sub(last) < 12)
        {
            return Ok(());
        }
        stroke.last_paint_ms = Some(now);
        let fail_color = parse_hex_color(
            &cfg.gesture.fail_color,
            Color::from_rgba8(148, 163, 184, 255),
        );
        let direction = stroke_direction(&stroke.points);
        let cursor = stroke.points.last().copied();
        let (matched, draw_color, title) =
            if let Some(cand) = stroke.best_match(&mut self.templates, &cfg.gesture) {
                if let Some(resolved) = resolver::get_rule(&stroke.rules, &cand.sign)
                    && !resolved.rule.actions.is_empty()
                {
                    (
                        true,
                        stroke.color,
                        draw_result.then(|| resolved.rule.name.clone()),
                    )
                } else {
                    (
                        false,
                        fail_color,
                        draw_result.then(|| format!("未绑定 · {}", cand.sign)),
                    )
                }
            } else {
                (false, fail_color, draw_result.then(|| "无匹配".to_owned()))
            };
        let anchor = cursor.unwrap_or(stroke.points[0]);
        let (monitor, dpi) = context::screen(anchor)?;
        if let Some(overlay) = &mut self.overlay {
            if cfg.gesture.draw_trace {
                overlay.draw_trace(
                    &stroke.points,
                    draw_color,
                    cfg.gesture.trace_width,
                    cfg.gesture.trace_arrow,
                    dpi,
                )?;
            }
            if let Some(title) = title {
                overlay.draw_hud(
                    monitor,
                    dpi,
                    &overlay::HudSpec {
                        title: &title,
                        subtitle: None,
                        accent: stroke.color,
                        matched,
                        font_size: cfg.gesture.font_size,
                        direction,
                        cancelled: false,
                        cursor,
                        opacity: 1.0,
                    },
                )?;
            }
        }
        Ok(())
    }

    pub fn drain(
        &mut self,
        cfg: &Config,
        now: u64,
        mut on_draw_start: impl FnMut(),
    ) -> Result<Vec<(InvocationContext, Vec<Action>, Source)>> {
        let events = HOOK.with_borrow_mut(HookState::take_events);
        let mut started = false;
        let mut moved = false;
        let mut actions_out = Vec::new();
        for ev in events {
            if self.cancel_started.is_some() {
                match ev {
                    GestureEvent::Cancel => self.cancel_visuals(),
                    GestureEvent::Down(ctx, route, initial_fg) => {
                        self.cancel_visuals();
                        self.pending_ctx = Some((ctx, route, initial_fg));
                    }
                    _ => {}
                }
                continue;
            }
            match ev {
                GestureEvent::Down(ctx, route, initial_fg) => {
                    self.pending_ctx = Some((ctx, route, initial_fg));
                }
                GestureEvent::Start(start, pt) => {
                    on_draw_start();
                    let (ctx, route, initial_fg) =
                        self.pending_ctx.take().context("缺少按下时的手势目标")?;
                    self.color_seed = self.color_seed.wrapping_add(1);
                    let color = if cfg.gesture.random_color {
                        pick_random_color(now.wrapping_add(self.color_seed))
                    } else if cfg.theme.sync_overlays {
                        let c = crate::theme::BrandPalette::resolve(&cfg.theme).halo;
                        Color::from_rgba8(c[0], c[1], c[2], 255)
                    } else {
                        parse_hex_color(
                            &cfg.gesture.trace_color,
                            Color::from_rgba8(16, 185, 129, 255),
                        )
                    };
                    let rules = resolve_for_stroke(cfg, &ctx, route);
                    self.active = Some(ActiveStroke {
                        ctx,
                        initial_fg,
                        rules,
                        points: vec![start, pt],
                        color,
                        last_paint_ms: None,
                        last_move: Instant::now(),
                    });
                    started = true;
                }
                GestureEvent::Move(pt) => {
                    if let Some(stroke) = &mut self.active {
                        stroke.append(pt);
                        moved = true;
                    }
                }
                GestureEvent::Wheel(actions) => {
                    let (ctx, _, _) = self
                        .pending_ctx
                        .clone()
                        .context("缺少右键按下时的滚轮目标")?;
                    actions_out.push((ctx, actions.to_vec(), Source::GestureWheel));
                }
                GestureEvent::ReplayClick(button, point, time) => {
                    self.cancel_visuals();
                    replay_click(button, point, time)?;
                }
                GestureEvent::Finish(release) => {
                    let finished = self.active.take();
                    self.cancel_visuals();
                    if let Some(mut stroke) = finished.filter(ActiveStroke::still_foreground) {
                        stroke.append(release);
                        let Some(cand) = stroke.best_match(&mut self.templates, &cfg.gesture)
                        else {
                            continue;
                        };
                        if let Some(resolved) = resolver::get_rule(&stroke.rules, &cand.sign)
                            && !resolved.rule.actions.is_empty()
                        {
                            crate::diagnostics::record(crate::diagnostics::Event::GestureMatched);
                            actions_out.push((
                                stroke.ctx,
                                resolved.rule.actions.clone(),
                                Source::gesture(&cand.sign, &resolved.rule.name),
                            ));
                        } else {
                            crate::diagnostics::record(crate::diagnostics::Event::GestureUnbound);
                        }
                    }
                }
                GestureEvent::Cancel => {
                    self.cancel_visuals();
                }
            }
        }
        if (started || moved)
            && let Some(stroke) = &mut self.active
        {
            if !stroke.still_foreground() {
                self.cancel();
                return Ok(actions_out);
            }
            stroke.last_move = Instant::now();
            if started {
                self.arm_timer(40);
            }
            self.paint_live(cfg, now)?;
        }
        Ok(actions_out)
    }
}

impl Drop for GestureEngine {
    fn drop(&mut self) {
        self.disable();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{GestureAppGroup, GestureRule};
    use crate::gesture::trigger::Trigger;

    fn wheel_rule(sign: &str, keys: &str) -> GestureRule {
        GestureRule {
            name: keys.into(),
            sign: sign.into(),
            valid: true,
            actions: vec![Action::SendKeys { keys: keys.into() }],
        }
    }

    fn start_hold_ex(
        engine: &mut GestureEngine,
        cfg: &Config,
        app: &str,
        fullscreen: bool,
        elevated: bool,
        dpi_scale: f32,
    ) -> HookResult {
        engine.sync_config(cfg);
        HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            state.enabled = true;
            state.button = Button::Right;
            state.route = Route::Auto;
            state.phase = Phase::Idle;
            state.clear_events();
            state.begin(
                InvocationContext {
                    process_name: app.into(),
                    target_hwnd: HWND(123usize as _),
                    open_cursor_pos: POINT { x: 24, y: 42 },
                },
                HWND::default(),
                fullscreen,
                elevated,
                dpi_scale,
            )
        })
    }

    fn start_hold(
        engine: &mut GestureEngine,
        cfg: &Config,
        app: &str,
        fullscreen: bool,
    ) -> HookResult {
        start_hold_ex(engine, cfg, app, fullscreen, false, 1.0)
    }

    fn scroll(delta: i16) -> HookResult {
        let info = MSLLHOOKSTRUCT {
            mouseData: u32::from(delta as u16) << 16,
            ..Default::default()
        };
        on_mouse_hook(WM_MOUSEWHEEL, &info)
    }

    fn move_to(x: i32, y: i32) -> HookResult {
        let info = MSLLHOOKSTRUCT {
            pt: POINT { x, y },
            ..Default::default()
        };
        on_mouse_hook(WM_MOUSEMOVE, &info)
    }

    #[test]
    fn right_wheel_only_consumes_a_bound_direction_and_keeps_press_context() -> Result<()> {
        let mut cfg = Config::default();
        cfg.modules.insert(ModuleId::MouseGesture, true);
        cfg.gesture.global_rules = vec![wheel_rule("WheelSwitchDown", "Ctrl+Tab")];
        cfg.gesture.app_groups = vec![GestureAppGroup {
            name: "编辑器".into(),
            match_apps: vec!["editor.exe".into()],
            ignore_global: true,
            rules: vec![wheel_rule("WheelSwitchUp", "Ctrl+PgUp")],
        }];
        let mut engine = GestureEngine::default();
        assert_eq!(
            start_hold(&mut engine, &cfg, "Editor.exe", false),
            HookResult::Consume
        );
        assert_eq!(scroll(-120), HookResult::PassThrough);
        assert_eq!(scroll(120), HookResult::Consume);
        assert_eq!(scroll(-120), HookResult::PassThrough);
        assert_eq!(
            on_mouse_hook(WM_RBUTTONUP, &MSLLHOOKSTRUCT::default()),
            HookResult::Consume
        );
        HOOK.with(|cell| {
            assert!(matches!(
                cell.borrow().events.back(),
                Some(GestureEvent::Cancel)
            ))
        });
        let out = engine.drain(&cfg, 0, || {})?;
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0.target_hwnd, HWND(123usize as _));
        assert_eq!(out[0].0.process_name, "Editor.exe");
        assert_eq!(out[0].0.open_cursor_pos, POINT { x: 24, y: 42 });
        assert_eq!(out[0].1, cfg.gesture.app_groups[0].rules[0].actions);
        assert_eq!(out[0].2, Source::GestureWheel);
        assert_eq!(scroll(-120), HookResult::Continue);
        Ok(())
    }

    #[test]
    fn unbound_or_disabled_wheel_goes_to_app_without_a_replayed_menu() {
        let mut cfg = Config::default();
        cfg.modules.insert(ModuleId::MouseGesture, true);
        let mut engine = GestureEngine::default();
        for (enabled, valid, actions) in [
            (true, true, vec![]),
            (false, true, wheel_rule("WheelSwitchUp", "Ctrl+Tab").actions),
            (true, false, wheel_rule("WheelSwitchUp", "Ctrl+Tab").actions),
            (
                true,
                true,
                vec![Action::LegacyUnsupported {
                    raw: vec![],
                    note: "待适配".into(),
                }],
            ),
            (
                true,
                true,
                vec![Action::Sequence {
                    steps: vec![Action::Delay { ms: 10 }],
                }],
            ),
        ] {
            cfg.gesture.wheel_switch = enabled;
            cfg.gesture.global_rules = vec![
                wheel_rule("UP", "Ctrl+C"),
                GestureRule {
                    valid,
                    actions,
                    ..wheel_rule("WheelSwitchUp", "Ctrl+Tab")
                },
            ];
            assert_eq!(
                start_hold(&mut engine, &cfg, "editor.exe", false),
                HookResult::Consume
            );
            assert_eq!(scroll(120), HookResult::PassThrough);
            assert_eq!(
                on_mouse_hook(WM_RBUTTONUP, &MSLLHOOKSTRUCT::default()),
                HookResult::Consume
            );
            HOOK.with(|cell| {
                let mut state = cell.borrow_mut();
                assert!(matches!(
                    state.events.pop_back(),
                    Some(GestureEvent::Cancel)
                ));
                assert!(matches!(
                    state.events.pop_back(),
                    Some(GestureEvent::Down(..))
                ));
                assert!(state.events.is_empty());
            });
        }
    }

    #[test]
    fn excluded_and_fullscreen_right_wheel_bypass_all_enhancements() {
        let mut cfg = Config::default();
        cfg.modules.insert(ModuleId::MouseGesture, true);
        cfg.gesture.global_rules = vec![wheel_rule("WheelSwitchUp", "Ctrl+Tab")];
        cfg.gesture.excluded_apps.push("excluded.exe".into());
        let mut engine = GestureEngine::default();
        for (app, fullscreen) in [("EXCLUDED.exe", false), ("player.exe", true)] {
            assert_eq!(
                start_hold(&mut engine, &cfg, app, fullscreen),
                HookResult::PassThrough
            );
            assert_eq!(scroll(120), HookResult::PassThrough);
            assert_eq!(
                on_mouse_hook(WM_RBUTTONUP, &MSLLHOOKSTRUCT::default()),
                HookResult::PassThrough
            );
            HOOK.with(|cell| assert!(cell.borrow().events.is_empty()));
        }
    }

    #[test]
    fn app_override_allows_only_its_inherited_direction() -> Result<()> {
        let mut cfg = Config::default();
        cfg.gesture.global_rules = vec![wheel_rule("WheelSwitchDown", "Ctrl+Tab")];
        cfg.app_profiles
            .entry("editor.exe".into())
            .or_default()
            .modules
            .insert(ModuleId::MouseGesture, true);
        let mut engine = GestureEngine::default();
        let up = MSLLHOOKSTRUCT::default();
        assert_eq!(
            start_hold(&mut engine, &cfg, "other.exe", false),
            HookResult::PassThrough
        );
        assert_eq!(scroll(-120), HookResult::PassThrough);
        assert_eq!(on_mouse_hook(WM_RBUTTONUP, &up), HookResult::PassThrough);
        assert_eq!(
            start_hold(&mut engine, &cfg, "EDITOR.EXE", false),
            HookResult::Consume
        );
        assert_eq!(scroll(120), HookResult::PassThrough);
        assert_eq!(scroll(-120), HookResult::Consume);
        assert_eq!(on_mouse_hook(WM_RBUTTONUP, &up), HookResult::Consume);
        HOOK.with(|cell| {
            assert!(matches!(
                cell.borrow().events.back(),
                Some(GestureEvent::Cancel)
            ))
        });
        let out = engine.drain(&cfg, 0, || {})?;
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, cfg.gesture.global_rules[0].actions);
        assert_eq!(out[0].2, Source::GestureWheel);
        Ok(())
    }

    #[test]
    fn click_replays_once_and_completed_stroke_dispatches_once() -> Result<()> {
        HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            state.enabled = true;
            state.phase = Phase::Tracking {
                start: POINT::default(),
                wheel_used: false,
            };
        });
        let up = MSLLHOOKSTRUCT::default();
        assert_eq!(on_mouse_hook(WM_RBUTTONUP, &up), HookResult::Consume);
        assert_eq!(on_mouse_hook(WM_RBUTTONUP, &up), HookResult::Continue);
        HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            assert!(matches!(
                state.events.pop_front(),
                Some(GestureEvent::ReplayClick(Button::Right, ..))
            ));
            assert!(state.events.is_empty());
            state.phase = Phase::Drawing {
                last: POINT::default(),
            };
        });
        let mut cfg = Config::default();
        cfg.modules.insert(ModuleId::MouseGesture, true);
        cfg.gesture.global_rules = vec![crate::config::GestureRule {
            sign: "UP".into(),
            name: "关闭标签".into(),
            valid: true,
            actions: vec![Action::SendKeys {
                keys: "Ctrl+W".into(),
            }],
        }];
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("MouseInc-X.json");
        crate::config::save(&path, &cfg)?;
        let cfg = crate::config::load(&path)?;
        let mut engine = GestureEngine::default();
        engine.sync_config(&cfg);
        let ctx = InvocationContext {
            process_name: "test.exe".into(),
            ..Default::default()
        };
        let rules = resolve_for_stroke(&cfg, &ctx, Route::Auto);
        engine.active = Some(ActiveStroke {
            ctx,
            initial_fg: HWND::default(),
            rules,
            points: vec![POINT { x: 0, y: 100 }, POINT::default()],
            color: Color::BLACK,
            last_paint_ms: None,
            last_move: Instant::now(),
        });
        assert_eq!(on_mouse_hook(WM_RBUTTONUP, &up), HookResult::Consume);
        let actions = engine.drain(&cfg, 0, || {})?;
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].1, cfg.gesture.global_rules[0].actions);
        assert_eq!(actions[0].2, Source::gesture("UP", "关闭标签"));
        assert!(engine.drain(&cfg, 1, || {})?.is_empty());
        engine.disable();
        assert_eq!(on_mouse_hook(WM_RBUTTONUP, &up), HookResult::Continue);
        Ok(())
    }

    #[test]
    fn empty_and_wheel_only_groups_release_side_buttons() {
        let mut cfg = Config::default();
        cfg.app_profiles.clear();
        cfg.modules.insert(ModuleId::MouseGesture, true);
        cfg.gesture.global_rules = vec![wheel_rule("UP", "Ctrl+C")];
        cfg.gesture.triggers = vec![Trigger {
            button: Button::X1,
            group: Some("编辑器".into()),
            ..Default::default()
        }];
        cfg.gesture.app_groups.push(GestureAppGroup {
            name: "编辑器".into(),
            match_apps: vec![],
            ignore_global: true,
            rules: vec![],
        });
        let mut engine = GestureEngine::default();
        for rules in [vec![], vec![wheel_rule("WheelSwitchUp", "Ctrl+Tab")]] {
            cfg.gesture.app_groups[0].rules = rules;
            engine.sync_config(&cfg);
            HOOK.with_borrow_mut(|state| {
                state.phase = Phase::Idle;
                state.button = Button::X1;
                state.route = state.policy.routes[Button::X1 as usize][0];
                assert_eq!(state.route, Route::Group(1));
                assert_eq!(
                    state.begin(
                        InvocationContext::default(),
                        HWND::default(),
                        false,
                        false,
                        1.0
                    ),
                    HookResult::Continue
                );
                assert!(state.events.is_empty());
            });
        }
        cfg.gesture.app_groups[0].ignore_global = false;
        engine.sync_config(&cfg);
        HOOK.with_borrow_mut(|state| {
            assert_eq!(
                state.begin(
                    InvocationContext::default(),
                    HWND::default(),
                    false,
                    false,
                    1.0
                ),
                HookResult::Consume
            );
            assert!(matches!(
                state.events.front(),
                Some(GestureEvent::Down(_, Route::Group(1), _))
            ));
        });
    }

    #[test]
    fn empty_auto_scope_keeps_native_right_button() {
        let mut cfg = Config::default();
        cfg.gesture.global_rules.clear();
        cfg.modules.insert(ModuleId::MouseGesture, true);
        let mut engine = GestureEngine::default();
        assert_eq!(
            start_hold(&mut engine, &cfg, "app.exe", false),
            HookResult::Continue
        );
        assert_eq!(scroll(120), HookResult::Continue);
        assert_eq!(
            on_mouse_hook(WM_RBUTTONUP, &MSLLHOOKSTRUCT::default()),
            HookResult::Continue
        );
        HOOK.with_borrow(|state| assert!(state.events.is_empty()));
    }

    #[test]
    fn middle_and_side_releases_only_replay_the_matching_button_once() {
        for (button, message, data) in [
            (Button::Middle, WM_MBUTTONUP, 0),
            (Button::X1, WM_XBUTTONUP, XBUTTON1),
            (Button::X2, WM_XBUTTONUP, XBUTTON2),
        ] {
            HOOK.with_borrow_mut(|state| {
                *state = HookState {
                    enabled: true,
                    button,
                    phase: Phase::Tracking {
                        start: POINT { x: 11, y: 22 },
                        wheel_used: false,
                    },
                    ..Default::default()
                };
            });
            let info = MSLLHOOKSTRUCT {
                pt: POINT { x: 15, y: 26 },
                mouseData: u32::from(data) << 16,
                ..Default::default()
            };
            assert_eq!(on_mouse_hook(WM_RBUTTONUP, &info), HookResult::Continue);
            assert_eq!(on_mouse_hook(message, &info), HookResult::Consume);
            assert_eq!(on_mouse_hook(message, &info), HookResult::Continue);
            HOOK.with_borrow_mut(|state| {
                assert!(matches!(
                    state.events.pop_front(),
                    Some(GestureEvent::ReplayClick(b, pt, _))
                        if b == button && pt == POINT { x: 11, y: 22 }
                ));
                assert!(state.events.is_empty());
            });
        }
    }

    #[test]
    fn template_cache_follows_config_replacement_and_disable() {
        let mut engine = GestureEngine::default();
        let mut cfg = Config::default();
        let stroke = ActiveStroke {
            ctx: InvocationContext::default(),
            initial_fg: HWND::default(),
            rules: BTreeMap::new(),
            points: vec![POINT { x: 0, y: 100 }, POINT { x: 0, y: 0 }],
            color: Color::BLACK,
            last_paint_ms: None,
            last_move: Instant::now(),
        };
        for name in ["UP", "Custom"] {
            cfg.gesture.templates[0].sign = name.into();
            engine.sync_config(&cfg);
            let hit = stroke
                .best_match(&mut engine.templates, &cfg.gesture)
                .unwrap();
            assert_eq!(hit.sign, name);
        }
        engine.disable();
        assert!(engine.templates.is_none());
    }

    #[test]
    fn elevated_window_passes_through_and_secondary_button_does_not_corrupt_phase() {
        let mut cfg = Config::default();
        cfg.modules.insert(ModuleId::MouseGesture, true);
        cfg.gesture.global_rules = vec![wheel_rule("UP", "Ctrl+C")];
        let mut engine = GestureEngine::default();
        assert_eq!(
            start_hold_ex(&mut engine, &cfg, "taskmgr.exe", false, true, 1.0),
            HookResult::PassThrough
        );
        // 处于 PassThrough 时按下中键/侧键不得破坏主触发键状态。
        assert_eq!(
            on_mouse_hook(WM_MBUTTONDOWN, &MSLLHOOKSTRUCT::default()),
            HookResult::Continue
        );
        assert_eq!(
            on_mouse_hook(WM_RBUTTONUP, &MSLLHOOKSTRUCT::default()),
            HookResult::PassThrough
        );
        HOOK.with_borrow(|state| {
            assert!(state.phase == Phase::Idle);
            assert!(state.events.is_empty());
        });
    }

    #[test]
    fn drawing_blocks_wheel_bleed_and_scales_threshold_and_step_by_dpi() -> Result<()> {
        let mut cfg = Config::default();
        cfg.modules.insert(ModuleId::MouseGesture, true);
        cfg.gesture.draw_trace = false;
        cfg.gesture.draw_result = false;
        cfg.gesture.start_distance = 15;
        cfg.gesture.global_rules = vec![wheel_rule("up", "Ctrl+W")];
        let mut engine = GestureEngine::default();
        assert_eq!(
            start_hold_ex(&mut engine, &cfg, "app.exe", false, false, 2.0),
            HookResult::Consume
        );
        // 200% DPI 下起笔阈值为 30px，移动 20px 不应进入 Drawing。
        assert_eq!(move_to(24, 22), HookResult::Continue);
        HOOK.with_borrow(|s| assert!(matches!(s.phase, Phase::Tracking { .. })));
        // 移动 40px 进入 Drawing，随后滚动竖向/横向滚轮均被拦截，不穿透底层窗口。
        assert_eq!(move_to(24, 2), HookResult::Continue);
        HOOK.with_borrow(|s| assert!(matches!(s.phase, Phase::Drawing { .. })));
        assert_eq!(scroll(120), HookResult::Consume);
        assert_eq!(
            on_mouse_hook(WM_MOUSEHWHEEL, &MSLLHOOKSTRUCT::default()),
            HookResult::Consume
        );
        // 200% DPI 下采样步长为 6px，移动 4px 不应采样，移动 20px 应采样。
        let before_events = HOOK.with_borrow(|s| s.events.len());
        assert_eq!(move_to(24, -2), HookResult::Continue);
        assert_eq!(HOOK.with_borrow(|s| s.events.len()), before_events);
        assert_eq!(move_to(24, -80), HookResult::Continue);
        assert_eq!(HOOK.with_borrow(|s| s.events.len()), before_events + 1);

        let release = MSLLHOOKSTRUCT {
            pt: POINT { x: 24, y: -80 },
            ..Default::default()
        };
        assert_eq!(on_mouse_hook(WM_RBUTTONUP, &release), HookResult::Consume);
        let mut started = false;
        let out = engine.drain(&cfg, 10, || started = true)?;
        assert!(started);
        assert_eq!(out.len(), 1);
        // 规则 sign 小写 "up" 与模板 "UP" 大小写一致命中。
        assert_eq!(out[0].1, cfg.gesture.global_rules[0].actions);
        Ok(())
    }

    #[test]
    fn replayed_pointer_streams_emit_one_action_per_completed_stroke() -> Result<()> {
        let mut cfg = Config::default();
        cfg.set_enabled(ModuleId::MouseGesture, true)?;
        cfg.gesture.draw_trace = false;
        cfg.gesture.draw_result = false;
        cfg.gesture.global_rules = vec![wheel_rule("RIGHT", "Alt+Right")];
        let mut engine = GestureEngine::default();
        for rate in [125u32, 1000] {
            let mut timings = Vec::with_capacity(1000);
            for stroke in 0..50 {
                assert_eq!(
                    start_hold(&mut engine, &cfg, "editor.exe", false),
                    HookResult::Consume
                );
                let mut sample = MSLLHOOKSTRUCT::default();
                for step in 1..=20 {
                    sample.pt = POINT {
                        x: 24 + step * 6,
                        y: 42,
                    };
                    sample.time = (stroke * 20 + step as u32) * 1000 / rate;
                    let start = Instant::now();
                    let outcome = on_mouse_hook(WM_MOUSEMOVE, &sample);
                    timings.push(start.elapsed());
                    assert_eq!(outcome, HookResult::Continue);
                }
                assert_eq!(on_mouse_hook(WM_RBUTTONUP, &sample), HookResult::Consume);
                let fired = engine.drain(&cfg, u64::from(sample.time), || {})?;
                assert_eq!(fired.len(), 1);
                assert_eq!(fired[0].1, cfg.gesture.global_rules[0].actions);
                assert!(
                    engine
                        .drain(&cfg, u64::from(sample.time) + 1, || {})?
                        .is_empty()
                );
            }
            timings.sort_unstable();
            eprintln!(
                "gesture move replay: {rate} Hz / {} samples P99 {:?}",
                timings.len(),
                timings[989]
            );
        }
        engine.disable();
        Ok(())
    }

    #[test]
    fn high_rate_batches_post_one_wake_and_preserve_release_and_escape() -> Result<()> {
        let mut cfg = Config::default();
        cfg.modules.insert(ModuleId::MouseGesture, true);
        cfg.gesture.draw_trace = false;
        cfg.gesture.draw_result = false;
        cfg.gesture.global_rules = vec![wheel_rule("DOWN-RIGHT", "Ctrl+W")];
        for rate in [1000, 4000, 8000] {
            let mut engine = GestureEngine::default();
            let mut wakes = 0;
            let mut starts = 0;
            let origin = POINT { x: 24, y: 42 };
            let step = rate / 1000 * 4;
            let mut last = origin;
            assert_eq!(
                start_hold(&mut engine, &cfg, "editor.exe", false),
                HookResult::Consume
            );
            engine.drain(&cfg, 0, || {})?;
            for sample in 1..=rate {
                let point = POINT {
                    x: origin.x + 3 * (sample - rate / 2).max(0),
                    y: origin.y + 3 * sample.min(rate / 2),
                };
                let event = if sample == 1 {
                    GestureEvent::Start(origin, point)
                } else {
                    GestureEvent::Move(point)
                };
                HOOK.with_borrow_mut(|state| {
                    state.phase = Phase::Drawing { last: point };
                    state.enqueue(event, || {
                        wakes += 1;
                        Ok(())
                    });
                });
                if sample % step == 0 {
                    let now = (sample * 1000 / rate) as u64;
                    assert!(engine.drain(&cfg, now, || starts += 1)?.is_empty());
                }
                last = point;
            }
            assert_eq!(wakes, 250);
            assert_eq!(starts, 1);
            let stroke = engine.active.as_ref().unwrap();
            assert_eq!(stroke.points.first(), Some(&origin));
            assert_eq!(stroke.points.last(), Some(&last));
            assert!(stroke.points.len() <= MAX_POINTS);
            let release = MSLLHOOKSTRUCT {
                pt: POINT {
                    x: last.x + 1,
                    y: last.y,
                },
                ..Default::default()
            };
            assert_eq!(on_mouse_hook(WM_RBUTTONUP, &release), HookResult::Consume);
            HOOK.with_borrow(|state| {
                assert!(matches!(state.events.front(), Some(GestureEvent::Finish(point)) if *point == release.pt));
            });
            let fired = engine.drain(&cfg, 1001, || {})?;
            assert_eq!(fired.len(), 1);
            assert_eq!(fired[0].1, cfg.gesture.global_rules[0].actions);
            assert_eq!(on_mouse_hook(WM_RBUTTONUP, &release), HookResult::Continue);
            assert!(engine.drain(&cfg, 1002, || {})?.is_empty());
            assert_eq!(
                start_hold(&mut engine, &cfg, "editor.exe", false),
                HookResult::Consume
            );
            move_to(24, 65);
            engine.drain(&cfg, 1010, || {})?;
            for offset in 1..=step {
                move_to(24, 65 + offset * 3);
            }
            engine.timeout_with_state(&cfg, true, HWND::default(), Instant::now());
            assert_eq!(on_mouse_hook(WM_RBUTTONUP, &release), HookResult::Consume);
            assert!(engine.drain(&cfg, 1014, || {})?.is_empty());
            assert!(engine.active.is_none());
            eprintln!("{rate} Hz · 每 4 ms 处理一批，{rate} 个轨迹事件，{wakes} 次唤醒");
        }
        Ok(())
    }

    #[test]
    fn timeout_esc_and_foreground_switch_cancel_active_stroke_and_allow_reentry() -> Result<()> {
        let mut cfg = Config::default();
        cfg.modules.insert(ModuleId::MouseGesture, true);
        cfg.gesture.draw_trace = false;
        cfg.gesture.draw_result = false;
        cfg.gesture.timeout_ms = 200;
        cfg.gesture.global_rules = vec![wheel_rule("UP", "Ctrl+C")];
        let mut engine = GestureEngine::default();
        let fg = HWND(123usize as _);

        // 1. Esc 取消
        assert_eq!(
            start_hold_ex(&mut engine, &cfg, "app.exe", false, false, 1.0),
            HookResult::Consume
        );
        assert_eq!(move_to(24, 0), HookResult::Continue);
        let _ = engine.drain(&cfg, 0, || {})?;
        assert!(engine.active.is_some());
        engine.timeout_with_state(&cfg, true, fg, Instant::now());
        assert!(engine.active.is_none());
        assert_eq!(
            on_mouse_hook(WM_RBUTTONUP, &MSLLHOOKSTRUCT::default()),
            HookResult::Consume
        );
        assert!(engine.drain(&cfg, 50, || {})?.is_empty());

        // 2. 前台切换取消
        assert_eq!(
            start_hold_ex(&mut engine, &cfg, "app.exe", false, false, 1.0),
            HookResult::Consume
        );
        assert_eq!(move_to(24, 0), HookResult::Continue);
        let _ = engine.drain(&cfg, 100, || {})?;
        assert!(engine.active.is_some());
        engine.active.as_mut().unwrap().initial_fg = fg;
        engine.timeout_with_state(&cfg, false, HWND(999usize as _), Instant::now());
        assert!(engine.active.is_none());
        assert_eq!(
            on_mouse_hook(WM_RBUTTONUP, &MSLLHOOKSTRUCT::default()),
            HookResult::Consume
        );
        assert!(engine.drain(&cfg, 120, || {})?.is_empty());

        // 3. 停顿超时取消，并在新一笔按下时立刻打断淡出重新进入
        assert_eq!(
            start_hold_ex(&mut engine, &cfg, "app.exe", false, false, 1.0),
            HookResult::Consume
        );
        assert_eq!(move_to(24, 0), HookResult::Continue);
        let _ = engine.drain(&cfg, 200, || {})?;
        let later = Instant::now() + std::time::Duration::from_millis(500);
        engine.timeout_with_state(&cfg, false, fg, later);
        assert!(engine.active.is_none());
        // 新一笔手势仍可正常触发
        assert_eq!(
            start_hold_ex(&mut engine, &cfg, "app.exe", false, false, 1.0),
            HookResult::Consume
        );
        assert_eq!(move_to(24, -100), HookResult::Continue);
        let release = MSLLHOOKSTRUCT {
            pt: POINT { x: 24, y: -100 },
            ..Default::default()
        };
        assert_eq!(on_mouse_hook(WM_RBUTTONUP, &release), HookResult::Consume);
        let out = engine.drain(&cfg, 300, || {})?;
        assert_eq!(out.len(), 1);
        Ok(())
    }
}
