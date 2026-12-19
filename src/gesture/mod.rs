#[cfg(any(feature = "settings-ui", test))]
pub mod edit;
pub mod gif_export;
pub mod overlay;
pub mod recognizer;
pub mod resolver;

use crate::{
    config::{Action, Config, GestureConfig},
    modules::{
        ModuleId,
        context::{self, InvocationContext},
    },
};
use anyhow::{Result, ensure};
use overlay::{GestureOverlay, parse_hex_color, pick_random_color};
use std::{cell::RefCell, collections::VecDeque};
use tiny_skia::Color;
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub const EVENT: u32 = WM_APP + 18;
pub const TIMER: usize = 14;

#[derive(Clone, Debug)]
enum GestureEvent {
    Down(POINT),
    Start(POINT, POINT),
    Move(POINT),
    Wheel(i16),
    ReplayRightClick,
    Finish,
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    Tracking { start: POINT, wheel_used: bool },
    Drawing { last: POINT },
    Cancelled,
}

struct HookPolicy {
    global_enabled: bool,
    wheel_switch: bool,
    pause_in_fullscreen: bool,
    start_distance_dp: u32,
    excluded_apps: Vec<String>,
    app_overrides: Vec<(String, bool)>,
}

impl Default for HookPolicy {
    fn default() -> Self {
        Self {
            global_enabled: false,
            wheel_switch: true,
            pause_in_fullscreen: true,
            start_distance_dp: 15,
            excluded_apps: vec![],
            app_overrides: vec![],
        }
    }
}

impl HookPolicy {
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
}

struct HookState {
    hwnd: HWND,
    enabled: bool,
    policy: HookPolicy,
    phase: Phase,
    start_threshold_px: f32,
    events: VecDeque<GestureEvent>,
}

impl Default for HookState {
    fn default() -> Self {
        Self {
            hwnd: HWND::default(),
            enabled: false,
            policy: HookPolicy::default(),
            phase: Phase::Idle,
            start_threshold_px: 15.0,
            events: VecDeque::new(),
        }
    }
}

impl HookState {
    fn push(&mut self, event: GestureEvent) {
        self.events.push_back(event);
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), EVENT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

thread_local! {
    static HOOK: RefCell<HookState> = RefCell::new(HookState::default());
}

pub fn on_mouse_hook(msg: u32, info: &MSLLHOOKSTRUCT) -> bool {
    if !matches!(
        msg,
        WM_RBUTTONDOWN
            | WM_RBUTTONUP
            | WM_MOUSEMOVE
            | WM_MOUSEWHEEL
            | WM_LBUTTONDOWN
            | WM_MBUTTONDOWN
    ) {
        return false;
    }
    HOOK.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return false;
        };
        if !state.enabled {
            return false;
        }
        match msg {
            WM_RBUTTONDOWN => {
                if state.phase != Phase::Idle {
                    return false;
                }
                let fg = context::window_at_point(info.pt, unsafe { GetForegroundWindow() });
                // The settings canvas accepts right-drag too. Bypass global dispatch even
                // on the first click, before Windows activates the settings window.
                let target = unsafe { GetAncestor(WindowFromPoint(info.pt), GA_ROOT) };
                if let Ok(settings) =
                    unsafe { FindWindowW(None, windows::core::w!("MouseInc-X 设置中心")) }
                    && (target == settings || fg == settings)
                {
                    return false;
                }
                if state.policy.pause_in_fullscreen && context::fullscreen(fg) {
                    return false;
                }
                let proc_name = context::process_name(fg);
                if !proc_name.is_empty() && !state.policy.allowed(&proc_name) {
                    return false;
                }
                let dpi_scale = context::screen(info.pt)
                    .map(|(_, dpi)| (dpi as f32 / 96.0).max(1.0))
                    .unwrap_or(1.0);
                state.start_threshold_px =
                    (state.policy.start_distance_dp as f32 * dpi_scale).max(3.0);
                state.phase = Phase::Tracking {
                    start: info.pt,
                    wheel_used: false,
                };
                state.push(GestureEvent::Down(info.pt));
                true
            }
            WM_MOUSEMOVE => {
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
                        let dist = ((info.pt.x - last.x) as f32).hypot((info.pt.y - last.y) as f32);
                        if dist >= 3.0 {
                            state.phase = Phase::Drawing { last: info.pt };
                            state.push(GestureEvent::Move(info.pt));
                        }
                    }
                    _ => {}
                }
                false
            }
            WM_MOUSEWHEEL => {
                if let Phase::Tracking { start, .. } = state.phase
                    && state.policy.wheel_switch
                {
                    let delta = (info.mouseData >> 16) as i16;
                    state.phase = Phase::Tracking {
                        start,
                        wheel_used: true,
                    };
                    state.push(GestureEvent::Wheel(delta));
                    return true;
                }
                false
            }
            WM_RBUTTONUP => match std::mem::replace(&mut state.phase, Phase::Idle) {
                Phase::Idle => false,
                Phase::Tracking {
                    wheel_used: false, ..
                } => {
                    state.push(GestureEvent::ReplayRightClick);
                    true
                }
                Phase::Tracking {
                    wheel_used: true, ..
                }
                | Phase::Cancelled => {
                    state.push(GestureEvent::Cancel);
                    true
                }
                Phase::Drawing { .. } => {
                    state.push(GestureEvent::Finish);
                    true
                }
            },
            WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
                if state.phase != Phase::Idle {
                    state.phase = Phase::Cancelled;
                    state.push(GestureEvent::Cancel);
                }
                false
            }
            _ => false,
        }
    })
}

fn replay_right_click() -> Result<()> {
    let inputs = [
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: MOUSEEVENTF_RIGHTDOWN,
                    ..Default::default()
                },
            },
        },
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: MOUSEEVENTF_RIGHTUP,
                    ..Default::default()
                },
            },
        },
    ];
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    ensure!(sent as usize == inputs.len(), "右键点击重放失败");
    Ok(())
}

struct ActiveStroke {
    ctx: InvocationContext,
    points: Vec<POINT>,
    color: Color,
    last_paint_ms: u64,
}

impl ActiveStroke {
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
        templates.best_match(&points, gesture.sensitive)
    }
}

#[derive(Default)]
pub struct GestureEngine {
    hwnd: HWND,
    overlay: Option<GestureOverlay>,
    active: Option<ActiveStroke>,
    templates: Option<recognizer::PreparedTemplates>,
    pending_ctx: Option<InvocationContext>,
    color_seed: u64,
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
        })
    }

    pub fn sync_config(&mut self, cfg: &Config) {
        // Previews, saves and rollbacks all pass here. Rebuild only on the next stroke.
        self.templates = None;
        HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            state.policy = HookPolicy {
                global_enabled: cfg.modules[&ModuleId::MouseGesture],
                wheel_switch: cfg.gesture.wheel_switch,
                pause_in_fullscreen: cfg.gesture.pause_in_fullscreen,
                start_distance_dp: cfg.gesture.start_distance,
                excluded_apps: cfg.gesture.excluded_apps.clone(),
                app_overrides: cfg
                    .app_profiles
                    .iter()
                    .filter_map(|(app, policy)| {
                        policy
                            .modules
                            .get(&ModuleId::MouseGesture)
                            .map(|&on| (app.clone(), on))
                    })
                    .collect(),
            };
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
                state.events.clear();
            }
        });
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
            if state.phase != Phase::Idle {
                state.phase = Phase::Cancelled;
            }
            state.events.clear();
        });
    }

    pub fn timeout(&mut self) {
        self.cancel();
    }

    fn cancel_visuals(&mut self) {
        self.active = None;
        self.pending_ctx = None;
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER);
            }
        }
        if let Some(overlay) = &self.overlay {
            overlay.hide();
        }
    }

    fn arm_timeout(&self, cfg: &Config) {
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = SetTimer(
                    Some(self.hwnd),
                    TIMER,
                    cfg.gesture.timeout_ms.clamp(100, 10000) as u32,
                    None,
                );
            }
        }
    }

    fn paint_live(&mut self, cfg: &Config, now: u64, force: bool) -> Result<()> {
        if !cfg.gesture.draw_trace && !cfg.gesture.draw_result {
            return Ok(());
        }
        let Some(stroke) = &mut self.active else {
            return Ok(());
        };
        if !force && now.saturating_sub(stroke.last_paint_ms) < 12 {
            return Ok(());
        }
        stroke.last_paint_ms = now;
        let best = stroke.best_match(&mut self.templates, &cfg.gesture);
        let rules = resolver::resolve(cfg, Some(&stroke.ctx.process_name));
        let fail_color = parse_hex_color(
            &cfg.gesture.fail_color,
            Color::from_rgba8(148, 163, 184, 255),
        );
        let (matched, draw_color, title, subtitle) = match best {
            Some(cand) => match rules.get(&cand.sign) {
                Some(resolved) => (
                    true,
                    stroke.color,
                    format!("{} · {}", cand.sign, resolved.rule.name),
                    Some(format!(
                        "{} · {:.0}%",
                        resolved.source,
                        (cand.score * 100.0).round()
                    )),
                ),
                None => (
                    false,
                    fail_color,
                    format!("{} · 无绑定动作", cand.sign),
                    Some(format!("匹配度 {:.0}%", (cand.score * 100.0).round())),
                ),
            },
            None => (false, fail_color, "手势无匹配".into(), None),
        };
        let origin = stroke.points[0];
        let (monitor, dpi) = context::screen(origin)?;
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
            if cfg.gesture.draw_result {
                overlay.draw_hud(
                    monitor,
                    dpi,
                    &overlay::HudSpec {
                        title: &title,
                        subtitle: subtitle.as_deref(),
                        accent: stroke.color,
                        matched,
                        font_size: cfg.gesture.font_size,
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
    ) -> Result<Vec<(InvocationContext, Vec<Action>)>> {
        let events: Vec<GestureEvent> = HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            state.events.drain(..).collect()
        });
        let mut actions_out = Vec::new();
        for ev in events {
            match ev {
                GestureEvent::Down(pt) => {
                    let mut ctx = InvocationContext::capture()?;
                    ctx.open_cursor_pos = pt;
                    self.pending_ctx = Some(ctx);
                }
                GestureEvent::Start(start, pt) => {
                    on_draw_start();
                    let ctx = self
                        .pending_ctx
                        .take()
                        .unwrap_or(InvocationContext::capture()?);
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
                    self.active = Some(ActiveStroke {
                        ctx,
                        points: vec![start, pt],
                        color,
                        last_paint_ms: 0,
                    });
                    self.arm_timeout(cfg);
                    self.paint_live(cfg, now, true)?;
                }
                GestureEvent::Move(pt) => {
                    if let Some(stroke) = &mut self.active {
                        if stroke.points.len() < 2048 {
                            stroke.points.push(pt);
                        }
                        self.arm_timeout(cfg);
                        self.paint_live(cfg, now, false)?;
                    }
                }
                GestureEvent::Wheel(delta) => {
                    let ctx = self
                        .pending_ctx
                        .clone()
                        .unwrap_or(InvocationContext::capture()?);
                    let sign = if delta >= 0 {
                        "WheelSwitchUp"
                    } else {
                        "WheelSwitchDown"
                    };
                    let rules = resolver::resolve(cfg, Some(&ctx.process_name));
                    if let Some(resolved) = rules.get(sign)
                        && !resolved.rule.actions.is_empty()
                    {
                        actions_out.push((ctx, resolved.rule.actions.clone()));
                    }
                }
                GestureEvent::ReplayRightClick => {
                    self.cancel_visuals();
                    replay_right_click()?;
                }
                GestureEvent::Finish => {
                    let finished = self.active.take();
                    self.cancel_visuals();
                    if let Some(stroke) = finished
                        && let Some(cand) = stroke.best_match(&mut self.templates, &cfg.gesture)
                    {
                        let rules = resolver::resolve(cfg, Some(&stroke.ctx.process_name));
                        if let Some(resolved) = rules.get(&cand.sign)
                            && !resolved.rule.actions.is_empty()
                        {
                            crate::diagnostics::record(crate::diagnostics::Event::GestureMatched);
                            actions_out.push((stroke.ctx, resolved.rule.actions.clone()));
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
        assert!(on_mouse_hook(WM_RBUTTONUP, &up));
        assert!(!on_mouse_hook(WM_RBUTTONUP, &up));
        HOOK.with(|cell| {
            let mut state = cell.borrow_mut();
            assert!(matches!(
                state.events.pop_front(),
                Some(GestureEvent::ReplayRightClick)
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
        engine.active = Some(ActiveStroke {
            ctx: InvocationContext {
                process_name: "test.exe".into(),
                ..Default::default()
            },
            points: vec![POINT { x: 0, y: 100 }, POINT::default()],
            color: Color::BLACK,
            last_paint_ms: 0,
        });
        assert!(on_mouse_hook(WM_RBUTTONUP, &up));
        let actions = engine.drain(&cfg, 0, || {})?;
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].1, cfg.gesture.global_rules[0].actions);
        assert!(engine.drain(&cfg, 1, || {})?.is_empty());
        engine.disable();
        assert!(!on_mouse_hook(WM_RBUTTONUP, &up));
        Ok(())
    }

    #[test]
    fn template_cache_follows_config_replacement_and_disable() {
        let mut engine = GestureEngine::default();
        let mut cfg = Config::default();
        let stroke = ActiveStroke {
            ctx: InvocationContext::default(),
            points: vec![POINT { x: 0, y: 100 }, POINT { x: 0, y: 0 }],
            color: Color::BLACK,
            last_paint_ms: 0,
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
}
