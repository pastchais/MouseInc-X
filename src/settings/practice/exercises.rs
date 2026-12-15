use super::*;
use crate::{
    enhance::{
        hot_corner::{self, Corner, HotCornerDetector},
        wheel_edge::{self, Edge},
    },
    gesture::{
        overlay::{self, GestureOverlay},
        recognizer, resolver,
    },
    pointer,
    settings::gesture_canvas::accepts_sample,
};

const EXIT: &str = "仅当前屏练习  ·  Esc 退出";

pub(super) fn run(desktop: &mut Desktop, kind: Kind, cfg: &Config) -> Result<()> {
    match kind {
        Kind::Gesture(scope) => gesture(desktop, cfg, scope),
        Kind::HotCorner => corners(desktop, cfg),
        Kind::WheelEdge => edges(desktop, cfg),
        Kind::Window => drag(desktop),
        _ => unreachable!(),
    }
}

fn gesture(desktop: &mut Desktop, cfg: &Config, scope: usize) -> Result<()> {
    let trace = GestureOverlay::new()?;
    let mut stroke = Vec::<POINT>::new();
    let mut dirty = false;
    let mut last_move = 0;
    let settings = &cfg.gesture;
    let color = overlay::parse_hex_color(&settings.trace_color, accent());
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
    let hint = format!("{scope_name} · 仅练习 · Esc 退出");
    let scale = desktop.dpi as f32 / 96.;
    desktop.hint("按住右键画手势，松开查看结果", &hint)?;
    while let Some(msg) = desktop.next()? {
        match msg.message {
            WM_RBUTTONDOWN => {
                stroke.clear();
                stroke.push(msg.pt);
                dirty = false;
            }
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
                    trace.hide();
                    desktop.hint("按住右键重新划一次", &hint)?;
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
            WM_RBUTTONUP if !stroke.is_empty() => {
                trace.hide();
                if stroke.len() < 2 {
                    stroke.clear();
                    desktop.hint("按住右键再划远一点", &hint)?;
                    continue;
                }
                let points: Vec<_> = stroke.drain(..).map(|p| [p.x as f32, p.y as f32]).collect();
                if let Some(hit) =
                    recognizer::best_match(&points, &settings.templates, settings.sensitive)
                {
                    let name = match rules.get(&hit.sign) {
                        Some(rule) => {
                            format!("{} · {} · {}", hit.sign, rule.rule.name, rule.source)
                        }
                        None => format!("{} · 暂无启用的规则", hit.sign),
                    };
                    desktop.hint(&name, &hint)?;
                } else {
                    desktop.hint("未匹配手势，请再试一次", &hint)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn edges(desktop: &mut Desktop, cfg: &Config) -> Result<()> {
    let edge = &cfg.wheel_edge;
    let thickness = (edge.edge_width_dp as f32 * desktop.dpi as f32 / 96.).round() as i32;
    desktop.hint("移到屏幕边缘再滚动滚轮", EXIT)?;
    while let Some(msg) = desktop.next()? {
        if !matches!(msg.message, WM_MOUSEWHEEL | WM_MBUTTONDOWN) {
            continue;
        }
        let (position, binding) =
            match wheel_edge::detect_edge(msg.pt.x, msg.pt.y, desktop.screen, thickness) {
                Some(Edge::Top) => ("顶部", &edge.top),
                Some(Edge::Bottom) => ("底部", &edge.bottom),
                Some(Edge::Left) => ("左侧", &edge.left),
                Some(Edge::Right) => ("右侧", &edge.right),
                None => {
                    desktop.hint("再靠近屏幕边缘一点", EXIT)?;
                    continue;
                }
            };
        let (input, actions) = if msg.message == WM_MBUTTONDOWN {
            ("中键", &binding.press_actions)
        } else if (msg.wParam.0 >> 16) as i16 > 0 {
            ("上滚", &binding.up_actions)
        } else {
            ("下滚", &binding.down_actions)
        };
        let action = if binding.valid && !actions.is_empty() {
            &binding.name
        } else {
            "未绑定"
        };
        desktop.hint(&format!("{position}{input} · {action}"), EXIT)?;
    }
    Ok(())
}

fn corners(desktop: &mut Desktop, cfg: &Config) -> Result<()> {
    let mut detector = HotCornerDetector::default();
    let corner = &cfg.hot_corner;
    let thickness = (corner.corner_size_dp as f32 * desktop.dpi as f32 / 96.).round() as i32;
    let mut entered = None;
    desktop.hint(&format!("移到屏幕角落停留 {} 毫秒", corner.dwell_ms), EXIT)?;
    while let Some(msg) = desktop.next()? {
        if msg.message != WM_TIMER {
            continue;
        }
        if !contains(desktop.screen, msg.pt) {
            detector.reset();
            entered = None;
            continue;
        }
        let current = hot_corner::detect_corner(msg.pt.x, msg.pt.y, desktop.screen, thickness);
        if current != entered {
            entered = current;
            if let Some(hit) = entered {
                let item = hot_corner::binding_for(corner, hit);
                let title = if item.valid && !item.actions.is_empty() {
                    "保持停留"
                } else {
                    "这个角落未绑定动作"
                };
                desktop.hint(title, EXIT)?;
            }
        }
        let pressed = [1, 2, 4, 5, 6].into_iter().any(pointer::down);
        if let Some(hit) = detector.poll(
            msg.pt,
            desktop.screen,
            desktop.dpi,
            pressed,
            desktop.now(),
            corner,
        ) {
            let label = match hit {
                Corner::TopLeft => "左上角",
                Corner::TopRight => "右上角",
                Corner::BottomLeft => "左下角",
                Corner::BottomRight => "右下角",
            };
            let item = hot_corner::binding_for(corner, hit);
            desktop.hint(&format!("{label} · {}", item.name), EXIT)?;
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

fn drag(desktop: &mut Desktop) -> Result<()> {
    let window = Overlay::new(true)?;
    let screen = desktop.screen;
    let label = render_hud_offscreen(
        &HudSpec {
            title: "练习窗口",
            subtitle: None,
            accent: accent(),
            matched: true,
            font_size: 22.,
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
            sample.fill(accent());
            let mut paint = Paint::default();
            paint.set_color_rgba8(22, 25, 30, 255);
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
    desktop.hint("按住 Alt，左键拖动或右键缩放", EXIT)?;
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
                let next = drag_rect(screen, initial, start, msg.pt, resize);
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
