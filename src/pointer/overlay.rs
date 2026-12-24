use super::cursor_capture::Image;
use crate::{config::Style, pointer::detector::PointerEffect, radial::overlay::Overlay};
use anyhow::{Context, Result};
use tiny_skia::*;
use windows::Win32::Foundation::{POINT, RECT};

pub(crate) struct SpotlightBuffer {
    pixmap: Pixmap,
    fade_bits: u32,
    soft_edge: Option<Rect>,
}

impl SpotlightBuffer {
    fn new(width: u32, height: u32, fade: f32) -> Result<Self> {
        Ok(Self {
            pixmap: Pixmap::new(width, height).context("聚光灯画布")?,
            fade_bits: fade.to_bits(),
            soft_edge: None,
        })
    }

    pub(crate) fn alpha_at(&self, x: u32, y: u32) -> Option<u8> {
        if x >= self.pixmap.width() || y >= self.pixmap.height() {
            return None;
        }
        Some(self.pixmap.data()[(y * self.pixmap.width() + x) as usize * 4 + 3])
    }
}

pub(crate) fn halo_radius(scale: f32) -> f32 {
    18. + 6. * scale
}

pub(crate) fn spotlight_radius(scale: f32) -> f32 {
    56. + 16. * scale
}

fn alpha(base: u8, fade: f32) -> u8 {
    (base as f32 * fade.clamp(0.0, 1.0)).round() as u8
}

#[cfg(feature = "settings-ui")]
#[allow(clippy::too_many_arguments)]
pub fn draw(
    window: &Overlay,
    image: &Image,
    pos: POINT,
    scale: f32,
    dpi: u32,
    style: Style,
    halo_accent: [u8; 4],
    effect: PointerEffect,
    monitor: RECT,
) -> Result<()> {
    let mut temp = None;
    draw_buffered(
        window,
        image,
        pos,
        scale,
        dpi,
        style,
        halo_accent,
        effect,
        monitor,
        &mut temp,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_buffered(
    window: &Overlay,
    image: &Image,
    pos: POINT,
    scale: f32,
    dpi: u32,
    style: Style,
    halo_accent: [u8; 4],
    effect: PointerEffect,
    monitor: RECT,
    spotlight_buf: &mut Option<SpotlightBuffer>,
) -> Result<()> {
    let unit = (dpi as f32 / 96.).max(1.);
    if style == Style::Spotlight {
        return draw_spotlight(
            window,
            image,
            pos,
            scale,
            unit,
            halo_accent,
            effect,
            monitor,
            spotlight_buf,
        );
    }
    *spotlight_buf = None;
    let magnify = matches!(style, Style::MagnifyCursor | Style::MagnifyWithHalo);
    let halo = matches!(style, Style::HaloRing | Style::MagnifyWithHalo);
    let pad = if halo { (84. * unit).ceil() as i32 } else { 2 };
    let x = (image.x * scale).round() as i32 + pad;
    let y = (image.y * scale).round() as i32 + pad;
    let w = (image.pix.width() as f32 * scale).ceil() as u32 + 2 * pad as u32;
    let h = (image.pix.height() as f32 * scale).ceil() as u32 + 2 * pad as u32;
    let mut pix = Pixmap::new(w, h).context("指针画布")?;
    let fade = effect.fade.clamp(0.0, 1.0);
    let (cx, cy) = (x as f32, y as f32);
    if halo {
        let r = unit * halo_radius(scale);
        let circle = PathBuilder::from_circle(cx, cy, r).unwrap();
        let outer = PathBuilder::from_circle(cx, cy, r + 7.5 * unit).unwrap();
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        let ring_strength = if style == Style::HaloRing { 1.0 } else { 0.58 };
        paint.set_color_rgba8(
            halo_accent[0],
            halo_accent[1],
            halo_accent[2],
            alpha((72.0 * ring_strength) as u8, fade),
        );
        pix.stroke_path(
            &outer,
            &paint,
            &Stroke {
                width: 2.0 * unit,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
        for (width, color) in [
            (6.5, [10, 12, 16, 130]),
            (4.5, [248, 250, 252, 225]),
            (2.8, halo_accent),
        ] {
            paint.set_color_rgba8(
                color[0],
                color[1],
                color[2],
                alpha((color[3] as f32 * ring_strength) as u8, fade),
            );
            pix.stroke_path(
                &circle,
                &paint,
                &Stroke {
                    width: width * unit,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
        // 雷达扩散波纹：两圈错相循环扩散，随系统动画关闭时直接省略。
        if effect.ripple > 0.0 {
            for k in 0..2 {
                let phase = (effect.ripple * 1.8 + k as f32 * 0.5).fract();
                if !(0.02..0.98).contains(&phase) {
                    continue;
                }
                let rr = r + 9.0 * unit + phase * 34.0 * unit;
                if let Some(ring) = PathBuilder::from_circle(cx, cy, rr) {
                    let a = ((1.0 - phase).powf(1.6) * 105.0 * fade).round() as u8;
                    paint.set_color_rgba8(halo_accent[0], halo_accent[1], halo_accent[2], a);
                    pix.stroke_path(
                        &ring,
                        &paint,
                        &Stroke {
                            width: (1.9 - phase * 0.7) * unit,
                            ..Default::default()
                        },
                        Transform::identity(),
                        None,
                    );
                }
            }
        }
    }
    if magnify {
        pix.draw_pixmap(
            0,
            0,
            image.pix.as_ref(),
            &PixmapPaint {
                quality: FilterQuality::Bicubic,
                ..Default::default()
            },
            Transform::from_scale(scale, scale).post_translate(pad as f32, pad as f32),
            None,
        );
    }
    window.show(&pix, pos.x - x, pos.y - y, 255)
}

#[allow(clippy::too_many_arguments)]
fn draw_spotlight(
    window: &Overlay,
    image: &Image,
    pos: POINT,
    scale: f32,
    unit: f32,
    halo_accent: [u8; 4],
    effect: PointerEffect,
    monitor: RECT,
    buf: &mut Option<SpotlightBuffer>,
) -> Result<()> {
    let w = monitor.right.saturating_sub(monitor.left);
    let h = monitor.bottom.saturating_sub(monitor.top);
    if w <= 0 || h <= 0 {
        return Ok(());
    }
    let (uw, uh) = (w as u32, h as u32);
    let fade = effect.fade.clamp(0.0, 1.0);
    let reset = buf.as_ref().is_none_or(|buffer| {
        buffer.pixmap.width() != uw
            || buffer.pixmap.height() != uh
            || buffer.fade_bits != fade.to_bits()
    });
    if reset {
        *buf = Some(SpotlightBuffer::new(uw, uh, fade)?);
    }
    let buffer = buf.as_mut().unwrap();
    let cx = (pos.x - monitor.left) as f32;
    let cy = (pos.y - monitor.top) as f32;
    let inner = spotlight_radius(scale) * unit;
    let dim = |a: f32| Color::from_rgba8(4, 7, 14, (a * fade).round().clamp(0.0, 255.0) as u8);
    if reset {
        buffer.pixmap.fill(dim(208.0));
    } else if let Some(previous) = buffer.soft_edge.take() {
        let mut paint = Paint {
            anti_alias: false,
            blend_mode: BlendMode::Source,
            ..Default::default()
        };
        paint.set_color(dim(208.0));
        buffer
            .pixmap
            .fill_rect(previous, &paint, Transform::identity(), None);
    }
    let outer = inner * 1.9;
    let left = (cx - outer).floor().clamp(0.0, uw as f32);
    let top = (cy - outer).floor().clamp(0.0, uh as f32);
    let right = (cx + outer).ceil().clamp(0.0, uw as f32);
    let bottom = (cy + outer).ceil().clamp(0.0, uh as f32);
    let Some(soft_edge_rect) = Rect::from_xywh(left, top, right - left, bottom - top) else {
        return Ok(());
    };
    let stops = vec![
        GradientStop::new(0.0, Color::TRANSPARENT),
        GradientStop::new((inner / outer).clamp(0.02, 0.85), Color::TRANSPARENT),
        GradientStop::new(
            ((inner * 1.35) / outer).clamp(0.1, 0.95),
            Color::from_rgba8(4, 7, 14, spotlight_alpha(inner * 1.35, inner, outer, fade)),
        ),
        GradientStop::new(1.0, dim(208.0)),
    ];
    if let Some(shader) = RadialGradient::new(
        Point::from_xy(cx, cy),
        Point::from_xy(cx, cy),
        outer,
        stops,
        SpreadMode::Pad,
        Transform::identity(),
    ) && let Some(soft_edge) = PathBuilder::from_circle(cx, cy, outer)
    {
        let mut paint = Paint {
            anti_alias: false,
            shader,
            blend_mode: BlendMode::Source,
            ..Default::default()
        };
        buffer.pixmap.fill_path(
            &soft_edge,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        // 光标周围的柔光边界与主题色细环。
        let ring_r = inner * 0.96;
        if let Some(ring) = PathBuilder::from_circle(cx, cy, ring_r) {
            paint = Paint {
                anti_alias: true,
                blend_mode: BlendMode::Source,
                ..Default::default()
            };
            paint.set_color_rgba8(
                halo_accent[0],
                halo_accent[1],
                halo_accent[2],
                alpha(150, fade),
            );
            buffer.pixmap.stroke_path(
                &ring,
                &paint,
                &Stroke {
                    width: 1.6 * unit,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
        buffer.soft_edge = Some(soft_edge_rect);
    } else {
        buffer.pixmap.data_mut().fill(0);
    }
    let ix = cx - image.x * scale;
    let iy = cy - image.y * scale;
    buffer.pixmap.draw_pixmap(
        0,
        0,
        image.pix.as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..Default::default()
        },
        Transform::from_scale(scale, scale).post_translate(ix, iy),
        None,
    );
    window.show(&buffer.pixmap, monitor.left, monitor.top, 255)
}

fn spotlight_alpha(distance: f32, inner: f32, outer: f32, fade: f32) -> u8 {
    let fade = fade.clamp(0.0, 1.0);
    let dim = (208.0 * fade).round() as u8;
    let midpoint_alpha = (150.0 * fade).round() as u8;
    let midpoint = (inner * 1.35).min(outer);
    if distance <= inner {
        return 0;
    }
    if distance <= midpoint {
        let t = ((distance - inner) / (midpoint - inner).max(f32::EPSILON)).clamp(0.0, 1.0);
        return (f32::from(midpoint_alpha) * t).round() as u8;
    }
    let t = ((distance - midpoint) / (outer - midpoint).max(f32::EPSILON)).clamp(0.0, 1.0);
    (f32::from(midpoint_alpha) + f32::from(dim.saturating_sub(midpoint_alpha)) * t)
        .round()
        .min(f32::from(dim)) as u8
}

#[cfg(test)]
mod tests {
    use super::spotlight_alpha;

    #[test]
    fn spotlight_gradient_is_clear_inside_and_bounded_outside() {
        let inner = 144.0;
        let outer = inner * 1.9;
        assert_eq!(spotlight_alpha(0.0, inner, outer, 1.0), 0);
        assert_eq!(spotlight_alpha(inner, inner, outer, 1.0), 0);
        for fade in [0.25_f32, 0.5, 0.75, 1.0] {
            let mut previous = 0;
            let dim = (208.0 * fade).round() as u8;
            for step in 0..=64 {
                let distance = outer * step as f32 / 64.0;
                let alpha = spotlight_alpha(distance, inner, outer, fade);
                assert!(alpha >= previous, "alpha fell at radius {distance}");
                assert!(alpha <= dim, "alpha exceeded dim at radius {distance}");
                previous = alpha;
            }
        }
    }
}
