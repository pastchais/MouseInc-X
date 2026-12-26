//! 拖拽暂存舱：边缘停靠浮层、轻摇弹出、点按就地弹出、条目查看与右键操作。
//! 只保存路径/链接/文本引用，缩略图与系统图标在后台线程按需加载并在清空、移除或卸载时释放。
use super::{
    EVENT, Edge, drag_source, relocate, search,
    stage::{Filter, ItemKind, ItemList, PushReport, Stage, StagedItem},
};
use crate::{
    config::Config,
    gesture::{
        overlay::{FontFile, draw_centered_text_cached, rounded_rect},
        trigger,
    },
    modules::context,
    pointer::detector::critically_damped,
    radial::overlay::Overlay,
    theme::{BrandPalette, hex_rgb, system_animations_enabled},
};
use ab_glyph::{Font, FontRef, GlyphId, ScaleFont, point};
use anyhow::{Context, Result, ensure};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint,
    Stroke, Transform,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
            Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE},
        },
        UI::WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
            GetForegroundWindow, HMENU, HTCLIENT, HTTRANSPARENT, IDC_ARROW, LoadCursorW,
            MA_NOACTIVATE, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, RegisterClassW,
            SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
            WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WindowFromPoint,
        },
    },
    core::{PCWSTR, w},
};

const BAY_CLASS: PCWSTR = w!("MouseIncX.DragBay");
const MARGIN: f32 = 12.0;
const PANEL_W: f32 = 248.0;
const HEAD_H: f32 = 40.0;
const SEARCH_H: f32 = 36.0;
const ROW_H: f32 = 52.0;
const FOOT_H: f32 = 42.0;
const EMPTY_H: f32 = 76.0;
const MAX_ROWS: usize = 6;
const STRIP_W: f32 = 14.0;
const STRIP_H: f32 = 96.0;
const NEAR_EDGE: f32 = 48.0;
const EXPANDED_LEAVE_EXTRA: f32 = 32.0;
const WINDOW_PAD_DP: f32 = 24.0;
const APPROACH_START_MIN_DP: f32 = 64.0;
const APPROACH_DELTA_MIN_DP: f32 = 24.0;
const PREVIEW_W: f32 = 300.0;
const ANIM_SECS: f32 = 0.16;
const POLL: Duration = Duration::from_secs(2);
const FEEDBACK_DURATION: Duration = Duration::from_secs(2);
const TITLE: &str = "拖拽暂存";

fn drop_feedback(report: &PushReport) -> String {
    let mut parts = Vec::with_capacity(3);
    if !report.added.is_empty() {
        parts.push(format!("收{}", report.added.len()));
    }
    if report.duplicates > 0 {
        parts.push(format!("重复{}", report.duplicates));
    }
    if report.full > 0 {
        parts.push(format!("满额未收{}", report.full));
    }
    if parts.is_empty() {
        "没有可暂存内容".into()
    } else {
        parts.join(" · ")
    }
}

unsafe extern "system" fn bay_wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_NCHITTEST => {
                let pt = POINT {
                    x: (l.0 & 0xffff) as i16 as i32,
                    y: ((l.0 >> 16) & 0xffff) as i16 as i32,
                };
                // 阴影透明边距直接透传，不吞底层窗口点击与右键。
                let in_panel = HITS.with(|cell| {
                    cell.try_borrow().ok().is_some_and(|hits| {
                        hits.visible
                            && hits.main == hwnd
                            && hits.panel.is_some_and(|panel| contains(panel, pt))
                    })
                });
                if in_panel {
                    LRESULT(HTCLIENT as isize)
                } else {
                    LRESULT(HTTRANSPARENT as isize)
                }
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
}

fn ensure_bay_class() -> Result<()> {
    static CLASS_INIT: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    match CLASS_INIT.get_or_init(|| unsafe {
        let hinst = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => return Err(e.to_string()),
        };
        let cursor = match LoadCursorW(None, IDC_ARROW) {
            Ok(c) => c,
            Err(e) => return Err(e.to_string()),
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(bay_wnd_proc),
            lpszClassName: BAY_CLASS,
            hInstance: hinst.into(),
            hCursor: cursor,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err("拖拽暂存窗口类注册失败".into());
        }
        Ok(())
    }) {
        Ok(()) => Ok(()),
        Err(msg) => anyhow::bail!("{msg}"),
    }
}

fn create_bay_window() -> Result<HWND> {
    ensure_bay_class()?;
    let flags = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let hwnd = unsafe {
        CreateWindowExW(
            flags,
            BAY_CLASS,
            w!("MouseInc-X 拖拽暂存"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(GetModuleHandleW(None)?.into()),
            None,
        )?
    };
    ensure!(!hwnd.is_invalid(), "创建暂存舱窗口失败");
    Ok(hwnd)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum BayHit {
    Row(u64),
    Search,
    ClearSearch,
    Filter,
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
    pub screen: RECT,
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
    Ok(Area {
        screen,
        work,
        unit,
        width,
    })
}

#[derive(Default)]
struct HitState {
    main: HWND,
    edit: HWND,
    bounds: Option<RECT>,
    panel: Option<RECT>,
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

fn inflate(rect: RECT, pad: i32) -> RECT {
    RECT {
        left: rect.left - pad,
        top: rect.top - pad,
        right: rect.right + pad,
        bottom: rect.bottom + pad,
    }
}

/// 只有指针落在暂存舱面板内且命中已登记热区时才算命中，避免阴影边距遮挡后方窗口。
pub(super) fn hit_test(point: POINT) -> Option<BayHit> {
    HITS.with(|cell| {
        let hits = cell.borrow();
        if !hits.visible || !hits.panel.is_some_and(|panel| contains(panel, point)) {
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
            && hits.panel.is_some_and(|panel| contains(panel, point))
            && unsafe { WindowFromPoint(point) } == hits.main
    })
}

pub(super) fn preview_open() -> bool {
    HITS.with(|cell| cell.borrow().preview_open)
}

pub(super) fn visible() -> bool {
    HITS.with(|cell| cell.borrow().visible)
}

pub(super) fn over_editor(point: POINT) -> bool {
    HITS.with_borrow(|hits| {
        !hits.edit.is_invalid() && unsafe { WindowFromPoint(point) } == hits.edit
    })
}

fn clear_hits() {
    HITS.with(|cell| {
        let mut hits = cell.borrow_mut();
        hits.main = HWND::default();
        hits.edit = HWND::default();
        hits.bounds = None;
        hits.panel = None;
        hits.entries.clear();
        hits.visible = false;
        hits.preview_open = false;
    });
}

/// 缓存释放后可观测地递增代次，后台图标/缩略图结果据此丢弃过期数据。
#[derive(Default)]
struct Caches {
    generation: u64,
    icons: HashMap<u64, Option<Pixmap>>,
    thumbs: HashMap<u64, Pixmap>,
    pending_icons: HashSet<u64>,
    pending: HashSet<u64>,
}

impl Caches {
    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.icons.clear();
        self.thumbs.clear();
        self.pending_icons.clear();
        self.pending.clear();
    }

    fn remove(&mut self, id: u64) {
        self.icons.remove(&id);
        self.thumbs.remove(&id);
        self.pending_icons.remove(&id);
        self.pending.remove(&id);
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.icons.is_empty()
            && self.thumbs.is_empty()
            && self.pending_icons.is_empty()
            && self.pending.is_empty()
    }
}

enum WorkerRequest {
    OpenFile {
        path: PathBuf,
        reveal: bool,
        owner: isize,
    },
    Icon {
        id: u64,
        path: PathBuf,
        generation: u64,
        owner: isize,
    },
    #[cfg(feature = "settings-ui")]
    Thumb {
        id: u64,
        path: PathBuf,
        generation: u64,
        owner: isize,
    },
    CheckMissing {
        files: Vec<(u64, PathBuf)>,
        generation: u64,
        owner: isize,
    },
}

struct DialogRequest {
    request: relocate::Request,
    generation: u64,
    owner: isize,
}

enum WorkerResult {
    Relocate {
        generation: u64,
        result: Result<Vec<relocate::Change>>,
    },
    OpenFailed(anyhow::Error),
    Icon {
        id: u64,
        generation: u64,
        image: Option<Pixmap>,
    },
    #[cfg(feature = "settings-ui")]
    Thumb {
        id: u64,
        generation: u64,
        image: Option<(u32, u32, Vec<u8>)>,
    },
    Missing {
        generation: u64,
        statuses: Vec<(u64, bool)>,
    },
}

#[cfg(feature = "settings-ui")]
fn decode_thumb(path: &std::path::Path) -> Option<(u32, u32, Vec<u8>)> {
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

#[cfg(feature = "settings-ui")]
fn is_image_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "ico"
            )
        })
}

#[cfg(any(feature = "settings-ui", test))]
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

fn search_rects(panel: RECT, unit: f32) -> [(BayHit, RECT); 3] {
    let pad = (10.0 * unit).round() as i32;
    let top = panel.top + (HEAD_H * unit).round() as i32;
    let bottom = top + (28.0 * unit).round() as i32;
    let filter = RECT {
        left: panel.right - (70.0 * unit).round() as i32,
        top,
        right: panel.right - pad,
        bottom,
    };
    let clear = RECT {
        left: filter.left - (32.0 * unit).round() as i32,
        right: filter.left - (6.0 * unit).round() as i32,
        ..filter
    };
    let field = RECT {
        left: panel.left + pad,
        right: clear.right,
        ..filter
    };
    [
        (BayHit::ClearSearch, clear),
        (BayHit::Search, field),
        (BayHit::Filter, filter),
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

pub(super) fn approached_edge(
    origin_start: POINT,
    cursor: POINT,
    work: RECT,
    unit: f32,
    edge: Edge,
) -> bool {
    let start_min = (APPROACH_START_MIN_DP * unit).round() as i32;
    let delta_min = (APPROACH_DELTA_MIN_DP * unit).round() as i32;
    match edge {
        Edge::Right => {
            work.right - origin_start.x > start_min || cursor.x - origin_start.x >= delta_min
        }
        Edge::Left => {
            origin_start.x - work.left > start_min || origin_start.x - cursor.x >= delta_min
        }
    }
}

pub(super) fn expanded_keep_open(
    cursor: POINT,
    area: Area,
    current_window: Option<RECT>,
    edge: Edge,
) -> bool {
    let leave_dist = ((PANEL_W + EXPANDED_LEAVE_EXTRA) * area.unit).round() as i32;
    let pad = (WINDOW_PAD_DP * area.unit).round() as i32;
    let in_band = match edge {
        Edge::Left => cursor.x >= area.work.left - pad && cursor.x < area.work.left + leave_dist,
        Edge::Right => cursor.x <= area.work.right + pad && cursor.x > area.work.right - leave_dist,
    };
    let in_window = current_window.is_some_and(|w| contains(inflate(w, pad), cursor));
    in_band || in_window
}

fn dragged_ids_to_remove_with_mask(
    stage: &Stage,
    ids: &[u64],
    effect: DROPEFFECT,
    pinned: bool,
    auto_remove: bool,
    delivered_mask: u8,
) -> Vec<u64> {
    if pinned || !auto_remove || !matches!(effect, DROPEFFECT_COPY | DROPEFFECT_MOVE) {
        return Vec::new();
    }
    ids.iter()
        .copied()
        .filter(|id| {
            stage.get(*id).is_some_and(|item| {
                !item.missing
                    && !item.locked
                    && delivered_mask & item.kind.category().content_mask() != 0
            })
        })
        .collect()
}

pub(super) struct Bay {
    app_owner: HWND,
    main: Overlay,
    preview: Overlay,
    font: FontFile,
    caches: Caches,
    generation: Arc<AtomicU64>,
    worker_tx: Option<mpsc::Sender<WorkerRequest>>,
    dialog_tx: Option<mpsc::Sender<DialogRequest>>,
    worker_rx: mpsc::Receiver<WorkerResult>,
    missing_pending: bool,
    relocation_pending: bool,
    drop_feedback: Option<(String, Instant)>,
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
    list: ItemList,
    search: Option<search::Editor>,
    preview_item: Option<u64>,
    preview_fg: HWND,
    preview_rect: Option<RECT>,
    motion: Option<Motion>,
    current_window: Option<RECT>,
    last_poll: Instant,
}

impl Bay {
    pub fn new(owner: HWND) -> Result<Self> {
        let main = Overlay::with_hwnd(create_bay_window()?);
        let preview = Overlay::new(true)?;
        let font = FontFile::load_system()?;
        let generation = Arc::new(AtomicU64::new(1));
        let (request_tx, request_rx) = mpsc::channel::<WorkerRequest>();
        let (dialog_tx, dialog_rx) = mpsc::channel::<DialogRequest>();
        let (result_tx, result_rx) = mpsc::channel::<WorkerResult>();
        let worker_tx = {
            let shared = generation.clone();
            let results = result_tx.clone();
            std::thread::Builder::new()
                .name("mouseinc-bay-worker".into())
                .spawn(move || {
                    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                    while let Ok(request) = request_rx.recv() {
                        match request {
                            WorkerRequest::OpenFile {
                                path,
                                reveal,
                                owner,
                            } => {
                                if let Err(error) = drag_source::open_file(&path, reveal)
                                    && results.send(WorkerResult::OpenFailed(error)).is_ok()
                                {
                                    unsafe {
                                        let _ = PostMessageW(
                                            Some(HWND(owner as _)),
                                            EVENT,
                                            WPARAM(0),
                                            LPARAM(0),
                                        );
                                    }
                                }
                            }
                            WorkerRequest::Icon {
                                id,
                                path,
                                generation,
                                owner,
                            } => {
                                if shared.load(Ordering::Relaxed) != generation {
                                    continue;
                                }
                                let image =
                                    crate::radial::icons::extract(&path.to_string_lossy()).ok();
                                if shared.load(Ordering::Relaxed) != generation {
                                    continue;
                                }
                                if results
                                    .send(WorkerResult::Icon {
                                        id,
                                        generation,
                                        image,
                                    })
                                    .is_ok()
                                {
                                    unsafe {
                                        let _ = PostMessageW(
                                            Some(HWND(owner as _)),
                                            EVENT,
                                            WPARAM(0),
                                            LPARAM(0),
                                        );
                                    }
                                }
                            }
                            #[cfg(feature = "settings-ui")]
                            WorkerRequest::Thumb {
                                id,
                                path,
                                generation,
                                owner,
                            } => {
                                if shared.load(Ordering::Relaxed) != generation {
                                    continue;
                                }
                                let image = decode_thumb(&path);
                                if shared.load(Ordering::Relaxed) != generation {
                                    continue;
                                }
                                if results
                                    .send(WorkerResult::Thumb {
                                        id,
                                        generation,
                                        image,
                                    })
                                    .is_ok()
                                {
                                    unsafe {
                                        let _ = PostMessageW(
                                            Some(HWND(owner as _)),
                                            EVENT,
                                            WPARAM(0),
                                            LPARAM(0),
                                        );
                                    }
                                }
                            }
                            WorkerRequest::CheckMissing {
                                files,
                                generation,
                                owner,
                            } => {
                                if shared.load(Ordering::Relaxed) != generation {
                                    continue;
                                }
                                let statuses = files
                                    .into_iter()
                                    .map(|(id, path)| (id, !path.exists()))
                                    .collect();
                                if shared.load(Ordering::Relaxed) != generation {
                                    continue;
                                }
                                if results
                                    .send(WorkerResult::Missing {
                                        generation,
                                        statuses,
                                    })
                                    .is_ok()
                                {
                                    unsafe {
                                        let _ = PostMessageW(
                                            Some(HWND(owner as _)),
                                            EVENT,
                                            WPARAM(0),
                                            LPARAM(0),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    if com.is_ok() {
                        unsafe { CoUninitialize() };
                    }
                })
                .context("无法启动暂存舱后台线程")?;
            Some(request_tx)
        };
        let dialog_worker = {
            let shared = generation.clone();
            let results = result_tx.clone();
            std::thread::Builder::new()
                .name("mouseinc-bay-dialog".into())
                .spawn(move || {
                    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                    while let Ok(DialogRequest {
                        request,
                        generation,
                        owner,
                    }) = dialog_rx.recv()
                    {
                        let current = || shared.load(Ordering::Relaxed) == generation;
                        if !current() {
                            continue;
                        }
                        let result = com
                            .ok()
                            .context("无法初始化文件对话框")
                            .and_then(|()| request.run(owner, current));
                        if current()
                            && results
                                .send(WorkerResult::Relocate { generation, result })
                                .is_ok()
                        {
                            unsafe {
                                let _ = PostMessageW(
                                    Some(HWND(owner as _)),
                                    EVENT,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                    if com.is_ok() {
                        unsafe { CoUninitialize() };
                    }
                })
                .context("无法启动暂存舱对话框线程")?;
            Some(dialog_tx)
        };
        let area = context::cursor_pos()
            .ok()
            .and_then(|point| area_at(point).ok());
        Ok(Self {
            app_owner: owner,
            main,
            preview,
            font,
            caches: Caches {
                generation: 1,
                ..Default::default()
            },
            generation,
            worker_tx,
            dialog_tx: dialog_worker,
            worker_rx: result_rx,
            missing_pending: false,
            relocation_pending: false,
            drop_feedback: None,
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
            list: ItemList::default(),
            search: None,
            preview_item: None,
            preview_fg: HWND::default(),
            preview_rect: None,
            motion: None,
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

    pub fn raise_topmost(&self) -> Result<()> {
        if self.is_visible() {
            self.main.raise_topmost()?;
            if self.preview_rect.is_some() {
                self.preview.raise_topmost()?;
            }
        }
        Ok(())
    }

    pub fn is_expanded(&self) -> bool {
        matches!(self.mode, Mode::Docked | Mode::Floating { .. })
    }

    pub fn near_expanded(&self, point: POINT, pad_dp: f32) -> bool {
        if !self.is_expanded() {
            return false;
        }
        let unit = self.area.map_or(1.0, |a| a.unit);
        let pad = (pad_dp * unit).round() as i32;
        self.current_window
            .is_some_and(|w| contains(inflate(w, pad), point))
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

    pub fn wants_poll(&self, stage: &Stage) -> bool {
        self.is_visible() && !stage.is_empty() && stage.items().iter().any(StagedItem::is_file)
    }

    pub fn targets<'stage>(
        &self,
        stage: &'stage Stage,
        row: Option<u64>,
    ) -> Vec<&'stage StagedItem> {
        self.list.targets(stage, row)
    }

    pub fn select(&mut self, stage: &Stage, id: u64, modifiers: u8, cfg: &Config) -> Result<()> {
        self.close_search();
        self.close_preview();
        self.list.select(
            id,
            modifiers & trigger::CTRL != 0,
            modifiers & trigger::SHIFT != 0,
        );
        self.refresh(stage, cfg)?;
        if modifiers == 0 && self.list.selected.contains(&id) {
            self.show_preview(stage, id, cfg)?;
        }
        Ok(())
    }

    pub fn clear_selection(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        self.close_search();
        self.close_preview();
        self.list.clear_selection();
        self.refresh(stage, cfg)
    }

    pub fn search_message(&self, msg: &MSG) -> bool {
        self.search
            .as_ref()
            .is_some_and(|editor| editor.message(msg))
    }

    pub fn search_active(&self) -> bool {
        self.search.is_some()
    }

    pub fn start_search(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        if !self.is_expanded() || self.search.is_some() {
            return Ok(());
        }
        self.close_preview();
        let layout = self
            .compute_layout(stage, cfg)
            .context("无法定位暂存搜索框")?;
        let [(_, clear), (_, field), _] = search_rects(layout.panel, layout.unit);
        let rect = RECT {
            left: field.left + (9.0 * layout.unit).round() as i32,
            top: field.top + (5.0 * layout.unit).round() as i32,
            right: clear.left,
            bottom: field.bottom - (3.0 * layout.unit).round() as i32,
        };
        let editor = search::Editor::open(
            self.main.0,
            rect,
            layout.unit,
            BrandPalette::radial(cfg),
            &self.list.query,
        )?;
        HITS.with_borrow_mut(|hits| hits.edit = editor.edit);
        self.search = Some(editor);
        self.refresh(stage, cfg)
    }

    pub fn update_search(&mut self, window: HWND, stage: &Stage, cfg: &Config) -> Result<()> {
        if let Some(editor) = &self.search
            && editor.window == window
        {
            self.list.query = editor.query();
            self.scroll = 0;
            self.list.refresh(stage);
            self.refresh(stage, cfg)?;
        }
        Ok(())
    }

    pub fn finish_search(
        &mut self,
        window: HWND,
        cancel: bool,
        stage: &Stage,
        cfg: &Config,
    ) -> Result<()> {
        if self
            .search
            .as_ref()
            .is_none_or(|editor| editor.window != window)
        {
            return Ok(());
        }
        self.close_search();
        if cancel {
            self.return_to_all(stage);
        }
        self.refresh(stage, cfg)
    }

    pub fn close_search(&mut self) {
        HITS.with_borrow_mut(|hits| hits.edit = HWND::default());
        self.search = None;
    }

    fn return_to_all(&mut self, stage: &Stage) {
        self.list.query.clear();
        self.list.filter = Filter::All;
        self.scroll = 0;
        self.list.refresh(stage);
    }

    pub fn reset_search(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        self.close_search();
        self.close_preview();
        self.return_to_all(stage);
        self.refresh(stage, cfg)
    }

    pub fn open_item(&mut self, item: &StagedItem, reveal: bool) -> Result<()> {
        self.close_preview();
        ensure!(!item.missing, "原文件已不存在");
        match &item.kind {
            ItemKind::File(path) => self
                .worker_tx
                .as_ref()
                .context("暂存舱后台线程已关闭")?
                .send(WorkerRequest::OpenFile {
                    path: path.clone(),
                    reveal,
                    owner: self.app_owner.0 as isize,
                })
                .map_err(|_| anyhow::anyhow!("暂存舱后台线程已关闭")),
            ItemKind::Link(url) => crate::actions::launcher::shell(url.as_str(), "", "", false),
            ItemKind::Text(text) => crate::actions::selection::copy_text(self.app_owner, text),
        }
    }

    fn max_scroll(&self) -> usize {
        self.list.visible.len().saturating_sub(MAX_ROWS)
    }

    pub fn request_missing_check(&mut self, stage: &Stage) {
        if self.missing_pending {
            return;
        }
        let files = stage.file_paths();
        if files.is_empty() {
            return;
        }
        let Some(tx) = &self.worker_tx else {
            return;
        };
        let req = WorkerRequest::CheckMissing {
            files,
            generation: self.caches.generation,
            owner: self.app_owner.0 as isize,
        };
        if tx.send(req).is_ok() {
            self.missing_pending = true;
        }
    }

    /// 暂停/练习恢复后同步暂存区条目到新浮层并按需加载图标与缩略图。
    pub fn restore_from_stage(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        self.list.refresh(stage);
        for item in stage.items() {
            self.prepare_item(stage, item.id);
        }
        if !stage.is_empty() && self.mode == Mode::Hidden {
            self.mode = Mode::Collapsed;
            self.open = false;
            self.render(stage, cfg, None)?;
        }
        Ok(())
    }

    fn compute_layout(&self, stage: &Stage, cfg: &Config) -> Option<Layout> {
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
                let rows = stage.len().min(MAX_ROWS);
                let body_h = if stage.is_empty() {
                    EMPTY_H
                } else {
                    ROW_H * rows as f32
                };
                (
                    (PANEL_W * unit).round() as i32,
                    ((HEAD_H + SEARCH_H + body_h + FOOT_H) * unit).round() as i32,
                )
            }
        };
        let edge = cfg.drag_tools.edge;
        let (left, top) = match self.mode {
            Mode::Collapsed => {
                // 收起贴边细条紧贴屏幕 0dp，方便光标靠边一碰即展开。
                let left = match edge {
                    Edge::Left => work.left,
                    Edge::Right => work.right - panel_w,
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
        match self.mode {
            Mode::Collapsed => entries.push((BayHit::Expand, panel)),
            _ => {
                for (hit, rect) in header_rects(panel, unit) {
                    entries.push((hit, rect));
                }
                for (hit, rect) in search_rects(panel, unit) {
                    if hit != BayHit::ClearSearch || self.list.filtered() || self.search_active() {
                        entries.push((hit, rect));
                    }
                }
                let body_top = top + ((HEAD_H + SEARCH_H) * unit).round() as i32;
                let scroll = self.scroll.min(self.max_scroll());
                let row_h = (ROW_H * unit).round() as i32;
                let inset = (4.0 * unit).round() as i32;
                for (index, &id) in self
                    .list
                    .visible
                    .iter()
                    .skip(scroll)
                    .take(MAX_ROWS)
                    .enumerate()
                {
                    let row_top = body_top + index as i32 * row_h;
                    entries.push((
                        BayHit::Row(id),
                        RECT {
                            left: panel.left + inset,
                            top: row_top,
                            right: panel.right - inset,
                            bottom: row_top + row_h,
                        },
                    ));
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
        })
    }

    fn publish_hits(&self, layout: &Layout) {
        HITS.with(|cell| {
            let mut hits = cell.borrow_mut();
            hits.main = self.main.0;
            hits.bounds = Some(layout.window);
            hits.panel = Some(layout.panel);
            hits.entries = layout.entries.clone();
            hits.visible = true;
        });
    }

    fn show_frame(&self, (x, y): (i32, i32), alpha: f32) -> Result<()> {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.main.present(x, y, a)
    }

    fn render(
        &mut self,
        stage: &Stage,
        cfg: &Config,
        from: Option<((i32, i32), f32)>,
    ) -> Result<()> {
        if self.mode == Mode::Hidden {
            return self.hide();
        }
        if self.area.is_none()
            && let Ok(point) = context::cursor_pos()
        {
            self.area = area_at(point).ok();
        }
        let Some(layout) = self.compute_layout(stage, cfg) else {
            return Ok(());
        };
        let pix = self.paint_main(stage, cfg, &layout)?;
        let (x, y) = (layout.window.left, layout.window.top);
        self.current_window = Some(layout.window);
        self.main.upload(&pix)?;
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
        crate::native_dialog::cancel_owned(self.app_owner.0 as isize);
        self.close_search();
        self.drop_feedback = None;
        self.list = ItemList::default();
        self.scroll = 0;
        self.mode = Mode::Hidden;
        self.open = false;
        self.temporary = None;
        self.near_edge = false;
        self.motion = None;
        self.current_window = None;
        self.hover = None;
        self.main.hide();
        self.close_preview();
        clear_hits();
        Ok(())
    }

    fn open_from_edge(&self, stage: &Stage, cfg: &Config, edge: Edge) -> Option<(i32, i32)> {
        let layout = self.compute_layout(stage, cfg)?;
        let width = layout.window.right - layout.window.left;
        Some(match edge {
            Edge::Left => (layout.window.left - width, layout.window.top),
            Edge::Right => (layout.window.right, layout.window.top),
        })
    }

    pub fn begin_drag(&mut self) {
        self.close_search();
        self.during_drag = true;
    }

    /// 拖拽过程中靠近虚拟桌面外侧边缘且具备横向接近意图时滑出承接；
    /// 展开态保持 `panel_w + 32dp` 或 `current_window + 24dp` 宽容边界，移入投放区不消失；
    /// 收起贴边细条在拖拽悬停时自动展开。
    #[allow(clippy::too_many_arguments)]
    pub fn drag_near_edge(
        &mut self,
        area: Area,
        cursor: POINT,
        origin_start: POINT,
        edge: Edge,
        outer_edge: bool,
        stage: &Stage,
        cfg: &Config,
    ) -> Result<()> {
        if self.dragging_out || matches!(self.mode, Mode::Floating { .. }) {
            return Ok(());
        }
        let near_dist = (NEAR_EDGE * area.unit).round() as i32;
        let dist = match edge {
            Edge::Left => cursor.x - area.work.left,
            Edge::Right => area.work.right - cursor.x,
        };
        let hover_collapsed = self.mode == Mode::Collapsed
            && self.current_window.is_some_and(|w| contains(w, cursor));
        let trigger_here = hover_collapsed
            || (outer_edge
                && dist <= near_dist
                && approached_edge(origin_start, cursor, area.work, area.unit, edge));

        if self.mode == Mode::Docked && self.near_edge {
            let active_area = self.area.unwrap_or(area);
            if active_area == area {
                if expanded_keep_open(cursor, active_area, self.current_window, edge) {
                    return Ok(());
                }
            } else if trigger_here {
                // 跨屏进入另一显示器外侧边缘时更新 area 并立即重绘，避免静默篡改造成瞬移。
                self.area = Some(area);
                let from = self.open_from_edge(stage, cfg, edge);
                return self.render(stage, cfg, from.map(|p| (p, 0.0)));
            } else if expanded_keep_open(cursor, active_area, self.current_window, edge) {
                return Ok(());
            }
            self.near_edge = false;
            if let Some(previous) = self.temporary.take() {
                return self.restore_mode(previous, stage, cfg);
            }
            return Ok(());
        }

        if !trigger_here {
            return Ok(());
        }
        self.area = Some(area);
        self.near_edge = true;
        match self.mode {
            Mode::Hidden | Mode::Collapsed => {
                self.temporary = Some(self.mode);
                self.mode = Mode::Docked;
                self.open = true;
                let from = self.open_from_edge(stage, cfg, edge);
                self.render(stage, cfg, from.map(|p| (p, 0.0)))
            }
            Mode::Docked if !self.open => {
                self.open = true;
                self.render(stage, cfg, None)
            }
            _ => Ok(()),
        }
    }

    /// 拖拽中轻摇或点按唤出：在光标附近弹出，松手后由 end_drag 归位到配置边缘。
    pub fn summon_floating(
        &mut self,
        cursor: POINT,
        area: Area,
        stage: &Stage,
        cfg: &Config,
    ) -> Result<()> {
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
        self.render(
            stage,
            cfg,
            Some((from, if was_visible { 1.0 } else { 0.0 })),
        )
    }

    pub fn end_drag(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        let was_during = self.during_drag;
        self.during_drag = false;
        let floating = matches!(self.mode, Mode::Floating { .. });
        if !was_during && !floating && self.temporary.is_none() {
            return Ok(());
        }
        self.near_edge = false;
        if floating {
            let from = self.current_window.map(|rect| (rect.left, rect.top));
            if stage.is_empty()
                && cfg.drag_tools.auto_hide_when_empty
                && !self.pinned
                && !self.has_drop_feedback()
            {
                return self.hide();
            }
            self.mode = Mode::Docked;
            self.open = true;
            return self.render(stage, cfg, from.map(|p| (p, 1.0)));
        }
        if let Some(previous) = self.temporary.take() {
            return self.restore_mode(previous, stage, cfg);
        }
        if stage.is_empty()
            && cfg.drag_tools.auto_hide_when_empty
            && !self.pinned
            && self.mode == Mode::Docked
            && !self.has_drop_feedback()
        {
            return self.hide();
        }
        Ok(())
    }

    fn restore_mode(&mut self, previous: Mode, stage: &Stage, cfg: &Config) -> Result<()> {
        match previous {
            Mode::Hidden => self.hide(),
            Mode::Collapsed => {
                let from = self.current_window.map(|rect| (rect.left, rect.top));
                self.mode = Mode::Collapsed;
                self.open = false;
                self.render(stage, cfg, from.map(|p| (p, 1.0)))
            }
            Mode::Docked => {
                let from = self.current_window.map(|rect| (rect.left, rect.top));
                self.mode = Mode::Docked;
                self.open = true;
                self.render(stage, cfg, from.map(|p| (p, 1.0)))
            }
            Mode::Floating { .. } => {
                self.mode = Mode::Docked;
                self.render(stage, cfg, None)
            }
        }
    }

    pub fn add_items(
        &mut self,
        stage: &mut Stage,
        kinds: Vec<ItemKind>,
        cfg: &Config,
    ) -> Result<()> {
        let report = stage.push_many_unchecked(kinds);
        for id in &report.added {
            self.prepare_item(stage, *id);
        }
        if !report.added.is_empty() {
            self.request_missing_check(stage);
            self.list.clear_selection();
            self.return_to_all(stage);
            self.scroll = self.max_scroll();
        }
        self.set_drop_feedback(drop_feedback(&report));
        self.temporary = None;
        self.open = true;
        let from = self.current_window.map(|rect| (rect.left, rect.top));
        if !matches!(self.mode, Mode::Floating { .. }) {
            let was_hidden = self.mode == Mode::Hidden;
            self.mode = Mode::Docked;
            if was_hidden {
                let from = self.open_from_edge(stage, cfg, cfg.drag_tools.edge);
                return self.render(stage, cfg, from.map(|p| (p, 0.0)));
            }
        }
        self.render(stage, cfg, from.map(|p| (p, 1.0)))
    }

    pub fn report_drop_failure(
        &mut self,
        message: &str,
        stage: &Stage,
        cfg: &Config,
    ) -> Result<()> {
        let detail = message.lines().next().unwrap_or("未知错误");
        self.set_drop_feedback(format!("投放失败 · {detail}"));
        self.temporary = None;
        if self.mode == Mode::Hidden {
            self.mode = Mode::Docked;
        }
        self.open = true;
        self.render(stage, cfg, None)
    }

    pub fn has_drop_feedback(&self) -> bool {
        self.drop_feedback
            .as_ref()
            .is_some_and(|(_, until)| Instant::now() < *until)
    }

    fn set_drop_feedback(&mut self, message: String) {
        self.drop_feedback = Some((message, Instant::now() + FEEDBACK_DURATION));
    }

    fn prepare_item(&mut self, stage: &Stage, id: u64) {
        let Some(item) = stage.get(id) else {
            return;
        };
        let ItemKind::File(path) = &item.kind else {
            return;
        };
        if item.missing {
            return;
        }
        self.request_icon(id, path.clone());
        #[cfg(feature = "settings-ui")]
        if is_image_path(path) {
            self.request_thumbnail(id, path.clone());
        }
    }

    fn request_icon(&mut self, id: u64, path: PathBuf) {
        if self.caches.pending_icons.contains(&id) || self.caches.icons.contains_key(&id) {
            return;
        }
        let Some(tx) = &self.worker_tx else {
            return;
        };
        let request = WorkerRequest::Icon {
            id,
            path,
            generation: self.caches.generation,
            owner: self.app_owner.0 as isize,
        };
        if tx.send(request).is_ok() {
            self.caches.pending_icons.insert(id);
        }
    }

    #[cfg(feature = "settings-ui")]
    fn request_thumbnail(&mut self, id: u64, path: PathBuf) {
        if self.caches.pending.contains(&id) || self.caches.thumbs.contains_key(&id) {
            return;
        }
        let Some(tx) = &self.worker_tx else {
            return;
        };
        let request = WorkerRequest::Thumb {
            id,
            path,
            generation: self.caches.generation,
            owner: self.app_owner.0 as isize,
        };
        if tx.send(request).is_ok() {
            self.caches.pending.insert(id);
        }
    }

    fn refresh_references(&mut self, stage: &Stage) {
        self.close_preview();
        self.caches.clear();
        self.generation
            .store(self.caches.generation, Ordering::Relaxed);
        self.missing_pending = false;
        self.list.refresh(stage);
        self.scroll = self.scroll.min(self.max_scroll());
        for item in stage.items() {
            self.prepare_item(stage, item.id);
        }
        self.request_missing_check(stage);
    }

    pub fn drain_worker(&mut self, stage: &mut Stage, cfg: &Config) -> Result<()> {
        let mut changed = false;
        let mut preview_dirty = false;
        while let Ok(result) = self.worker_rx.try_recv() {
            match result {
                WorkerResult::Relocate { generation, result } => {
                    if generation != self.caches.generation {
                        continue;
                    }
                    self.relocation_pending = false;
                    match result.and_then(|changes| {
                        let count = changes.len();
                        if count > 0 {
                            stage.relocate(changes)?;
                        }
                        Ok(count)
                    }) {
                        Ok(0) => {}
                        Ok(count) => {
                            self.refresh_references(stage);
                            self.set_drop_feedback(format!("已更新 {count} 条 · 右键可撤销"));
                        }
                        Err(error) => {
                            self.set_drop_feedback(error.to_string());
                            self.request_missing_check(stage);
                        }
                    }
                    changed = true;
                }
                WorkerResult::OpenFailed(error) => return Err(error),
                WorkerResult::Icon {
                    id,
                    generation,
                    image,
                } => {
                    if generation != self.caches.generation {
                        continue;
                    }
                    self.caches.pending_icons.remove(&id);
                    if stage.get(id).is_some() {
                        self.caches.icons.insert(id, image);
                        changed = true;
                    }
                }
                #[cfg(feature = "settings-ui")]
                WorkerResult::Thumb {
                    id,
                    generation,
                    image,
                } => {
                    if generation != self.caches.generation {
                        continue;
                    }
                    self.caches.pending.remove(&id);
                    if stage.get(id).is_some()
                        && let Some((width, height, rgba)) = image
                        && let Some(pix) = premultiply_rgba(width, height, &rgba)
                    {
                        self.caches.thumbs.insert(id, pix);
                        changed = true;
                        if self.preview_item == Some(id) {
                            preview_dirty = true;
                        }
                    }
                }
                WorkerResult::Missing {
                    generation,
                    statuses,
                } => {
                    if generation != self.caches.generation {
                        continue;
                    }
                    self.missing_pending = false;
                    if stage.apply_missing(&statuses) {
                        for &(id, missing) in &statuses {
                            if missing {
                                self.caches.remove(id);
                            } else {
                                self.prepare_item(stage, id);
                            }
                            if self.preview_item == Some(id) {
                                preview_dirty = true;
                            }
                        }
                        changed = true;
                    }
                }
            }
        }
        if preview_dirty && let Some(id) = self.preview_item {
            self.render_preview(stage, cfg, id)?;
        }
        if changed && self.is_visible() {
            self.render(stage, cfg, None)?;
        }
        Ok(())
    }

    pub fn set_hover(&mut self, hit: Option<BayHit>, stage: &Stage, cfg: &Config) -> Result<()> {
        let hit = match hit {
            Some(BayHit::Panel) => None,
            other => other,
        };
        if self.hover == hit {
            return Ok(());
        }
        self.hover = hit;
        if self.is_visible() {
            self.render(stage, cfg, None)?;
        }
        Ok(())
    }

    pub fn toggle_pin(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        self.pinned = !self.pinned;
        if self.is_visible() {
            self.render(stage, cfg, None)?;
        }
        Ok(())
    }

    pub fn collapse(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        self.close_search();
        self.list.clear_selection();
        self.return_to_all(stage);
        self.request_missing_check(stage);
        self.close_preview();
        self.temporary = None;
        self.near_edge = false;
        if stage.is_empty() && cfg.drag_tools.auto_hide_when_empty && !self.pinned {
            return self.hide();
        }
        let from = self.current_window.map(|rect| (rect.left, rect.top));
        self.mode = Mode::Collapsed;
        self.open = false;
        self.render(stage, cfg, from.map(|p| (p, 1.0)))
    }

    pub fn expand(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        self.request_missing_check(stage);
        let from = self.current_window.map(|rect| (rect.left, rect.top));
        self.mode = Mode::Docked;
        self.open = true;
        self.temporary = None;
        self.render(stage, cfg, from.map(|p| (p, 1.0)))
    }

    pub fn clear(&mut self, stage: &mut Stage, cfg: &Config) -> Result<()> {
        self.close_search();
        self.close_preview();
        let visible = self.list.visible.clone();
        self.remove_items(stage, &visible);
        self.temporary = None;
        self.near_edge = false;
        self.refresh_after_remove(stage, cfg)
    }

    fn remove_items(&mut self, stage: &mut Stage, ids: &[u64]) {
        for &id in ids {
            if stage.remove(id).is_none() {
                continue;
            }
            self.caches.remove(id);
            if self.preview_item == Some(id) {
                self.close_preview();
            }
        }
        if stage.is_empty() {
            self.caches.clear();
            self.missing_pending = false;
            self.relocation_pending = false;
            self.generation
                .store(self.caches.generation, Ordering::Relaxed);
            self.list = ItemList::default();
        } else {
            self.list.refresh(stage);
        }
        self.scroll = self.scroll.min(self.max_scroll());
    }

    fn refresh_after_remove(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        if stage.is_empty() && cfg.drag_tools.auto_hide_when_empty && !self.pinned {
            return self.hide();
        }
        self.refresh(stage, cfg)
    }

    pub fn scroll_by(&mut self, stage: &Stage, delta: i32, cfg: &Config) -> Result<()> {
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
                self.render(stage, cfg, None)?;
            }
        }
        Ok(())
    }

    pub fn refresh(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        if self.is_visible() {
            self.render(stage, cfg, None)?;
        }
        Ok(())
    }

    pub fn drag_targets<'stage>(
        &self,
        stage: &'stage Stage,
        row: Option<u64>,
    ) -> (Vec<&'stage StagedItem>, Option<u64>) {
        self.list.transfer(stage, row)
    }

    pub fn reveal_missing(&mut self, stage: &Stage, id: u64) {
        let Some(index) = self.list.visible.iter().position(|&item| item == id) else {
            return;
        };
        if index < self.scroll || index >= self.scroll + MAX_ROWS {
            self.scroll = index.min(self.max_scroll());
        }
        self.set_drop_feedback("源文件失效 · 右键重新检测".into());
        self.request_missing_check(stage);
    }

    pub fn finish_drag_out(
        &mut self,
        stage: &mut Stage,
        effect: DROPEFFECT,
        ids: &[u64],
        delivered_mask: u8,
        missing: Option<u64>,
        cfg: &Config,
    ) -> Result<()> {
        self.dragging_out = false;
        let remove_ids = dragged_ids_to_remove_with_mask(
            stage,
            ids,
            effect,
            self.pinned,
            cfg.drag_tools.auto_remove_on_drag_out,
            delivered_mask,
        );
        if !remove_ids.is_empty() {
            self.remove_items(stage, &remove_ids);
        }
        if let Some(id) = missing {
            self.reveal_missing(stage, id);
        }
        self.request_missing_check(stage);
        let floating = matches!(self.mode, Mode::Floating { .. });
        let from = self.current_window.map(|rect| (rect.left, rect.top));
        if stage.is_empty() && cfg.drag_tools.auto_hide_when_empty && !self.pinned {
            return self.hide();
        }
        if floating {
            self.mode = Mode::Docked;
            self.open = true;
            return self.render(stage, cfg, from.map(|p| (p, 1.0)));
        }
        if self.is_visible() {
            self.render(stage, cfg, None)?;
        }
        Ok(())
    }

    pub fn tick(&mut self, stage: &Stage, cfg: &Config, now: Instant) -> Result<()> {
        if self
            .drop_feedback
            .as_ref()
            .is_some_and(|(_, until)| now >= *until)
        {
            self.drop_feedback = None;
            if stage.is_empty()
                && cfg.drag_tools.auto_hide_when_empty
                && !self.pinned
                && matches!(self.mode, Mode::Docked | Mode::Floating { .. })
            {
                self.hide()?;
            } else if self.is_visible() {
                self.render(stage, cfg, None)?;
            }
        }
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
        if self.wants_poll(stage) && now.duration_since(self.last_poll) >= POLL {
            self.last_poll = now;
            self.request_missing_check(stage);
        }
        Ok(())
    }

    pub fn close_preview(&mut self) {
        self.preview_item = None;
        self.preview_rect = None;
        self.preview.hide();
        HITS.with(|cell| cell.borrow_mut().preview_open = false);
    }

    pub fn show_preview(&mut self, stage: &Stage, id: u64, cfg: &Config) -> Result<()> {
        self.request_missing_check(stage);
        if stage.get(id).is_none() {
            return Ok(());
        }
        self.preview_fg = unsafe { GetForegroundWindow() };
        self.render_preview(stage, cfg, id)
    }

    fn render_preview(&mut self, stage: &Stage, cfg: &Config, id: u64) -> Result<()> {
        let Some(item) = stage.get(id).cloned() else {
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
        let radius = palette.overlay_radius * unit;
        if let Some(shadow) = rounded_rect(margin, margin + 3.0 * unit, card_w, content_h, radius) {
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
        let Some(body) = rounded_rect(margin, margin, card_w, content_h, radius) else {
            return Ok(());
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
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

    pub fn filter_menu(&mut self, stage: &Stage, cfg: &Config) -> Result<()> {
        self.close_search();
        self.close_preview();
        let menu = unsafe { CreatePopupMenu()? };
        let _menu_guard = DestroyMenuOnDrop(menu);
        for (index, filter) in Filter::CHOICES.iter().enumerate() {
            let flags = if *filter == self.list.filter {
                MF_CHECKED
            } else {
                MF_STRING
            };
            let label = windows::core::HSTRING::from(filter.label());
            unsafe { AppendMenuW(menu, flags, index + 1, &label)? };
        }
        let command = show_menu(menu, self.app_owner)?;
        if let Some(&filter) = Filter::CHOICES.get(command.wrapping_sub(1)) {
            self.list.filter = filter;
            self.scroll = 0;
            self.list.refresh(stage);
        }
        self.refresh(stage, cfg)
    }

    pub fn context_menu(
        &mut self,
        stage: &mut Stage,
        id: u64,
        owner: HWND,
        cfg: &Config,
    ) -> Result<()> {
        self.close_search();
        self.close_preview();
        self.request_missing_check(stage);
        let Some(item) = stage.get(id) else {
            return Ok(());
        };
        let menu = unsafe { CreatePopupMenu()? };
        let _menu_guard = DestroyMenuOnDrop(menu);
        if item.missing {
            append_menu(menu, 9, "重新检测")?;
            if !self.relocation_pending {
                append_menu(menu, 10, "批量重新定位…")?;
                append_menu(menu, 11, "指定此文件…")?;
            }
        } else {
            append_menu(menu, 1, "快速查看")?;
            match &item.kind {
                ItemKind::File(_) => {
                    append_menu(menu, 2, "打开")?;
                    append_menu(menu, 3, "在文件资源管理器中显示")?;
                    append_menu(menu, 4, "复制文件")?;
                }
                ItemKind::Link(_) => {
                    append_menu(menu, 2, "打开链接")?;
                    append_menu(menu, 4, "复制链接")?;
                }
                ItemKind::Text(_) => append_menu(menu, 4, "复制文本")?,
            }
        }
        if item.is_file() {
            append_menu(menu, 5, "复制路径")?;
        }
        if stage.can_undo_relocation() && !self.relocation_pending {
            append_menu(menu, 12, "撤销上次重新定位")?;
        }
        if self.list.selected.contains(&id) && self.list.selected.len() > 1 {
            append_menu(menu, 8, "复制选中")?;
        }
        unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())? };
        append_menu(
            menu,
            7,
            if item.locked {
                "解锁此项"
            } else {
                "锁定此项"
            },
        )?;
        if !item.locked {
            append_menu(menu, 6, "移出暂存")?;
        }
        match show_menu(menu, owner)? {
            1 => self.show_preview(stage, id, cfg)?,
            2 => self.open_item(item, false)?,
            3 => self.open_item(item, true)?,
            4 => drag_source::copy_items(owner, &[item])?,
            5 => crate::actions::selection::copy_text(owner, &item.plain_text())?,
            6 => {
                self.remove_items(stage, &[id]);
                return self.refresh_after_remove(stage, cfg);
            }
            7 => stage.toggle_lock(id),
            8 => drag_source::copy_items(owner, &self.targets(stage, Some(id)))?,
            9 => {
                self.request_missing_check(stage);
                self.set_drop_feedback("正在重新检测".into());
            }
            choice @ (10 | 11) => {
                let request = relocate::Request::collect(
                    stage,
                    &self.list.visible,
                    &self.list.selected,
                    id,
                    choice == 11,
                );
                self.dialog_tx
                    .as_ref()
                    .context("暂存对话框线程不可用")?
                    .send(DialogRequest {
                        request,
                        generation: self.caches.generation,
                        owner: self.app_owner.0 as isize,
                    })
                    .map_err(|_| anyhow::anyhow!("无法启动重新定位"))?;
                self.relocation_pending = true;
            }
            12 => {
                stage.undo_relocation()?;
                self.refresh_references(stage);
                self.set_drop_feedback("已撤销重新定位".into());
            }
            _ => {}
        }
        self.refresh(stage, cfg)
    }

    fn paint_main(&self, stage: &Stage, cfg: &Config, layout: &Layout) -> Result<Pixmap> {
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
        let radius = if collapsed {
            pw / 2.0
        } else {
            (palette.overlay_radius * unit).min(pw / 2.0).min(ph / 2.0)
        };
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
        let face = self.font.face()?;
        if collapsed {
            let count = stage.len().clamp(1, 5);
            let cx = ox + pw / 2.0;
            let spacing = 8.0 * unit;
            let total = (count.saturating_sub(1)) as f32 * spacing;
            let color = if stage.is_empty() {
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
        let title = if let Some((feedback, until)) = &self.drop_feedback
            && Instant::now() < *until
        {
            feedback.clone()
        } else if !self.list.selected.is_empty() {
            format!("已选 {} 项", self.list.selected.len())
        } else if self.list.filtered() {
            format!("{TITLE}  {}/{}", self.list.visible.len(), stage.len())
        } else {
            TITLE.to_owned()
        };
        draw_text_left(
            &face,
            &mut pix,
            &title,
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
                    palette.overlay_radius * 0.65 * unit,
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
        let [(_, clear), (_, field), (_, filter)] = search_rects(layout.panel, unit);
        let search_y = (field.top - layout.window.top) as f32;
        let search_h = (field.bottom - field.top) as f32;
        let search_mid = search_y + search_h / 2.0;
        for rect in [field, filter] {
            let left = (rect.left - layout.window.left) as f32;
            let width = (rect.right - rect.left) as f32;
            if let Some(path) = rounded_rect(
                left,
                search_y,
                width,
                search_h,
                palette.overlay_radius * 0.6 * unit,
            ) {
                let highlighted = rect == filter && self.hover == Some(BayHit::Filter);
                paint.set_color(ink(if highlighted {
                    palette.hover
                } else {
                    palette.surface_3
                }));
                pix.fill_path(
                    &path,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
        let search_x = (field.left - layout.window.left) as f32 + 9.0 * unit;
        let empty = self.list.query.is_empty();
        if !self.search_active() {
            draw_text_left(
                &face,
                &mut pix,
                if empty {
                    "搜索暂存"
                } else {
                    &self.list.query
                },
                search_x,
                search_mid,
                12.0 * unit,
                (clear.left - layout.window.left) as f32 - search_x,
                ink(if empty { palette.muted } else { palette.fg }),
            );
        }
        if self.list.filtered() || self.search_active() {
            let center = (clear.left + clear.right) as f32 / 2.0 - layout.window.left as f32;
            draw_centered_text_cached(
                self.font.id(),
                &face,
                &mut pix,
                "×",
                (center, search_mid),
                (15.0 * unit, 22.0 * unit),
                ink(palette.fg),
            );
        }
        let filter_mid = (filter.left + filter.right) as f32 / 2.0 - layout.window.left as f32;
        let filter_color = if self.list.filter == Filter::All {
            palette.fg
        } else {
            palette.accent
        };
        draw_centered_text_cached(
            self.font.id(),
            &face,
            &mut pix,
            self.list.filter.label(),
            (filter_mid - 6.0 * unit, search_mid),
            (12.0 * unit, 38.0 * unit),
            ink(filter_color),
        );
        draw_glyph(
            &mut pix,
            Glyph::Down,
            filter_mid + 8.0 * unit,
            search_mid - 8.0 * unit,
            16.0 * unit,
            unit,
            ink(filter_color),
        );
        let body_top = oy + ((HEAD_H + SEARCH_H) * unit).round();
        if stage.is_empty() {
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
        } else if self.list.visible.is_empty() {
            draw_centered_text_cached(
                self.font.id(),
                &face,
                &mut pix,
                "没有匹配项",
                (ox + pw / 2.0, body_top + ROW_H * unit / 2.0),
                (12.0 * unit, pw - 24.0 * unit),
                ink(palette.muted),
            );
        } else {
            for &(hit, rect) in &layout.entries {
                let BayHit::Row(id) = hit else {
                    continue;
                };
                let Some(item) = stage.get(id) else {
                    break;
                };
                let row_h = (rect.bottom - rect.top) as f32;
                let ry = (rect.top - layout.window.top) as f32;
                let rx = (rect.left - layout.window.left) as f32;
                let rw = (rect.right - rect.left) as f32;
                let selected = self.list.selected.contains(&item.id);
                if (selected || self.hover == Some(hit))
                    && let Some(hl) = rounded_rect(
                        rx + 2.0 * unit,
                        ry + 2.0 * unit,
                        rw - 4.0 * unit,
                        row_h - 4.0 * unit,
                        palette.overlay_radius * 0.65 * unit,
                    )
                {
                    paint.set_color(ink(if selected {
                        palette.nav_active_bg
                    } else {
                        palette.hover
                    }));
                    pix.fill_path(&hl, &paint, FillRule::Winding, Transform::identity(), None);
                }
                let box_size = 32.0 * unit;
                let bx = rx + 10.0 * unit;
                let by = ry + (row_h - box_size) / 2.0;
                self.draw_row_icon(&mut pix, item, bx, by, box_size, unit, palette);
                let tx = bx + box_size + 9.0 * unit;
                let padding = if item.locked { 30.0 } else { 10.0 };
                let tw = ((rx + rw - padding * unit) - tx).max(8.0);
                if item.locked {
                    draw_glyph(
                        &mut pix,
                        Glyph::Lock,
                        rx + rw - 25.0 * unit,
                        ry + (row_h - 16.0 * unit) / 2.0,
                        16.0 * unit,
                        unit,
                        ink(palette.accent),
                    );
                }
                let (title_color, detail_color) = if item.missing {
                    (palette.muted, palette.muted)
                } else if selected {
                    (palette.nav_active_fg, palette.nav_active_fg)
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
        let enabled = !self.targets(stage, None).is_empty();
        let scope = if !self.list.selected.is_empty() {
            "选中"
        } else if self.list.filtered() {
            "结果"
        } else {
            "全部"
        };
        for (hit, rect) in footer_rects(layout.panel, unit) {
            let fx = (rect.left - layout.window.left) as f32;
            let fy = (rect.top - layout.window.top) as f32;
            let fw = (rect.right - rect.left) as f32;
            let fh = (rect.bottom - rect.top) as f32;
            if enabled
                && self.hover == Some(hit)
                && let Some(hl) = rounded_rect(
                    fx + 2.0 * unit,
                    fy + 2.0 * unit,
                    fw - 4.0 * unit,
                    fh - 4.0 * unit,
                    palette.overlay_radius * 0.65 * unit,
                )
            {
                paint.set_color(ink(palette.hover));
                pix.fill_path(&hl, &paint, FillRule::Winding, Transform::identity(), None);
            }
            let label = match hit {
                BayHit::DragAll => format!("拖出{scope}"),
                BayHit::CopyAll => format!("复制{scope}"),
                _ => continue,
            };
            let color = if enabled { palette.fg } else { palette.muted };
            draw_centered_text_cached(
                self.font.id(),
                &face,
                &mut pix,
                &label,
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
        self.close_search();
        self.generation.store(u64::MAX, Ordering::Relaxed);
        crate::native_dialog::cancel_owned(self.app_owner.0 as isize);
        self.worker_tx = None;
        self.dialog_tx = None;
        self.close_preview();
        self.motion = None;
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

fn show_menu(menu: HMENU, owner: HWND) -> Result<usize> {
    let _guard = MenuGuard::enter();
    let cursor = context::cursor_pos()?;
    unsafe {
        let previous = GetForegroundWindow();
        let _ = SetForegroundWindow(owner);
        let result = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            cursor.x,
            cursor.y,
            Some(0),
            owner,
            None,
        );
        if GetForegroundWindow() == owner && !previous.is_invalid() {
            let _ = SetForegroundWindow(previous);
        }
        Ok(result.0 as usize)
    }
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
    Lock,
    Down,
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
        Glyph::Lock => {
            pb.move_to(5.0, 10.0);
            pb.line_to(19.0, 10.0);
            pb.line_to(19.0, 21.0);
            pb.line_to(5.0, 21.0);
            pb.close();
            pb.move_to(8.0, 10.0);
            pb.line_to(8.0, 7.0);
            pb.cubic_to(8.0, 1.0, 16.0, 1.0, 16.0, 7.0);
            pb.line_to(16.0, 10.0);
            pb.move_to(12.0, 14.0);
            pb.line_to(12.0, 17.0);
        }
        Glyph::Down => {
            pb.move_to(6.0, 9.0);
            pb.line_to(12.0, 15.0);
            pb.line_to(18.0, 9.0);
        }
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
    fn mixed_drop_feedback_explains_accepted_and_rejected_items() {
        let report = PushReport {
            added: vec![1, 2],
            duplicates: 1,
            full: 3,
        };
        assert_eq!(drop_feedback(&report), "收2 · 重复1 · 满额未收3");
    }

    #[test]
    fn mixed_drags_remove_only_delivered_categories() {
        let mut stage = Stage::new();
        let ids = stage
            .push_many_unchecked([
                ItemKind::File("one.txt".into()),
                ItemKind::File("two.txt".into()),
                ItemKind::Text("notes".into()),
                ItemKind::from_dropped_text("https://example.org".into(), true).unwrap(),
            ])
            .added;
        for effect in [DROPEFFECT_COPY, DROPEFFECT_MOVE] {
            let remove =
                |mask: u8| dragged_ids_to_remove_with_mask(&stage, &ids, effect, false, true, mask);
            assert_eq!(remove(Filter::Files.content_mask()), ids[..2].to_vec());
            assert_eq!(remove(Filter::Text.content_mask()), ids[2..3].to_vec());
            assert_eq!(remove(Filter::Links.content_mask()), ids[3..].to_vec());
            assert_eq!(
                remove(Filter::Files.content_mask() | Filter::Text.content_mask()),
                ids[..3].to_vec()
            );
            assert_eq!(
                remove(Filter::Text.content_mask() | Filter::Links.content_mask()),
                ids[2..].to_vec()
            );
            assert_eq!(remove(0), Vec::<u64>::new());
            assert!(
                dragged_ids_to_remove_with_mask(
                    &stage,
                    &ids[..2],
                    effect,
                    true,
                    true,
                    Filter::Files.content_mask(),
                )
                .is_empty()
            );
            assert!(
                dragged_ids_to_remove_with_mask(
                    &stage,
                    &ids[..2],
                    effect,
                    false,
                    false,
                    Filter::Files.content_mask(),
                )
                .is_empty()
            );
        }
        assert!(
            dragged_ids_to_remove_with_mask(
                &stage,
                &ids[..2],
                windows::Win32::System::Ole::DROPEFFECT_NONE,
                false,
                true,
                Filter::Files.content_mask(),
            )
            .is_empty()
        );
    }

    #[test]
    fn missing_and_locked_files_survive_successful_transfers() {
        let mut stage = Stage::new();
        let ids = stage
            .push_many_unchecked(["gone", "locked", "ok"].map(|file| ItemKind::File(file.into())))
            .added;
        stage.apply_missing(&[(ids[0], true)]);
        stage.toggle_lock(ids[1]);
        for effect in [DROPEFFECT_COPY, DROPEFFECT_MOVE] {
            assert_eq!(
                dragged_ids_to_remove_with_mask(
                    &stage,
                    &ids,
                    effect,
                    false,
                    true,
                    Filter::Files.content_mask()
                ),
                [ids[2]]
            );
        }
    }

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

    #[test]
    fn expanded_leave_boundary_covers_entire_248dp_panel_and_padding() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let area = Area {
            screen: RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            work,
            unit: 1.0,
            width: 1920,
        };
        let window = RECT {
            left: 1920 - 248 - 16,
            top: 300,
            right: 1920,
            bottom: 700,
        };
        // 移入 248dp 投放区中部绝不缩回
        assert!(expanded_keep_open(
            POINT { x: 1750, y: 500 },
            area,
            Some(window),
            Edge::Right
        ));
        // 位于 248+32=280dp 内保持展开
        assert!(expanded_keep_open(
            POINT { x: 1650, y: 500 },
            area,
            Some(window),
            Edge::Right
        ));
        // 彻底远离面板后缩回
        assert!(!expanded_keep_open(
            POINT { x: 1200, y: 500 },
            area,
            Some(window),
            Edge::Right
        ));
    }

    #[test]
    fn edge_approach_blocks_scrollbar_vertical_drag_and_allows_horizontal_pull() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        // 从右侧滚动条（距右边 12px）竖直拖动：起点距边 <= 64dp 且水平位移 < 24dp -> 拒绝
        assert!(!approached_edge(
            POINT { x: 1908, y: 200 },
            POINT { x: 1912, y: 600 },
            work,
            1.0,
            Edge::Right
        ));
        // 从窗内（距右边 > 64dp）拖到右边缘 -> 允许
        assert!(approached_edge(
            POINT { x: 1700, y: 300 },
            POINT { x: 1915, y: 320 },
            work,
            1.0,
            Edge::Right
        ));
        // 起点距右边缘 40dp，但主动向右拉动 >= 24dp -> 允许
        assert!(approached_edge(
            POINT { x: 1880, y: 300 },
            POINT { x: 1910, y: 310 },
            work,
            1.0,
            Edge::Right
        ));
    }
}
