use super::*;
use crate::{
    config::{Action, VolumeOp},
    enhance::{
        hot_corner::{self, Corner},
        wheel_edge::{self, Edge},
    },
    gesture::{
        overlay::{self, FontFile, GestureOverlay, draw_centered_text, rounded_rect},
        recognizer, resolver,
        trigger::{self, Button as GestureButton},
    },
    pointer,
    settings::gesture_canvas::accepts_sample,
    theme::BrandPalette,
};
use tiny_skia::{LineCap, PathBuilder, Stroke};

pub(super) fn run(desktop: &mut Desktop, kind: Kind, cfg: &Config) -> Result<()> {
    match kind {
        Kind::Gesture(scope) => gesture(desktop, cfg, scope),
        Kind::HotCorner => corners(desktop, cfg),
        Kind::WheelEdge => edges(desktop, cfg),
        Kind::Window => drag(desktop, cfg),
        _ => unreachable!(),
    }
}

fn button_label(button: GestureButton) -> &'static str {
    match button {
        GestureButton::Right => "右键",
        GestureButton::Middle => "中键",
        GestureButton::X1 => "侧键 1",
        GestureButton::X2 => "侧键 2",
    }
}

fn button_event(message: u32, wparam: usize) -> Option<(GestureButton, bool)> {
    match message {
        WM_RBUTTONDOWN => Some((GestureButton::Right, true)),
        WM_RBUTTONUP => Some((GestureButton::Right, false)),
        WM_MBUTTONDOWN => Some((GestureButton::Middle, true)),
        WM_MBUTTONUP => Some((GestureButton::Middle, false)),
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let button = match (wparam >> 16) as u16 {
                XBUTTON1 => GestureButton::X1,
                XBUTTON2 => GestureButton::X2,
                _ => return None,
            };
            Some((button, message == WM_XBUTTONDOWN))
        }
        _ => None,
    }
}

fn trace_color(desktop: &Desktop, cfg: &Config, seed: u64) -> Color {
    let settings = &cfg.gesture;
    if settings.random_color {
        overlay::pick_random_color(desktop.now().wrapping_add(seed))
    } else if cfg.theme.sync_overlays {
        let color = desktop.palette.halo;
        Color::from_rgba8(color[0], color[1], color[2], 255)
    } else {
        overlay::parse_hex_color(&settings.trace_color, desktop.accent())
    }
}

fn gesture(desktop: &mut Desktop, cfg: &Config, scope: usize) -> Result<()> {
    let trace = GestureOverlay::new()?;
    let mut stroke = Vec::<POINT>::new();
    let mut dirty = false;
    let mut last_move = 0;
    let mut active: Option<GestureButton> = None;
    let mut color = desktop.accent();
    let mut color_seed = 0u64;
    let settings = &cfg.gesture;
    ensure!(
        settings.triggers.iter().any(|trigger| trigger.enabled),
        "请先在「鼠标手势 → 触发键」中启用手势按键"
    );
    let mut buttons: Vec<&'static str> = Vec::new();
    for trigger in settings.triggers.iter().filter(|trigger| trigger.enabled) {
        let label = button_label(trigger.button);
        if !buttons.contains(&label) {
            buttons.push(label);
        }
    }
    let button_text = buttons.join("/");
    let rules = resolver::resolve_scope(cfg, scope);
    let scope_name = if scope == 0 {
        "全局"
    } else {
        &settings
            .app_groups
            .get(scope - 1)
            .context("练习的应用组已删除")?
            .name
    };
    let prompt = if scope == 0
        && super::super::setup::back_ready(settings)
        && resolver::get_rule(&rules, "LEFT").is_some_and(|rule| {
            matches!(
                    rule.rule.actions.as_slice(), [Action::SendKeys { keys }]
                    if crate::actions::hotkey_parse::parse(keys)
                    .is_ok_and(|chord| {
                        (chord.key == 166 && chord.modifiers == 0)
                            || (chord.key == 37 && chord.modifiers == 1)
                    })
            )
        }) {
        format!("{scope_name} · 按住{button_text}画手势，右键左划试后退")
    } else {
        format!("{scope_name} · 按住{button_text}画手势")
    };
    let scale = desktop.dpi as f32 / 96.;
    desktop.status(&prompt)?;
    while let Some(msg) = desktop.next()? {
        if let Some((button, down)) = button_event(msg.message, msg.wParam.0) {
            if down {
                if stroke.is_empty() {
                    let modifiers = trigger::modifiers();
                    let starts = settings.triggers.iter().any(|trigger| {
                        trigger.enabled
                            && trigger.button == button
                            && trigger.modifiers == modifiers
                    });
                    if starts {
                        color_seed = color_seed.wrapping_add(1);
                        color = trace_color(desktop, cfg, color_seed);
                        stroke.clear();
                        stroke.push(msg.pt);
                        dirty = false;
                        active = Some(button);
                    }
                }
                continue;
            }
            if active != Some(button) || stroke.is_empty() {
                continue;
            }
            trace.hide();
            active = None;
            if stroke.len() < 2 {
                stroke.clear();
                desktop.status(&format!("按住{}再划远一点", button_label(button)))?;
                continue;
            }
            let points: Vec<_> = stroke.drain(..).map(|p| [p.x as f32, p.y as f32]).collect();
            if let Some(hit) =
                recognizer::best_match(&points, &settings.templates, settings.sensitive)
            {
                let name = match rules.get(&hit.sign) {
                    Some(rule) => format!("{} · {}", hit.sign, rule.rule.name),
                    None => format!("{} · 未绑定动作", hit.sign),
                };
                desktop.status(&name)?;
            } else {
                desktop.status("未匹配手势，请再试一次")?;
            }
            continue;
        }
        match msg.message {
            WM_MOUSEMOVE if !stroke.is_empty() => {
                let last = stroke.last().unwrap();
                let distance = ((msg.pt.x - last.x) as f32).hypot((msg.pt.y - last.y) as f32);
                if accepts_sample(stroke.len(), distance, settings.start_distance, scale) {
                    stroke.push(msg.pt);
                    dirty = true;
                    last_move = desktop.now();
                }
            }
            WM_TIMER if !stroke.is_empty() => {
                if !contains(desktop.screen, msg.pt)
                    || (stroke.len() > 1
                        && desktop.now() - last_move >= settings.timeout_ms.clamp(100, 10000))
                {
                    stroke.clear();
                    active = None;
                    trace.hide();
                    desktop.status(&prompt)?;
                } else if dirty {
                    trace.draw_trace(
                        &stroke,
                        color,
                        settings.trace_width,
                        settings.trace_arrow,
                        desktop.dpi,
                    )?;
                    dirty = false;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn fill_path(pix: &mut Pixmap, path: &tiny_skia::Path, transform: Transform, color: Color) {
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color(color);
    pix.fill_path(path, &paint, tiny_skia::FillRule::Winding, transform, None);
}

fn stroke_path(
    pix: &mut Pixmap,
    path: &tiny_skia::Path,
    transform: Transform,
    color: Color,
    width: f32,
    cap: LineCap,
) {
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color(color);
    pix.stroke_path(
        path,
        &paint,
        &Stroke {
            width,
            line_cap: cap,
            ..Default::default()
        },
        transform,
        None,
    );
}

fn approximate_text_width(text: &str, px: f32) -> f32 {
    text.chars()
        .map(|ch| if ch.is_ascii() { px * 0.58 } else { px })
        .sum()
}

/// 光标旁的响应胶囊：单行动作标签 + 可选的音量/步进指示条。
fn render_capsule(
    font: &FontFile,
    title: &str,
    bar: Option<f32>,
    palette: &BrandPalette,
    unit: f32,
) -> Result<Pixmap> {
    let face = font.face()?;
    let text_px = 15.0;
    let width = (approximate_text_width(title, text_px) + 30.0).max(96.0);
    let height = if bar.is_some() { 54.0 } else { 38.0 };
    let w = (width * unit).ceil() as u32;
    let h = (height * unit).ceil() as u32;
    let mut pix = Pixmap::new(w, h).context("无法创建响应胶囊")?;
    let transform = Transform::from_scale(unit, unit);
    if let Some(shadow) = rounded_rect(2.0, 4.5, width - 4.0, height - 5.0, (height - 5.0) / 2.0) {
        fill_path(&mut pix, &shadow, transform, Color::from_rgba8(0, 0, 0, 76));
    }
    let Some(body) = rounded_rect(2.0, 2.0, width - 4.0, height - 6.0, (height - 6.0) / 2.0) else {
        return Ok(pix);
    };
    fill_path(
        &mut pix,
        &body,
        transform,
        palette_color(palette.popover, 248),
    );
    stroke_path(
        &mut pix,
        &body,
        transform,
        palette_color(palette.accent, 210),
        1.5,
        LineCap::Butt,
    );
    let text_center = if bar.is_some() {
        (width / 2.0, 19.0)
    } else {
        (width / 2.0, (height - 4.0) / 2.0)
    };
    draw_centered_text(
        &face,
        &mut pix,
        title,
        (text_center.0 * unit, text_center.1 * unit),
        (text_px * unit, (width - 22.0) * unit),
        palette_color(palette.fg, 255),
    );
    if let Some(progress) = bar {
        let track_x = 17.0;
        let track_y = height - 20.0;
        let track_w = width - 34.0;
        let track_h = 5.0;
        if let Some(track) = rounded_rect(track_x, track_y, track_w, track_h, track_h / 2.0) {
            fill_path(&mut pix, &track, transform, palette_color(palette.fg, 38));
        }
        let filled = track_w * progress.clamp(0.0, 1.0);
        if filled > 0.5
            && let Some(fill) = rounded_rect(track_x, track_y, filled, track_h, track_h / 2.0)
        {
            fill_path(
                &mut pix,
                &fill,
                transform,
                palette_color(palette.accent, 255),
            );
        }
    }
    Ok(pix)
}

fn edges(desktop: &mut Desktop, cfg: &Config) -> Result<()> {
    let edge = wheel_edge::for_display(cfg, &desktop.monitor);
    let thickness = (edge.edge_width_dp as f32 * desktop.dpi as f32 / 96.).round() as i32;
    let font = FontFile::load_system()?;
    let palette = desktop.palette;
    let unit = desktop.unit;
    let volume = edge.left.valid
        && matches!(
            edge.left.up_actions.as_slice(),
            [Action::SystemVolume { op: VolumeOp::Up }]
        );
    desktop.status(if volume {
        "贴近屏幕左侧滚动滚轮，试调音量"
    } else {
        "贴近屏幕边缘滚动滚轮"
    })?;
    let mut level = 0.5f32;
    let mut steps = 0u32;
    let mut last_up: Option<(bool, u64)> = None;
    let mut hide_at: Option<u64> = None;
    while let Some(msg) = desktop.next()? {
        let now = desktop.now();
        if msg.message == WM_TIMER {
            if hide_at.is_some_and(|until| now >= until) {
                desktop.hide_flash();
                hide_at = None;
            }
            continue;
        }
        if !matches!(msg.message, WM_MOUSEWHEEL | WM_MBUTTONDOWN) {
            continue;
        }
        let Some(hit) = wheel_edge::detect_edge(msg.pt.x, msg.pt.y, desktop.screen, thickness)
        else {
            let pix = render_capsule(&font, "未命中边缘", None, &palette, unit)?;
            desktop.show_flash(&pix, msg.pt)?;
            hide_at = Some(now + 1100);
            continue;
        };
        let (position, binding) = match hit {
            Edge::Top => ("顶部", &edge.top),
            Edge::Bottom => ("底部", &edge.bottom),
            Edge::Left => ("左侧", &edge.left),
            Edge::Right => ("右侧", &edge.right),
        };
        let (input, actions, up) = if msg.message == WM_MBUTTONDOWN {
            ("中键", &binding.press_actions, None)
        } else if (msg.wParam.0 >> 16) as i16 > 0 {
            ("上滚", &binding.up_actions, Some(true))
        } else {
            ("下滚", &binding.down_actions, Some(false))
        };
        let valid = binding.valid && !actions.is_empty();
        let action = if valid {
            binding.name.as_str()
        } else {
            "未绑定"
        };
        let mut bar = None;
        if valid {
            match actions.as_slice() {
                [Action::SystemVolume { op }] => {
                    let step = f32::from(cfg.wheel_edge.volume.step_percent.max(1)) / 100.0;
                    match op {
                        VolumeOp::Up => level = (level + step).min(1.0),
                        VolumeOp::Down => level = (level - step).max(0.0),
                        VolumeOp::ToggleMute => {
                            level = if level > 0.001 { 0.0 } else { 0.5 };
                        }
                        VolumeOp::WheelSteps(count) => {
                            level = (level + f32::from(*count) * step).clamp(0.0, 1.0);
                        }
                    }
                    bar = Some(level);
                    steps = 0;
                    last_up = None;
                }
                _ => {
                    if let Some(up) = up {
                        steps = if last_up.is_some_and(|(prev, at)| prev == up && now - at <= 900) {
                            (steps + 1).min(4)
                        } else {
                            1
                        };
                        last_up = Some((up, now));
                        bar = Some(steps as f32 / 4.0);
                    } else {
                        bar = Some(1.0);
                        steps = 0;
                        last_up = None;
                    }
                }
            }
        }
        let title = format!("{position} {input} · {action}");
        let pix = render_capsule(&font, &title, bar, &palette, unit)?;
        desktop.show_flash(&pix, msg.pt)?;
        hide_at = Some(now + 1100);
    }
    Ok(())
}

fn render_corner_ring(progress: f32, palette: &BrandPalette, unit: f32) -> Result<Pixmap> {
    const SIZE: f32 = 128.0;
    let side = (SIZE * unit).ceil() as u32;
    let mut pix = Pixmap::new(side, side).context("无法创建触发角进度环")?;
    let transform = Transform::from_scale(unit, unit);
    let center = SIZE / 2.0;
    let radius = 34.0;
    if let Some(disc) = PathBuilder::from_circle(center, center, radius + 14.0) {
        fill_path(&mut pix, &disc, transform, palette_color(palette.bg, 150));
    }
    if let Some(track) = PathBuilder::from_circle(center, center, radius) {
        stroke_path(
            &mut pix,
            &track,
            transform,
            palette_color(palette.fg, 46),
            5.5,
            LineCap::Butt,
        );
    }
    let progress = progress.clamp(0.0, 1.0);
    if progress > 0.0 {
        let start = -std::f32::consts::FRAC_PI_2;
        let steps = ((progress * 72.0).ceil() as usize).max(2);
        let mut builder = PathBuilder::new();
        for i in 0..=steps {
            let angle = start + std::f32::consts::TAU * progress * (i as f32 / steps as f32);
            let (x, y) = (center + angle.cos() * radius, center + angle.sin() * radius);
            if i == 0 {
                builder.move_to(x, y);
            } else {
                builder.line_to(x, y);
            }
        }
        if let Some(arc) = builder.finish() {
            stroke_path(
                &mut pix,
                &arc,
                transform,
                palette_color(palette.accent, 52),
                13.0,
                LineCap::Round,
            );
            stroke_path(
                &mut pix,
                &arc,
                transform,
                palette_color(palette.accent, 255),
                6.0,
                LineCap::Round,
            );
        }
        if progress >= 1.0
            && let Some(inner) = PathBuilder::from_circle(center, center, radius - 10.0)
        {
            fill_path(
                &mut pix,
                &inner,
                transform,
                palette_color(palette.accent, 64),
            );
        }
    }
    Ok(pix)
}

fn corners(desktop: &mut Desktop, cfg: &Config) -> Result<()> {
    let corner = hot_corner::for_display(cfg, &desktop.monitor);
    let thickness = (corner.corner_size_dp as f32 * desktop.dpi as f32 / 96.).round() as i32;
    let palette = desktop.palette;
    let unit = desktop.unit;
    let screen = desktop.screen;
    let ring = Overlay::new(true)?;
    let base_status = "移入屏幕角落停留";
    desktop.status(base_status)?;
    let mut entered: Option<(Corner, u64)> = None;
    let mut triggered = false;
    let mut completed_at = None;
    let mut feedback = false;
    while let Some(msg) = desktop.next()? {
        if msg.message != WM_TIMER {
            continue;
        }
        let now = desktop.now();
        let pressed = [1, 2, 4, 5, 6].into_iter().any(pointer::down);
        let current = if pressed || !contains(screen, msg.pt) {
            None
        } else {
            hot_corner::detect_corner(msg.pt.x, msg.pt.y, screen, thickness)
        };
        if current != entered.map(|(corner, _)| corner) {
            entered = current.map(|hit| (hit, now));
            triggered = false;
            completed_at = None;
            ring.hide();
            if feedback {
                desktop.status(base_status)?;
                feedback = false;
            }
        }
        let Some((hit, start)) = entered else {
            continue;
        };
        if triggered {
            if let Some(done) = completed_at {
                if now.saturating_sub(done) >= 450 {
                    ring.hide();
                }
                if feedback && now.saturating_sub(done) >= 1500 {
                    desktop.status(base_status)?;
                    feedback = false;
                }
            }
            continue;
        }
        let progress = if corner.dwell_ms == 0 {
            1.0
        } else {
            ((now.saturating_sub(start)) as f32 / corner.dwell_ms as f32).clamp(0.0, 1.0)
        };
        let pix = render_corner_ring(progress, &palette, unit)?;
        let side = pix.width() as i32;
        let (x, y) = match hit {
            Corner::TopLeft => (screen.left, screen.top),
            Corner::TopRight => (screen.right - side, screen.top),
            Corner::BottomLeft => (screen.left, screen.bottom - side),
            Corner::BottomRight => (screen.right - side, screen.bottom - side),
        };
        ring.show(&pix, x, y, 255)?;
        if progress >= 1.0 {
            triggered = true;
            completed_at = Some(now);
            let item = hot_corner::binding_for(corner, hit);
            let name = if item.valid && !item.actions.is_empty() {
                item.name.as_str()
            } else {
                "未绑定"
            };
            desktop.status(&format!("触发角：{name}"))?;
            feedback = true;
        }
    }
    Ok(())
}

fn drag_rect(screen: RECT, rect: RECT, start: POINT, pt: POINT, resize: bool) -> RECT {
    let dx = pt.x - start.x;
    let dy = pt.y - start.y;
    let mut next = rect;
    if !resize {
        let dx = dx.clamp(screen.left - rect.left, screen.right - rect.right);
        let dy = dy.clamp(screen.top - rect.top, screen.bottom - rect.bottom);
        next.left += dx;
        next.right += dx;
        next.top += dy;
        next.bottom += dy;
        return next;
    }
    let w = 220.min(screen.right - screen.left);
    let h = 140.min(screen.bottom - screen.top);
    if start.x < (rect.left + rect.right) / 2 {
        next.left = (rect.left + dx).clamp(screen.left, rect.right - w);
    } else {
        next.right = (rect.right + dx).clamp(rect.left + w, screen.right);
    }
    if start.y < (rect.top + rect.bottom) / 2 {
        next.top = (rect.top + dy).clamp(screen.top, rect.bottom - h);
    } else {
        next.bottom = (rect.bottom + dy).clamp(rect.top + h, screen.bottom);
    }
    next
}

fn drag(desktop: &mut Desktop, cfg: &Config) -> Result<()> {
    let window = Overlay::new(true)?;
    let screen = desktop.screen;
    let snap = cfg
        .displays
        .get(desktop.monitor.as_ref())
        .and_then(|display| display.snap.as_ref())
        .unwrap_or(&cfg.window_enhance.snap);
    let palette = desktop.palette;
    let accent = desktop.accent();
    let label = render_hud_offscreen(
        &HudSpec {
            title: "练习窗口",
            subtitle: None,
            accent,
            matched: true,
            font_size: 22.,
            direction: None,
            cancelled: false,
            cursor: None,
            opacity: 1.0,
        },
        desktop.unit,
    )?;
    let w = ((360. * desktop.unit) as i32)
        .max(220)
        .min(screen.right - screen.left);
    let h = ((220. * desktop.unit) as i32)
        .max(140)
        .min(screen.bottom - screen.top);
    let x = screen.left + (screen.right - screen.left - w) / 2;
    let y = screen.top + (screen.bottom - screen.top - h) / 2;
    let mut rect = RECT {
        left: x,
        right: x + w,
        top: y,
        bottom: y + h,
    };
    let mut drag = None;
    let mut sample = Pixmap::new(1, 1).unwrap();
    let mut show = |area: RECT| -> Result<()> {
        let w = (area.right - area.left) as u32;
        let h = (area.bottom - area.top) as u32;
        if (sample.width(), sample.height()) != (w, h) {
            sample = Pixmap::new(w, h).context("无法创建练习窗口")?;
            sample.fill(accent);
            let mut paint = Paint::default();
            paint.set_color(palette_color(palette.bg, 255));
            if let Some(inner) = Rect::from_xywh(2., 2., w as f32 - 4., h as f32 - 4.) {
                sample.fill_rect(inner, &paint, Transform::identity(), None);
            }
            sample.draw_pixmap(
                (w as i32 - label.width() as i32) / 2,
                (h as i32 - label.height() as i32) / 2,
                label.as_ref(),
                &Default::default(),
                Transform::identity(),
                None,
            );
        }
        window.show(&sample, area.left, area.top, 255)
    };
    show(rect)?;
    desktop.status("按住 Alt，左键拖动或右键缩放")?;
    while let Some(msg) = desktop.next()? {
        match msg.message {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN
                if pointer::down(VK_MENU.0) && contains(rect, msg.pt) =>
            {
                drag = Some((rect, msg.pt, msg.message == WM_RBUTTONDOWN));
            }
            WM_TIMER if !contains(screen, msg.pt) => drag = None,
            WM_TIMER | WM_LBUTTONUP | WM_RBUTTONUP => {
                let Some((initial, start, resize)) = drag else {
                    continue;
                };
                let moved = start.x.abs_diff(msg.pt.x) >= 5 || start.y.abs_diff(msg.pt.y) >= 5;
                let zone = if !resize && moved {
                    snap.zone(desktop.work, msg.pt, desktop.dpi, pointer::down(VK_SHIFT.0))
                } else {
                    None
                };
                let next =
                    zone.unwrap_or_else(|| drag_rect(screen, initial, start, msg.pt, resize));
                if next != rect {
                    rect = next;
                    show(rect)?;
                }
                if msg.message == if resize { WM_RBUTTONUP } else { WM_LBUTTONUP } {
                    drag = None;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn practice_drag_stays_on_the_current_monitor_and_preserves_resize_anchor() {
        let screen = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let rect = RECT {
            left: -800,
            top: 240,
            right: -400,
            bottom: 520,
        };
        let start = POINT { x: -750, y: 300 };
        let end = POINT { x: -25, y: 890 };
        let moved = drag_rect(screen, rect, start, end, false);
        assert_eq!((moved.left, moved.right, moved.bottom), (-400, 0, 1080));
        let resized = drag_rect(screen, rect, start, end, true);
        assert_eq!(
            (resized.left, resized.top, resized.right, resized.bottom),
            (-620, 380, -400, 520)
        );
    }
}
