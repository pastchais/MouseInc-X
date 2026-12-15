use crate::radial::overlay::Overlay;
use ab_glyph::{Font, FontRef, ScaleFont, point};
use anyhow::{Context, Result, bail, ensure};
use std::{fs::File, os::windows::io::AsRawHandle, path::PathBuf};
use tiny_skia::*;
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, POINT, RECT},
    System::Memory::*,
};

pub(super) struct FontFile {
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}
impl FontFile {
    fn open(path: PathBuf) -> Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len() as usize;
        ensure!(len > 0 && len <= isize::MAX as usize, "无效字体大小");
        unsafe {
            let map = CreateFileMappingW(
                HANDLE(file.as_raw_handle()),
                None,
                PAGE_READONLY,
                0,
                0,
                None,
            )?;
            let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, len);
            let _ = CloseHandle(map);
            ensure!(!view.Value.is_null(), "无法映射字体文件");
            Ok(Self { view, len })
        }
    }
    pub(super) fn load_system() -> Result<Self> {
        let dir = PathBuf::from(std::env::var_os("WINDIR").context("WINDIR")?).join("Fonts");
        for name in [
            "msyh.ttc",
            "msyh.ttf",
            "simhei.ttf",
            "simsun.ttc",
            "msjh.ttc",
        ] {
            let Ok(font) = Self::open(dir.join(name)) else {
                continue;
            };
            if font.face().is_ok_and(|face| face.glyph_id('手').0 != 0) {
                return Ok(font);
            }
        }
        bail!("未找到可用的系统中文字体")
    }
    pub(super) fn face(&self) -> Result<FontRef<'_>> {
        let data = unsafe { std::slice::from_raw_parts(self.view.Value.cast::<u8>(), self.len) };
        Ok(FontRef::try_from_slice_and_index(data, 0)?)
    }
}
impl Drop for FontFile {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
        }
    }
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

pub fn render_trace_styled(
    points: &[[f32; 2]],
    width: u32,
    height: u32,
    color: Color,
    stroke_width: f32,
    arrow: bool,
) -> Option<Pixmap> {
    let mut pix = Pixmap::new(width, height)?;
    if points.len() < 2 {
        return Some(pix);
    }
    let mut path = PathBuilder::new();
    path.move_to(points[0][0], points[0][1]);
    for p in &points[1..] {
        path.line_to(p[0], p[1]);
    }
    let built = path.finish()?;
    let mut halo = Paint {
        anti_alias: true,
        ..Default::default()
    };
    halo.set_color_rgba8(10, 14, 24, 115);
    pix.stroke_path(
        &built,
        &halo,
        &Stroke {
            width: stroke_width + 2.6,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        },
        Transform::identity(),
        None,
    );
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color(color);
    pix.stroke_path(
        &built,
        &paint,
        &Stroke {
            width: stroke_width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        },
        Transform::identity(),
        None,
    );
    if arrow {
        let tip = points[points.len() - 1];
        if let Some(prev) = points
            .iter()
            .rev()
            .skip(1)
            .find(|p| (tip[0] - p[0]).hypot(tip[1] - p[1]) >= 4.0)
        {
            let angle = (tip[1] - prev[1]).atan2(tip[0] - prev[0]);
            let len = (stroke_width * 3.6).clamp(11.0, 26.0);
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
                pix.stroke_path(
                    &head_path,
                    &halo,
                    &Stroke {
                        width: stroke_width + 2.2,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Default::default()
                    },
                    Transform::identity(),
                    None,
                );
                pix.stroke_path(
                    &head_path,
                    &paint,
                    &Stroke {
                        width: stroke_width,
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
    Some(pix)
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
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

fn draw_centered_text(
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
        let glyph = id.with_scale_and_position(
            font.scale(),
            point(center_x - width / 2.0 + offset, baseline),
        );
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
}

pub fn render_hud_offscreen(spec: &HudSpec<'_>, unit: f32) -> Result<Pixmap> {
    let font = FontFile::load_system()?;
    let face = font.face()?;
    render_hud_with_face(&face, spec, unit)
}

fn render_hud_with_face(face: &FontRef<'_>, spec: &HudSpec<'_>, unit: f32) -> Result<Pixmap> {
    let title_px = spec.font_size.clamp(14.0, 40.0) * unit;
    let sub_px = (spec.font_size * 0.58).clamp(11.0, 20.0) * unit;
    let pad = 12.0 * unit;
    let pill_h = if spec.subtitle.is_some() {
        title_px + sub_px + 26.0 * unit
    } else {
        title_px + 24.0 * unit
    };
    let approx_chars = spec.title.chars().count().clamp(6, 24) as f32;
    let pill_w = (approx_chars * title_px * 0.85 + 56.0 * unit).clamp(180.0 * unit, 440.0 * unit);
    let w = (pill_w + pad * 2.0).ceil() as u32;
    let h = (pill_h + pad * 2.0).ceil() as u32;
    let mut pix = Pixmap::new(w, h).context("手势提示画布")?;
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    if let Some(shadow) = rounded_rect(pad, pad + 3.0 * unit, pill_w, pill_h, 14.0 * unit) {
        paint.set_color_rgba8(0, 0, 0, 95);
        pix.fill_path(
            &shadow,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    if let Some(bg) = rounded_rect(pad, pad, pill_w, pill_h, 14.0 * unit) {
        paint.set_color_rgba8(20, 24, 34, 232);
        pix.fill_path(&bg, &paint, FillRule::Winding, Transform::identity(), None);
        if spec.matched {
            let c = spec.accent.to_color_u8();
            paint.set_color_rgba8(c.red(), c.green(), c.blue(), 220);
        } else {
            paint.set_color_rgba8(148, 163, 184, 120);
        }
        pix.stroke_path(
            &bg,
            &paint,
            &Stroke {
                width: 1.5 * unit,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }
    let cx = w as f32 / 2.0;
    let text_color = if spec.matched {
        Color::from_rgba8(248, 250, 252, 255)
    } else {
        Color::from_rgba8(186, 198, 218, 255)
    };
    if let Some(sub) = spec.subtitle {
        draw_centered_text(
            face,
            &mut pix,
            spec.title,
            (cx, pad + pill_h * 0.36),
            (title_px, pill_w - 28.0 * unit),
            text_color,
        );
        let sub_color = if spec.matched {
            spec.accent
        } else {
            Color::from_rgba8(148, 163, 184, 255)
        };
        draw_centered_text(
            face,
            &mut pix,
            sub,
            (cx, pad + pill_h * 0.75),
            (sub_px, pill_w - 28.0 * unit),
            sub_color,
        );
    } else {
        draw_centered_text(
            face,
            &mut pix,
            spec.title,
            (cx, pad + pill_h * 0.5),
            (title_px, pill_w - 28.0 * unit),
            text_color,
        );
    }
    Ok(pix)
}

pub struct GestureOverlay {
    trace: Overlay,
    hud: Overlay,
    font: Option<FontFile>,
}

impl GestureOverlay {
    pub fn new() -> Result<Self> {
        Ok(Self {
            trace: Overlay::new(true)?,
            hud: Overlay::new(true)?,
            font: None,
        })
    }

    pub fn hide(&self) {
        self.trace.hide();
        self.hud.hide();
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
        let w = (max_x - min_x).clamp(8, 3840) as u32;
        let h = (max_y - min_y).clamp(8, 2160) as u32;
        let local: Vec<[f32; 2]> = points
            .iter()
            .map(|p| [(p.x - min_x) as f32, (p.y - min_y) as f32])
            .collect();
        if let Some(pix) = render_trace_styled(&local, w, h, color, stroke_px, arrow) {
            self.trace.show(&pix, min_x, min_y, 255)?;
        }
        Ok(())
    }

    pub fn draw_hud(&mut self, monitor: RECT, dpi: u32, spec: &HudSpec<'_>) -> Result<()> {
        if self.font.is_none() {
            self.font = Some(FontFile::load_system()?);
        }
        let face = self.font.as_ref().unwrap().face()?;
        let unit = (dpi as f32 / 96.0).max(1.0);
        let pix = render_hud_with_face(&face, spec, unit)?;
        let x = monitor.left + ((monitor.right - monitor.left) - pix.width() as i32) / 2;
        let offset = (140.0 * unit).round() as i32;
        let y = (monitor.bottom - offset - pix.height() as i32)
            .clamp(monitor.top + 24, monitor.bottom - pix.height() as i32 - 24);
        self.hud.show(&pix, x, y, 255)
    }
}
