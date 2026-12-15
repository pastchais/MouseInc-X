use super::{icons::Icons, layout::*};
use crate::{
    config::{Page, RadialItem, ThemePreset},
    theme::BrandPalette,
};
use ab_glyph::{Font, FontRef, ScaleFont, point};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    os::windows::io::AsRawHandle,
    path::PathBuf,
    sync::{Arc, mpsc},
};
use tiny_skia::*;
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::Memory::*,
};

// Keep the system font file mapped read-only so only used glyph pages are resident.
struct FontFile {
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
    fn face(&self) -> Result<FontRef<'_>> {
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

pub struct Renderer {
    font: FontFile,
    pub family: String,
    icons: Icons,
}
impl Renderer {
    pub fn new() -> Result<Self> {
        let dir = PathBuf::from(std::env::var_os("WINDIR").context("WINDIR")?).join("Fonts");
        for name in [
            "msyh.ttc",
            "msyh.ttf",
            "simhei.ttf",
            "simsun.ttc",
            "msjh.ttc",
        ] {
            let Ok(font) = FontFile::open(dir.join(name)) else {
                continue;
            };
            if font.face().is_ok_and(|face| face.glyph_id('灵').0 != 0) {
                return Ok(Self {
                    font,
                    family: format!("{name}[0]"),
                    icons: Icons::default(),
                });
            }
        }
        bail!("未找到可用的系统中文字体")
    }
    pub fn build(&self, key: &PageKey) -> Result<Scene> {
        let unit = key.unit;
        let pal = &key.palette;
        let side = (HALF * 2. * unit).round() as u32;
        let mut pix = Pixmap::new(side, side).context("圆盘画布")?;
        let tr = Transform::from_scale(unit, unit);
        let text = rgba(pal.radial_text);
        let accent = rgba(pal.radial_active);
        let muted = rgba(pal.radial_muted);
        let face = self.font.face()?;
        let mut paint = Paint {
            anti_alias: true,
            shader: RadialGradient::new(
                Point::from_xy(HALF, HALF + 4.),
                Point::from_xy(HALF, HALF + 4.),
                164.,
                vec![
                    GradientStop::new(
                        0.78,
                        Color::from_rgba8(4, 6, 10, if pal.dark { 115 } else { 42 }),
                    ),
                    GradientStop::new(1., Color::TRANSPARENT),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            )
            .unwrap(),
            ..Default::default()
        };
        pix.fill_path(
            &PathBuilder::from_circle(HALF, HALF + 4., 164.).unwrap(),
            &paint,
            FillRule::Winding,
            tr,
            None,
        );
        if pal.preset == ThemePreset::Tactile {
            let mut tick_paint = Paint {
                anti_alias: true,
                ..Default::default()
            };
            tick_paint.set_color(rgba(pal.radial_border));
            let tick_stroke = Stroke {
                width: 1.2,
                dash: StrokeDash::new(vec![2.0, 8.0], 0.0),
                ..Default::default()
            };
            pix.stroke_path(
                &PathBuilder::from_circle(HALF, HALF, OUTER + 6.).unwrap(),
                &tick_paint,
                &tick_stroke,
                tr,
                None,
            );
        }
        paint.set_color(rgba(pal.radial_center));
        let center_disk = PathBuilder::from_circle(HALF, HALF, INNER - 1.).unwrap();
        pix.fill_path(&center_disk, &paint, FillRule::Winding, tr, None);
        paint.set_color(rgba(pal.radial_border));
        pix.stroke_path(
            &center_disk,
            &paint,
            &Stroke {
                width: 1.1,
                ..Default::default()
            },
            tr,
            None,
        );
        Self::label(
            &face,
            &mut pix,
            if key.nested { "← 返回" } else { "ESC" },
            (HALF, HALF + 5.),
            (10.5, 53.),
            unit,
            muted,
        );
        let n = key.count;
        let step = (38. / n as f32).min(8.);
        for i in 0..n {
            let x = HALF + (i as f32 - (n - 1) as f32 / 2.) * step;
            if i == key.index {
                paint.set_color(accent);
            } else {
                paint.set_color_rgba8(
                    pal.radial_muted[0],
                    pal.radial_muted[1],
                    pal.radial_muted[2],
                    120,
                );
            }
            pix.fill_path(
                &PathBuilder::from_circle(x, HALF + 18., 1.9).unwrap(),
                &paint,
                FillRule::Winding,
                tr,
                None,
            );
        }
        let mut sprites = Vec::new();
        let mut labels = Vec::new();
        let mut label = |name: &str| -> Result<()> {
            let mut tile = Pixmap::new((64. * unit).ceil() as u32, (20. * unit).ceil() as u32)
                .context("圆盘标签")?;
            Self::label(&face, &mut tile, name, (32., 10.), (13., 59.), unit, text);
            labels.push(tile);
            Ok(())
        };
        label(&key.page.name)?;
        for item in &key.page.items {
            label(item.label())?;
            let mut tile = Pixmap::new((80. * unit).ceil() as u32, (56. * unit).ceil() as u32)
                .context("圆盘图标")?;
            self.icons
                .draw(&mut tile, item, 40. * unit, 18. * unit, 25. * unit, accent);
            Self::label(
                &face,
                &mut tile,
                item.label(),
                (40., 46.),
                (13., 74.),
                unit,
                text,
            );
            sprites.push((
                tile,
                matches!(
                    item,
                    RadialItem::SubMenu { .. } | RadialItem::DynamicSubMenu { .. }
                ),
            ));
        }
        let mut rest_slices = Vec::with_capacity(6);
        let side_i = side as i32;
        for i in 0..6 {
            let (ox, oy, tile) = build_rest_slice(i, sprites.get(i), side_i, unit, pal)?;
            rest_slices.push((ox, oy, tile));
        }
        let mut rest_frame = pix.clone();
        for (ox, oy, tile) in &rest_slices {
            rest_frame.draw_pixmap(
                *ox,
                *oy,
                tile.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        rest_frame.draw_pixmap(
            ((HALF - 32.) * unit).round() as i32,
            ((HALF - 20.) * unit).round() as i32,
            labels[0].as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        Ok(Scene {
            base: pix,
            rest_frame,
            rest_slices,
            sprites,
            labels,
            palette: *pal,
            unit,
        })
    }
    fn label(
        face: &FontRef<'_>,
        pix: &mut Pixmap,
        text: &str,
        (x, y): (f32, f32),
        (size, max): (f32, f32),
        unit: f32,
        color: Color,
    ) {
        let font = face
            .as_scaled(size * unit * face.height_unscaled() / face.units_per_em().unwrap_or(1000.));
        let mut glyphs = Vec::new();
        let mut width = 0.;
        for ch in text.chars() {
            let id = font.glyph_id(ch);
            let kern = glyphs.last().map_or(0., |&(prev, _)| font.kern(prev, id));
            if width + kern + font.h_advance(id) > max * unit {
                let dots = font.glyph_id('…');
                while width + font.h_advance(dots) > max * unit && !glyphs.is_empty() {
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
        let baseline = y * unit + (font.ascent() + font.descent()) / 2.;
        let rgb = color.to_color_u8();
        let stride = pix.width() as usize;
        for (id, offset) in glyphs {
            let glyph = id.with_scale_and_position(
                font.scale(),
                point(x * unit - width / 2. + offset, baseline),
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
                    *out = (*out as f32 * (1. - coverage) + src as f32 * coverage).round() as u8;
                }
            });
        }
    }
}
#[derive(Clone)]
pub struct PageKey {
    page: Page,
    index: usize,
    count: usize,
    nested: bool,
    unit: f32,
    palette: BrandPalette,
}
impl PageKey {
    pub fn new(nav: &Navigation, unit: f32, palette: BrandPalette) -> Self {
        Self {
            page: nav.page().clone(),
            index: nav.index,
            count: nav.pages.len(),
            nested: nav.nested(),
            unit,
            palette,
        }
    }
    pub fn first(pages: &[Page], unit: f32, palette: BrandPalette) -> Self {
        Self {
            page: pages[0].clone(),
            index: 0,
            count: pages.len(),
            nested: false,
            unit,
            palette,
        }
    }
}
impl PartialEq for PageKey {
    fn eq(&self, other: &Self) -> bool {
        self.unit == other.unit
            && self.palette.dark == other.palette.dark
            && self.palette.preset == other.palette.preset
            && self.nested == other.nested
            && self.index == other.index
            && self.count == other.count
            && self.page == other.page
    }
}

// Shell queries stay on the worker. A cold page uses vector icons until the result arrives.
pub struct PageCache {
    fallback: Renderer,
    tx: mpsc::Sender<(u64, PageKey)>,
    rx: mpsc::Receiver<(u64, Result<Scene>)>,
    key: Option<PageKey>,
    generation: u64,
    pub pending: bool,
    scene: Option<Arc<Scene>>,
}
impl PageCache {
    pub fn new() -> Result<Self> {
        let fallback = Renderer::new()?;
        let (tx, work) = mpsc::channel::<(u64, PageKey)>();
        let (done, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("radial-assets".into())
            .spawn(move || {
                use windows::Win32::System::Ole::OleInitialize;
                let com = unsafe { OleInitialize(None) }.map(|_| crate::Ole);
                let mut renderer = Renderer::new();
                while let Ok(request) = work.recv() {
                    let (generation, key) = work.try_iter().last().unwrap_or(request);
                    let result = (|| {
                        com.as_ref()
                            .map_err(|e| anyhow::anyhow!("Shell 初始化失败 {e}"))?;
                        let renderer = renderer.as_mut().map_err(|e| anyhow::anyhow!("{e:#}"))?;
                        renderer.icons.warm(&key.page);
                        renderer.build(&key)
                    })();
                    if done.send((generation, result)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            fallback,
            tx,
            rx,
            key: None,
            generation: 0,
            pending: false,
            scene: None,
        })
    }
    pub fn warm(&mut self, key: PageKey) -> Result<()> {
        if self.key.as_ref() != Some(&key) {
            self.generation += 1;
            self.tx
                .send((self.generation, key.clone()))
                .context("圆盘预热线程已退出")?;
            self.key = Some(key);
            self.scene = None;
            self.pending = true;
        }
        Ok(())
    }
    pub fn poll(&mut self) -> Result<Option<Arc<Scene>>> {
        while self.pending {
            match self.rx.try_recv() {
                Ok((generation, result)) if generation == self.generation => {
                    self.pending = false;
                    self.scene = Some(Arc::new(result?));
                    return Ok(self.scene.clone());
                }
                Ok(_) => continue,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => bail!("圆盘预热线程已退出"),
            }
        }
        Ok(None)
    }
    pub fn get(&mut self, key: PageKey) -> Result<Arc<Scene>> {
        self.warm(key)?;
        self.poll()?;
        if let Some(scene) = &self.scene {
            return Ok(scene.clone());
        }
        Ok(Arc::new(self.fallback.build(self.key.as_ref().unwrap())?))
    }
}

pub struct Scene {
    pub base: Pixmap,
    pub rest_frame: Pixmap,
    rest_slices: Vec<(i32, i32, Pixmap)>,
    sprites: Vec<(Pixmap, bool)>,
    labels: Vec<Pixmap>,
    unit: f32,
    palette: BrandPalette,
}
impl Scene {
    pub fn paint(
        &self,
        frame: &mut Pixmap,
        levels: &[f32; 6],
        hover: Option<usize>,
        direction: Option<f32>,
    ) {
        if hover.is_none() && direction.is_none() && levels.iter().all(|&l| l <= 0.001) {
            frame.data_mut().copy_from_slice(self.rest_frame.data());
            return;
        }
        frame.data_mut().copy_from_slice(self.base.data());
        let unit = self.unit;
        let tr = Transform::from_scale(unit, unit);
        let pal = &self.palette;
        let accent = rgba(pal.radial_active);
        let mut brush = Paint::default();
        let stamp = |frame: &mut Pixmap, tile: &Pixmap, x: f32, y: f32| {
            frame.draw_pixmap(
                (x * unit).round() as i32,
                (y * unit).round() as i32,
                tile.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        };
        for (i, &level) in levels.iter().enumerate() {
            if level <= 0.001 {
                let (ox, oy, tile) = &self.rest_slices[i];
                frame.draw_pixmap(
                    *ox,
                    *oy,
                    tile.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
                continue;
            }
            petal(frame, i, level, pal, tr);
            if let Some((tile, submenu)) = self.sprites.get(i) {
                let (s, c) = angle(i).sin_cos();
                let r = 94. + level * EXPAND * 0.5;
                let (x, y) = (HALF + c * r, HALF + s * r);
                let [red, green, blue, _] = pal.radial_active;
                brush.set_color_rgba8(red, green, blue, (18. + 34. * level) as u8);
                frame.fill_path(
                    &PathBuilder::from_circle(x, y - 10., 16. + level).unwrap(),
                    &brush,
                    FillRule::Winding,
                    tr,
                    None,
                );
                stamp(frame, tile, x - 40., y - 28.);
                if *submenu {
                    draw_submenu_chevron(frame, i, level, accent, tr);
                }
            }
        }
        let label_idx = hover.map_or(0, |i| (i + 1).min(self.labels.len() - 1));
        stamp(frame, &self.labels[label_idx], HALF - 32., HALF - 20.);
        if let Some(a) = direction {
            brush.set_color(accent);
            rim(frame, a, 0.42, INNER - 1., &brush, tr);
        }
    }
}
fn draw_submenu_chevron(frame: &mut Pixmap, i: usize, level: f32, accent: Color, tr: Transform) {
    let (s, c) = angle(i).sin_cos();
    let mut path = PathBuilder::new();
    let r = OUTER + level * EXPAND - 9.;
    let (x, y) = (HALF + c * r, HALF + s * r);
    path.move_to(x - 3. * c - 4. * s, y - 3. * s + 4. * c);
    path.line_to(x, y);
    path.line_to(x - 3. * c + 4. * s, y - 3. * s - 4. * c);
    let mut brush = Paint {
        anti_alias: true,
        ..Default::default()
    };
    brush.set_color(accent);
    frame.stroke_path(
        &path.finish().unwrap(),
        &brush,
        &Stroke {
            width: 1.6,
            ..Default::default()
        },
        tr,
        None,
    );
}
fn build_rest_slice(
    i: usize,
    sprite: Option<&(Pixmap, bool)>,
    side: i32,
    unit: f32,
    pal: &BrandPalette,
) -> Result<(i32, i32, Pixmap)> {
    let mid = angle(i);
    let half = (30. - GAP / 2.).to_radians();
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    let mut include = |x: f32, y: f32| {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    };
    for &r in &[INNER + 1., OUTER + 3.] {
        for step in 0..=8 {
            let a = (mid - half) + (2. * half) * (step as f32 / 8.);
            let (x, y) = polar(a, r);
            include(x, y);
        }
    }
    let (s, c) = mid.sin_cos();
    let (cx, cy) = (HALF + c * 94., HALF + s * 94.);
    include(cx - 42., cy - 30.);
    include(cx + 42., cy + 30.);
    let ox = ((min_x * unit).floor() as i32 - 2).max(0);
    let oy = ((min_y * unit).floor() as i32 - 2).max(0);
    let ex = ((max_x * unit).ceil() as i32 + 2).min(side);
    let ey = ((max_y * unit).ceil() as i32 + 2).min(side);
    let w = (ex - ox).max(1) as u32;
    let h = (ey - oy).max(1) as u32;
    let mut pix = Pixmap::new(w, h).context("扇区静态缓存")?;
    let tr = Transform::from_scale(unit, unit).post_translate(-ox as f32, -oy as f32);
    petal(&mut pix, i, 0., pal, tr);
    if let Some((tile, submenu)) = sprite {
        let mut brush = Paint {
            anti_alias: true,
            ..Default::default()
        };
        let [red, green, blue, _] = pal.radial_active;
        brush.set_color_rgba8(red, green, blue, 18);
        pix.fill_path(
            &PathBuilder::from_circle(cx, cy - 10., 16.).unwrap(),
            &brush,
            FillRule::Winding,
            tr,
            None,
        );
        pix.draw_pixmap(
            ((cx - 40.) * unit).round() as i32 - ox,
            ((cy - 28.) * unit).round() as i32 - oy,
            tile.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        if *submenu {
            draw_submenu_chevron(&mut pix, i, 0., rgba(pal.radial_active), tr);
        }
    }
    Ok((ox, oy, pix))
}
fn rgba([r, g, b, a]: [u8; 4]) -> Color {
    Color::from_rgba8(r, g, b, a)
}
fn polar(a: f32, r: f32) -> (f32, f32) {
    (HALF + a.cos() * r, HALF + a.sin() * r)
}
fn arc(p: &mut PathBuilder, r: f32, start: f32, end: f32) {
    let k = (4. / 3.) * ((end - start) / 4.).tan() * r;
    let (x0, y0) = polar(start, r);
    let (x1, y1) = polar(end, r);
    p.cubic_to(
        x0 - k * start.sin(),
        y0 + k * start.cos(),
        x1 + k * end.sin(),
        y1 - k * end.cos(),
        x1,
        y1,
    );
}
fn rim(pix: &mut Pixmap, a: f32, span: f32, r: f32, paint: &Paint, tr: Transform) {
    let mut path = PathBuilder::new();
    let (x, y) = polar(a - span, r);
    path.move_to(x, y);
    arc(&mut path, r, a - span, a + span);
    pix.stroke_path(
        &path.finish().unwrap(),
        paint,
        &Stroke {
            width: 2.5,
            line_cap: LineCap::Round,
            ..Default::default()
        },
        tr,
        None,
    );
}
fn sector(a: f32, r: f32) -> Path {
    let half = (30. - GAP / 2.).to_radians();
    let (start, end) = (a - half, a + half);
    let inner = INNER + 3.;
    let mut p = PathBuilder::new();
    let (x, y) = polar(start, inner + 7.);
    p.move_to(x, y);
    for (radius, a0, a1, corner, sign) in [(r, start, end, 11., 1.), (inner, end, start, 7., -1.)] {
        let da = sign * corner / radius;
        let (x, y) = polar(a0, radius - sign * corner);
        p.line_to(x, y);
        let (cx, cy) = polar(a0, radius);
        let (x, y) = polar(a0 + da, radius);
        p.quad_to(cx, cy, x, y);
        arc(&mut p, radius, a0 + da, a1 - da);
        let (cx, cy) = polar(a1, radius);
        let (x, y) = polar(a1, radius - sign * corner);
        p.quad_to(cx, cy, x, y);
    }
    p.close();
    p.finish().unwrap()
}
fn petal(pix: &mut Pixmap, i: usize, level: f32, pal: &BrandPalette, tr: Transform) {
    let radius = OUTER + EXPAND * level;
    let path = sector(angle(i), radius);
    let mut paint = Paint::default();
    let mut fill = pal.radial_base;
    for (base, accent) in fill[..3].iter_mut().zip(pal.radial_active) {
        *base = (*base as f32 + (accent as f32 - *base as f32) * 0.18 * level).round() as u8;
    }
    paint.set_color(rgba(fill));
    pix.fill_path(&path, &paint, FillRule::Winding, tr, None);
    let mut border = pal.radial_border;
    for (base, accent) in border.iter_mut().zip(pal.radial_active) {
        *base = (*base as f32 + (accent as f32 - *base as f32) * level).round() as u8;
    }
    paint.set_color(rgba(border));
    pix.stroke_path(
        &path,
        &paint,
        &Stroke {
            width: 1. + 0.5 * level,
            ..Default::default()
        },
        tr,
        None,
    );
    if level > 0. {
        let [r, g, b, _] = pal.radial_active;
        paint.set_color_rgba8(r, g, b, (255. * level) as u8);
        rim(pix, angle(i), 0.36, radius - 1.5, &paint, tr);
    }
}
