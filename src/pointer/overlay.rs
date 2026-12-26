use super::cursor_capture::Image;
use crate::{
    config::Style,
    pointer::detector::PointerEffect,
    radial::overlay::{Overlay, copy_rgba_to_bgra},
};
use anyhow::{Context, Result};
use std::time::{Duration, Instant};
use tiny_skia::*;
use windows::Win32::Foundation::{POINT, RECT, SIZE};

pub(crate) struct SpotlightBuffer {
    cursor: Pixmap,
    monitor: RECT,
    fade_bits: u32,
    previous: Option<RECT>,
    pub(crate) convert: Duration,
    pub(crate) draw: Duration,
    pub(crate) present: Duration,
}

impl SpotlightBuffer {
    fn new(cursor: &Pixmap) -> Result<Self> {
        Ok(Self {
            cursor: Pixmap::new(cursor.width(), cursor.height()).context("聚光灯光标画布")?,
            monitor: RECT::default(),
            fade_bits: 0,
            previous: None,
            convert: Duration::ZERO,
            draw: Duration::ZERO,
            present: Duration::ZERO,
        })
    }

    pub(crate) fn converted_pixels(&self) -> usize {
        self.cursor.data().len() / 4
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
    let size = SIZE {
        cx: monitor.right.saturating_sub(monitor.left),
        cy: monitor.bottom.saturating_sub(monitor.top),
    };
    if size.cx <= 0 || size.cy <= 0 {
        return Ok(());
    }
    let started = Instant::now();
    let mut buffer = match buf.take() {
        Some(previous)
            if previous.cursor.width() == image.pix.width()
                && previous.cursor.height() == image.pix.height() =>
        {
            previous
        }
        _ => SpotlightBuffer::new(&image.pix)?,
    };
    copy_rgba_to_bgra(buffer.cursor.data_mut(), image.pix.data());
    buffer.convert = started.elapsed();
    let drawing = Instant::now();
    let center = Point::from_xy((pos.x - monitor.left) as f32, (pos.y - monitor.top) as f32);
    let mut accent = halo_accent;
    accent.swap(0, 2);
    let frame = SpotlightFrame {
        center,
        origin: Point::from_xy(center.x - image.x * scale, center.y - image.y * scale),
        scale,
        unit,
        fade: effect.fade.clamp(0.0, 1.0),
        accent,
        shade: [14, 7, 4],
    };
    let dirty = window.paint_bgra(size, |target, reset| {
        let previous =
            if reset || buffer.monitor != monitor || buffer.fade_bits != frame.fade.to_bits() {
                None
            } else {
                buffer.previous
            };
        let current = frame.paint(target, &buffer.cursor, previous)?;
        buffer.previous = Some(current);
        Ok(previous.map(|rect| combined_bounds(rect, current)))
    })?;
    buffer.draw = drawing.elapsed();
    let presenting = Instant::now();
    window.present_region(monitor.left, monitor.top, 255, dirty)?;
    buffer.present = presenting.elapsed();
    buffer.fade_bits = frame.fade.to_bits();
    buffer.monitor = monitor;
    *buf = Some(buffer);
    Ok(())
}

#[derive(Clone, Copy)]
struct SpotlightFrame {
    center: Point,
    origin: Point,
    scale: f32,
    unit: f32,
    fade: f32,
    accent: [u8; 4],
    shade: [u8; 3],
}

impl SpotlightFrame {
    fn bounds(&self, cursor: &Pixmap, width: u32, height: u32) -> RECT {
        let outer = spotlight_radius(self.scale) * self.unit * 1.9;
        let right = self.origin.x + cursor.width() as f32 * self.scale;
        let bottom = self.origin.y + cursor.height() as f32 * self.scale;
        let horizontal = |coordinate: f32| coordinate.clamp(0.0, width as f32) as i32;
        let vertical = |coordinate: f32| coordinate.clamp(0.0, height as f32) as i32;
        RECT {
            left: horizontal((self.center.x - outer).min(self.origin.x).floor() - 2.),
            top: vertical((self.center.y - outer).min(self.origin.y).floor() - 2.),
            right: horizontal((self.center.x + outer).max(right).ceil() + 2.),
            bottom: vertical((self.center.y + outer).max(bottom).ceil() + 2.),
        }
    }

    fn paint(
        &self,
        mut target: PixmapMut<'_>,
        cursor: &Pixmap,
        previous: Option<RECT>,
    ) -> Result<RECT> {
        let (cx, cy) = (self.center.x, self.center.y);
        let (scale, unit, fade) = (self.scale, self.unit, self.fade);
        let halo_accent = self.accent;
        let inner = spotlight_radius(scale) * unit;
        let outer = inner * 1.9;
        let [red, green, blue] = self.shade;
        let dim = Color::from_rgba8(red, green, blue, alpha(208, fade));
        let current = self.bounds(cursor, target.width(), target.height());
        if let Some(previous) = previous {
            let width = target.width() as usize;
            let pixels = target.pixels_mut();
            let color = dim.premultiply().to_color_u8();
            for row in previous.top as usize..previous.bottom as usize {
                let offset = row * width;
                pixels[offset + previous.left as usize..offset + previous.right as usize]
                    .fill(color);
            }
        } else {
            target.fill(dim);
        }
        let stops = vec![
            GradientStop::new(0.0, Color::TRANSPARENT),
            GradientStop::new((inner / outer).clamp(0.02, 0.85), Color::TRANSPARENT),
            GradientStop::new(
                ((inner * 1.35) / outer).clamp(0.1, 0.95),
                Color::from_rgba8(
                    red,
                    green,
                    blue,
                    spotlight_alpha(inner * 1.35, inner, outer, fade),
                ),
            ),
            GradientStop::new(1.0, dim),
        ];
        let shader = RadialGradient::new(
            self.center,
            self.center,
            outer,
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        )
        .context("聚光灯渐变")?;
        let soft_edge = PathBuilder::from_circle(cx, cy, outer).context("聚光灯光圈")?;
        let paint = Paint {
            anti_alias: false,
            shader,
            blend_mode: BlendMode::Source,
            ..Default::default()
        };
        target.fill_path(
            &soft_edge,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        let ring = PathBuilder::from_circle(cx, cy, inner * 0.96).context("聚光灯指示环")?;
        let mut stroke = Paint {
            anti_alias: true,
            blend_mode: BlendMode::Source,
            ..Default::default()
        };
        stroke.set_color_rgba8(
            halo_accent[0],
            halo_accent[1],
            halo_accent[2],
            alpha(150, fade),
        );
        target.stroke_path(
            &ring,
            &stroke,
            &Stroke {
                width: 1.6 * unit,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
        target.draw_pixmap(
            0,
            0,
            cursor.as_ref(),
            &PixmapPaint {
                quality: FilterQuality::Bicubic,
                ..Default::default()
            },
            Transform::from_scale(scale, scale).post_translate(self.origin.x, self.origin.y),
            None,
        );
        Ok(current)
    }
}

fn combined_bounds(previous: RECT, next: RECT) -> RECT {
    RECT {
        left: previous.left.min(next.left),
        top: previous.top.min(next.top),
        right: previous.right.max(next.right),
        bottom: previous.bottom.max(next.bottom),
    }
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
    use super::*;
    use windows::Win32::Foundation::HWND;

    #[test]
    fn spotlight_dirty_frames_equal_full_rgba_with_large_cursors() -> Result<()> {
        let mut cursor = Pixmap::new(162, 92).unwrap();
        cursor.fill(Color::from_rgba8(227, 80, 20, 176));
        let mut bgra = cursor.clone();
        copy_rgba_to_bgra(bgra.data_mut(), cursor.data());
        let mut reference = Pixmap::new(921, 614).unwrap();
        let mut direct = reference.clone();
        let mut displayed = vec![0; reference.data().len()];
        let mut previous = None;
        let mut last_fade = 0.0;
        for (column, row, unit, scale, fade) in [
            (1., 1., 1., 2., 1.),
            (695., 477., 1., 1., 1.),
            (300., 164., 1.25, 1.2, 1.),
            (320., 182., 1.5, 1.5, 1.),
            (920., 613., 2., 1.5, 1.),
            (541., 301., 1., 2., 0.5),
            (132., 95., 1., 2.5, 0.5),
            (700., 234., 2., 1., 0.0),
        ] {
            let frame = SpotlightFrame {
                center: Point::from_xy(column, row),
                origin: Point::from_xy(column - 3. * scale, row - 9. * scale),
                unit,
                scale,
                fade,
                accent: [27, 98, 247, 255],
                shade: [4, 7, 14],
            };
            frame.paint(reference.as_mut(), &cursor, None)?;
            let mut native = frame;
            native.shade.swap(0, 2);
            native.accent.swap(0, 2);
            if last_fade != fade {
                previous = None;
            }
            let current = native.paint(direct.as_mut(), &bgra, previous)?;
            let dirty = previous.map_or(
                RECT {
                    left: 0,
                    top: 0,
                    right: 921,
                    bottom: 614,
                },
                |last| combined_bounds(last, current),
            );
            for scan in dirty.top..dirty.bottom {
                let start = ((scan * 921 + dirty.left) * 4) as usize;
                let end = ((scan * 921 + dirty.right) * 4) as usize;
                displayed[start..end].copy_from_slice(&direct.data()[start..end]);
            }
            let mismatch = displayed
                .as_chunks::<4>()
                .0
                .iter()
                .zip(reference.data().as_chunks::<4>().0)
                .position(|(actual, expected)| {
                    *actual != [expected[2], expected[1], expected[0], expected[3]]
                });
            assert_eq!(
                mismatch, None,
                "cursor=({column},{row}) scale={scale} fade={fade}"
            );
            previous = Some(current);
            last_fade = fade;
        }
        Ok(())
    }

    #[test]
    fn direct_dib_resets_after_release_resize_or_standard_upload() -> Result<()> {
        let overlay = Overlay::with_hwnd(HWND::default());
        let size = SIZE { cx: 213, cy: 121 };
        let paint = |size| {
            overlay.paint_bgra(size, |mut canvas, reset| {
                canvas.fill(Color::from_rgba8(5, 9, 56, 121));
                Ok(reset)
            })
        };
        assert!(paint(size)?);
        assert_eq!(overlay.allocated_bytes(), 213 * 121 * 4);
        assert_eq!(overlay.alpha_at(212, 120), Some(121));
        assert_eq!(overlay.alpha_at(213, 120), None);
        assert!(!paint(size)?);
        overlay.release_buffer();
        assert!(paint(size)?);
        overlay.upload(&Pixmap::new(213, 121).unwrap())?;
        assert!(paint(size)?);
        assert!(paint(SIZE { cx: 100, cy: 102 })?);
        assert_eq!(overlay.allocated_bytes(), 100 * 102 * 4);
        let result = overlay.paint_bgra(size, |_, _| Err::<(), _>(anyhow::anyhow!("draw failed")));
        assert!(result.is_err());
        assert!(paint(size)?);
        Ok(())
    }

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
