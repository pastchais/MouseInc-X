use super::*;
use crate::pointer::{
    cursor_capture,
    detector::{Detector, MotionSample, SAMPLE_INTERVAL_MS},
    overlay,
};
use tiny_skia::{PathBuilder, Stroke};

const NORMAL_MOTION_MS: u64 = 1200;
const FLICK_PAUSE_MS: u64 = 180;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Normal,
    First,
    Second(f64),
    Retry,
    Ready(f64),
}

#[derive(Default)]
struct Calibration {
    phase: Phase,
    last_motion: Option<u64>,
    motion_ms: u64,
    baseline: Vec<f64>,
    normal: f64,
    peak: f64,
    last_fast: u64,
}

impl Calibration {
    fn interrupt(&mut self) {
        self.last_motion = None;
        self.peak = 0.;
    }

    fn progress(&self) -> f32 {
        match self.phase {
            Phase::Normal => self.motion_ms as f32 / NORMAL_MOTION_MS as f32 / 3.,
            Phase::First | Phase::Retry => 1. / 3.,
            Phase::Second(_) => 2. / 3.,
            Phase::Ready(_) => 1.,
        }
    }

    fn target(&self, flick: f64) -> Option<f64> {
        // Leave at least four percentage points on either side of the boundary.
        let target = ((self.normal + (flick - self.normal) * 0.55) * 100.)
            .round()
            .clamp(15., 75.)
            / 100.;
        (target >= self.normal + 0.04 && flick >= target + 0.04).then_some(target)
    }

    fn threshold(&self, initial: f64) -> f64 {
        match self.phase {
            Phase::Second(first) => self.target(first).unwrap_or(initial),
            Phase::Ready(value) => value,
            _ => initial,
        }
    }

    fn observe(&mut self, ratio: f64, now: u64) {
        match self.phase {
            Phase::Normal => {
                if ratio == 0. {
                    return;
                }
                // A short twitch followed by idle time is not a normal-motion baseline.
                if let Some(previous) = self.last_motion.replace(now) {
                    self.motion_ms += (now - previous).min(80);
                }
                self.baseline.push(ratio);
                if self.motion_ms < NORMAL_MOTION_MS {
                    return;
                }
                // Ignore isolated spikes while still allowing for brisk daily movements.
                self.baseline.sort_by(f64::total_cmp);
                self.normal = self.baseline[self.baseline.len() * 9 / 10];
                self.phase = Phase::First;
            }
            Phase::First | Phase::Second(_) | Phase::Retry => {
                if ratio >= 0.10 && ratio > self.normal {
                    self.peak = self.peak.max(ratio);
                    self.last_fast = now;
                }
                if self.peak == 0. || now - self.last_fast < FLICK_PAUSE_MS {
                    return;
                }
                let peak = std::mem::take(&mut self.peak);
                self.phase = if let Phase::Second(first) = self.phase {
                    self.target(first.min(peak))
                        .map_or(Phase::Retry, Phase::Ready)
                } else if self.target(peak).is_some() {
                    Phase::Second(peak)
                } else {
                    Phase::Retry
                };
            }
            Phase::Ready(_) => {}
        }
    }
}

fn instructions(desktop: &Desktop, session: &Calibration, initial: f64) -> Result<()> {
    let text = match session.phase {
        Phase::Normal => "1/3  像平时一样移动鼠标".to_owned(),
        Phase::First => "2/3  快甩一次，然后稍停".to_owned(),
        Phase::Second(_) => "3/3  再快甩一次，然后稍停".to_owned(),
        Phase::Retry => "幅度不足，请再大幅快甩两次".to_owned(),
        Phase::Ready(value) => format!(
            "阈值 {:.0}% → {:.0}% · 左键确认",
            initial * 100.,
            value * 100.
        ),
    };
    desktop.status(&text)
}

fn draw_wave(
    pix: &mut Pixmap,
    values: &[f64],
    unit: f32,
    threshold: f64,
    progress: f32,
    palette: &BrandPalette,
) {
    pix.fill(palette_color(palette.bg, 245));
    let mut paint = Paint::default();
    let transform = Transform::from_scale(unit, unit);
    let bar = Rect::from_xywh(0., 101., 392., 3.).unwrap();
    paint.set_color(palette_color(palette.fg, 40));
    pix.fill_rect(bar, &paint, transform, None);
    if let Some(filled) = Rect::from_xywh(0., 101., 392. * progress, 3.) {
        paint.set_color(palette_color(palette.accent, 255));
        pix.fill_rect(filled, &paint, transform, None);
    }
    paint.set_color(palette_color(palette.muted, 190));
    let y = |ratio: f64| 92. - 80. * ratio.clamp(0., 1.) as f32;
    for i in 0..40 {
        let line = Rect::from_xywh(16. + i as f32 * 9., y(threshold), 5., 1.).unwrap();
        pix.fill_rect(line, &paint, transform, None);
    }
    let mut path = PathBuilder::new();
    path.move_to(16., y(values[0]));
    for (i, &v) in values.iter().enumerate().skip(1) {
        path.line_to(16. + 360. * i as f32 / (values.len() - 1) as f32, y(v));
    }
    paint.set_color(palette_color(palette.accent, 255));
    let stroke = Stroke {
        width: 2.,
        ..Default::default()
    };
    pix.stroke_path(&path.finish().unwrap(), &paint, &stroke, transform, None);
}

fn blocks_motion(msg: &MSG) -> bool {
    // The mouse-message low word contains the five mouse buttons as well as Shift and Ctrl.
    const MOUSE_BUTTONS: usize = 0x01 | 0x02 | 0x10 | 0x20 | 0x40;
    if msg.message == WM_MOUSEMOVE {
        return msg.wParam.0 & MOUSE_BUTTONS != 0;
    }
    (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&msg.message)
}

pub(super) fn run(desktop: &mut Desktop, cfg: &Config) -> Result<Option<f64>> {
    let chart = Overlay::new(true)?;
    let preview = Overlay::new(true)?;
    let mut cache = cursor_capture::Cache::default();
    let palette = desktop.palette;
    let halo = palette.pointer_halo(&cfg.pointer);
    let initial = cfg.pointer.fast_move_ratio;
    let unit = desktop.unit;
    let monitor = desktop.screen;
    let mut plot =
        Pixmap::new((392. * unit) as u32, (104. * unit) as u32).context("无法创建校准波形")?;
    let left = (monitor.left + monitor.right - plot.width() as i32) / 2;
    let top = monitor.bottom - (168. * unit) as i32;
    let mut wave = [0.; 140];
    let mut detector = Detector::default();
    // During measurement, keep uninterrupted peaks. Only try the calibrated flick in preview.
    let mut pointer = cfg.pointer.clone();
    pointer.shake_enabled = false;
    pointer.fast_move_enabled = false;
    let mut session = Calibration::default();
    let mut last_plot = 0;
    let mut plotted_phase = None;
    let mut last_sample = None;
    let mut peak: f64 = 0.;
    let mut visible = false;
    let mut outside = false;
    let mut click: Option<POINT> = None;
    instructions(desktop, &session, initial)?;
    while let Some(msg) = desktop.next()? {
        let now = desktop.now();
        if !contains(monitor, msg.pt) {
            if !outside {
                outside = true;
                detector.interrupt();
                last_sample = None;
                click = None;
                preview.hide();
                visible = false;
                session.interrupt();
                peak = 0.;
                desktop.status("请移回练习屏幕")?;
            }
            continue;
        }
        if outside {
            outside = false;
            instructions(desktop, &session, initial)?;
        }
        let key = key_pressed(&msg);
        if key == Some(VK_R.0) {
            session = Calibration::default();
            detector.interrupt();
            pointer.fast_move_enabled = false;
            last_sample = None;
            click = None;
            wave.fill(0.);
            plotted_phase = None;
            peak = 0.;
            preview.hide();
            visible = false;
            instructions(desktop, &session, initial)?;
            continue;
        }
        if let Phase::Ready(value) = session.phase {
            if msg.message == WM_LBUTTONDOWN {
                click = Some(msg.pt);
            }
            if let Some(start) = click
                && ((msg.pt.x - start.x).abs().max((msg.pt.y - start.y).abs()) as f32 > 4. * unit)
            {
                click = None;
            }
            if key == Some(VK_RETURN.0) || (msg.message == WM_LBUTTONUP && click.is_some()) {
                return Ok(Some(value));
            }
        }
        if blocks_motion(&msg) {
            detector.interrupt();
            last_sample = None;
            session.interrupt();
            if visible {
                preview.hide();
                visible = false;
            }
            continue;
        }
        let before = session.phase;
        if msg.message == WM_MOUSEMOVE && last_sample.is_none_or(|t| now - t >= SAMPLE_INTERVAL_MS)
        {
            last_sample = Some(now);
            let sample = MotionSample {
                timestamp_ms: now,
                x: msg.pt.x,
                y: msg.pt.y,
                monitor_width: monitor.right - monitor.left,
            };
            if let Some(reading) = detector.measure(sample, &pointer) {
                peak = peak.max(reading.ratio);
                session.observe(reading.ratio, now);
                // 测量阶段关闭了自动触发，越过当前阈值时手动触发一次当前样式的预览。
                if !pointer.fast_move_enabled
                    && !matches!(session.phase, Phase::Ready(_))
                    && reading.ratio >= session.threshold(initial)
                {
                    detector.trigger(now, &pointer);
                }
            }
        } else if msg.message == WM_TIMER {
            session.observe(0., now);
        }
        if before != session.phase {
            detector.interrupt();
            if let Phase::Ready(value) = session.phase {
                pointer.fast_move_ratio = value;
                pointer.fast_move_enabled = true;
            }
            instructions(desktop, &session, initial)?;
        }
        if msg.message != WM_TIMER {
            continue;
        }
        if let Some(effect) =
            detector.effect(now, &pointer, crate::theme::system_animations_enabled())
        {
            let cursor = cursor_capture::current()?;
            let image = cache.get(cursor.hCursor, desktop.dpi)?;
            overlay::draw(
                &preview,
                image,
                msg.pt,
                effect.scale,
                desktop.dpi,
                cfg.pointer.style,
                halo,
                effect,
                monitor,
            )?;
            visible = true;
        } else if visible {
            preview.hide();
            visible = false;
        }
        // Keep the last trace visible between flicks; only repaint a changed chart.
        if plotted_phase != Some(session.phase)
            || (now - last_plot >= 25 && (peak > 0. || wave[wave.len() - 1] > 0.))
        {
            wave.rotate_left(1);
            *wave.last_mut().unwrap() = std::mem::take(&mut peak);
            draw_wave(
                &mut plot,
                &wave,
                unit,
                session.threshold(initial),
                session.progress(),
                &palette,
            );
            chart.show(&plot, left, top, 255)?;
            plotted_phase = Some(session.phase);
            last_plot = now;
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(normal: f64, first: f64, second: f64) -> Phase {
        let mut session = Calibration::default();
        for i in 0..20 {
            session.observe(if i == 5 { 0.99 } else { normal }, i * 70);
        }
        session.observe(0., 1400);
        assert_eq!(session.phase, Phase::First);
        session.observe(first, 1500);
        session.observe(first * 0.95, 1550);
        session.observe(0., 1700);
        assert_eq!(session.phase, Phase::First);
        session.observe(0., 1730);
        assert_eq!(session.phase, Phase::Second(first));
        session.observe(second, 2100);
        session.observe(0., 2300);
        session.phase
    }

    #[test]
    fn calibration_can_raise_or_lower_the_default_and_ignores_outliers() {
        assert_eq!(measured(0.12, 0.66, 0.56), Phase::Ready(0.36));
        assert_eq!(measured(0.32, 0.76, 0.85), Phase::Ready(0.56));
        assert_eq!(measured(0.32, 0.50, 0.36), Phase::Retry);
    }

    #[test]
    fn idle_time_alone_cannot_calibrate() {
        let mut session = Calibration::default();
        for now in 0..3000 {
            session.observe(0., now);
        }
        assert_eq!(session.phase, Phase::Normal);
    }

    #[test]
    fn a_brief_movement_and_idle_do_not_end_the_baseline() {
        let mut session = Calibration::default();
        for now in (0..120).step_by(4) {
            session.observe(0.12, now);
        }
        session.observe(0., 3_000);
        assert_eq!(session.phase, Phase::Normal);
        session.interrupt();
        session.observe(0.12, 4_000);
        assert_eq!(session.motion_ms, 116);
    }

    #[test]
    fn weak_flicks_can_be_retried_without_repeating_normal_motion() {
        let mut session = Calibration {
            phase: Phase::First,
            normal: 0.12,
            ..Default::default()
        };
        session.observe(0.17, 0);
        session.observe(0., 180);
        assert_eq!(session.phase, Phase::Retry);
        session.observe(0.66, 200);
        session.observe(0., 380);
        assert_eq!(session.threshold(0.48), 0.42);
        session.observe(0.56, 400);
        session.observe(0., 580);
        assert_eq!(session.phase, Phase::Ready(0.36));
        assert_eq!(session.threshold(0.48), 0.36);
    }

    #[test]
    fn ignore_drags_and_wheels_and_discard_partial_flicks() {
        let mut msg = MSG {
            message: WM_MOUSEMOVE,
            ..Default::default()
        };
        for flags in [1, 2, 16, 32, 64] {
            msg.wParam.0 = flags;
            assert!(blocks_motion(&msg));
        }
        msg.wParam.0 = 0;
        assert!(!blocks_motion(&msg));
        msg.message = WM_MOUSEHWHEEL;
        assert!(blocks_motion(&msg));
        let mut session = Calibration {
            phase: Phase::First,
            normal: 0.12,
            ..Default::default()
        };
        session.observe(0.65, 40);
        session.interrupt();
        session.observe(0., 240);
        assert_eq!(session.phase, Phase::First);
    }
}
