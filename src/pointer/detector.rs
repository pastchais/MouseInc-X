use crate::config::PointerConfig;
use std::collections::VecDeque;

pub(crate) const SAMPLE_INTERVAL_MS: u64 = 4;

#[derive(Debug, PartialEq)]
pub(crate) struct MotionReading {
    pub ratio: f64,
    pub triggered: bool,
}

#[derive(Clone, Copy)]
pub struct MotionSample {
    pub timestamp_ms: u64,
    pub x: i32,
    pub y: i32,
    pub monitor_width: i32,
}
impl MotionSample {
    fn distance(self, other: Self) -> f64 {
        (self.x as f64 - other.x as f64).hypot(self.y as f64 - other.y as f64)
    }
}
#[derive(Default)]
pub struct Detector {
    samples: VecDeque<MotionSample>,
    animation: Option<Animation>,
}
struct Animation {
    start: u64,
    initial: f32,
    hold_until: u64,
}

/// 临界阻尼曲线归一化：无过冲、起止速度平滑。
pub(crate) fn critically_damped(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let raw = 1.0 - (1.0 + 8.0 * t) * (-8.0 * t).exp();
    let end = 1.0 - 9.0 * (-8.0f32).exp();
    (raw / end).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerEffect {
    pub scale: f32,
    /// 整体淡入/淡出系数 0..1（雷达波纹、暗角与光环共享）。
    pub fade: f32,
    /// 持续循环的波纹相位（秒）。
    pub ripple: f32,
}

impl Detector {
    pub fn interrupt(&mut self) {
        self.samples.clear();
        self.animation = None;
    }
    /// The calibration chart and the live trigger must use the same time window,
    /// starting monitor, minimum sample count and cursor-warp filter.
    fn track(&mut self, s: MotionSample, p: &PointerConfig) -> Option<f64> {
        let now = s.timestamp_ms;
        let limit = p.window_ms.max(p.shake_window_ms);
        while self
            .samples
            .front()
            .is_some_and(|a| now.saturating_sub(a.timestamp_ms) > limit)
        {
            self.samples.pop_front();
        }
        if let Some(prev) = self.samples.back() {
            if now < prev.timestamp_ms
                || s.distance(*prev) > self.samples[0].monitor_width as f64 * 0.60
            {
                self.samples.clear();
            } else if prev.x == s.x && prev.y == s.y {
                return None;
            }
        }
        self.samples.push_back(s);
        let mut fast = self
            .samples
            .iter()
            .skip_while(|a| now - a.timestamp_ms > p.window_ms);
        let first = *fast.next().unwrap();
        if fast.nth(1).is_none() {
            return Some(0.);
        }
        Some(s.distance(first) / first.monitor_width as f64)
    }
    pub fn sample(&mut self, s: MotionSample, p: &PointerConfig) -> bool {
        self.measure(s, p).is_some_and(|reading| reading.triggered)
    }
    pub(crate) fn measure(&mut self, s: MotionSample, p: &PointerConfig) -> Option<MotionReading> {
        let ratio = self.track(s, p)?;
        let now = s.timestamp_ms;
        let moved = p.fast_move_enabled && ratio >= p.fast_move_ratio;
        let triggered = moved || (p.shake_enabled && self.shaken(now, p));
        if triggered {
            self.samples.clear();
            self.samples.push_back(s);
            self.trigger(now, p);
        }
        Some(MotionReading { ratio, triggered })
    }
    fn shaken(&self, now: u64, p: &PointerConfig) -> bool {
        let mut points = self
            .samples
            .iter()
            .skip_while(|a| now - a.timestamp_ms > p.shake_window_ms);
        let first = points.next().unwrap();
        let mut axes = [Axis::new(first.x), Axis::new(first.y)];
        let threshold = first.monitor_width as f64 * p.shake_amplitude_ratio;
        for s in points {
            axes[0].push(s.x, threshold);
            axes[1].push(s.y, threshold);
        }
        let main = if axes[0].travel >= axes[1].travel {
            0
        } else {
            1
        };
        axes[main].segments >= p.shake_min_reversals
    }
    pub fn trigger(&mut self, now: u64, p: &PointerConfig) {
        if let Some(a) = &mut self.animation
            && now <= a.hold_until
        {
            a.hold_until = a.hold_until.max(now + p.hold_ms);
            return;
        }
        let initial = self.scale(now, p).unwrap_or(1.0);
        self.animation = Some(Animation {
            start: now,
            initial,
            hold_until: now + p.grow_ms + p.hold_ms,
        });
    }
    pub fn effect(&mut self, now: u64, p: &PointerConfig, motion: bool) -> Option<PointerEffect> {
        if !motion {
            let a = self.animation.as_ref()?;
            if now <= a.hold_until {
                return Some(PointerEffect {
                    scale: p.max_scale,
                    fade: 1.0,
                    ripple: 0.0,
                });
            }
            self.animation = None;
            return None;
        }
        let a = self.animation.as_ref()?;
        let elapsed = now.saturating_sub(a.start);
        if elapsed < p.grow_ms {
            let t = elapsed as f32 / p.grow_ms.max(1) as f32;
            let eased = critically_damped(t);
            return Some(PointerEffect {
                scale: p.max_scale - (p.max_scale - a.initial) * (1.0 - eased),
                fade: eased,
                ripple: elapsed as f32 / 1000.0,
            });
        }
        if now <= a.hold_until {
            return Some(PointerEffect {
                scale: p.max_scale,
                fade: 1.0,
                ripple: elapsed as f32 / 1000.0,
            });
        }
        let t = (now - a.hold_until) as f32 / p.shrink_ms.max(1) as f32;
        if t >= 1.0 {
            self.animation = None;
            return None;
        }
        let eased = critically_damped(t);
        Some(PointerEffect {
            scale: p.max_scale - (p.max_scale - 1.0) * eased,
            fade: 1.0 - eased,
            ripple: elapsed as f32 / 1000.0,
        })
    }
    pub fn scale(&mut self, now: u64, p: &PointerConfig) -> Option<f32> {
        self.effect(now, p, true).map(|effect| effect.scale)
    }
}

/// 拖拽中的水平轻摇判定：与 `PointerConfig` 解耦，采用 DPI 独立物理像素阈值，
/// 要求达到最少往返次数且水平主导（`travel_x > 1.8 * travel_y`），过滤斜向与画圈误触。
pub(crate) fn drag_horizontal_shake(
    samples: &[(u64, i32, i32)],
    now: u64,
    window_ms: u64,
    amplitude_px: f64,
    min_reversals: usize,
) -> bool {
    let mut points = samples
        .iter()
        .filter(|sample| now.saturating_sub(sample.0) <= window_ms);
    let Some(first) = points.next() else {
        return false;
    };
    let mut axis_x = Axis::new(first.1);
    let mut axis_y = Axis::new(first.2);
    let threshold = amplitude_px.max(12.0);
    for sample in points {
        axis_x.push(sample.1, threshold);
        axis_y.push(sample.2, threshold);
    }
    axis_x.segments >= min_reversals && axis_x.travel > 1.8 * axis_y.travel
}

// Track local extrema so small counter-movements don't erase a sustained leg.
struct Axis {
    last: f64,
    extreme: f64,
    travel: f64,
    direction: f64,
    segments: usize,
}
impl Axis {
    fn new(n: i32) -> Self {
        Self {
            last: n as f64,
            extreme: n as f64,
            travel: 0.,
            direction: 0.,
            segments: 0,
        }
    }
    fn push(&mut self, n: i32, min: f64) {
        let n = n as f64;
        self.travel += (self.last - n).abs();
        self.last = n;
        let delta = n - self.extreme;
        if delta * self.direction > 0. {
            self.extreme = n;
        } else if delta.abs() >= min {
            self.segments += 1;
            self.direction = delta.signum();
            self.extreme = n;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn s(t: u64, x: i32) -> MotionSample {
        MotionSample {
            timestamp_ms: t,
            x,
            y: 0,
            monitor_width: 1000,
        }
    }
    #[test]
    fn horizontal_shake_requires_physical_reversals_and_horizontal_dominance() {
        let horizontal = [
            (0, 0, 0),
            (60, 70, 5),
            (120, 0, 10),
            (180, 70, 5),
            (240, 0, 10),
        ];
        assert!(drag_horizontal_shake(&horizontal, 240, 450, 52.0, 3));
        // 垂直晃动拒绝
        let vertical = [
            (0, 0, 0),
            (60, 0, 70),
            (120, 0, 0),
            (180, 0, 70),
            (240, 0, 0),
        ];
        assert!(!drag_horizontal_shake(&vertical, 240, 450, 52.0, 3));
        // 斜向画圈（travel_y 过大，未满足 travel_x > 1.8 * travel_y）拒绝
        let diagonal = [
            (0, 0, 0),
            (60, 70, 60),
            (120, 0, 120),
            (180, 70, 60),
            (240, 0, 0),
        ];
        assert!(!drag_horizontal_shake(&diagonal, 240, 450, 52.0, 3));
        // 超出时间窗拒绝
        assert!(!drag_horizontal_shake(&horizontal, 1000, 450, 52.0, 3));
    }

    #[test]
    fn tracking_ignores_duplicates_and_uses_the_starting_monitor() {
        let mut detector = Detector::default();
        let cfg = PointerConfig::default();
        assert_eq!(detector.track(s(0, 0), &cfg), Some(0.));
        assert_eq!(detector.track(s(8, 100), &cfg), Some(0.));
        assert_eq!(detector.track(s(12, 100), &cfg), None);
        let cross_screen = MotionSample {
            monitor_width: 2000,
            ..s(90, 500)
        };
        assert_eq!(detector.track(cross_screen, &cfg), Some(0.5));
        assert_eq!(detector.track(s(92, 1200), &cfg), Some(0.));
    }
    #[test]
    fn preview_reports_the_triggering_flick_then_starts_a_new_window() {
        let mut detector = Detector::default();
        let cfg = PointerConfig::default();
        detector.measure(s(0, 0), &cfg);
        detector.measure(s(10, 220), &cfg);
        assert_eq!(
            detector.measure(s(20, 500), &cfg),
            Some(MotionReading {
                ratio: 0.5,
                triggered: true
            })
        );
        assert_eq!(detector.measure(s(24, 500), &cfg), None);
        assert_eq!(
            detector.measure(s(28, 510), &cfg),
            Some(MotionReading {
                ratio: 0.,
                triggered: false
            })
        );
    }
    #[test]
    fn fast_threshold_and_starting_screen() {
        let mut d = Detector::default();
        let p = PointerConfig::default();
        // Daily normal swipe (35% of screen in 95ms) must NOT trigger under calm default (48%)
        assert!(!d.sample(s(0, 0), &p));
        assert!(!d.sample(s(45, 220), &p));
        assert!(!d.sample(s(90, 350), &p));
        // Intentional strong whip >= 48% within 95ms triggers using starting monitor width
        d.interrupt();
        assert!(!d.sample(s(0, 0), &p));
        assert!(!d.sample(s(45, 479), &p));
        assert!(d.sample(
            MotionSample {
                monitor_width: 3000,
                ..s(95, 480)
            },
            &p
        ));
    }
    #[test]
    fn insufficient_samples_and_expiration() {
        let mut d = Detector::default();
        let p = PointerConfig::default();
        for sample in [s(0, 0), s(70, 500), s(96, 550)] {
            assert!(!d.sample(sample, &p));
        }
    }
    #[test]
    fn teleport_resets() {
        let mut d = Detector::default();
        let p = PointerConfig::default();
        for (i, x) in [0, 80, 681, 682, 683].into_iter().enumerate() {
            assert!(!d.sample(s(i as u64, x), &p));
        }
    }
    #[test]
    fn shake_both_axes_and_jitter() {
        let p = PointerConfig {
            fast_move_enabled: false,
            ..Default::default()
        };
        // Small overshoot-and-correct (only 2-3 small segments) does NOT false-trigger
        let mut casual = Detector::default();
        for (i, x) in [0, 45, 10, 55].into_iter().enumerate() {
            assert!(!casual.sample(s(i as u64 * 50, x), &p));
        }
        // Intentional 4-leg shake (>= 6% amplitude per reversal) triggers cleanly on both axes
        for vertical in [true, false] {
            let mut d = Detector::default();
            for (i, x) in [0, 70, 65, 80, 10, 78, 12].into_iter().enumerate() {
                let mut sample = s(i as u64 * 45, x);
                if vertical {
                    std::mem::swap(&mut sample.x, &mut sample.y);
                }
                assert_eq!(d.sample(sample, &p), i == 6);
            }
        }
    }
    #[test]
    fn independent_switches_and_timeouts() {
        for (enabled, dt) in [(false, 30), (true, 120)] {
            let p = PointerConfig {
                shake_enabled: enabled,
                fast_move_enabled: false,
                ..Default::default()
            };
            let mut d = Detector::default();
            for (i, x) in [0, 300, 0, 300].into_iter().enumerate() {
                assert!(!d.sample(s(i as u64 * dt, x), &p));
            }
        }
    }
    #[test]
    fn interruption_clears_history_and_animation() {
        let mut d = Detector::default();
        let p = PointerConfig::default();
        d.trigger(0, &p);
        d.sample(s(0, 0), &p);
        d.sample(s(10, 150), &p);
        d.interrupt();
        assert!(!d.sample(s(20, 300), &p));
        assert_eq!(d.scale(21, &p), None);
    }
    #[test]
    fn growth_hold_refresh_shrink() {
        let mut d = Detector::default();
        let p = PointerConfig::default();
        d.trigger(0, &p);
        assert_eq!(d.scale(0, &p), Some(1.));
        assert_eq!(d.scale(80, &p), Some(2.5));
        d.trigger(400, &p);
        assert_eq!(d.scale(750, &p), Some(2.5));
        let shrink = d.scale(830, &p).unwrap();
        assert!((shrink - (2.5 - 1.5 * critically_damped(0.5))).abs() < 1e-4);
        assert_eq!(d.scale(910, &p), None);
    }
    #[test]
    fn reduced_motion_jumps_without_transition_frames() {
        let mut d = Detector::default();
        let p = PointerConfig::default();
        d.trigger(0, &p);
        let effect = d.effect(10, &p, false).unwrap();
        assert_eq!(effect.scale, p.max_scale);
        assert_eq!(effect.fade, 1.0);
        assert_eq!(effect.ripple, 0.0);
        assert!(d.effect(431, &p, false).is_none());
        assert_eq!(d.effect(431, &p, true), None);
    }
}
