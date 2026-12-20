//! 拖拽暂存舱：边缘停靠浮层、轻摇弹出、条目查看与右键操作。
//! 只保存路径/链接/文本引用，缩略图与系统图标按需缓存并在清空、移除或卸载时释放。
#[cfg(feature = "settings-ui")]
use super::EVENT;
use super::{
    Edge, drag_source,
    stage::{ItemKind, Stage, StagedItem},
};
use crate::{
    config::Config,
    gesture::overlay::{FontFile, draw_centered_text, rounded_rect},
    modules::context,
    pointer::detector::critically_damped,
    radial::overlay::Overlay,
    theme::{BrandPalette, hex_rgb, system_animations_enabled},
};
use ab_glyph::{Font, FontRef, GlyphId, ScaleFont, point};
use anyhow::{Context, Result};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint,
    Stroke, Transform,
};
#[cfg(feature = "settings-ui")]
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::PostMessageW,
};
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
        System::Ole::DROPEFFECT_NONE,
        UI::WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, DestroyMenu, GetForegroundWindow, HMENU, MF_SEPARATOR,
            MF_STRING, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
            TrackPopupMenu, WindowFromPoint,
        },
    },
    core::PCWSTR,
};

const MARGIN: f32 = 12.0;
const PANEL_W: f32 = 248.0;
const HEAD_H: f32 = 40.0;
const ROW_H: f32 = 52.0;
const FOOT_H: f32 = 42.0;
const EMPTY_H: f32 = 76.0;
const MAX_ROWS: usize = 6;
const STRIP_W: f32 = 14.0;
const STRIP_H: f32 = 96.0;
const NEAR_EDGE: f32 = 48.0;
const NEAR_LEAVE: f32 = 64.0;
const PREVIEW_W: f32 = 300.0;
const ANIM_SECS: f32 = 0.16;
const POLL: Duration = Duration::from_secs(2);
const TITLE: &str = "拖拽暂存";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum BayHit {
    Row(u64),
    Pin,
    Collapse,
    Clear,
    DragAll,
    CopyAll,
    Expand,
    Panel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Hidden,
    Collapsed,
    Docked,
    Floating { x: i32, y: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Area {
    pub work: RECT,
    pub unit: f32,
    pub width: i32,
}

pub(super) fn area_at(point: POINT) -> Result<Area> {
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let work = context::monitor_info(monitor)?.rcWork;
    let (screen, dpi) = context::screen(point)?;
    let unit = (dpi as f32 / 96.0).clamp(0.75, 4.0);
    let width = (screen.right - screen.left).max(1);
    Ok(Area { work, unit, width })
}

#[derive(Default)]
struct HitState {
    main: HWND,
    bounds: Option<RECT>,
    entries: Vec<(BayHit, RECT)>,
    visible: bool,
    preview_open: bool,
}

thread_local! {
    static HITS: RefCell<HitState> = RefCell::new(HitState::default());
}

fn contains(rect: RECT, point: POINT) -> bool {
    (rect.left..rect.right).contains(&point.x) && (rect.top..rect.bottom).contains(&point.y)
}

/// 只有指针落在暂存舱窗口且命中已登记热区时才算命中，避免遮挡后方窗口。
pub(super) fn hit_test(point: POINT) -> Option<BayHit> {
    HITS.with(|cell| {
        let hits = cell.borrow();
        if !hits.visible || !hits.bounds.is_some_and(|bounds| contains(bounds, point)) {
            return None;
        }
        if unsafe { WindowFromPoint(point) } != hits.main {
            return None;
        }
        hits.entries
            .iter()
            .find(|(_, rect)| contains(*rect, point))
            .map(|(hit, _)| *hit)
    })
}

/// 外部拖拽落点是否位于暂存舱面板上（用于等待 OLE Drop 完成）。
pub(super) fn over(point: POINT) -> bool {
    HITS.with(|cell| {
        let hits = cell.borrow();
        hits.visible
            && hits.bounds.is_some_and(|bounds| contains(bounds, point))
            && unsafe { WindowFromPoint(point) } == hits.main
    })
}

pub(super) fn preview_open() -> bool {
    HITS.with(|cell| cell.borrow().preview_open)
}

fn clear_hits() {
    HITS.with(|cell| {
        let mut hits = cell.borrow_mut();
        hits.main = HWND::default();
        hits.bounds = None;
        hits.entries.clear();
        hits.visible = false;
        hits.preview_open = false;
    });
}

/// 缓存释放后可观测地递增代次，后台缩略图结果据此丢弃过期数据。
#[derive(Default)]
struct Caches {
    generation: u64,
    icons: HashMap<u64, Option<Pixmap>>,
    thumbs: HashMap<u64, Pixmap>,
    pending: HashSet<u64>,
}

impl Caches {
    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.icons.clear();
        self.thumbs.clear();
        self.pending.clear();
    }

    fn remove(&mut self, id: u64) {
        self.icons.remove(&id);
        self.thumbs.remove(&id);
        self.pending.remove(&id);
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.icons.is_empty() && self.thumbs.is_empty() && self.pending.is_empty()
    }
}

#[cfg_attr(not(feature = "settings-ui"), allow(dead_code))]
struct ThumbRequest {
    id: u64,
    path: PathBuf,
    generation: u64,
    owner: isize,
}

struct ThumbResult {
    id: u64,
    generation: u64,
    image: Option<(u32, u32, Vec<u8>)>,
}

#[cfg(feature = "settings-ui")]
fn decode_thumb(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let mut reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let thumb = decoded.thumbnail(256, 256);
    let rgba = thumb.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height, rgba.into_raw()))
}

fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "ico"
            )
        })
}

fn premultiply_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Pixmap> {
    let mut pix = Pixmap::new(width, height)?;
    let out = pix.data_mut();
    if out.len() != rgba.len() || !rgba.len().is_multiple_of(4) {
        return None;
    }
    let (out, _) = out.as_chunks_mut::<4>();
    let (rgba, _) = rgba.as_chunks::<4>();
    for (dst, src) in out.iter_mut().zip(rgba) {
        let alpha = src[3] as u32;
        dst[0] = ((src[0] as u32 * alpha + 127) / 255) as u8;
        dst[1] = ((src[1] as u32 * alpha + 127) / 255) as u8;
        dst[2] = ((src[2] as u32 * alpha + 127) / 255) as u8;
        dst[3] = src[3];
    }
    Some(pix)
}

#[derive(Clone, Copy)]
struct Motion {
    from: (i32, i32),
    to: (i32, i32),
    from_alpha: f32,
    start: Instant,
}

struct Layout {
    mode: Mode,
    window: RECT,
    panel: RECT,
    unit: f32,
    entries: Vec<(BayHit, RECT)>,
    rows: usize,
    empty: bool,
}

fn header_rects(panel: RECT, unit: f32) -> [(BayHit, RECT); 3] {
    let btn = (26.0 * unit).round() as i32;
    let gap = (2.0 * unit).round() as i32;
    let pad = (8.0 * unit).round() as i32;
    let cy = panel.top + ((HEAD_H * unit).round() as i32) / 2;
    let mut right = panel.right - pad;
    let mut clear = RECT::default();
    let mut collapse = RECT::default();
    let mut pin = RECT::default();
    for slot in [&mut clear, &mut collapse, &mut pin] {
        *slot = RECT {
            left: right - btn,
            top: cy - btn / 2,
            right,
            bottom: cy - btn / 2 + btn,
        };
        right -= btn + gap;
    }
    [
        (BayHit::Pin, pin),
        (BayHit::Collapse, collapse),
        (BayHit::Clear, clear),
    ]
}

fn footer_rects(panel: RECT, unit: f32) -> [(BayHit, RECT); 2] {
    let foot_h = (FOOT_H * unit).round() as i32;
    let inset = (4.0 * unit).round() as i32;
    let mid = (panel.left + panel.right) / 2;
    let top = panel.bottom - foot_h;
    [
        (
            BayHit::DragAll,
            RECT {
                left: panel.left + inset,
                top,
                right: mid,
                bottom: panel.bottom,
            },
        ),
        (
            BayHit::CopyAll,
            RECT {
                left: mid,
                top,
                right: panel.right - inset,
                bottom: panel.bottom,
            },
        ),
    ]
}

pub(super) struct Bay {
    main: Overlay,
    preview: Overlay,
    font: FontFile,
    stage: Stage,
    caches: Caches,
    generation: Arc<AtomicU64>,
    thumb_tx: Option<mpsc::Sender<ThumbRequest>>,
    thumb_rx: mpsc::Receiver<ThumbResult>,
    mode: Mode,
    open: bool,
    pinned: bool,
    during_drag: bool,
    dragging_out: bool,
    temporary: Option<Mode>,
    near_edge: bool,
    area: Option<Area>,
    hover: Option<BayHit>,
    scroll: usize,
    preview_item: Option<u64>,
    preview_fg: HWND,
    preview_rect: Option<RECT>,
    motion: Option<Motion>,
    frame: Option<Pixmap>,
    current_window: Option<RECT>,
    last_poll: Instant,
}

impl Bay {
    pub fn new(_owner: HWND) -> Result<Self> {
        let main = Overlay::new(false)?;
        let preview = Overlay::new(true)?;
        let font = FontFile::load_system()?;
        let generation = Arc::new(AtomicU64::new(1));
        #[cfg(feature = "settings-ui")]
        let (request_tx, request_rx) = mpsc::channel::<ThumbRequest>();
        let (result_tx, result_rx) = mpsc::channel::<ThumbResult>();
        #[cfg(not(feature = "settings-ui"))]
        drop(result_tx);
        #[cfg(feature = "settings-ui")]
        let thumb_tx = {
            let shared = generation.clone();
            let spawned = std::thread::Builder::new()
                .name("mouseinc-thumbs".into())
                .spawn(move || {
                    while let Ok(request) = request_rx.recv() {
                        if shared.load(Ordering::Relaxed) != request.generation {
                            continue;
                        }
                        let image = decode_thumb(&request.path);
                        if shared.load(Ordering::Relaxed) != request.generation {
                            continue;
                        }
                        if result_tx
                            .send(ThumbResult {
                                id: request.id,
                                generation: request.generation,
                                image,
                            })
                            .is_ok()
                        {
                            unsafe {
                                let _ = PostMessageW(
                                    Some(HWND(request.owner as _)),
                                    EVENT,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                });
            if spawned.is_err() {
                None
            } else {
                Some(request_tx)
            }
        };
        #[cfg(not(feature = "settings-ui"))]
        let thumb_tx = {
            let _ = _owner;
            None
        };
        let area = context::cursor_pos()
            .ok()
            .and_then(|point| area_at(point).ok());
        Ok(Self {
            main,
            preview,
            font,
            stage: Stage::new(),
            caches: Caches {
                generation: 1,
                ..Default::default()
            },
            generation,
            thumb_tx,
            thumb_rx: result_rx,
            mode: Mode::Hidden,
            open: false,
            pinned: false,
            during_drag: false,
            dragging_out: false,
            temporary: None,
            near_edge: false,
            area,
            hover: None,
            scroll: 0,
            preview_item: None,
            preview_fg: HWND::default(),
            preview_rect: None,
            motion: None,
            frame: None,
            current_window: None,
            last_poll: Instant::now(),
        })
    }

    pub fn window(&self) -> HWND {
        self.main.0
    }

    pub fn is_visible(&self) -> bool {
        self.mode != Mode::Hidden
    }

    pub fn is_dragging_out(&self) -> bool {
        self.dragging_out
    }

    pub fn set_dragging_out(&mut self, on: bool) {
        self.dragging_out = on;
    }

    pub fn animating(&self) -> bool {
        self.motion.is_some()
    }

    pub fn preview_open(&self) -> bool {
        self.preview_item.is_some()
    }

    pub fn wants_poll(&self) -> bool {
        self.is_visible()
            && !self.stage.is_empty()
            && self.stage.items().iter().any(StagedItem::is_file)
    }

    pub fn snapshot(&self, id: Option<u64>) -> Vec<StagedItem> {
        self.stage
            .items()
            .iter()
            .filter(|item| !item.missing && id.is_none_or(|target| item.id == target))
            .cloned()
            .collect()
    }

    fn max_scroll(&self) -> usize {
        self.stage.len().saturating_sub(MAX_ROWS)
    }

    fn sync_missing(&mut self) -> bool {
        let changed = self.stage.refresh_missing();
        if changed {
            let ids: Vec<u64> = self
                .stage
                .items()
                .iter()
                .filter(|item| item.missing)
                .map(|item| item.id)
                .collect();
            for id in ids {
                self.caches.remove(id);
            }
        }
        changed
    }

    pub fn refresh_missing(&mut self, cfg: &Config) -> Result<()> {
        if !self.sync_missing() {
            return Ok(());
        }
        if let Some(id) = self.preview_item
            && self.stage.get(id).is_some()
        {
            self.render_preview(cfg, id)?;
        }
        if self.is_visible() {
            self.render(cfg, None)?;
        }
        Ok(())
    }

    fn compute_layout(&self, cfg: &Config) -> Option<Layout> {
        let area = self.area?;
        let unit = area.unit;
        let work = area.work;
        let margin = (MARGIN * unit).round() as i32;
        let (panel_w, panel_h) = match self.mode {
            Mode::Hidden => return None,
            Mode::Collapsed => (
                (STRIP_W * unit).round().max(6.0) as i32,
                (STRIP_H * unit).round().max(24.0) as i32,
            ),
            Mode::Docked | Mode::Floating { .. } => {
                let rows = self.stage.len().min(MAX_ROWS);
                let body_h = if self.stage.is_empty() {
                    EMPTY_H
                } else {
                    ROW_H * rows as f32
                };
                (
                    (PANEL_W * unit).round() as i32,
                    ((HEAD_H + body_h + FOOT_H) * unit).round() as i32,
                )
            }
        };
        let edge = cfg.drag_tools.edge;
        let (left, top) = match self.mode {
            Mode::Collapsed => {
                let gap = (2.0 * unit).round() as i32;
                let left = match edge {
                    Edge::Left => work.left + gap,
                    Edge::Right => work.right - gap - panel_w,
                };
                (left, (work.top + work.bottom - panel_h) / 2)
            }
            Mode::Docked => {
                let gap = (4.0 * unit).round() as i32;
                let raw = match edge {
                    Edge::Left => work.left + gap,
                    Edge::Right => work.right - gap - panel_w,
                };
                let left = raw.clamp(
                    work.left + gap,
                    (work.right - gap - panel_w).max(work.left + gap),
                );
                (left, (work.top + work.bottom - panel_h) / 2)
            }
            Mode::Floating { x, y } => {
                let gap = (4.0 * unit).round() as i32;
                let left = (x - panel_w / 2).clamp(
                    work.left + gap,
                    (work.right - gap - panel_w).max(work.left + gap),
                );
                let top = (y - panel_h / 2).clamp(
                    work.top + gap,
                    (work.bottom - gap - panel_h).max(work.top + gap),
                );
                (left, top)
            }
            Mode::Hidden => return None,
        };
        let panel = RECT {
            left,
            top,
            right: left + panel_w,
            bottom: top + panel_h,
        };
        let window = RECT {
            left: panel.left - margin,
            top: panel.top - margin,
            right: panel.right + margin,
            bottom: panel.bottom + margin,
        };
        let mut entries = Vec::new();
        let mut rows = 0;
        match self.mode {
            Mode::Collapsed => entries.push((BayHit::Expand, panel)),
            _ => {
                for (hit, rect) in header_rects(panel, unit) {
                    entries.push((hit, rect));
                }
                let body_top = top + (HEAD_H * unit).round() as i32;
                if !self.stage.is_empty() {
                    let visible = self.stage.len().min(MAX_ROWS);
                    rows = visible;
                    let scroll = self.scroll.min(self.max_scroll());
                    let row_h = (ROW_H * unit).round() as i32;
                    let inset = (4.0 * unit).round() as i32;
                    for i in 0..visible {
                        let Some(item) = self.stage.items().get(scroll + i) else {
                            break;
                        };
                        let ry = body_top + i as i32 * row_h;
                        entries.push((
                            BayHit::Row(item.id),
                            RECT {
                                left: panel.left + inset,
                                top: ry,
                                right: panel.right - inset,
                                bottom: ry + row_h,
                            },
                        ));
                    }
                }
                for (hit, rect) in footer_rects(panel, unit) {
                    entries.push((hit, rect));
                }
                entries.push((BayHit::Panel, panel));
            }
        }
        Some(Layout {
            mode: self.mode,
            window,
            panel,
            unit,
            entries,
            rows,
            empty: self.stage.is_empty(),
        })
    }

    fn publish_hits(&self, layout: &Layout) {
        HITS.with(|cell| {
            let mut hits = cell.borrow_mut();
            hits.main = self.main.0;
            hits.bounds = Some(layout.window);
            hits.entries = layout.entries.clone();
            hits.visible = true;
        });
    }

    fn show_frame(&self, (x, y): (i32, i32), alpha: f32) -> Result<()> {
        let Some(frame) = &self.frame else {
            return Ok(());
        };
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.main.show(frame, x, y, a)
    }

    fn render(&mut self, cfg: &Config, from: Option<((i32, i32), f32)>) -> Result<()> {
        if self.mode == Mode::Hidden {
            return self.hide();
        }
        if self.area.is_none()
            && let Ok(point) = context::cursor_pos()
        {
            self.area = area_at(point).ok();
        }
        let Some(layout) = self.compute_layout(cfg) else {
            return Ok(());
        };
        let pix = self.paint_main(cfg, &layout)?;
        let (x, y) = (layout.window.left, layout.window.top);
        self.current_window = Some(layout.window);
        self.frame = Some(pix);
        self.publish_hits(&layout);
        if let Some(((fx, fy), alpha)) = from
            && system_animations_enabled()
        {
            self.motion = Some(Motion {
                from: (fx, fy),
                to: (x, y),
                from_alpha: alpha,
                start: Instant::now(),
            });
            self.show_frame((fx, fy), alpha)
        } else {
            self.motion = None;
            self.show_frame((x, y), 1.0)
        }
    }

    fn hide(&mut self) -> Result<()> {
        self.mode = Mode::Hidden;
        self.open = false;
        self.temporary = None;
        self.near_edge = false;
        self.motion = None;
        self.frame = None;
        self.current_window = None;
        self.hover = None;
        self.main.hide();
        self.close_preview();
        clear_hits();
        Ok(())
    }

    fn open_from_edge(&self, cfg: &Config, edge: Edge) -> Option<(i32, i32)> {
        let layout = self.compute_layout(cfg)?;
        let width = layout.window.right - layout.window.left;
        Some(match edge {
            Edge::Left => (layout.window.left - width, layout.window.top),
            Edge::Right => (layout.window.right, layout.window.top),
        })
    }

    pub fn begin_drag(&mut self) {
        self.during_drag = true;
    }

    /// 拖拽过程中靠近配置边缘时滑出承接；离开且未投放则恢复拖拽前状态。
    pub fn drag_near_edge(
        &mut self,
        area: Area,
        cursor: POINT,
        edge: Edge,
        cfg: &Config,
    ) -> Result<()> {
        if self.dragging_out || matches!(self.mode, Mode::Floating { .. }) {
            return Ok(());
        }
        self.area = Some(area);
        let near_dist = (NEAR_EDGE * area.unit).round() as i32;
        let far_dist = (NEAR_LEAVE * area.unit).round() as i32;
        let (dist, inside) = match edge {
            Edge::Left => (
                cursor.x - area.work.left,
                cursor.x < area.work.left + far_dist,
            ),
            Edge::Right => (
                area.work.right - cursor.x,
                cursor.x > area.work.right - far_dist,
            ),
        };
        let now_near = if self.near_edge {
            inside
        } else {
            dist <= near_dist
        };
        if now_near == self.near_edge {
            return Ok(());
        }
        self.near_edge = now_near;
        if now_near {
            match self.mode {
                Mode::Hidden | Mode::Collapsed => {
                    self.temporary = Some(self.mode);
                    self.mode = Mode::Docked;
                    self.open = true;
                    let from = self.open_from_edge(cfg, edge);
                    self.render(cfg, from.map(|p| (p, 0.0)))
                }
                Mode::Docked if !self.open => {
                    self.open = true;
                    self.render(cfg, None)
                }
                _ => Ok(()),
            }
        } else if let Some(previous) = self.temporary.take() {
            self.restore_mode(previous, cfg)
        } else {
            Ok(())
        }
    }

    /// 拖拽中轻摇唤出：在光标附近弹出，松手后由 end_drag 归位到配置边缘。
    pub fn summon_floating(&mut self, cursor: POINT, area: Area, cfg: &Config) -> Result<()> {
        if self.dragging_out || matches!(self.mode, Mode::Floating { .. }) {
            return Ok(());
        }
        self.area = Some(area);
        let was_visible = self.mode != Mode::Hidden;
        let from = self
            .current_window
            .map(|rect| (rect.left, rect.top))
            .unwrap_or((cursor.x + 16, cursor.y + 16));
        self.temporary = None;
        self.mode = Mode::Floating {
            x: cursor.x,
            y: cursor.y,
        };
        self.open = true;
        self.render(cfg, Some((from, if was_visible { 1.0 } else { 0.0 })))
    }

    pub fn end_drag(&mut self, cfg: &Config) -> Result<()> {
        let was_during = self.during_drag;
        self.during_drag = false;
        let floating = matches!(self.mode, Mode::Floating { .. });
        if !was_during && !floating && self.temporary.is_none() {
            return Ok(());
        }
        self.near_edge = false;
        if floating {
            let from = self.current_window.map(|rect| (rect.left, rect.top));
            if self.stage.is_empty() && cfg.drag_tools.auto_hide_when_empty && !self.pinned {
                return self.hide();
            }
            self.mode = Mode::Docked;
            self.open = true;
            return self.render(cfg, from.map(|p| (p, 1.0)));
        }
        if let Some(previous) = self.temporary.take() {
            return self.restore_mode(previous, cfg);
        }
        if self.stage.is_empty()
            && cfg.drag_tools.auto_hide_when_empty
            && !self.pinned
            && self.mode == Mode::Docked
        {
            return self.hide();
        }
        Ok(())
    }

    fn restore_mode(&mut self, previous: Mode, cfg: &Config) -> Result<()> {
        match previous {
            Mode::Hidden => self.hide(),
            Mode::Collapsed => {
                let from = self.current_window.map(|rect| (rect.left, rect.top));
                self.mode = Mode::Collapsed;
                self.open = false;
                self.render(cfg, from.map(|p| (p, 1.0)))
            }
            Mode::Docked => {
                let from = self.current_window.map(|rect| (rect.left, rect.top));
                self.mode = Mode::Docked;
                self.open = true;
                self.render(cfg, from.map(|p| (p, 1.0)))
            }
            Mode::Floating { .. } => {
                self.mode = Mode::Docked;
                self.render(cfg, None)
            }
        }
    }

    pub fn add_items(&mut self, kinds: Vec<ItemKind>, cfg: &Config) -> Result<()> {
        let added = self.stage.push_many(kinds);
        for id in &added {
            self.prepare_item(*id);
        }
        self.temporary = None;
        if self.stage.is_empty() {
            return Ok(());
        }
        self.open = true;
        let from = self.current_window.map(|rect| (rect.left, rect.top));
        if !matches!(self.mode, Mode::Floating { .. }) {
            let was_hidden = self.mode == Mode::Hidden;
            self.mode = Mode::Docked;
            if was_hidden {
                let from = self.open_from_edge(cfg, cfg.drag_tools.edge);
                return self.render(cfg, from.map(|p| (p, 0.0)));
            }
        }
        let max = self.max_scroll();
        self.scroll = self.scroll.min(max);
        self.render(cfg, from.map(|p| (p, 1.0)))
    }

    fn prepare_item(&mut self, id: u64) {
        let Some(item) = self.stage.get(id).cloned() else {
            return;
        };
        let ItemKind::File(path) = &item.kind else {
            return;
        };
        if item.missing {
            return;
        }
        let icon = crate::radial::icons::extract(&path.to_string_lossy()).ok();
        self.caches.icons.insert(id, icon);
        if is_image_path(path) {
            self.request_thumbnail(id, path.clone());
        }
    }

    fn request_thumbnail(&mut self, id: u64, path: PathBuf) {
        if self.caches.pending.contains(&id) || self.caches.thumbs.contains_key(&id) {
            return;
        }
        let Some(tx) = &self.thumb_tx else {
            return;
        };
        let request = ThumbRequest {
            id,
            path,
            generation: self.caches.generation,
            owner: self.main.0.0 as isize,
        };
        if tx.send(request).is_ok() {
            self.caches.pending.insert(id);
        }
    }

    pub fn drain_thumbs(&mut self, cfg: &Config) -> Result<()> {
        let mut changed = false;
        let mut preview_dirty = false;
        while let Ok(result) = self.thumb_rx.try_recv() {
            if result.generation != self.caches.generation {
                continue;
            }
            self.caches.pending.remove(&result.id);
            if let Some((width, height, rgba)) = result.image
                && let Some(pix) = premultiply_rgba(width, height, &rgba)
            {
                self.caches.thumbs.insert(result.id, pix);
                changed = true;
                if self.preview_item == Some(result.id) {
                    preview_dirty = true;
                }
            }
        }
        if preview_dirty && let Some(id) = self.preview_item {
            self.render_preview(cfg, id)?;
        }
        if changed && self.is_visible() {
            self.render(cfg, None)?;
        }
        Ok(())
    }

    pub fn set_hover(&mut self, hit: Option<BayHit>, cfg: &Config) -> Result<()> {
        let hit = match hit {
            Some(BayHit::Panel) => None,
            other => other,
        };
        if self.hover == hit {
            return Ok(());
        }
        self.hover = hit;
        if self.is_visible() {
            self.render(cfg, None)?;
        }
        Ok(())
    }

    pub fn toggle_pin(&mut self, cfg: &Config) -> Result<()> {
        self.pinned = !self.pinned;
        if self.is_visible() {
            self.render(cfg, None)?;
        }
        Ok(())
    }

    pub fn collapse(&mut self, cfg: &Config) -> Result<()> {
        self.sync_missing();
        self.close_preview();
        self.temporary = None;
        self.near_edge = false;
        if self.stage.is_empty() && cfg.drag_tools.auto_hide_when_empty && !self.pinned {
            return self.hide();
        }
        let from = self.current_window.map(|rect| (rect.left, rect.top));
        self.mode = Mode::Collapsed;
        self.open = false;
        self.render(cfg, from.map(|p| (p, 1.0)))
    }

    pub fn expand(&mut self, cfg: &Config) -> Result<()> {
        self.sync_missing();
        let from = self.current_window.map(|rect| (rect.left, rect.top));
        self.mode = Mode::Docked;
        self.open = true;
        self.temporary = None;
        self.render(cfg, from.map(|p| (p, 1.0)))
    }

    pub fn clear(&mut self, cfg: &Config) -> Result<()> {
        self.stage.clear();
        self.caches.clear();
        self.generation
            .store(self.caches.generation, Ordering::Relaxed);
        self.close_preview();
        self.scroll = 0;
        self.temporary = None;
        self.near_edge = false;
        if cfg.drag_tools.auto_hide_when_empty && !self.pinned {
            return self.hide();
        }
        if self.is_visible() {
            if self.mode != Mode::Collapsed {
                self.mode = Mode::Docked;
                self.open = true;
            }
            self.render(cfg, None)?;
        }
        Ok(())
    }

    pub fn remove(&mut self, id: u64, cfg: &Config) -> Result<()> {
        self.stage.remove(id);
        self.caches.remove(id);
        if self.preview_item == Some(id) {
            self.close_preview();
        }
        let max = self.max_scroll();
        self.scroll = self.scroll.min(max);
        if self.stage.is_empty() && cfg.drag_tools.auto_hide_when_empty && !self.pinned {
            return self.hide();
        }
        if self.is_visible() {
            self.render(cfg, None)?;
        }
        Ok(())
    }

    pub fn scroll_by(&mut self, delta: i32, cfg: &Config) -> Result<()> {
        let max = self.max_scroll();
        if max == 0 || delta == 0 {
            return Ok(());
        }
        let notches = if delta > 0 {
            (delta / 120).max(1)
        } else {
            (delta / 120).min(-1)
        };
        let next = (self.scroll as i32 - notches).clamp(0, max as i32) as usize;
        if next != self.scroll {
            self.scroll = next;
            if self.is_visible() {
                self.render(cfg, None)?;
            }
        }
        Ok(())
    }

    pub fn refresh(&mut self, cfg: &Config) -> Result<()> {
        if self.is_visible() {
            self.render(cfg, None)?;
        }
        Ok(())
    }

    pub fn finish_drag_out(
        &mut self,
        effect: windows::Win32::System::Ole::DROPEFFECT,
        ids: &[u64],
        cfg: &Config,
    ) -> Result<()> {
        self.dragging_out = false;
        if effect.0 != DROPEFFECT_NONE.0 && !self.pinned && cfg.drag_tools.auto_remove_on_drag_out {
            for id in ids {
                self.stage.remove(*id);
                self.caches.remove(*id);
                if self.preview_item == Some(*id) {
                    self.close_preview();
                }
            }
            let max = self.max_scroll();
            self.scroll = self.scroll.min(max);
        }
        self.sync_missing();
        let floating = matches!(self.mode, Mode::Floating { .. });
        let from = self.current_window.map(|rect| (rect.left, rect.top));
        if self.stage.is_empty() && cfg.drag_tools.auto_hide_when_empty && !self.pinned {
            return self.hide();
        }
        if floating {
            self.mode = Mode::Docked;
            self.open = true;
            return self.render(cfg, from.map(|p| (p, 1.0)));
        }
        if self.is_visible() {
            self.render(cfg, None)?;
        }
        Ok(())
    }

    pub fn tick(&mut self, cfg: &Config, now: Instant) -> Result<()> {
        if let Some(motion) = self.motion {
            let t = motion.start.elapsed().as_secs_f32() / ANIM_SECS;
            if t >= 1.0 {
                self.motion = None;
                self.show_frame(motion.to, 1.0)?;
            } else {
                let eased = critically_damped(t);
                let x = motion.from.0 as f32 + (motion.to.0 - motion.from.0) as f32 * eased;
                let y = motion.from.1 as f32 + (motion.to.1 - motion.from.1) as f32 * eased;
                let alpha = motion.from_alpha + (1.0 - motion.from_alpha) * eased;
                self.show_frame((x.round() as i32, y.round() as i32), alpha)?;
            }
        }
        if self.preview_item.is_some()
            && unsafe { GetForegroundWindow() } != self.preview_fg
            && self.preview_rect.is_some()
        {
            self.close_preview();
        }
        if self.wants_poll() && now.duration_since(self.last_poll) >= POLL {
            self.last_poll = now;
            self.refresh_missing(cfg)?;
        }
        Ok(())
    }

    pub fn close_preview(&mut self) {
        self.preview_item = None;
        self.preview_rect = None;
        self.preview.hide();
        HITS.with(|cell| cell.borrow_mut().preview_open = false);
    }

    pub fn show_preview(&mut self, id: u64, cfg: &Config) -> Result<()> {
        self.refresh_missing(cfg)?;
        if self.stage.get(id).is_none() {
            return Ok(());
        }
        self.preview_fg = unsafe { GetForegroundWindow() };
        self.render_preview(cfg, id)
    }

    fn render_preview(&mut self, cfg: &Config, id: u64) -> Result<()> {
        let Some(item) = self.stage.get(id).cloned() else {
            self.close_preview();
            return Ok(());
        };
        let Some(area) = self.area else {
            return Ok(());
        };
        let unit = area.unit;
        let palette = BrandPalette::radial(cfg);
        let face = self.font.face()?;
        let margin = (10.0 * unit).round();
        let pad = (14.0 * unit).round();
        let card_w = (PREVIEW_W * unit).round();
        let inner = card_w - 2.0 * pad;
        let title_px = 13.5 * unit;
        let body_px = 12.0 * unit;
        let meta_px = 10.5 * unit;

        let mut blocks: Vec<PreviewBlock> = Vec::new();
        push_lines(
            &mut blocks,
            &face,
            &item.title(),
            title_px,
            palette.fg,
            1,
            inner,
        );
        blocks.push(PreviewBlock::Gap(6.0 * unit));
        if item.missing {
            push_lines(
                &mut blocks,
                &face,
                "原文件已不存在",
                body_px,
                palette.muted,
                2,
                inner,
            );
        } else {
            match &item.kind {
                ItemKind::File(path) => {
                    if let Some(thumb) = self.caches.thumbs.get(&id) {
                        blocks.push(PreviewBlock::Image(
                            thumb.clone(),
                            (260.0 * unit).min(inner),
                            190.0 * unit,
                        ));
                        blocks.push(PreviewBlock::Gap(8.0 * unit));
                    } else {
                        blocks.push(PreviewBlock::Glyph(Glyph::File, 48.0 * unit, palette.muted));
                        blocks.push(PreviewBlock::Gap(4.0 * unit));
                    }
                    push_lines(
                        &mut blocks,
                        &face,
                        &path.to_string_lossy(),
                        meta_px,
                        palette.muted,
                        4,
                        inner,
                    );
                }
                ItemKind::Link(url) => {
                    push_lines(
                        &mut blocks,
                        &face,
                        url.as_str(),
                        body_px,
                        palette.accent,
                        6,
                        inner,
                    );
                }
                ItemKind::Text(text) => {
                    let preview: String = text.chars().take(2000).collect();
                    push_lines(&mut blocks, &face, &preview, body_px, palette.fg, 10, inner);
                }
            }
        }
        let content_h: f32 = blocks.iter().map(PreviewBlock::height).sum::<f32>() + 2.0 * pad;
        let full_w = (card_w + 2.0 * margin).round().max(1.0) as u32;
        let full_h = (content_h + 2.0 * margin).round().max(1.0) as u32;
        let mut pix = Pixmap::new(full_w, full_h).context("预览窗口尺寸无效")?;
        let palette_paint = |color: u32| ink(color);
        if let Some(shadow) =
            rounded_rect(margin, margin + 3.0 * unit, card_w, content_h, 12.0 * unit)
        {
            let mut paint = Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color_rgba8(0, 0, 0, 36);
            pix.fill_path(
                &shadow,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        let Some(body) = rounded_rect(margin, margin, card_w, content_h, 12.0 * unit) else {
            return Ok(());
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color(ink(palette.popover));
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
        let mut y = margin + pad;
        let left = margin + pad;
        let line_h = |px: f32| px * 1.5;
        for block in blocks {
            match block {
                PreviewBlock::Lines(lines, px, color) => {
                    let lh = line_h(px);
                    for (i, line) in lines.iter().enumerate() {
                        draw_text_left(
                            &face,
                            &mut pix,
                            line,
                            left,
                            y + i as f32 * lh + lh / 2.0,
                            px,
                            inner,
                            ink(color),
                        );
                    }
                    y += lines.len() as f32 * lh;
                }
                PreviewBlock::Image(image, max_w, max_h) => {
                    let iw = image.width() as f32;
                    let ih = image.height() as f32;
                    if iw <= 0.0 || ih <= 0.0 {
                        continue;
                    }
                    let scale = (max_w / iw).min(max_h / ih);
                    let dw = iw * scale;
                    let dh = ih * scale;
                    let dx = left + (inner - dw) / 2.0;
                    let transform = Transform::from_scale(scale, scale).post_translate(dx, y);
                    pix.draw_pixmap(
                        0,
                        0,
                        image.as_ref(),
                        &PixmapPaint {
                            quality: FilterQuality::Bicubic,
                            ..Default::default()
                        },
                        transform,
                        None,
                    );
                    y += dh;
                }
                PreviewBlock::Glyph(glyph, size, color) => {
                    draw_glyph(
                        &mut pix,
                        glyph,
                        left + (inner - size) / 2.0,
                        y,
                        size,
                        unit,
                        ink(color),
                    );
                    y += size;
                }
                PreviewBlock::Gap(height) => y += height,
            }
        }
        let gap = (10.0 * unit).round() as i32;
        let work_margin = (8.0 * unit).round() as i32;
        let full_w_i = full_w as i32;
        let full_h_i = full_h as i32;
        let (mut px, mut py) = if let Some(main) = self.current_window {
            let near_right = (main.left + main.right) / 2 > area.work.left + area.width / 2;
            let mut x = if near_right {
                let candidate = main.left - gap - full_w_i;
                if candidate >= area.work.left + work_margin {
                    candidate
                } else {
                    main.right + gap
                }
            } else {
                let candidate = main.right + gap;
                if candidate + full_w_i <= area.work.right - work_margin {
                    candidate
                } else {
                    main.left - gap - full_w_i
                }
            };
            if x < area.work.left + work_margin || x + full_w_i > area.work.right - work_margin {
                x = area.work.right - work_margin - full_w_i;
            }
            (x, main.top)
        } else {
            (
                area.work.right - work_margin - full_w_i,
                area.work.top + work_margin,
            )
        };
        let max_x = (area.work.right - work_margin - full_w_i).max(area.work.left + work_margin);
        let max_y = (area.work.bottom - work_margin - full_h_i).max(area.work.top + work_margin);
        px = px.clamp(area.work.left + work_margin, max_x);
        py = py.clamp(area.work.top + work_margin, max_y);
        let _ = palette_paint;
        self.preview.show(&pix, px, py, 255)?;
        self.preview_item = Some(id);
        self.preview_rect = Some(RECT {
            left: px,
            top: py,
            right: px + full_w_i,
            bottom: py + full_h_i,
        });
        HITS.with(|cell| cell.borrow_mut().preview_open = true);
        Ok(())
    }

    pub fn context_menu(&mut self, id: u64, owner: HWND, cfg: &Config) -> Result<()> {
        self.refresh_missing(cfg)?;
        let Some(item) = self.stage.get(id).cloned() else {
            return Ok(());
        };
        let menu = unsafe { CreatePopupMenu()? };
        let _menu_guard = DestroyMenuOnDrop(menu);
        unsafe {
            if item.missing {
                append_menu(menu, 6, "移出暂存")?;
            } else {
                append_menu(menu, 1, "快速查看")?;
                append_menu(menu, 2, "打开")?;
                if item.is_file() {
                    append_menu(menu, 3, "在文件资源管理器中显示")?;
                }
                append_menu(menu, 4, "复制文件")?;
                append_menu(menu, 5, "复制路径")?;
                AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
                append_menu(menu, 6, "移出暂存")?;
            }
        }
        let guard = MenuGuard::enter();
        unsafe {
            let _ = SetForegroundWindow(owner);
        }
        let cursor = context::cursor_pos()?;
        let command = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                cursor.x,
                cursor.y,
                Some(0),
                owner,
                None,
            )
        };
        let command = command.0 as usize;
        drop(guard);
        match command {
            1 => self.show_preview(id, cfg)?,
            2 => {
                self.close_preview();
                drag_source::open_item(owner, &item)?;
            }
            3 => {
                if let Some(path) = item.path() {
                    drag_source::reveal(path)?;
                }
            }
            4 => drag_source::copy_items(owner, &[&item])?,
            5 => crate::actions::selection::copy_text(owner, &item.path_text())?,
            6 => self.remove(id, cfg)?,
            _ => {}
        }
        Ok(())
    }

    fn paint_main(&self, cfg: &Config, layout: &Layout) -> Result<Pixmap> {
        let palette = BrandPalette::radial(cfg);
        let unit = layout.unit;
        let w = (layout.window.right - layout.window.left).max(1) as u32;
        let h = (layout.window.bottom - layout.window.top).max(1) as u32;
        let mut pix = Pixmap::new(w, h).context("暂存舱尺寸无效")?;
        let ox = (layout.panel.left - layout.window.left) as f32;
        let oy = (layout.panel.top - layout.window.top) as f32;
        let pw = (layout.panel.right - layout.panel.left) as f32;
        let ph = (layout.panel.bottom - layout.panel.top) as f32;
        let collapsed = layout.mode == Mode::Collapsed;
        let radius = if collapsed { pw / 2.0 } else { 12.0 * unit };
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        if !collapsed {
            for (dy, alpha) in [(2.5 * unit, 52u8), (6.0 * unit, 26u8)] {
                if let Some(shadow) = rounded_rect(ox, oy + dy, pw, ph, radius) {
                    paint.set_color_rgba8(0, 0, 0, alpha);
                    pix.fill_path(
                        &shadow,
                        &paint,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
            }
        }
        let Some(body) = rounded_rect(ox, oy, pw, ph, radius) else {
            return Ok(pix);
        };
        paint.set_color(ink(palette.popover));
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
        let face = self.font.face()?;
        if collapsed {
            let count = self.stage.len().clamp(1, 5);
            let cx = ox + pw / 2.0;
            let spacing = 8.0 * unit;
            let total = (count.saturating_sub(1)) as f32 * spacing;
            let color = if self.stage.is_empty() {
                palette.muted
            } else {
                palette.accent
            };
            for i in 0..count {
                let cy = oy + ph / 2.0 - total / 2.0 + i as f32 * spacing;
                if let Some(dot) = circle_path(cx, cy, 2.2 * unit) {
                    paint.set_color(ink(color));
                    pix.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
                }
            }
            return Ok(pix);
        }
        let head_center = oy + (HEAD_H * unit) / 2.0;
        draw_text_left(
            &face,
            &mut pix,
            TITLE,
            ox + 14.0 * unit,
            head_center,
            13.0 * unit,
            pw - 110.0 * unit,
            ink(palette.fg),
        );
        for (hit, rect) in header_rects(layout.panel, unit) {
            let hx = (rect.left - layout.window.left) as f32;
            let hy = (rect.top - layout.window.top) as f32;
            let hw = (rect.right - rect.left) as f32;
            if self.hover == Some(hit)
                && let Some(hl) = rounded_rect(
                    hx + 1.0 * unit,
                    hy + 1.0 * unit,
                    hw - 2.0 * unit,
                    hw - 2.0 * unit,
                    7.0 * unit,
                )
            {
                paint.set_color(ink(palette.hover));
                pix.fill_path(&hl, &paint, FillRule::Winding, Transform::identity(), None);
            }
            let icon_size = 16.0 * unit;
            let color = match hit {
                BayHit::Pin if self.pinned => palette.accent,
                _ => palette.fg,
            };
            let glyph = match hit {
                BayHit::Pin => Glyph::Pin,
                BayHit::Collapse => Glyph::Collapse,
                BayHit::Clear => Glyph::Trash,
                _ => continue,
            };
            draw_glyph(
                &mut pix,
                glyph,
                hx + (hw - icon_size) / 2.0,
                hy + (hw - icon_size) / 2.0,
                icon_size,
                unit,
                ink(color),
            );
        }
        let body_top = oy + (HEAD_H * unit).round();
        if layout.empty {
            let size = 28.0 * unit;
            let cx = ox + pw / 2.0;
            let cy = body_top + (EMPTY_H * unit) / 2.0;
            draw_glyph(
                &mut pix,
                Glyph::Tray,
                cx - size / 2.0,
                cy - size / 2.0,
                size,
                unit,
                ink(palette.muted),
            );
        } else {
            let row_h = (ROW_H * unit).round();
            let inset = (4.0 * unit).round();
            let scroll = self.scroll.min(self.max_scroll());
            for i in 0..layout.rows {
                let Some(item) = self.stage.items().get(scroll + i) else {
                    break;
                };
                let ry = body_top + i as f32 * row_h;
                let rx = ox + inset;
                let rw = pw - 2.0 * inset;
                if self.hover == Some(BayHit::Row(item.id))
                    && let Some(hl) = rounded_rect(
                        rx + 2.0 * unit,
                        ry + 2.0 * unit,
                        rw - 4.0 * unit,
                        row_h - 4.0 * unit,
                        8.0 * unit,
                    )
                {
                    paint.set_color(ink(palette.hover));
                    pix.fill_path(&hl, &paint, FillRule::Winding, Transform::identity(), None);
                }
                let box_size = 32.0 * unit;
                let bx = rx + 10.0 * unit;
                let by = ry + (row_h - box_size) / 2.0;
                self.draw_row_icon(&mut pix, item, bx, by, box_size, unit, palette);
                let tx = bx + box_size + 9.0 * unit;
                let tw = ((rx + rw - 10.0 * unit) - tx).max(8.0);
                let (title_color, detail_color) = if item.missing {
                    (palette.muted, palette.muted)
                } else {
                    (palette.fg, palette.muted)
                };
                draw_text_left(
                    &face,
                    &mut pix,
                    &item.title(),
                    tx,
                    ry + row_h * 0.37,
                    12.5 * unit,
                    tw,
                    ink(title_color),
                );
                draw_text_left(
                    &face,
                    &mut pix,
                    &item.detail(),
                    tx,
                    ry + row_h * 0.68,
                    10.5 * unit,
                    tw,
                    ink(detail_color),
                );
            }
        }
        for (hit, rect) in footer_rects(layout.panel, unit) {
            let fx = (rect.left - layout.window.left) as f32;
            let fy = (rect.top - layout.window.top) as f32;
            let fw = (rect.right - rect.left) as f32;
            let fh = (rect.bottom - rect.top) as f32;
            let enabled = !self.stage.is_empty();
            if enabled
                && self.hover == Some(hit)
                && let Some(hl) = rounded_rect(
                    fx + 2.0 * unit,
                    fy + 2.0 * unit,
                    fw - 4.0 * unit,
                    fh - 4.0 * unit,
                    8.0 * unit,
                )
            {
                paint.set_color(ink(palette.hover));
                pix.fill_path(&hl, &paint, FillRule::Winding, Transform::identity(), None);
            }
            let label = match hit {
                BayHit::DragAll => "拖出全部",
                BayHit::CopyAll => "复制全部",
                _ => continue,
            };
            let color = if enabled { palette.fg } else { palette.muted };
            draw_centered_text(
                &face,
                &mut pix,
                label,
                (fx + fw / 2.0, fy + fh / 2.0),
                (12.0 * unit, fw - 12.0 * unit),
                ink(color),
            );
        }
        Ok(pix)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_row_icon(
        &self,
        pix: &mut Pixmap,
        item: &StagedItem,
        x: f32,
        y: f32,
        size: f32,
        unit: f32,
        palette: BrandPalette,
    ) {
        match &item.kind {
            ItemKind::File(_) => {
                if item.missing {
                    draw_glyph(pix, Glyph::File, x, y, size, unit, ink(palette.muted));
                } else if let Some(thumb) = self.caches.thumbs.get(&item.id) {
                    draw_pixmap_fit(pix, thumb, x, y, size, size, 4.0 * unit);
                } else if let Some(Some(icon)) = self.caches.icons.get(&item.id) {
                    draw_pixmap_fit(pix, icon, x, y, size, size, 0.0);
                } else {
                    draw_glyph(pix, Glyph::File, x, y, size, unit, ink(palette.fg));
                }
            }
            ItemKind::Link(_) => draw_glyph(
                pix,
                Glyph::Link,
                x,
                y,
                size,
                unit,
                ink(if item.missing {
                    palette.muted
                } else {
                    palette.accent
                }),
            ),
            ItemKind::Text(_) => draw_glyph(pix, Glyph::Text, x, y, size, unit, ink(palette.fg)),
        }
    }
}

impl Drop for Bay {
    fn drop(&mut self) {
        self.generation.store(u64::MAX, Ordering::Relaxed);
        self.thumb_tx = None;
        self.close_preview();
        self.motion = None;
        self.frame = None;
        self.caches.clear();
        clear_hits();
    }
}

struct DestroyMenuOnDrop(HMENU);
impl Drop for DestroyMenuOnDrop {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}

struct MenuGuard;
impl MenuGuard {
    fn enter() -> Self {
        super::set_menu_open(true);
        Self
    }
}
impl Drop for MenuGuard {
    fn drop(&mut self) {
        super::set_menu_open(false);
    }
}

fn append_menu(menu: HMENU, id: usize, label: &str) -> Result<()> {
    let buffer: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { AppendMenuW(menu, MF_STRING, id, PCWSTR(buffer.as_ptr())) }
        .context("无法构建暂存舱菜单")?;
    Ok(())
}

enum PreviewBlock {
    Lines(Vec<String>, f32, u32),
    Image(Pixmap, f32, f32),
    Glyph(Glyph, f32, u32),
    Gap(f32),
}

impl PreviewBlock {
    fn height(&self) -> f32 {
        match self {
            Self::Lines(lines, px, _) => lines.len() as f32 * px * 1.5,
            Self::Image(image, max_w, max_h) => {
                let iw = image.width() as f32;
                let ih = image.height() as f32;
                if iw <= 0.0 || ih <= 0.0 {
                    0.0
                } else {
                    ih * (max_w / iw).min(max_h / ih)
                }
            }
            Self::Glyph(_, size, _) => *size,
            Self::Gap(height) => *height,
        }
    }
}

fn push_lines(
    blocks: &mut Vec<PreviewBlock>,
    face: &FontRef<'_>,
    text: &str,
    px: f32,
    color: u32,
    max_lines: usize,
    max_width: f32,
) {
    let lines = wrap_text(face, text, px, max_width, max_lines);
    blocks.push(PreviewBlock::Lines(lines, px, color));
}

fn ink(color: u32) -> Color {
    let [r, g, b] = hex_rgb(color);
    Color::from_rgba8(r, g, b, 255)
}

#[derive(Clone, Copy)]
enum Glyph {
    Pin,
    Collapse,
    Trash,
    Link,
    Text,
    File,
    Tray,
}

fn draw_glyph(pix: &mut Pixmap, glyph: Glyph, x: f32, y: f32, size: f32, unit: f32, color: Color) {
    let scale = size / 24.0;
    if scale <= 0.0 {
        return;
    }
    let mut pb = PathBuilder::new();
    match glyph {
        Glyph::Pin => {
            pb.move_to(8.0, 4.0);
            pb.line_to(16.0, 4.0);
            pb.move_to(9.0, 4.0);
            pb.line_to(10.0, 11.0);
            pb.line_to(7.0, 15.0);
            pb.line_to(17.0, 15.0);
            pb.line_to(14.0, 11.0);
            pb.line_to(15.0, 4.0);
            pb.move_to(12.0, 15.0);
            pb.line_to(12.0, 21.0);
        }
        Glyph::Collapse => {
            pb.move_to(9.0, 6.0);
            pb.line_to(15.0, 12.0);
            pb.line_to(9.0, 18.0);
        }
        Glyph::Trash => {
            pb.move_to(5.0, 7.0);
            pb.line_to(19.0, 7.0);
            pb.move_to(9.0, 7.0);
            pb.line_to(9.0, 5.0);
            pb.line_to(15.0, 5.0);
            pb.line_to(15.0, 7.0);
            pb.move_to(7.0, 7.0);
            pb.line_to(8.0, 20.0);
            pb.line_to(16.0, 20.0);
            pb.line_to(17.0, 7.0);
            pb.move_to(10.0, 11.0);
            pb.line_to(10.0, 16.0);
            pb.move_to(14.0, 11.0);
            pb.line_to(14.0, 16.0);
        }
        Glyph::Link => {
            circle_subpath(&mut pb, 12.0, 12.0, 8.0);
            pb.move_to(4.0, 12.0);
            pb.line_to(20.0, 12.0);
            pb.move_to(12.0, 4.0);
            pb.cubic_to(8.0, 8.0, 8.0, 16.0, 12.0, 20.0);
            pb.move_to(12.0, 4.0);
            pb.cubic_to(16.0, 8.0, 16.0, 16.0, 12.0, 20.0);
        }
        Glyph::Text => {
            pb.move_to(5.0, 7.0);
            pb.line_to(19.0, 7.0);
            pb.move_to(5.0, 12.0);
            pb.line_to(19.0, 12.0);
            pb.move_to(5.0, 17.0);
            pb.line_to(14.0, 17.0);
        }
        Glyph::File => {
            pb.move_to(7.0, 3.0);
            pb.line_to(14.0, 3.0);
            pb.line_to(19.0, 8.0);
            pb.line_to(19.0, 21.0);
            pb.line_to(7.0, 21.0);
            pb.close();
            pb.move_to(14.0, 3.0);
            pb.line_to(14.0, 8.0);
            pb.line_to(19.0, 8.0);
        }
        Glyph::Tray => {
            pb.move_to(4.0, 14.0);
            pb.line_to(4.0, 19.0);
            pb.line_to(20.0, 19.0);
            pb.line_to(20.0, 14.0);
            pb.move_to(4.0, 14.0);
            pb.line_to(7.0, 7.0);
            pb.line_to(17.0, 7.0);
            pb.line_to(20.0, 14.0);
            pb.move_to(9.0, 14.0);
            pb.line_to(15.0, 14.0);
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
            width: 1.8 * unit / scale,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        },
        Transform::from_scale(scale, scale).post_translate(x, y),
        None,
    );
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

fn circle_path(cx: f32, cy: f32, r: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    circle_subpath(&mut pb, cx, cy, r);
    pb.finish()
}

fn draw_pixmap_fit(
    pix: &mut Pixmap,
    image: &Pixmap,
    x: f32,
    y: f32,
    box_w: f32,
    box_h: f32,
    pad: f32,
) {
    let iw = image.width() as f32;
    let ih = image.height() as f32;
    if iw <= 0.0 || ih <= 0.0 {
        return;
    }
    let avail_w = (box_w - 2.0 * pad).max(1.0);
    let avail_h = (box_h - 2.0 * pad).max(1.0);
    let scale = (avail_w / iw).min(avail_h / ih);
    let dw = iw * scale;
    let dh = ih * scale;
    let dx = x + (box_w - dw) / 2.0;
    let dy = y + (box_h - dh) / 2.0;
    let transform = Transform::from_scale(scale, scale).post_translate(dx, dy);
    pix.draw_pixmap(
        0,
        0,
        image.as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..Default::default()
        },
        transform,
        None,
    );
}

fn font_scale(face: &FontRef<'_>, px_size: f32) -> f32 {
    px_size * face.height_unscaled() / face.units_per_em().unwrap_or(1000.0)
}

/// 左对齐单行文字，超出宽度时截断并补省略号，返回实际绘制宽度。
#[allow(clippy::too_many_arguments)]
fn draw_text_left(
    face: &FontRef<'_>,
    pix: &mut Pixmap,
    text: &str,
    x: f32,
    center_y: f32,
    px_size: f32,
    max_width: f32,
    color: Color,
) -> f32 {
    let font = face.as_scaled(font_scale(face, px_size));
    let mut glyphs = Vec::new();
    let mut width = 0.0f32;
    let max_width = max_width.max(0.0);
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            continue;
        }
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
        let glyph = id.with_scale_and_position(font.scale(), point(x + offset, baseline));
        let Some(outline) = face.outline_glyph(glyph) else {
            continue;
        };
        let min = outline.px_bounds().min;
        outline.draw(|gx, gy, coverage| {
            let gx_i = min.x as i32 + gx as i32;
            let gy_i = min.y as i32 + gy as i32;
            if gx_i < 0 || gy_i < 0 || gx_i >= pix.width() as i32 || gy_i >= pix.height() as i32 {
                return;
            }
            let k = (gy_i as usize * stride + gx_i as usize) * 4;
            let dst = &mut pix.data_mut()[k..k + 4];
            for (out, src) in dst
                .iter_mut()
                .zip([rgb.red(), rgb.green(), rgb.blue(), 255])
            {
                *out = (*out as f32 * (1.0 - coverage) + src as f32 * coverage).round() as u8;
            }
        });
    }
    width
}

/// 贪心按字符换行；达到行数上限时在末行追加省略号。
fn wrap_text(
    face: &FontRef<'_>,
    text: &str,
    px_size: f32,
    max_width: f32,
    max_lines: usize,
) -> Vec<String> {
    let font = face.as_scaled(font_scale(face, px_size));
    let max_lines = max_lines.max(1);
    let max_width = max_width.max(1.0);
    let raw_lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let mut truncated = false;
    let mut line_index = 0usize;
    while line_index < raw_lines.len() && out.len() < max_lines {
        let chars: Vec<char> = raw_lines[line_index].chars().collect();
        if chars.is_empty() {
            out.push(String::new());
            line_index += 1;
            continue;
        }
        let mut start = 0usize;
        while start < chars.len() && out.len() < max_lines {
            let mut current = String::new();
            let mut width = 0.0f32;
            let mut prev: Option<GlyphId> = None;
            let mut i = start;
            while i < chars.len() {
                let id = font.glyph_id(chars[i]);
                let kern = prev.map_or(0.0, |p| font.kern(p, id));
                let adv = font.h_advance(id);
                if !current.is_empty() && width + kern + adv > max_width {
                    break;
                }
                width += kern + adv;
                current.push(chars[i]);
                prev = Some(id);
                i += 1;
            }
            if current.is_empty() && i == start {
                current.push(chars[start]);
                i = start + 1;
            }
            out.push(current);
            start = i;
        }
        if start < chars.len() {
            truncated = true;
        }
        line_index += 1;
        if out.len() >= max_lines && (start < chars.len() || line_index < raw_lines.len()) {
            truncated = true;
        }
    }
    if out.len() >= max_lines && line_index < raw_lines.len() {
        truncated = true;
    }
    if truncated && let Some(last) = out.last_mut() {
        last.push('…');
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out.truncate(max_lines);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_caches_releases_icons_thumbnails_and_pending() {
        let pix = Pixmap::new(4, 4).unwrap();
        let mut caches = Caches::default();
        caches.icons.insert(1, Some(pix.clone()));
        caches.thumbs.insert(2, pix);
        caches.pending.insert(3);
        let generation = caches.generation;
        assert!(!caches.is_empty());
        caches.clear();
        assert!(caches.is_empty());
        assert_eq!(caches.generation, generation.wrapping_add(1));
    }

    #[test]
    fn removing_item_releases_its_own_cached_resources_only() {
        let pix = Pixmap::new(2, 2).unwrap();
        let mut caches = Caches::default();
        caches.icons.insert(1, Some(pix.clone()));
        caches.thumbs.insert(1, pix.clone());
        caches.pending.insert(1);
        caches.icons.insert(2, Some(pix.clone()));
        caches.thumbs.insert(2, pix);
        caches.remove(1);
        assert!(!caches.icons.contains_key(&1));
        assert!(!caches.thumbs.contains_key(&1));
        assert!(!caches.pending.contains(&1));
        assert!(caches.icons.contains_key(&2));
        assert!(caches.thumbs.contains_key(&2));
    }

    #[test]
    fn thumbnails_are_premultiplied_for_tiny_skia() {
        let pix = premultiply_rgba(1, 1, &[200, 100, 50, 128]).unwrap();
        let data = pix.data();
        assert_eq!(data[0], 100);
        assert_eq!(data[1], 50);
        assert_eq!(data[2], 25);
        assert_eq!(data[3], 128);
        assert!(premultiply_rgba(1, 1, &[1, 2, 3]).is_none());
    }
}
