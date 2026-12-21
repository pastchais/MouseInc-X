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

const POD_W: f32 = 76.;
const POD_H: f32 = 44.;
const SECTOR_INNER: f32 = INNER + 5.;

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
        let sectors = page_sectors(&key.page);
        let side = (HALF * 2. * unit).round() as u32;
        let mut pix = Pixmap::new(side, side).context("圆盘画布")?;
        let tr = Transform::from_scale(unit, unit);
        let text = rgba(pal.radial_text);
        let accent = rgba(pal.radial_active);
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
        // 连续圆形底盘：所有花瓣固定嵌在底盘内，选中不改变外径。
        paint.set_color(rgba(pal.radial_base));
        let chassis = PathBuilder::from_circle(HALF, HALF, CHASSIS).unwrap();
        pix.fill_path(&chassis, &paint, FillRule::Winding, tr, None);
        paint.set_color(rgba(pal.radial_border));
        pix.stroke_path(
            &chassis,
            &paint,
            &Stroke {
                width: 1.2,
                ..Default::default()
            },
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
                dash: StrokeDash::new(vec![2.0, 7.0], 0.0),
                ..Default::default()
            };
            pix.stroke_path(
                &PathBuilder::from_circle(HALF, HALF, CHASSIS + 5.).unwrap(),
                &tick_paint,
                &tick_stroke,
                tr,
                None,
            );
        }
        paint.set_color(rgba(pal.radial_center));
        let center_disk = PathBuilder::from_circle(HALF, HALF, INNER - 2.).unwrap();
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
        let mut sprites = Vec::with_capacity(sectors);
        let mut center_pods = Vec::with_capacity(sectors + 1);
        center_pods.push(Self::idle_pod(&face, key, unit, pal)?);
        for item in &key.page.items {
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
            let mut active = Pixmap::new((80. * unit).ceil() as u32, (56. * unit).ceil() as u32)
                .context("圆盘选中图标")?;
            self.icons
                .draw(&mut active, item, 40. * unit, 18. * unit, 25. * unit, text);
            Self::label(
                &face,
                &mut active,
                item.label(),
                (40., 46.),
                (13., 74.),
                unit,
                text,
            );
            sprites.push((
                tile,
                active,
                matches!(
                    item,
                    RadialItem::SubMenu { .. } | RadialItem::DynamicSubMenu { .. }
                ),
            ));
            center_pods.push(Self::item_pod(
                &face,
                item.label(),
                &item_summary(item),
                unit,
                pal,
            )?);
        }
        let mut rest_slices = Vec::with_capacity(sectors);
        let side_i = side as i32;
        for i in 0..sectors {
            let (ox, oy, tile) = build_rest_slice(i, sectors, sprites.get(i), side_i, unit, pal)?;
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
            ((HALF - POD_W / 2.) * unit).round() as i32,
            ((HALF - POD_H / 2.) * unit).round() as i32,
            center_pods[0].as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        Ok(Scene {
            base: pix,
            rest_frame,
            rest_slices,
            sprites,
            center_pods,
            sectors,
            palette: *pal,
            unit,
        })
    }
    fn idle_pod(
        face: &FontRef<'_>,
        key: &PageKey,
        unit: f32,
        pal: &BrandPalette,
    ) -> Result<Pixmap> {
        let mut tile = Pixmap::new((POD_W * unit).ceil() as u32, (POD_H * unit).ceil() as u32)
            .context("圆盘中心信息")?;
        let text = rgba(pal.radial_text);
        let accent = rgba(pal.radial_active);
        if key.nested {
            Self::label(
                face,
                &mut tile,
                "← 返回",
                (POD_W / 2., POD_H / 2.),
                (11.5, 60.),
                unit,
                text,
            );
            return Ok(tile);
        }
        Self::label(
            face,
            &mut tile,
            &key.page.name,
            (POD_W / 2., 14.),
            (11.5, 60.),
            unit,
            text,
        );
        let count = key.count.clamp(1, 9);
        let step = 7.;
        let start = POD_W / 2. - (count as f32 - 1.) * step / 2.;
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        for i in 0..count {
            if i == key.index.min(count - 1) {
                paint.set_color(accent);
            } else {
                paint.set_color_rgba8(
                    pal.radial_muted[0],
                    pal.radial_muted[1],
                    pal.radial_muted[2],
                    120,
                );
            }
            let x = start + i as f32 * step;
            if let Some(dot) = PathBuilder::from_circle(x, 31., 1.8) {
                tile.fill_path(
                    &dot,
                    &paint,
                    FillRule::Winding,
                    Transform::from_scale(unit, unit),
                    None,
                );
            }
        }
        Ok(tile)
    }
    fn item_pod(
        face: &FontRef<'_>,
        name: &str,
        summary: &str,
        unit: f32,
        pal: &BrandPalette,
    ) -> Result<Pixmap> {
        let mut tile = Pixmap::new((POD_W * unit).ceil() as u32, (POD_H * unit).ceil() as u32)
            .context("圆盘中心信息")?;
        let text = rgba(pal.radial_text);
        let muted = rgba(pal.radial_muted);
        if summary.trim().is_empty() {
            Self::label(
                face,
                &mut tile,
                name,
                (POD_W / 2., POD_H / 2.),
                (11.5, 60.),
                unit,
                text,
            );
        } else {
            Self::label(
                face,
                &mut tile,
                name,
                (POD_W / 2., 14.),
                (11.5, 60.),
                unit,
                text,
            );
            Self::label(
                face,
                &mut tile,
                summary,
                (POD_W / 2., 30.),
                (9.5, 60.),
                unit,
                muted,
            );
        }
        Ok(tile)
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
            && self.palette.accent == other.palette.accent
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
    sprites: Vec<(Pixmap, Pixmap, bool)>,
    center_pods: Vec<Pixmap>,
    sectors: usize,
    unit: f32,
    palette: BrandPalette,
}
impl Scene {
    pub fn paint(
        &self,
        frame: &mut Pixmap,
        levels: &[f32],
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
        let stamp = |frame: &mut Pixmap, tile: &Pixmap, x: f32, y: f32, opacity: f32| {
            if opacity <= 0.001 {
                return;
            }
            frame.draw_pixmap(
                (x * unit).round() as i32,
                (y * unit).round() as i32,
                tile.as_ref(),
                &PixmapPaint {
                    opacity: opacity.clamp(0., 1.),
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        };
        for i in 0..self.sectors {
            let level = levels.get(i).copied().unwrap_or(0.);
            if level <= 0.001 {
                if let Some((ox, oy, tile)) = self.rest_slices.get(i) {
                    frame.draw_pixmap(
                        *ox,
                        *oy,
                        tile.as_ref(),
                        &PixmapPaint::default(),
                        Transform::identity(),
                        None,
                    );
                }
                continue;
            }
            petal(frame, i, self.sectors, level, pal, tr);
            if let Some((rest, active, submenu)) = self.sprites.get(i) {
                let (s, c) = angle(i, self.sectors).sin_cos();
                let r = 94.;
                let (x, y) = (HALF + c * r, HALF + s * r);
                stamp(frame, rest, x - 40., y - 28., 1. - level);
                stamp(frame, active, x - 40., y - 28., level);
                if *submenu {
                    draw_submenu_chevron(frame, i, self.sectors, accent, tr);
                }
            }
        }
        let needle = direction.or_else(|| hover.map(|i| angle(i, self.sectors)));
        if let Some(a) = needle {
            let mut paint = Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color(accent);
            rim(frame, a, 0.36, INNER + 2.5, &paint, tr);
        }
        let pod = hover.map_or(0, |i| (i + 1).min(self.center_pods.len() - 1));
        if let Some(tile) = self.center_pods.get(pod) {
            stamp(frame, tile, HALF - POD_W / 2., HALF - POD_H / 2., 1.);
        }
    }
}
fn draw_submenu_chevron(
    frame: &mut Pixmap,
    i: usize,
    sectors: usize,
    accent: Color,
    tr: Transform,
) {
    let (s, c) = angle(i, sectors).sin_cos();
    let mut path = PathBuilder::new();
    let r = OUTER - 10.;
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
    sectors: usize,
    sprite: Option<&(Pixmap, Pixmap, bool)>,
    side: i32,
    unit: f32,
    pal: &BrandPalette,
) -> Result<(i32, i32, Pixmap)> {
    let mid = angle(i, sectors);
    let half = (180. / sectors as f32 - GAP / 2.).to_radians();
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
    for &r in &[SECTOR_INNER, OUTER + 1.5] {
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
    petal(&mut pix, i, sectors, 0., pal, tr);
    if let Some((tile, _, submenu)) = sprite {
        pix.draw_pixmap(
            ((cx - 40.) * unit).round() as i32 - ox,
            ((cy - 28.) * unit).round() as i32 - oy,
            tile.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        if *submenu {
            draw_submenu_chevron(&mut pix, i, sectors, rgba(pal.radial_active), tr);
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
            width: 3.0,
            line_cap: LineCap::Round,
            ..Default::default()
        },
        tr,
        None,
    );
}
fn sector(a: f32, sectors: usize) -> Path {
    let half = (180. / sectors as f32 - GAP / 2.).to_radians();
    let (start, end) = (a - half, a + half);
    let inner = SECTOR_INNER;
    let mut p = PathBuilder::new();
    let (x, y) = polar(start, inner + 7.);
    p.move_to(x, y);
    for (radius, a0, a1, corner, sign) in
        [(OUTER, start, end, 11., 1.), (inner, end, start, 7., -1.)]
    {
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
fn mix(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0., 1.);
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [
        ch(a[0], b[0]),
        ch(a[1], b[1]),
        ch(a[2], b[2]),
        ch(a[3], b[3]),
    ]
}
fn petal(
    pix: &mut Pixmap,
    i: usize,
    sectors: usize,
    level: f32,
    pal: &BrandPalette,
    tr: Transform,
) {
    let path = sector(angle(i, sectors), sectors);
    let mut paint = Paint::default();
    paint.set_color(rgba(mix(pal.radial_base, pal.radial_tile_active, level)));
    pix.fill_path(&path, &paint, FillRule::Winding, tr, None);
    paint.set_color(rgba(mix(pal.radial_border, pal.radial_active, level)));
    pix.stroke_path(
        &path,
        &paint,
        &Stroke {
            width: 1.,
            ..Default::default()
        },
        tr,
        None,
    );
}
