use super::HOT_CORNER_TIMER;
use crate::{
    config::{Action, Config, CornerBinding, HotCornerConfig},
    modules::{
        ModuleId,
        context::{self, InvocationContext},
    },
    pointer,
};
use anyhow::{Result, ensure};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    UI::WindowsAndMessaging::{GetForegroundWindow, KillTimer, PostMessageW, SetTimer},
};

static OWNER: AtomicIsize = AtomicIsize::new(0);
static LATEST_POINT: AtomicU64 = AtomicU64::new(0);
static MOVE_PENDING: AtomicBool = AtomicBool::new(false);

pub fn observe_mouse_move(point: POINT) {
    let owner = OWNER.load(Ordering::Relaxed);
    if owner == 0 {
        return;
    }
    let packed = u64::from(point.x as u32) | (u64::from(point.y as u32) << 32);
    LATEST_POINT.store(packed, Ordering::Relaxed);
    if !MOVE_PENDING.swap(true, Ordering::Relaxed)
        && unsafe {
            PostMessageW(
                Some(HWND(owner as _)),
                super::HOT_CORNER_MOVE,
                WPARAM(0),
                LPARAM(0),
            )
        }
        .is_err()
    {
        MOVE_PENDING.store(false, Ordering::Relaxed);
    }
}

pub fn take_mouse_move() -> Option<POINT> {
    if !MOVE_PENDING.swap(false, Ordering::Relaxed) {
        return None;
    }
    let packed = LATEST_POINT.load(Ordering::Relaxed);
    Some(POINT {
        x: packed as u32 as i32,
        y: (packed >> 32) as u32 as i32,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

pub fn detect_corner(x: i32, y: i32, monitor: RECT, size_px: i32) -> Option<Corner> {
    let s = size_px.max(1);
    let left = x < monitor.left + s;
    let right = x >= monitor.right - s;
    let top = y < monitor.top + s;
    let bottom = y >= monitor.bottom - s;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(Corner::TopLeft),
        (_, true, true, _) => Some(Corner::TopRight),
        (true, _, _, true) => Some(Corner::BottomLeft),
        (_, true, _, true) => Some(Corner::BottomRight),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Idle,
    Dwelling {
        corner: Corner,
        entered_ms: u64,
    },
    Triggered {
        corner: Corner,
    },
}

#[derive(Default)]
pub struct HotCornerDetector {
    state: State,
    monitor: Option<RECT>,
    last_trigger_ms: std::collections::BTreeMap<(i32, i32), u64>,
}

impl HotCornerDetector {
    pub fn reset(&mut self) {
        self.state = State::Idle;
    }

    fn is_idle(&self) -> bool {
        self.state == State::Idle
    }

    fn is_dwelling(&self) -> bool {
        matches!(self.state, State::Dwelling { .. })
    }

    pub fn poll(
        &mut self,
        pt: POINT,
        monitor: RECT,
        dpi: u32,
        buttons_down: bool,
        now_ms: u64,
        cfg: &HotCornerConfig,
    ) -> Option<Corner> {
        if self.monitor != Some(monitor) {
            self.reset();
            self.monitor = Some(monitor);
        }
        let scale = (dpi as f32 / 96.0).max(1.0);
        let size_px = (cfg.corner_size_dp as f32 * scale).round() as i32;
        let exit_px = size_px + (24.0 * scale).round() as i32;

        if buttons_down {
            if matches!(self.state, State::Dwelling { .. }) {
                self.state = State::Idle;
            }
            return None;
        }

        if let State::Triggered { corner } = self.state {
            if detect_corner(pt.x, pt.y, monitor, exit_px) != Some(corner) {
                self.state = State::Idle;
            }
            return None;
        }

        let Some(corner) = detect_corner(pt.x, pt.y, monitor, size_px) else {
            self.state = State::Idle;
            return None;
        };
        let binding = binding_for(cfg, corner);
        if !binding.valid || binding.actions.is_empty() {
            self.state = State::Idle;
            return None;
        }
        let origin = (monitor.left, monitor.top);
        if let Some(&last) = self.last_trigger_ms.get(&origin)
            && now_ms.saturating_sub(last) < cfg.cooldown_ms
        {
            return None;
        }

        match self.state {
            State::Idle => {
                if cfg.dwell_ms == 0 {
                    self.state = State::Triggered { corner };
                    self.last_trigger_ms.insert(origin, now_ms);
                    Some(corner)
                } else {
                    self.state = State::Dwelling {
                        corner,
                        entered_ms: now_ms,
                    };
                    None
                }
            }
            State::Dwelling {
                corner: prev,
                entered_ms,
            } => {
                if prev != corner {
                    self.state = State::Dwelling {
                        corner,
                        entered_ms: now_ms,
                    };
                    None
                } else if now_ms.saturating_sub(entered_ms) >= cfg.dwell_ms {
                    self.state = State::Triggered { corner };
                    self.last_trigger_ms.insert(origin, now_ms);
                    Some(corner)
                } else {
                    None
                }
            }
            State::Triggered { .. } => None,
        }
    }
}

pub fn for_display<'a>(cfg: &'a Config, id: &str) -> &'a HotCornerConfig {
    cfg.displays
        .get(id)
        .and_then(|settings| settings.hot_corner.as_ref())
        .unwrap_or(&cfg.hot_corner)
}

pub fn binding_for(cfg: &HotCornerConfig, corner: Corner) -> &CornerBinding {
    match corner {
        Corner::TopLeft => &cfg.top_left,
        Corner::TopRight => &cfg.top_right,
        Corner::BottomLeft => &cfg.bottom_left,
        Corner::BottomRight => &cfg.bottom_right,
    }
}

pub struct HotCornerEngine {
    hwnd: HWND,
    running: bool,
    timer: bool,
    detector: HotCornerDetector,
    last_cursor: Option<POINT>,
}

impl HotCornerEngine {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            running: false,
            timer: false,
            detector: HotCornerDetector::default(),
            last_cursor: None,
        }
    }

    pub fn enable(&mut self, on: bool) -> Result<()> {
        if on && !self.running {
            self.running = true;
            self.detector.reset();
            self.last_cursor = None;
            MOVE_PENDING.store(false, Ordering::Relaxed);
            OWNER.store(self.hwnd.0 as isize, Ordering::Relaxed);
            if let Ok(point) = context::cursor_pos() {
                observe_mouse_move(point);
            }
        } else if !on {
            self.disable();
        }
        Ok(())
    }

    pub fn disable(&mut self) {
        if self.timer {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), HOT_CORNER_TIMER);
            }
            self.timer = false;
        }
        self.running = false;
        let _ = OWNER.compare_exchange(
            self.hwnd.0 as isize,
            0,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        self.reset_display();
    }

    pub fn reset_display(&mut self) {
        self.detector = HotCornerDetector::default();
        self.last_cursor = None;
        if self.timer {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), HOT_CORNER_TIMER);
            }
            self.timer = false;
        }
    }

    pub fn tick(
        &mut self,
        now_ms: u64,
        cfg: &Config,
        radial_visible: bool,
    ) -> Result<Option<(InvocationContext, Vec<Action>)>> {
        if !self.running || radial_visible {
            self.detector.reset();
            self.last_cursor = None;
            self.set_timer(false)?;
            return Ok(None);
        }
        let Some(pt) = self.last_cursor else {
            self.set_timer(false)?;
            return Ok(None);
        };
        if !self.detector.is_dwelling() {
            self.set_timer(false)?;
            return Ok(None);
        }
        self.evaluate(pt, now_ms, cfg)
    }

    pub fn moved(
        &mut self,
        pt: POINT,
        now_ms: u64,
        cfg: &Config,
        radial_visible: bool,
    ) -> Result<Option<(InvocationContext, Vec<Action>)>> {
        if !self.running || radial_visible {
            self.detector.reset();
            self.last_cursor = None;
            self.set_timer(false)?;
            return Ok(None);
        }
        if self.last_cursor == Some(pt) && !self.detector.is_dwelling() {
            return Ok(None);
        }
        self.last_cursor = Some(pt);
        self.evaluate(pt, now_ms, cfg)
    }

    fn evaluate(
        &mut self,
        pt: POINT,
        now_ms: u64,
        cfg: &Config,
    ) -> Result<Option<(InvocationContext, Vec<Action>)>> {
        let display = context::display(pt)?;
        let monitor = display.screen;
        let dpi = display.dpi;
        let corner_cfg = for_display(cfg, &display.id);
        self.last_cursor = Some(pt);
        if self.detector.is_idle() {
            let scale = (dpi as f32 / 96.0).max(1.0);
            let size_px = (corner_cfg.corner_size_dp as f32 * scale).round() as i32;
            if detect_corner(pt.x, pt.y, monitor, size_px).is_none() {
                self.set_timer(false)?;
                return Ok(None);
            }
        }
        let fg = unsafe { GetForegroundWindow() };
        if crate::modules::pause::fullscreen_blocks_input(fg) {
            self.detector.reset();
            self.set_timer(false)?;
            return Ok(None);
        }
        let proc_name = context::process_name(fg);
        if !cfg.module_policy(ModuleId::HotCorner, &proc_name).effective {
            self.detector.reset();
            self.set_timer(false)?;
            return Ok(None);
        }
        let buttons = [1u16, 2, 4, 5, 6].into_iter().any(pointer::down);
        let triggered = self
            .detector
            .poll(pt, monitor, dpi, buttons, now_ms, corner_cfg);
        self.set_timer(self.detector.is_dwelling())?;
        if let Some(corner) = triggered {
            let binding = binding_for(corner_cfg, corner);
            let mut ctx = InvocationContext::capture()?;
            ctx.open_cursor_pos = pt;
            return Ok(Some((ctx, binding.actions.clone())));
        }
        Ok(None)
    }

    fn set_timer(&mut self, enabled: bool) -> Result<()> {
        if enabled == self.timer {
            return Ok(());
        }
        if enabled {
            ensure!(
                unsafe { SetTimer(Some(self.hwnd), HOT_CORNER_TIMER, 60, None) } != 0,
                "触发角停留计时器"
            );
            self.timer = true;
        } else {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), HOT_CORNER_TIMER);
            }
            self.timer = false;
        }
        Ok(())
    }
}

impl Drop for HotCornerEngine {
    fn drop(&mut self) {
        self.disable();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dwell_and_cooldown_are_independent_across_displays() {
        let mut cfg = Config::default();
        cfg.hot_corner.dwell_ms = 150;
        cfg.hot_corner.cooldown_ms = 500;
        let mut secondary = cfg.hot_corner.clone();
        secondary.corner_size_dp = 24;
        secondary.dwell_ms = 200;
        secondary.top_left.actions = vec![Action::Delay { ms: 1 }];
        cfg.displays.entry("second".into()).or_default().hot_corner = Some(secondary);
        let primary = RECT {
            left: 0,
            top: 0,
            right: 1600,
            bottom: 900,
        };
        let second = RECT {
            left: -1600,
            right: 0,
            ..primary
        };
        let first_config = for_display(&cfg, "first");
        let second_config = for_display(&cfg, "second");
        assert!(first_config == &cfg.hot_corner);
        assert!(matches!(
            binding_for(second_config, Corner::TopLeft)
                .actions
                .as_slice(),
            [Action::Delay { ms: 1 }]
        ));
        let mut detector = HotCornerDetector::default();
        let mut poll = |screen: RECT, offset, time, options: &HotCornerConfig| {
            let point = POINT {
                x: screen.left + offset,
                y: 1,
            };
            detector.poll(point, screen, 96, false, time, options)
        };
        assert_eq!(poll(primary, 1, 0, first_config), None);
        assert_eq!(poll(second, 20, 150, second_config), None);
        assert_eq!(poll(second, 20, 250, second_config), None);
        assert_eq!(poll(second, 20, 350, second_config), Some(Corner::TopLeft));
        assert_eq!(poll(primary, 1, 400, first_config), None);
        assert_eq!(poll(primary, 1, 550, first_config), Some(Corner::TopLeft));
        assert_eq!(poll(second, 20, 570, second_config), None);
        assert_eq!(poll(second, 20, 780, second_config), None);
    }

    #[test]
    fn dwell_hysteresis_cooldown_and_drag_suppression() {
        let mut det = HotCornerDetector::default();
        let cfg = HotCornerConfig {
            dwell_ms: 180,
            cooldown_ms: 500,
            ..Default::default()
        };
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };

        let pt = |x, y| POINT { x, y };
        // Dragging mouse button into corner does not trigger
        assert_eq!(det.poll(pt(2, 2), mon, 96, true, 100, &cfg), None);
        assert_eq!(det.poll(pt(2, 2), mon, 96, true, 400, &cfg), None);

        // Enter corner, leave before dwell -> no trigger
        assert_eq!(det.poll(pt(2, 2), mon, 96, false, 500, &cfg), None);
        assert_eq!(det.poll(pt(50, 50), mon, 96, false, 600, &cfg), None);

        // Enter and dwell >= 180ms -> triggers TopLeft once
        assert_eq!(det.poll(pt(2, 2), mon, 96, false, 700, &cfg), None);
        assert_eq!(
            det.poll(pt(3, 3), mon, 96, false, 880, &cfg),
            Some(Corner::TopLeft)
        );

        // Staying inside hysteresis zone does not re-trigger even after cooldown
        assert_eq!(det.poll(pt(20, 20), mon, 96, false, 1500, &cfg), None);

        // Exiting hysteresis zone (> 8 + 24 = 32px) before cooldown expires still respects cooldown
        let mut det2 = HotCornerDetector::default();
        assert_eq!(det2.poll(pt(2, 2), mon, 96, false, 1000, &cfg), None);
        assert_eq!(
            det2.poll(pt(2, 2), mon, 96, false, 1200, &cfg),
            Some(Corner::TopLeft)
        );
        assert_eq!(det2.poll(pt(60, 60), mon, 96, false, 1250, &cfg), None);
        assert_eq!(det2.poll(pt(2, 2), mon, 96, false, 1300, &cfg), None);
        assert_eq!(det2.poll(pt(2, 2), mon, 96, false, 1500, &cfg), None);

        // Exiting hysteresis zone (> 8 + 24 = 32px) after cooldown re-arms
        assert_eq!(det.poll(pt(60, 60), mon, 96, false, 1600, &cfg), None);
        assert_eq!(det.poll(pt(1, 1), mon, 96, false, 1700, &cfg), None);
        assert_eq!(
            det.poll(pt(1, 1), mon, 96, false, 1900, &cfg),
            Some(Corner::TopLeft)
        );
    }
}
