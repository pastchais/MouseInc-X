use super::{EchoConfig, EchoPosition, EchoStyle, input::Mouse};
use crate::{
    gesture::overlay::{FontFile, draw_centered_text_cached, rounded_rect},
    modules::context,
    presentation::shortcuts::{Chord, modifier_labels},
    theme::{BrandPalette, hex_rgb},
};
use ab_glyph::FontRef;
use anyhow::{Context, Result};
use std::{
    borrow::Cow,
    time::{Duration, Instant},
};
use tiny_skia::*;
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
};

pub(super) const REBOUND: Duration = Duration::from_millis(95);
pub(super) const RIPPLE: Duration = Duration::from_millis(250);

pub(super) struct Frame {
    pub pixels: Pixmap,
    pub origin: POINT,
}

pub(super) struct Canvas {
    work: RECT,
    unit: f32,
    palette: BrandPalette,
    style: EchoStyle,
}

impl Canvas {
    pub fn new(point: POINT, options: &EchoConfig, palette: BrandPalette) -> Result<Self> {
        let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
        let work = context::monitor_info(monitor)?.rcWork;
        let (_, dpi) = context::screen(point)?;
        Self::for_area(work, dpi as f32 / 96.0, options, palette)
    }

    pub fn for_area(
        work: RECT,
        scale: f32,
        options: &EchoConfig,
        mut palette: BrandPalette,
    ) -> Result<Self> {
        let unit = (scale * f32::from(options.size) / 100.0).clamp(0.35, 6.0);
        if let Some(accent) = options.accent_rgb()? {
            palette.accent = accent;
        }
        Ok(Self {
            work,
            unit,
            palette,
            style: options.style,
        })
    }

    fn canvas(&self, width: f32, height: f32) -> Result<(Pixmap, f32)> {
        let max_width = (self.work.right - self.work.left).max(1) as f32;
        let max_height = (self.work.bottom - self.work.top).max(1) as f32;
        let unit = self.unit.min(max_width / width).min(max_height / height);
        let pix = Pixmap::new((width * unit).ceil() as u32, (height * unit).ceil() as u32)
            .context("创建键鼠回显画布失败")?;
        Ok((pix, unit))
    }

    fn fixed(&self, pix: Pixmap, position: EchoPosition) -> Frame {
        let width = pix.width() as i32;
        let height = pix.height() as i32;
        let margin = (16.0 * self.unit).round() as i32;
        let free_x = (self.work.right - self.work.left - width).max(0);
        let free_y = (self.work.bottom - self.work.top - height).max(0);
        let x = match position {
            EchoPosition::TopCenter | EchoPosition::BottomCenter => self.work.left + free_x / 2,
            EchoPosition::BottomLeft => self.work.left + margin,
            EchoPosition::BottomRight => self.work.right - width - margin,
            EchoPosition::Free { x, .. } => self.work.left + free_x * i32::from(x) / 1000,
        };
        let y = match position {
            EchoPosition::TopCenter => self.work.top + margin,
            EchoPosition::Free { y, .. } => self.work.top + free_y * i32::from(y) / 1000,
            _ => self.work.bottom - height - margin,
        };
        Frame {
            origin: POINT {
                x: x.clamp(
                    self.work.left,
                    (self.work.right - width).max(self.work.left),
                ),
                y: y.clamp(
                    self.work.top,
                    (self.work.bottom - height).max(self.work.top),
                ),
            },
            pixels: pix,
        }
    }

    pub fn keys(
        &self,
        font: &FontFile,
        chord: Chord,
        position: EchoPosition,
        motion: bool,
        now: Instant,
    ) -> Result<Frame> {
        let face = font.face()?;
        let face = &face;
        let mut caps: Vec<Cap> = modifier_labels(chord.modifiers)
            .map(|(flag, text)| Cap {
                text: text.into(),
                pressed: chord.pressed & flag != 0,
                released: chord.modifier_up[flag.trailing_zeros() as usize],
            })
            .collect();
        caps.push(Cap {
            text: chord.label.text(),
            pressed: chord.key_up.is_none(),
            released: chord.key_up,
        });
        if chord.count > 1 {
            caps.push(Cap::label(format!("×{}", chord.count)));
        }

        let (minimum, gap, height) = match self.style {
            EchoStyle::Compact => (32.0, 3.0, 29.0),
            _ => (42.0, 6.0, 37.0),
        };
        let depth = match self.style {
            EchoStyle::Compact => 3.5,
            _ => 4.0,
        };
        let width = gap + caps.iter().map(|cap| cap.width(minimum) + gap).sum::<f32>();
        let (mut pix, unit) = self.canvas(width, height + 13.0)?;
        let mut x = gap;
        for cap in caps {
            let width = cap.width(minimum);
            // 下沉量略小于裙边厚度，避免键帽面完全穿透底座。
            let sink = cap.offset(now, motion).min(depth - 0.8);
            let bounds = [x, 4.0, width, height];
            let accent = cap.pressed.then_some(self.palette.accent);
            self.draw_cap(
                &mut pix,
                font.id(),
                face,
                &cap.text,
                bounds,
                unit,
                accent,
                sink,
                depth,
            );
            x += width + gap;
        }
        Ok(self.fixed(pix, position))
    }

    pub fn notice(
        &self,
        font: &FontFile,
        label: &str,
        success: bool,
        position: EchoPosition,
    ) -> Result<Frame> {
        let width = cap_width(label, 115.0).min(420.0) + 8.0;
        let (mut pix, unit) = self.canvas(width, 48.0)?;
        let face = font.face()?;
        let accent = if success {
            self.palette.accent
        } else {
            0xfb8077
        };
        self.draw_cap(
            &mut pix,
            font.id(),
            &face,
            label,
            [4.0, 4.0, width - 8.0, 40.0],
            unit,
            Some(accent),
            0.0,
            2.0,
        );
        Ok(self.fixed(pix, position))
    }

    pub fn mouse(
        &self,
        font: &FontFile,
        mouse: Mouse,
        motion: bool,
        now: Instant,
    ) -> Result<Frame> {
        let point = mouse.point;
        let label = modifier_labels(mouse.modifiers)
            .map(|(_, label)| label)
            .chain(std::iter::once(mouse.text()))
            .collect::<Vec<_>>()
            .join(" + ");
        let label = if mouse.count > 1 {
            format!("{label} ×{}", mouse.count)
        } else {
            label
        };
        let width = cap_width(&label, 34.0);
        let (mut pix, unit) = self.canvas(width + 65.0, 60.0)?;
        let left = point.x + pix.width() as i32 - (30.0 * unit).round() as i32 > self.work.right;
        let cursor_x = if left { width + 35.0 } else { 30.0 };
        let cursor_y = 30.0;
        let x = point.x - (cursor_x * unit).round() as i32;
        let y = point.y - (cursor_y * unit).round() as i32;
        let [r, g, b] = mouse.color();
        let accent = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        let elapsed = now.saturating_duration_since(mouse.first);
        if let Some(angle) = mouse.wheel_angle() {
            let progress = if motion {
                fraction(elapsed, RIPPLE)
            } else {
                1.0
            };
            draw_wheel_arc(
                &mut pix,
                cursor_x,
                cursor_y,
                angle,
                mouse.count,
                progress,
                [r, g, b],
                unit,
            );
        } else if mouse.ripple() {
            let progress = if motion {
                fraction(elapsed, RIPPLE)
            } else {
                0.0
            };
            let alpha = if mouse.released.is_none() {
                175
            } else {
                245 - (progress * 155.0) as u8
            };
            if let Some(circle) =
                PathBuilder::from_circle(cursor_x, cursor_y, 12.0 + progress * 13.0)
            {
                let mut ink = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                ink.set_color_rgba8(r, g, b, alpha);
                pix.stroke_path(
                    &circle,
                    &ink,
                    &Stroke {
                        width: 2.4,
                        ..Default::default()
                    },
                    Transform::from_scale(unit, unit),
                    None,
                );
            }
        }
        let face = font.face()?;
        let cap_x = if left { 3.0 } else { 62.0 };
        let sink = if motion && mouse.pressed() { 2.0 } else { 0.0 };
        self.draw_cap(
            &mut pix,
            font.id(),
            &face,
            &label,
            [cap_x, 14.0, width, 32.0],
            unit,
            Some(accent),
            sink,
            3.0,
        );
        Ok(Frame {
            pixels: pix,
            origin: POINT { x, y },
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_cap(
        &self,
        pix: &mut Pixmap,
        font_id: u64,
        face: &FontRef<'_>,
        text: &str,
        bounds: [f32; 4],
        unit: f32,
        accent: Option<u32>,
        sink: f32,
        skirt: f32,
    ) {
        let [x, rest_y, w, h] = bounds;
        let y = rest_y + sink;
        let radius = self.palette.overlay_radius;
        let transform = Transform::from_scale(unit, unit);
        let (background, text_color) = match (self.style, accent) {
            (EchoStyle::Contrast, Some(accent)) => (accent, contrasting_ink(accent)),
            (EchoStyle::Contrast, None) => (0x101010, 0xffffff),
            (_, Some(_)) => (self.palette.surface_3, self.palette.fg),
            (_, None) => (self.palette.surface_2, self.palette.fg),
        };
        // 裙边固定在静止位置，按下时键帽面向下陷入，露出的侧壁变薄。
        if skirt > 0.0
            && let Some(base) = rounded_rect(x, rest_y + skirt, w, h, radius)
        {
            fill_path(pix, &base, transform, rgba(shade(background, 0.58), 255));
        }
        // 按下时键帽四周叠加两层主题色微光。
        if let Some(accent) = accent {
            let [ar, ag, ab] = hex_rgb(accent);
            for (grow, a) in [(3.2, 44u8), (1.4, 88u8)] {
                if let Some(glow) = rounded_rect(
                    x - grow,
                    y - grow,
                    w + grow * 2.0,
                    h + grow * 2.0,
                    radius + grow,
                ) {
                    fill_path(pix, &glow, transform, Color::from_rgba8(ar, ag, ab, a));
                }
            }
        }
        let Some(top) = rounded_rect(x, y, w, h, radius) else {
            return;
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        if let Some(shader) = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x, y + h),
            vec![
                GradientStop::new(0.0, rgba(lighten(background, 0.14), 255)),
                GradientStop::new(0.42, rgba(background, 255)),
                GradientStop::new(1.0, rgba(shade(background, 0.9), 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            paint.shader = shader;
        } else {
            paint.set_color(rgba(background, 255));
        }
        pix.fill_path(&top, &paint, FillRule::Winding, transform, None);
        if let Some(accent) = accent
            && let Some(tint) = rounded_rect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, radius - 1.0)
        {
            let [ar, ag, ab] = hex_rgb(accent);
            fill_path(pix, &tint, transform, Color::from_rgba8(ar, ag, ab, 26));
        }
        // 顶部 1px 受光高光，模拟键帽上沿的光照。
        if let Some(highlight) = rounded_rect(x + 7.0, y + 1.0, w - 14.0, 1.0, 0.5) {
            let alpha = if self.style == EchoStyle::Contrast {
                96
            } else if self.palette.card_highlight[3] > 0 {
                self.palette.card_highlight[3]
            } else if self.palette.dark {
                64
            } else {
                190
            };
            fill_path(
                pix,
                &highlight,
                transform,
                Color::from_rgba8(255, 255, 255, alpha),
            );
        }
        let border = accent.unwrap_or_else(|| shade(background, 0.8));
        let [br, bg, bb] = hex_rgb(border);
        let mut stroke = Paint {
            anti_alias: true,
            ..Default::default()
        };
        let stroke_alpha = if self.palette.dark && accent.is_none() {
            210
        } else {
            255
        };
        stroke.set_color_rgba8(br, bg, bb, stroke_alpha);
        pix.stroke_path(
            &top,
            &stroke,
            &Stroke {
                width: if accent.is_some() { 1.6 } else { 1.0 },
                ..Default::default()
            },
            transform,
            None,
        );
        let [r, g, b] = hex_rgb(text_color);
        draw_centered_text_cached(
            font_id,
            face,
            pix,
            text,
            ((x + w / 2.0) * unit, (y + h / 2.0) * unit),
            (17.0 * unit, (w - 12.0) * unit),
            Color::from_rgba8(r, g, b, 255),
        );
    }
}

/// 滚轮方向刻度弧：弧段朝向滚轮方向，刻度随短动画逐格弹出，结束后保持静态。
#[allow(clippy::too_many_arguments)]
fn draw_wheel_arc(
    pix: &mut Pixmap,
    cx: f32,
    cy: f32,
    angle: f32,
    count: u8,
    progress: f32,
    rgb: [u8; 3],
    unit: f32,
) {
    let progress = progress.clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - progress).powi(3);
    let ticks = usize::from(count.clamp(1, 4));
    let radius = 14.0 + eased * 2.0;
    let half = 0.55 + ticks as f32 * 0.06;
    let transform = Transform::from_scale(unit, unit);
    let mut pb = PathBuilder::new();
    let steps = 18;
    for i in 0..=steps {
        let a = angle - half + (i as f32 / steps as f32) * half * 2.0;
        let (x, y) = (cx + a.cos() * radius, cy + a.sin() * radius);
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    if let Some(arc) = pb.finish() {
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], (150.0 + 85.0 * eased).round() as u8);
        pix.stroke_path(
            &arc,
            &paint,
            &Stroke {
                width: 2.2,
                line_cap: LineCap::Round,
                ..Default::default()
            },
            transform,
            None,
        );
    }
    for i in 0..ticks {
        let local = (progress * (ticks as f32 + 0.8) - i as f32).clamp(0.0, 1.0);
        let local = 1.0 - (1.0 - local).powi(2);
        if local <= 0.0 {
            continue;
        }
        let a = if ticks == 1 {
            angle
        } else {
            angle + (i as f32 / (ticks - 1) as f32 - 0.5) * half * 1.25
        };
        let inner = radius + 4.0;
        let outer = inner + 4.5 * local;
        let (ux, uy) = (a.cos(), a.sin());
        let mut pb = PathBuilder::new();
        pb.move_to(cx + ux * inner, cy + uy * inner);
        pb.line_to(cx + ux * outer, cy + uy * outer);
        if let Some(tick) = pb.finish() {
            let mut paint = Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color_rgba8(
                rgb[0],
                rgb[1],
                rgb[2],
                (140.0 + 110.0 * local).round() as u8,
            );
            pix.stroke_path(
                &tick,
                &paint,
                &Stroke {
                    width: 2.0,
                    line_cap: LineCap::Round,
                    ..Default::default()
                },
                transform,
                None,
            );
        }
    }
}

fn contrasting_ink(color: u32) -> u32 {
    let [r, g, b] = hex_rgb(color).map(|byte| {
        let c = f32::from(byte) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    if 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.179 {
        0
    } else {
        0xffffff
    }
}

struct Cap {
    text: Cow<'static, str>,
    pressed: bool,
    released: Option<Instant>,
}

impl Cap {
    fn label(text: String) -> Self {
        Self {
            text: text.into(),
            pressed: false,
            released: None,
        }
    }

    fn width(&self, minimum: f32) -> f32 {
        cap_width(&self.text, minimum)
    }

    fn offset(&self, now: Instant, motion: bool) -> f32 {
        if !motion {
            return 0.0;
        }
        if self.pressed {
            return 3.0;
        }
        self.released.map_or(0.0, |release| {
            let t = fraction(now.saturating_duration_since(release), REBOUND);
            3.0 * (1.0 - t).powi(2)
        })
    }
}

fn cap_width(text: &str, min: f32) -> f32 {
    let content = text
        .chars()
        .map(|ch| if ch.is_ascii() { 10.0 } else { 18.0 })
        .sum::<f32>();
    (content + 22.0).max(min)
}

fn rgba(color: u32, alpha: u8) -> Color {
    let [r, g, b] = hex_rgb(color);
    Color::from_rgba8(r, g, b, alpha)
}

fn shade(color: u32, factor: f32) -> u32 {
    let [r, g, b] = hex_rgb(color);
    let channel = |c: u8| (f32::from(c) * factor).round().clamp(0.0, 255.0) as u8;
    (u32::from(channel(r)) << 16) | (u32::from(channel(g)) << 8) | u32::from(channel(b))
}

fn lighten(color: u32, amount: f32) -> u32 {
    let [r, g, b] = hex_rgb(color);
    let channel = |c: u8| {
        (f32::from(c) + (255.0 - f32::from(c)) * amount)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (u32::from(channel(r)) << 16) | (u32::from(channel(g)) << 8) | u32::from(channel(b))
}

fn fill_path(pix: &mut Pixmap, path: &Path, transform: Transform, color: Color) {
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color(color);
    pix.fill_path(path, &paint, FillRule::Winding, transform, None);
}

pub(super) fn fraction(elapsed: Duration, length: Duration) -> f32 {
    (elapsed.as_secs_f32() / length.as_secs_f32()).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn free_position_uses_remaining_space_on_negative_monitor() -> Result<()> {
        let cfg = Config::default();
        let canvas = Canvas::for_area(
            RECT {
                left: -1920,
                top: -200,
                right: 0,
                bottom: 800,
            },
            1.5,
            &cfg.live_echo,
            BrandPalette::radial(&cfg),
        )?;
        for (x, y, expected) in [
            (0, 0, POINT { x: -1920, y: -200 }),
            (500, 500, POINT { x: -1060, y: 260 }),
            (1000, 1000, POINT { x: -200, y: 720 }),
        ] {
            let frame = canvas.fixed(Pixmap::new(200, 80).unwrap(), EchoPosition::Free { x, y });
            assert_eq!(frame.origin, expected);
        }
        Ok(())
    }

    #[test]
    fn contrast_style_keeps_custom_accents_readable() {
        assert_eq!(contrasting_ink(0xffff00), 0);
        assert_eq!(contrasting_ink(0x223355), 0xffffff);
    }
}
