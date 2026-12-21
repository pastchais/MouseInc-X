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
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    UI::WindowsAndMessaging::{GetForegroundWindow, KillTimer, SetTimer},
};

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
    last_trigger_ms: Option<u64>,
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
        if let Some(last) = self.last_trigger_ms
            && now_ms.saturating_sub(last) < cfg.cooldown_ms
        {
            return None;
        }

        match self.state {
            State::Idle => {
                if cfg.dwell_ms == 0 {
                    self.state = State::Triggered { corner };
                    self.last_trigger_ms = Some(now_ms);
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
                    self.last_trigger_ms = Some(now_ms);
                    Some(corner)
                } else {
                    None
                }
            }
            State::Triggered { .. } => None,
        }
    }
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
    detector: HotCornerDetector,
    last_cursor: Option<POINT>,
}

impl HotCornerEngine {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            running: false,
            detector: HotCornerDetector::default(),
            last_cursor: None,
        }
    }

    pub fn enable(&mut self, on: bool) -> Result<()> {
        if on && !self.running {
            ensure!(
                unsafe { SetTimer(Some(self.hwnd), HOT_CORNER_TIMER, 60, None) } != 0,
                "触发角定时器"
            );
            self.running = true;
            self.detector.reset();
            self.last_cursor = None;
        } else if !on {
            self.disable();
        }
        Ok(())
    }

    pub fn disable(&mut self) {
        if self.running {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), HOT_CORNER_TIMER);
            }
            self.running = false;
        }
        self.detector.reset();
        self.last_cursor = None;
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
            return Ok(None);
        }
        let pt = context::cursor_pos()?;
        // 指针未移动且不在停留计时阶段时零开销早退，避免无意义的系统调用。
        if !self.detector.is_dwelling() && self.last_cursor == Some(pt) {
            return Ok(None);
        }
        self.last_cursor = Some(pt);
        let (monitor, dpi) = context::screen(pt)?;
        if self.detector.is_idle() {
            let scale = (dpi as f32 / 96.0).max(1.0);
            let size_px = (cfg.hot_corner.corner_size_dp as f32 * scale).round() as i32;
            if detect_corner(pt.x, pt.y, monitor, size_px).is_none() {
                return Ok(None);
            }
        }
        let fg = unsafe { GetForegroundWindow() };
        if cfg.fullscreen_pause.enabled
            && context::fullscreen_matches(fg, &cfg.fullscreen_pause.excluded_apps)
        {
            self.detector.reset();
            return Ok(None);
        }
        let proc_name = context::process_name(fg);
        if !cfg.module_policy(ModuleId::HotCorner, &proc_name).effective {
            self.detector.reset();
            return Ok(None);
        }
        let buttons = [1u16, 2, 4, 5, 6].into_iter().any(pointer::down);
        if let Some(corner) = self
            .detector
            .poll(pt, monitor, dpi, buttons, now_ms, &cfg.hot_corner)
        {
            let binding = binding_for(&cfg.hot_corner, corner);
            let mut ctx = InvocationContext::capture()?;
            ctx.open_cursor_pos = pt;
            return Ok(Some((ctx, binding.actions.clone())));
        }
        Ok(None)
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
