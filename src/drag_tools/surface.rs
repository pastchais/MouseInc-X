use super::Command;
use crate::{
    config::Config,
    gesture::overlay::{FontFile, draw_centered_text_cached, measure_text, rounded_rect},
    modules::context,
    radial::overlay::Overlay,
    theme::{BrandPalette, hex_rgb},
};
use anyhow::{Context, Result};
use std::{cell::Cell, time::Instant};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform,
};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
};

fn contains(rect: RECT, p: POINT) -> bool {
    (rect.left..rect.right).contains(&p.x) && (rect.top..rect.bottom).contains(&p.y)
}

#[derive(Clone, Copy)]
pub(super) struct Buttons {
    bounds: RECT,
    commands: &'static [Command],
    window: HWND,
    unit: f32,
}

impl Buttons {
    pub fn hit(self, point: POINT) -> Option<Command> {
        if !contains(self.bounds, point)
            || unsafe { windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(point) }
                != self.window
        {
            return None;
        }
        let pad = (5.0 * self.unit).round() as i32;
        let inner_left = self.bounds.left + pad;
        let inner_w = (self.bounds.right - self.bounds.left - 2 * pad).max(1);
        let x = point.x - inner_left;
        if x < 0 || x >= inner_w {
            return None;
        }
        let index = x * self.commands.len() as i32 / inner_w;
        self.commands.get(index as usize).copied()
    }
}

pub(super) struct Surface {
    pub window: Overlay,
    font: FontFile,
    rect: Cell<Option<RECT>>,
    buttons: Cell<Option<Buttons>>,
    hover: Cell<Option<Command>>,
    fade_start: Cell<Option<Instant>>,
}

fn area(p: POINT) -> Result<(RECT, f32)> {
    let monitor = unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) };
    let rect = context::monitor_info(monitor)?.rcWork;
    let (_, dpi) = context::screen(p)?;
    let unit = (dpi as f32 / 96.0).clamp(0.75, 4.0);
    Ok((rect, unit))
}

fn ink(color: u32) -> Color {
    let [r, g, b] = hex_rgb(color);
    Color::from_rgba8(r, g, b, 255)
}

fn rounded_subpath(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let r = r.min(w / 2.).min(h / 2.);
    let k = r * 0.552_284_8;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
}

fn circle_subpath(pb: &mut PathBuilder, cx: f32, cy: f32, r: f32) {
    let k = r * 0.552_284_8;
    pb.move_to(cx + r, cy);
    pb.cubic_to(cx + r, cy + k, cx + k, cy + r, cx, cy + r);
    pb.cubic_to(cx - k, cy + r, cx - r, cy + k, cx - r, cy);
    pb.cubic_to(cx - r, cy - k, cx - k, cy - r, cx, cy - r);
    pb.cubic_to(cx + k, cy - r, cx + r, cy - k, cx + r, cy);
    pb.close();
}

/// 统一 1.75px 线性图标（24 视框），仅复制与搜索。
fn draw_icon(
    pix: &mut Pixmap,
    command: Command,
    x: f32,
    y: f32,
    size: f32,
    unit: f32,
    color: Color,
) {
    let scale = size / 24.0;
    let mut pb = PathBuilder::new();
    match command {
        Command::Copy => {
            rounded_subpath(&mut pb, 9.0, 9.0, 11.0, 11.0, 2.4);
            pb.move_to(5.0, 14.5);
            pb.line_to(5.0, 6.4);
            pb.cubic_to(5.0, 5.6, 5.6, 5.0, 6.4, 5.0);
            pb.line_to(14.5, 5.0);
        }
        Command::Search => {
            circle_subpath(&mut pb, 11.0, 11.0, 6.4);
            pb.move_to(15.8, 15.8);
            pb.line_to(20.5, 20.5);
        }
    }
    let Some(path) = pb.finish() else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color(color);
    pix.stroke_path(
        &path,
        &paint,
        &Stroke {
            width: 1.75 * unit / scale,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        },
        Transform::from_scale(scale, scale).post_translate(x, y),
        None,
    );
}

/// 胶囊优先放在选区上方，空间不足时翻到下方，并始终限制在工作区内。
fn place_capsule(
    work: RECT,
    unit: f32,
    w: i32,
    h: i32,
    point: POINT,
    selection: Option<RECT>,
) -> RECT {
    let margin = (8.0 * unit).round() as i32;
    let gap = (10.0 * unit).round() as i32;
    let min_x = work.left + margin;
    let max_x = (work.right - w - margin).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - h - margin).max(min_y);
    let (left, right, top, bottom) = match selection {
        Some(s) if s.right > s.left && s.bottom > s.top => (s.left, s.right, s.top, s.bottom),
        _ => (point.x, point.x, point.y, point.y),
    };
    let x = ((left + right) / 2 - w / 2).clamp(min_x, max_x);
    let above = top - gap - h;
    let below = bottom + gap;
    let y = if above >= min_y {
        above
    } else if below + h <= work.bottom - margin {
        below
    } else {
        above.clamp(min_y, max_y)
    };
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

impl Surface {
    pub fn new() -> Result<Self> {
        Ok(Self {
            window: Overlay::new(false)?,
            font: FontFile::load_system()?,
            rect: Cell::new(None),
            buttons: Cell::new(None),
            hover: Cell::new(None),
            fade_start: Cell::new(None),
        })
    }

    pub fn visible(&self) -> bool {
        self.rect.get().is_some()
    }

    pub fn hide(&self) {
        self.buttons.set(None);
        self.hover.set(None);
        self.fade_start.set(None);
        if self.rect.take().is_some() {
            self.window.hide();
        }
    }

    pub fn show_buttons(&self, cfg: &Config, p: POINT, selection: Option<RECT>) -> Result<Buttons> {
        let (work, unit) = area(p)?;
        let commands = Command::buttons(cfg.drag_tools.local_only);
        let item_w = (72.0 * unit).round() as i32;
        let pad_x = (5.0 * unit).round() as i32;
        let w = commands.len() as i32 * item_w + 2 * pad_x;
        let h = (40.0 * unit).round() as i32;
        let bounds = place_capsule(work, unit, w, h, p, selection);
        let margin = (7.0 * unit).ceil() as i32;
        let window_rect = RECT {
            left: bounds.left - margin,
            top: bounds.top - margin,
            right: bounds.right + margin,
            bottom: bounds.bottom + margin,
        };
        let buttons = Buttons {
            bounds,
            commands,
            window: self.window.0,
            unit,
        };
        self.buttons.set(Some(buttons));
        self.hover.set(None);
        let fade = crate::theme::system_animations_enabled().then(Instant::now);
        self.fade_start.set(fade);
        self.rect.set(Some(window_rect));
        let alpha = if fade.is_some() { 0.0 } else { 1.0 };
        self.paint_buttons(cfg, buttons, None, alpha)?;
        Ok(buttons)
    }

    pub fn tick(&self, cfg: &Config, hover: Option<Command>) -> Result<()> {
        let Some(buttons) = self.buttons.get() else {
            return Ok(());
        };
        let changed = self.hover.get() != hover;
        if changed {
            self.hover.set(hover);
        }
        let fade = self.fade_start.get();
        let (alpha, animating) = if let Some(start) = fade {
            let t = (start.elapsed().as_secs_f32() / 0.120).clamp(0.0, 1.0);
            if t >= 1.0 {
                self.fade_start.set(None);
                (1.0, false)
            } else {
                (1.0 - (1.0 - t).powi(2), true)
            }
        } else {
            (1.0, false)
        };
        if changed {
            self.paint_buttons(cfg, buttons, hover, alpha)?;
        } else if (animating || fade.is_some())
            && let Some(window_rect) = self.rect.get()
        {
            let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.window.present(window_rect.left, window_rect.top, a)?;
        }
        Ok(())
    }

    fn paint_buttons(
        &self,
        cfg: &Config,
        buttons: Buttons,
        hover: Option<Command>,
        alpha: f32,
    ) -> Result<()> {
        let Some(window_rect) = self.rect.get() else {
            return Ok(());
        };
        let unit = buttons.unit;
        let margin = (7.0 * unit).ceil();
        let cw = (buttons.bounds.right - buttons.bounds.left) as f32;
        let ch = (buttons.bounds.bottom - buttons.bounds.top) as f32;
        let w = (window_rect.right - window_rect.left) as u32;
        let h = (window_rect.bottom - window_rect.top) as u32;
        let mut pix = Pixmap::new(w, h).context("工具栏尺寸无效")?;
        let palette = BrandPalette::radial(cfg);
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        let radius = (palette.overlay_radius * unit).min(ch / 2.0);
        if let Some(shadow) = rounded_rect(margin, margin + 2.4 * unit, cw, ch, radius) {
            paint.set_color_rgba8(0, 0, 0, 72);
            pix.fill_path(
                &shadow,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if let Some(shadow) = rounded_rect(margin, margin + 4.2 * unit, cw, ch, radius) {
            paint.set_color_rgba8(0, 0, 0, 34);
            pix.fill_path(
                &shadow,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        let Some(body) = rounded_rect(margin, margin, cw, ch, radius) else {
            return Ok(());
        };
        paint.set_color(ink(palette.surface_2));
        pix.fill_path(
            &body,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        paint.set_color(ink(palette.border));
        pix.stroke_path(
            &body,
            &paint,
            &Stroke {
                width: 1.0 * unit,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
        let [r, g, b, a] = palette.card_highlight;
        if a > 0 {
            paint.set_color_rgba8(r, g, b, a);
            pix.stroke_path(
                &body,
                &paint,
                &Stroke {
                    width: 0.8 * unit,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
        let font = self.font.face()?;
        let item_w = (72.0 * unit).round();
        let pad_x = (5.0 * unit).round();
        let font_px = 13.5 * unit;
        for (i, command) in buttons.commands.iter().enumerate() {
            let ix = margin + pad_x + i as f32 * item_w;
            let hovered = hover == Some(*command);
            if hovered {
                let inset = 2.5 * unit;
                if let Some(hl) = rounded_rect(
                    ix + inset,
                    margin + inset,
                    item_w - inset * 2.0,
                    ch - inset * 2.0,
                    (palette.overlay_radius * unit).min((ch - inset * 2.0) / 2.0),
                ) {
                    paint.set_color(ink(palette.hover));
                    pix.fill_path(&hl, &paint, FillRule::Winding, Transform::identity(), None);
                }
            }
            let fg = if hovered { palette.accent } else { palette.fg };
            let label = command.label();
            let text_w = measure_text(&font, label, font_px);
            let icon_size = 16.0 * unit;
            let gap = 6.0 * unit;
            let content_w = icon_size + gap + text_w;
            let content_x = ix + (item_w - content_w) / 2.0;
            let icon_y = margin + (ch - icon_size) / 2.0;
            draw_icon(
                &mut pix,
                *command,
                content_x,
                icon_y,
                icon_size,
                unit,
                ink(fg),
            );
            draw_centered_text_cached(
                self.font.id(),
                &font,
                &mut pix,
                label,
                (
                    content_x + icon_size + gap + text_w / 2.0,
                    margin + ch / 2.0,
                ),
                (font_px, text_w + 2.0 * unit),
                ink(fg),
            );
        }
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.window
            .show(&pix, window_rect.left, window_rect.top, a)?;
        Ok(())
    }

    pub fn animating(&self) -> bool {
        self.fade_start.get().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capsule_avoids_selection_text_and_stays_inside_work_area() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let selection = RECT {
            left: 400,
            top: 300,
            right: 700,
            bottom: 340,
        };
        let bounds = place_capsule(
            work,
            1.0,
            160,
            40,
            POINT { x: 700, y: 340 },
            Some(selection),
        );
        assert!(bounds.bottom <= selection.top);
        assert!(bounds.left >= 8 && bounds.right <= 1912);
        let top_selection = RECT {
            left: 100,
            top: 10,
            right: 300,
            bottom: 40,
        };
        let below = place_capsule(
            work,
            1.0,
            160,
            40,
            POINT { x: 300, y: 40 },
            Some(top_selection),
        );
        assert!(below.top >= top_selection.bottom);
        let negative = RECT {
            left: -1920,
            top: -1080,
            right: 0,
            bottom: 0,
        };
        let tiny_sel = RECT {
            left: -1900,
            top: -1070,
            right: -1800,
            bottom: -1050,
        };
        let pos = place_capsule(
            negative,
            1.5,
            240,
            60,
            POINT { x: -1800, y: -1050 },
            Some(tiny_sel),
        );
        assert!(pos.left >= -1920 + 12 && pos.right <= -12);
        assert!(pos.top >= -1080 + 12 && pos.bottom <= -12);
    }
}
