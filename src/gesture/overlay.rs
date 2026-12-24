pub(crate) use crate::font_cache::FontFile;
use crate::{
    font_cache,
    radial::overlay::Overlay,
    theme::{BrandPalette, hex_rgb},
};
use ab_glyph::{Font, FontRef, ScaleFont, point};
use anyhow::{Context, Result, ensure};
use std::cell::RefCell;
use tiny_skia::*;
use windows::Win32::Foundation::{POINT, RECT};

fn overlay_palette() -> BrandPalette {
    #[cfg(feature = "settings-ui")]
    if let Some(palette) = crate::theme::active_palette() {
        return palette;
    }
    BrandPalette::for_preset(
        crate::config::ThemePreset::Graphite,
        crate::theme::system_is_dark(),
    )
}

fn palette_color(color: u32, alpha: u8) -> Color {
    let [r, g, b] = hex_rgb(color);
    Color::from_rgba8(r, g, b, alpha)
}

pub fn parse_hex_color(hex: &str, fallback: Color) -> Color {
    let s = hex.trim().trim_start_matches('#');
    let parse_byte = |i: usize| u8::from_str_radix(s.get(i..i + 2)?, 16).ok();
    match s.len() {
        6 => match (parse_byte(0), parse_byte(2), parse_byte(4)) {
            (Some(r), Some(g), Some(b)) => Color::from_rgba8(r, g, b, 255),
            _ => fallback,
        },
        8 => match (parse_byte(0), parse_byte(2), parse_byte(4), parse_byte(6)) {
            (Some(r), Some(g), Some(b), Some(a)) => Color::from_rgba8(r, g, b, a),
            _ => fallback,
        },
        _ => fallback,
    }
}

pub fn pick_random_color(seed: u64) -> Color {
    const PALETTE: [[u8; 3]; 8] = [
        [59, 130, 246], // blue
        [16, 185, 129], // emerald
        [249, 115, 22], // orange
        [236, 72, 153], // pink
        [139, 92, 246], // violet
        [6, 182, 212],  // cyan
        [234, 179, 8],  // amber
        [239, 68, 68],  // red
    ];
    let c = PALETTE[(seed as usize) % PALETTE.len()];
    Color::from_rgba8(c[0], c[1], c[2], 255)
}

/// Catmull-Rom 平滑：保留原始拐点同时消除折线锯齿；长轨迹先抽稀以限制每帧顶点数。
pub(crate) fn smooth_trace(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let sampled;
    let src = if points.len() > 320 {
        let stride = points.len().div_ceil(320);
        sampled = {
            let mut out: Vec<[f32; 2]> = points.iter().step_by(stride).copied().collect();
            if out.last() != points.last() {
                out.push(*points.last().unwrap());
            }
            out
        };
        &sampled[..]
    } else {
        points
    };
    let n = src.len();
    let mut out = Vec::with_capacity(n * 5);
    for i in 0..n - 1 {
        let p0 = src[i.saturating_sub(1)];
        let p1 = src[i];
        let p2 = src[i + 1];
        let p3 = src[(i + 2).min(n - 1)];
        let seg = (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
        let steps = if seg > 26.0 { 7 } else { 5 };
        for s in 0..steps {
            let t = s as f32 / steps as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let mut q = [0.0f32; 2];
            for k in 0..2 {
                q[k] = 0.5
                    * (2.0 * p1[k]
                        + (-p0[k] + p2[k]) * t
                        + (2.0 * p0[k] - 5.0 * p1[k] + 4.0 * p2[k] - p3[k]) * t2
                        + (-p0[k] + 3.0 * p1[k] - 3.0 * p2[k] + p3[k]) * t3);
            }
            out.push(q);
        }
    }
    out.push(src[n - 1]);
    out
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

fn brush_widths(pts: &[[f32; 2]], base: f32) -> Vec<f32> {
    let n = pts.len();
    if n < 2 {
        return vec![base; n];
    }
    let mut spans = Vec::with_capacity(n);
    for i in 0..n {
        let a = pts[i.saturating_sub(2)];
        let b = pts[(i + 2).min(n - 1)];
        let span = dist(a, b) / 4.0;
        spans.push(span);
    }
    let mut sorted = spans.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = sorted[n / 2].max(0.05);
    let mut widths = vec![base; n];
    for i in 0..n {
        let a = pts[i.saturating_sub(2)];
        let b = pts[i];
        let c = pts[(i + 2).min(n - 1)];
        let (d1x, d1y) = (b[0] - a[0], b[1] - a[1]);
        let (d2x, d2y) = (c[0] - b[0], c[1] - b[1]);
        let l1 = d1x.hypot(d1y).max(1e-4);
        let l2 = d2x.hypot(d2y).max(1e-4);
        let dot = ((d1x * d2x + d1y * d2y) / (l1 * l2)).clamp(-1.0, 1.0);
        let turn = (1.0 - dot).clamp(0.0, 1.0);
        let fast = ((spans[i] / median - 1.0) / 1.8).clamp(0.0, 1.0);
        let along = i as f32 / (n - 1) as f32;
        let tail_taper = 0.30 + 0.70 * (along / 0.08).min(1.0);
        let tip_taper = 0.40 + 0.60 * ((1.0 - along) / 0.10).min(1.0);
        let tip_speed = if along > 0.85 { 1.0 - 0.35 * fast } else { 1.0 };
        widths[i] = base * (1.0 - 0.30 * fast + 0.26 * turn) * tail_taper * tip_taper * tip_speed;
    }
    widths
}

fn ribbon_path(pts: &[[f32; 2]], widths: &[f32]) -> Option<Path> {
    let n = pts.len();
    if n < 2 || widths.len() != n {
        return None;
    }
    let mut left = Vec::with_capacity(n);
    let mut right = Vec::with_capacity(n);
    for i in 0..n {
        let prev = pts[i.saturating_sub(1)];
        let next = pts[(i + 1).min(n - 1)];
        let (dx, dy) = (next[0] - prev[0], next[1] - prev[1]);
        let len = dx.hypot(dy).max(1e-4);
        let (nx, ny) = (-dy / len, dx / len);
        let hw = (widths[i] * 0.5).max(0.2);
        left.push([pts[i][0] + nx * hw, pts[i][1] + ny * hw]);
        right.push([pts[i][0] - nx * hw, pts[i][1] - ny * hw]);
    }
    let mut p = PathBuilder::new();
    p.move_to(left[0][0], left[0][1]);
    for q in &left[1..] {
        p.line_to(q[0], q[1]);
    }
    for q in right.iter().rev() {
        p.line_to(q[0], q[1]);
    }
    p.close();
    p.finish()
}

fn tail_cut(pts: &[[f32; 2]], fraction: f32) -> [f32; 2] {
    let total: f32 = pts.windows(2).map(|w| dist(w[0], w[1])).sum();
    if total <= 1e-4 {
        return pts[0];
    }
    let target = total * fraction;
    let mut acc = 0.0;
    for w in pts.windows(2) {
        let d = dist(w[0], w[1]);
        if acc + d >= target {
            let t = ((target - acc) / d.max(1e-4)).clamp(0.0, 1.0);
            return [
                w[0][0] + (w[1][0] - w[0][0]) * t,
                w[0][1] + (w[1][1] - w[0][1]) * t,
            ];
        }
        acc += d;
    }
    *pts.last().unwrap()
}

fn brush_paint(pts: &[[f32; 2]], rgb: (u8, u8, u8), alpha: f32, fade_tail: bool) -> Paint<'_> {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    if fade_tail && pts.len() >= 3 {
        let cut = tail_cut(pts, 0.30);
        let stops = vec![
            GradientStop::new(0.0, Color::from_rgba8(rgb.0, rgb.1, rgb.2, 0)),
            GradientStop::new(
                0.38,
                Color::from_rgba8(rgb.0, rgb.1, rgb.2, (a as f32 * 0.45) as u8),
            ),
            GradientStop::new(1.0, Color::from_rgba8(rgb.0, rgb.1, rgb.2, a)),
        ];
        if let Some(shader) = LinearGradient::new(
            Point::from_xy(pts[0][0], pts[0][1]),
            Point::from_xy(cut[0], cut[1]),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            paint.shader = shader;
            return paint;
        }
    }
    paint.set_color_rgba8(rgb.0, rgb.1, rgb.2, a);
    paint
}

/// 共享笔锋绘制：平滑样条 + 速度/拐弯感应宽度 + 尾部渐隐 + 深色微外描边。
/// gif_export 与实时浮层复用同一实现，保证演示与真机手感一致。
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_brush(
    pix: &mut Pixmap,
    points: &[[f32; 2]],
    color: Color,
    alpha: f32,
    base_width: f32,
    halo: bool,
    fade_tail: bool,
    arrow: bool,
) {
    if points.len() < 2 || alpha <= 0.0 {
        return;
    }
    let pts = smooth_trace(points);
    let widths = brush_widths(&pts, base_width);
    let cu = color.to_color_u8();
    let rgb = (cu.red(), cu.green(), cu.blue());
    let body = brush_paint(&pts, rgb, alpha, fade_tail);
    let halo_paint = brush_paint(&pts, (10, 14, 24), alpha * (115.0 / 255.0), fade_tail);
    if halo {
        let halo_widths: Vec<f32> = widths.iter().map(|w| w + 2.6).collect();
        if let Some(path) = ribbon_path(&pts, &halo_widths) {
            pix.fill_path(
                &path,
                &halo_paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        let tip = *pts.last().unwrap();
        if let Some(cap) =
            PathBuilder::from_circle(tip[0], tip[1], widths[widths.len() - 1] * 0.5 + 1.3)
        {
            pix.fill_path(
                &cap,
                &halo_paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
    if let Some(path) = ribbon_path(&pts, &widths) {
        pix.fill_path(&path, &body, FillRule::Winding, Transform::identity(), None);
    }
    let tip = *pts.last().unwrap();
    if let Some(cap) = PathBuilder::from_circle(tip[0], tip[1], widths[widths.len() - 1] * 0.5) {
        pix.fill_path(&cap, &body, FillRule::Winding, Transform::identity(), None);
    }
    if arrow {
        let prev = pts
            .iter()
            .rev()
            .skip(1)
            .find(|p| dist(**p, tip) >= 4.0)
            .copied();
        if let Some(prev) = prev {
            let angle = (tip[1] - prev[1]).atan2(tip[0] - prev[0]);
            let len = (base_width * 3.6).clamp(11.0, 26.0);
            let spread = 28.0f32.to_radians();
            let mut head = PathBuilder::new();
            head.move_to(
                tip[0] - len * (angle - spread).cos(),
                tip[1] - len * (angle - spread).sin(),
            );
            head.line_to(tip[0], tip[1]);
            head.line_to(
                tip[0] - len * (angle + spread).cos(),
                tip[1] - len * (angle + spread).sin(),
            );
            if let Some(head_path) = head.finish() {
                if halo {
                    pix.stroke_path(
                        &head_path,
                        &halo_paint,
                        &Stroke {
                            width: base_width + 2.2,
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            ..Default::default()
                        },
                        Transform::identity(),
                        None,
                    );
                }
                let mut solid = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                solid.set_color_rgba8(
                    rgb.0,
                    rgb.1,
                    rgb.2,
                    (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
                );
                pix.stroke_path(
                    &head_path,
                    &solid,
                    &Stroke {
                        width: base_width,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Default::default()
                    },
                    Transform::identity(),
                    None,
                );
            }
        }
    }
}

pub fn render_trace_styled(
    points: &[[f32; 2]],
    width: u32,
    height: u32,
    color: Color,
    stroke_width: f32,
    arrow: bool,
) -> Option<Pixmap> {
    let mut pix = Pixmap::new(width, height)?;
    paint_trace_styled(&mut pix, points, color, stroke_width, arrow);
    Some(pix)
}

fn paint_trace_styled(
    pix: &mut Pixmap,
    points: &[[f32; 2]],
    color: Color,
    stroke_width: f32,
    arrow: bool,
) {
    if points.len() < 2 {
        return;
    }
    paint_brush(
        pix,
        points,
        color,
        color.alpha(),
        stroke_width,
        true,
        true,
        arrow,
    );
}

pub(crate) fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = r * 0.552_284_8;
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(x + w - r, y);
    p.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    p.line_to(x + w, y + h - r);
    p.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    p.line_to(x + r, y + h);
    p.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    p.close();
    p.finish()
}

#[allow(dead_code)]
pub(crate) fn draw_centered_text(
    face: &FontRef<'_>,
    pix: &mut Pixmap,
    text: &str,
    center: (f32, f32),
    (px_size, max_width): (f32, f32),
    color: Color,
) {
    draw_centered_text_inner(None, face, pix, text, center, (px_size, max_width), color);
}

pub(crate) fn draw_centered_text_cached(
    font_id: u64,
    face: &FontRef<'_>,
    pix: &mut Pixmap,
    text: &str,
    center: (f32, f32),
    (px_size, max_width): (f32, f32),
    color: Color,
) {
    draw_centered_text_inner(
        Some(font_id),
        face,
        pix,
        text,
        center,
        (px_size, max_width),
        color,
    );
}

fn draw_centered_text_inner(
    font_id: Option<u64>,
    face: &FontRef<'_>,
    pix: &mut Pixmap,
    text: &str,
    center: (f32, f32),
    (px_size, max_width): (f32, f32),
    color: Color,
) {
    let (center_x, center_y) = center;
    let font =
        face.as_scaled(px_size * face.height_unscaled() / face.units_per_em().unwrap_or(1000.));
    let mut glyphs = Vec::new();
    let mut width = 0.0f32;
    for ch in text.chars() {
        let id = font.glyph_id(ch);
        let kern = glyphs.last().map_or(0.0, |&(prev, _)| font.kern(prev, id));
        if width + kern + font.h_advance(id) > max_width {
            let dots = font.glyph_id('…');
            while width + font.h_advance(dots) > max_width && !glyphs.is_empty() {
                width = glyphs.pop().unwrap().1;
            }
            glyphs.push((dots, width));
            width += font.h_advance(dots);
            break;
        }
        width += kern;
        glyphs.push((id, width));
        width += font.h_advance(id);
    }
    let baseline = center_y + (font.ascent() + font.descent()) / 2.0;
    let rgb = color.to_color_u8();
    let stride = pix.width() as usize;
    for (id, offset) in glyphs {
        let position = (center_x - width / 2.0 + offset, baseline);
        if let Some(font_id) = font_id {
            font_cache::draw_glyph(font_id, face, pix, id, font.scale(), position, color);
            continue;
        }
        let glyph = id.with_scale_and_position(font.scale(), point(position.0, position.1));
        let Some(outline) = face.outline_glyph(glyph) else {
            continue;
        };
        let min = outline.px_bounds().min;
        outline.draw(|gx, gy, coverage| {
            let x = min.x as i32 + gx as i32;
            let y = min.y as i32 + gy as i32;
            if x < 0 || y < 0 || x >= pix.width() as i32 || y >= pix.height() as i32 {
                return;
            }
            let k = (y as usize * stride + x as usize) * 4;
            let dst = &mut pix.data_mut()[k..k + 4];
            for (out, src) in dst
                .iter_mut()
                .zip([rgb.red(), rgb.green(), rgb.blue(), 255])
            {
                *out = (*out as f32 * (1.0 - coverage) + src as f32 * coverage).round() as u8;
            }
        });
    }
}

pub struct HudSpec<'a> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub accent: Color,
    pub matched: bool,
    pub font_size: f32,
    /// 当前划动方向（弧度）；存在时在胶囊左侧绘制方向箭头。
    pub direction: Option<f32>,
    pub cancelled: bool,
    /// 光标屏幕坐标；用于把胶囊贴靠在光标旁并限制在显示器安全区内。
    pub cursor: Option<POINT>,
    pub opacity: f32,
}

pub fn render_hud_offscreen(spec: &HudSpec<'_>, unit: f32) -> Result<Pixmap> {
    render_hud_offscreen_with_progress(spec, None, unit)
}

pub fn render_hud_offscreen_with_progress(
    spec: &HudSpec<'_>,
    progress: Option<f32>,
    unit: f32,
) -> Result<Pixmap> {
    let font = FontFile::load_system()?;
    let face = font.face()?;
    render_hud_with_face(font.id(), &face, spec, progress, unit)
}

/// 使用 ab_glyph 真实字形推进宽度与字距测量单行文本像素宽度，彻底消除中文与数字估算截断。
pub(crate) fn measure_text(face: &FontRef<'_>, text: &str, px_size: f32) -> f32 {
    let font =
        face.as_scaled(px_size * face.height_unscaled() / face.units_per_em().unwrap_or(1000.));
    let mut width = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let id = font.glyph_id(ch);
        if let Some(p) = prev {
            width += font.kern(p, id);
        }
        width += font.h_advance(id);
        prev = Some(id);
    }
    width
}

pub(crate) fn hud_text_fits(spec: &HudSpec<'_>, progress: Option<f32>, unit: f32) -> Result<bool> {
    let font = FontFile::load_system()?;
    let face = font.face()?;
    let metrics = hud_layout_metrics(&face, spec, progress, unit);
    let title_w = measure_text(&face, spec.title, metrics.title_px);
    if title_w > metrics.title_max_w {
        return Ok(false);
    }
    if let Some(sub) = spec.subtitle {
        let sub_w = measure_text(&face, sub, metrics.sub_px);
        if sub_w > metrics.sub_max_w {
            return Ok(false);
        }
    }
    Ok(true)
}

struct HudLayoutMetrics {
    title_px: f32,
    sub_px: f32,
    pad: f32,
    pill_w: f32,
    pill_h: f32,
    title_max_w: f32,
    sub_max_w: f32,
}

fn hud_layout_metrics(
    face: &FontRef<'_>,
    spec: &HudSpec<'_>,
    progress: Option<f32>,
    unit: f32,
) -> HudLayoutMetrics {
    let title_px = spec.font_size.clamp(14.0, 40.0) * unit;
    let sub_px = (spec.font_size * 0.58).clamp(11.0, 20.0) * unit;
    let pad = 12.0 * unit;
    let two_line = spec.subtitle.is_some();
    let has_progress = !two_line && progress.is_some();
    let has_arrow = !two_line && !has_progress && spec.direction.is_some();
    let title_w = measure_text(face, spec.title, title_px);
    let sub_w = spec
        .subtitle
        .map_or(0.0, |sub| measure_text(face, sub, sub_px));
    let pill_h = if two_line {
        title_px + sub_px + 26.0 * unit
    } else if has_progress {
        title_px + 34.0 * unit
    } else {
        title_px + 22.0 * unit
    };
    let max_pill_w = 680.0 * unit;
    let (pill_w, title_max_w, sub_max_w) = if two_line {
        let content_w = title_w.max(sub_w);
        let w = (content_w + 40.0 * unit).clamp(160.0 * unit, max_pill_w);
        let avail = (w - 28.0 * unit).max(20.0 * unit);
        (w, avail, avail)
    } else if has_progress {
        let w = (title_w + 42.0 * unit).clamp(176.0 * unit, max_pill_w);
        let avail = (w - 34.0 * unit).max(20.0 * unit);
        (w, avail, 0.0)
    } else if has_arrow {
        // 左侧箭头 + 分隔线占用 49dp，右侧留白 18dp，额外预留 4dp 避免浮点取整触发省略号。
        let w = (title_w + 71.0 * unit).clamp(124.0 * unit, max_pill_w);
        let avail = (w - 67.0 * unit).max(20.0 * unit);
        (w, avail, 0.0)
    } else {
        let w = (title_w + 40.0 * unit).clamp(96.0 * unit, max_pill_w);
        let avail = (w - 34.0 * unit).max(20.0 * unit);
        (w, avail, 0.0)
    };
    HudLayoutMetrics {
        title_px,
        sub_px,
        pad,
        pill_w,
        pill_h,
        title_max_w,
        sub_max_w,
    }
}

fn draw_direction_arrow(
    pix: &mut Pixmap,
    center: (f32, f32),
    angle: f32,
    size: f32,
    color: Color,
    width: f32,
) {
    let (cx, cy) = center;
    let (ux, uy) = (angle.cos() * size, angle.sin() * size);
    let (px, py) = (-uy, ux);
    let tip = (cx + ux, cy + uy);
    let back_l = (cx - ux * 0.75 + px * 0.72, cy - uy * 0.75 + py * 0.72);
    let back_r = (cx - ux * 0.75 - px * 0.72, cy - uy * 0.75 - py * 0.72);
    let mut path = PathBuilder::new();
    path.move_to(back_l.0, back_l.1);
    path.line_to(tip.0, tip.1);
    path.line_to(back_r.0, back_r.1);
    if let Some(path) = path.finish() {
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color(color);
        pix.stroke_path(
            &path,
            &paint,
            &Stroke {
                width,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }
}

fn render_hud_with_face(
    font_id: u64,
    face: &FontRef<'_>,
    spec: &HudSpec<'_>,
    progress: Option<f32>,
    unit: f32,
) -> Result<Pixmap> {
    let metrics = hud_layout_metrics(face, spec, progress, unit);
    let title_px = metrics.title_px;
    let sub_px = metrics.sub_px;
    let pad = metrics.pad;
    let pill_w = metrics.pill_w;
    let pill_h = metrics.pill_h;
    let palette = overlay_palette();
    let radius = (palette.overlay_radius * unit).min(pill_h / 2.0);
    let w = (pill_w + pad * 2.0).ceil() as u32;
    let h = (pill_h + pad * 2.0).ceil() as u32;
    let mut pix = Pixmap::new(w, h).context("手势提示画布")?;
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    if let Some(shadow) = rounded_rect(pad, pad + 3.0 * unit, pill_w, pill_h, radius) {
        paint.set_color_rgba8(0, 0, 0, 95);
        pix.fill_path(
            &shadow,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    if let Some(bg) = rounded_rect(pad, pad, pill_w, pill_h, radius) {
        let background = if spec.cancelled {
            palette.surface_3
        } else if spec.matched {
            palette.surface_2
        } else {
            palette.surface_1
        };
        paint.set_color(palette_color(
            background,
            if spec.matched { 236 } else { 228 },
        ));
        pix.fill_path(&bg, &paint, FillRule::Winding, Transform::identity(), None);
        if spec.cancelled {
            paint.set_color_rgba8(148, 163, 184, 170);
            pix.stroke_path(
                &bg,
                &paint,
                &Stroke {
                    width: 1.4 * unit,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        } else if spec.matched {
            let c = spec.accent.to_color_u8();
            // 命中规则时主题色描边高亮锁定，外圈加一层柔和光晕。
            paint.set_color_rgba8(c.red(), c.green(), c.blue(), 55);
            pix.stroke_path(
                &bg,
                &paint,
                &Stroke {
                    width: 5.0 * unit,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
            paint.set_color_rgba8(c.red(), c.green(), c.blue(), 235);
            pix.stroke_path(
                &bg,
                &paint,
                &Stroke {
                    width: 2.0 * unit,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        } else {
            paint.set_color(palette_color(palette.border, 210));
            pix.stroke_path(
                &bg,
                &paint,
                &Stroke {
                    width: 1.4 * unit,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
        let [r, g, b, a] = palette.card_highlight;
        if a > 0 {
            paint.set_color_rgba8(r, g, b, a);
            pix.stroke_path(
                &bg,
                &paint,
                &Stroke {
                    width: 0.8 * unit,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
    }
    let cx = w as f32 / 2.0;
    let text_color = palette_color(
        if spec.cancelled || spec.matched {
            palette.fg
        } else {
            palette.muted
        },
        255,
    );
    if let Some(sub) = spec.subtitle {
        draw_centered_text_cached(
            font_id,
            face,
            &mut pix,
            spec.title,
            (cx, pad + pill_h * 0.36),
            (title_px, metrics.title_max_w),
            text_color,
        );
        let sub_color = if spec.cancelled {
            palette_color(palette.muted, 255)
        } else if spec.matched {
            spec.accent
        } else {
            palette_color(palette.muted, 255)
        };
        draw_centered_text_cached(
            font_id,
            face,
            &mut pix,
            sub,
            (cx, pad + pill_h * 0.75),
            (sub_px, metrics.sub_max_w),
            sub_color,
        );
    } else if let Some(frac) = progress {
        let frac = frac.clamp(0.0, 1.0);
        draw_centered_text_cached(
            font_id,
            face,
            &mut pix,
            spec.title,
            (cx, pad + 11.0 * unit + title_px * 0.45),
            (title_px, metrics.title_max_w),
            text_color,
        );
        let bar_pad_x = 18.0 * unit;
        let bar_w = (pill_w - bar_pad_x * 2.0).max(24.0 * unit);
        let bar_h = (5.0 * unit).max(3.0);
        let bar_x = pad + bar_pad_x;
        let bar_y = pad + pill_h - 11.0 * unit - bar_h;
        if let Some(track) = rounded_rect(bar_x, bar_y, bar_w, bar_h, bar_h / 2.0) {
            let [r, g, b, a] = palette.card_highlight;
            paint.set_color_rgba8(r, g, b, if a == 0 { 42 } else { a });
            pix.fill_path(
                &track,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        let fill_w = (bar_w * frac).min(bar_w);
        if fill_w >= 1.0
            && let Some(fill) = rounded_rect(bar_x, bar_y, fill_w.max(bar_h), bar_h, bar_h / 2.0)
        {
            if spec.matched {
                paint.set_color(spec.accent);
            } else {
                paint.set_color_rgba8(148, 163, 184, 190);
            }
            pix.fill_path(
                &fill,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    } else {
        let cy = pad + pill_h / 2.0;
        let mut text_start = pad + 17.0 * unit;
        if let Some(angle) = spec.direction {
            let ac = spec.accent.to_color_u8();
            let arrow_color = if spec.cancelled {
                Color::from_rgba8(148, 163, 184, 255)
            } else if spec.matched {
                spec.accent
            } else {
                Color::from_rgba8(148, 163, 184, 255)
            };
            draw_direction_arrow(
                &mut pix,
                (pad + 24.0 * unit, cy),
                angle,
                6.4 * unit,
                arrow_color,
                2.1 * unit,
            );
            let divider_x = pad + 39.0 * unit;
            let mut divider = PathBuilder::new();
            divider.move_to(divider_x, cy - 8.0 * unit);
            divider.line_to(divider_x, cy + 8.0 * unit);
            if let Some(d) = divider.finish() {
                let mut dp = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                if spec.cancelled {
                    dp.set_color_rgba8(148, 163, 184, 110);
                } else if spec.matched {
                    dp.set_color_rgba8(ac.red(), ac.green(), ac.blue(), 130);
                } else {
                    dp.set_color_rgba8(148, 163, 184, 95);
                }
                pix.stroke_path(
                    &d,
                    &dp,
                    &Stroke {
                        width: 1.0 * unit,
                        ..Default::default()
                    },
                    Transform::identity(),
                    None,
                );
            }
            text_start = divider_x + 10.0 * unit;
        }
        let text_end = pad + pill_w - 17.0 * unit;
        let text_cx = (text_start + text_end) / 2.0;
        draw_centered_text_cached(
            font_id,
            face,
            &mut pix,
            spec.title,
            (text_cx, cy),
            (title_px, (text_end - text_start).max(20.0 * unit)),
            text_color,
        );
    }
    Ok(pix)
}

pub struct GestureOverlay {
    trace: Overlay,
    hud: HudOverlay,
    trace_pixmap: RefCell<Option<Pixmap>>,
}

impl GestureOverlay {
    pub fn new() -> Result<Self> {
        Ok(Self {
            trace: Overlay::new_reusable(true, 128)?,
            hud: HudOverlay::new()?,
            trace_pixmap: RefCell::new(None),
        })
    }

    pub fn hide(&self) {
        self.trace.hide();
        self.hud.window.hide();
        self.trace_pixmap.borrow_mut().take();
    }

    pub fn hide_trace(&self) {
        self.trace.hide();
        self.trace_pixmap.borrow_mut().take();
    }

    pub fn draw_trace(
        &self,
        points: &[POINT],
        color: Color,
        stroke_width_dp: f32,
        arrow: bool,
        dpi: u32,
    ) -> Result<()> {
        if points.len() < 2 {
            return Ok(());
        }
        let unit = (dpi as f32 / 96.0).max(1.0);
        let stroke_px = (stroke_width_dp * unit).clamp(1.0, 24.0);
        let pad = (stroke_px * 4.5 + 16.0 * unit).ceil() as i32;
        let min_x = points.iter().map(|p| p.x).min().unwrap() - pad;
        let max_x = points.iter().map(|p| p.x).max().unwrap() + pad;
        let min_y = points.iter().map(|p| p.y).min().unwrap() - pad;
        let max_y = points.iter().map(|p| p.y).max().unwrap() + pad;
        let w = (max_x - min_x).clamp(8, 16384) as u32;
        let h = (max_y - min_y).clamp(8, 16384) as u32;
        let local: Vec<[f32; 2]> = points
            .iter()
            .map(|p| [(p.x - min_x) as f32, (p.y - min_y) as f32])
            .collect();
        let mut trace_pixmap = self.trace_pixmap.borrow_mut();
        let needs_buffer = trace_pixmap
            .as_ref()
            .is_none_or(|pix| pix.width() < w || pix.height() < h);
        if needs_buffer {
            let capacity = |value: u32| value.div_ceil(128).saturating_mul(128).min(16384);
            *trace_pixmap = Pixmap::new(capacity(w), capacity(h));
        }
        if let Some(pix) = &mut *trace_pixmap {
            pix.fill(Color::TRANSPARENT);
            paint_trace_styled(pix, &local, color, stroke_px, arrow);
            self.trace.upload_region(pix, w, h)?;
            self.trace.present(min_x, min_y, 255)?;
        }
        Ok(())
    }

    pub fn draw_hud(&mut self, monitor: RECT, dpi: u32, spec: &HudSpec<'_>) -> Result<()> {
        self.hud.draw(monitor, dpi, spec)
    }
}

pub(crate) struct HudOverlay {
    window: Overlay,
    font: Option<FontFile>,
}

impl HudOverlay {
    pub(crate) fn new() -> Result<Self> {
        Ok(Self {
            window: Overlay::new(true)?,
            font: None,
        })
    }

    pub(crate) fn draw(&mut self, monitor: RECT, dpi: u32, spec: &HudSpec<'_>) -> Result<()> {
        self.draw_with_progress(monitor, dpi, spec, None)
    }

    pub(crate) fn draw_with_progress(
        &mut self,
        monitor: RECT,
        dpi: u32,
        spec: &HudSpec<'_>,
        progress: Option<f32>,
    ) -> Result<()> {
        if self.font.is_none() {
            self.font = Some(FontFile::load_system()?);
        }
        let face = self.font.as_ref().unwrap().face()?;
        let unit = hud_scale(monitor, dpi)?;
        let pix = render_hud_with_face(
            self.font.as_ref().unwrap().id(),
            &face,
            spec,
            progress,
            unit,
        )?;
        let pos = match spec.cursor {
            Some(cursor) => hud_origin_near(
                monitor,
                pix.width() as i32,
                pix.height() as i32,
                unit,
                cursor,
            ),
            None => hud_origin(monitor, pix.width() as i32, pix.height() as i32, unit),
        };
        let alpha = (spec.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.window.show(&pix, pos.x, pos.y, alpha)
    }
}

fn hud_scale(monitor: RECT, dpi: u32) -> Result<f32> {
    let width = monitor.right.saturating_sub(monitor.left);
    let height = monitor.bottom.saturating_sub(monitor.top);
    ensure!(width > 0 && height > 0, "提示窗的目标显示区域无效");
    // The widest two-line HUD is 440 × 86 logical pixels plus 12 pixels of padding per side.
    Ok((dpi as f32 / 96.0)
        .max(1.0)
        .min(width as f32 / 464.0)
        .min(height as f32 / 110.0))
}

fn hud_origin(monitor: RECT, width: i32, height: i32, unit: f32) -> POINT {
    let free_x = monitor
        .right
        .saturating_sub(monitor.left)
        .saturating_sub(width)
        .max(0);
    let free_y = monitor
        .bottom
        .saturating_sub(monitor.top)
        .saturating_sub(height)
        .max(0);
    let y = free_y - (140.0 * unit).round() as i32;
    let margin = 24.min(free_y / 2);
    POINT {
        x: monitor.left + free_x / 2,
        y: monitor.top + y.clamp(margin, free_y - margin),
    }
}

fn hud_origin_near(monitor: RECT, width: i32, height: i32, unit: f32, cursor: POINT) -> POINT {
    let margin = (8.0 * unit).round() as i32;
    let dx = (18.0 * unit).round() as i32;
    let dy = (22.0 * unit).round() as i32;
    let free_x = monitor
        .right
        .saturating_sub(monitor.left)
        .saturating_sub(width)
        .max(0);
    let free_y = monitor
        .bottom
        .saturating_sub(monitor.top)
        .saturating_sub(height)
        .max(0);
    let mut x = cursor.x + dx;
    if x + width > monitor.right - margin {
        x = cursor.x - dx - width;
    }
    let mut y = cursor.y + dy;
    if y + height > monitor.bottom - margin {
        y = cursor.y - dy - height;
    }
    let min_x = margin.min(free_x);
    let min_y = margin.min(free_y);
    POINT {
        x: monitor.left + (x - monitor.left).clamp(min_x, (free_x - min_x).max(min_x)),
        y: monitor.top + (y - monitor.top).clamp(min_y, (free_y - min_y).max(min_y)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_positions_on_a_negative_coordinate_high_dpi_screen() -> Result<()> {
        let monitor = RECT {
            left: -1920,
            top: -1080,
            right: 0,
            bottom: 0,
        };
        let unit = hud_scale(monitor, 192)?;
        assert_eq!(unit, 2.0);
        let bottom = hud_origin(monitor, 520, 140, unit);
        assert_eq!(bottom, POINT { x: -1220, y: -420 });
        Ok(())
    }

    #[test]
    fn hud_fits_a_small_scaled_screen_with_no_margin() -> Result<()> {
        let monitor = RECT {
            left: 900,
            top: -110,
            right: 1364,
            bottom: 0,
        };
        let unit = hud_scale(monitor, 384)?;
        assert_eq!(unit, 1.0);
        let pos = hud_origin(monitor, 464, 110, unit);
        assert_eq!(pos, POINT { x: 900, y: -110 });
        assert!(hud_scale(RECT::default(), 96).is_err());
        Ok(())
    }

    #[test]
    fn cursor_hud_clamps_inside_negative_and_tiny_monitors() {
        let monitor = RECT {
            left: -1920,
            top: -1080,
            right: 0,
            bottom: 0,
        };
        let near = hud_origin_near(monitor, 240, 70, 1.5, POINT { x: -4, y: -4 });
        assert!(near.x >= monitor.left + 12 && near.x + 240 <= monitor.right - 12);
        assert!(near.y >= monitor.top + 12 && near.y + 70 <= monitor.bottom - 12);
        let tiny = RECT {
            left: 900,
            top: -110,
            right: 1364,
            bottom: 0,
        };
        let pos = hud_origin_near(tiny, 464, 110, 1.0, POINT { x: 1000, y: -40 });
        assert_eq!(pos, POINT { x: 900, y: -110 });
    }

    #[test]
    fn semantic_hud_renders_single_line_capsule() -> Result<()> {
        let spec = HudSpec {
            title: "关闭标签",
            subtitle: None,
            accent: Color::from_rgba8(59, 130, 246, 255),
            matched: true,
            font_size: 22.,
            direction: Some(-1.2),
            cancelled: false,
            cursor: None,
            opacity: 1.0,
        };
        let pix = render_hud_offscreen(&spec, 1.5)?;
        assert!(pix.width() < 800 && pix.height() < 160);
        assert!(pix.pixels().iter().any(|pixel| pixel.alpha() > 200));
        Ok(())
    }

    #[test]
    fn volume_and_long_chinese_huds_never_truncate() -> Result<()> {
        for (title, progress) in [
            ("音量 100%", Some(1.0)),
            ("已静音 100%", Some(1.0)),
            ("应用音量 88%", Some(0.88)),
            ("亮度 100%", Some(1.0)),
            ("在文件资源管理器中定位当前运行程序", None),
        ] {
            let spec = HudSpec {
                title,
                subtitle: None,
                accent: Color::from_rgba8(24, 184, 155, 255),
                matched: true,
                font_size: 21.,
                direction: progress.is_none().then_some(0.0),
                cancelled: false,
                cursor: None,
                opacity: 1.0,
            };
            assert!(
                hud_text_fits(&spec, progress, 1.5)?,
                "HUD text unexpectedly truncated: {title}"
            );
            let pix = render_hud_offscreen_with_progress(&spec, progress, 1.5)?;
            assert!(pix.pixels().iter().any(|p| p.alpha() > 200));
        }
        Ok(())
    }
}
