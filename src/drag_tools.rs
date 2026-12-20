mod bay;
mod drag_source;
mod drop_target;
mod selection;
mod stage;
mod surface;

use self::bay::BayHit;
use crate::{
    actions::{launcher, selection::copy_text},
    config::Config,
    modules::{ModuleId, context},
    pointer::{self, detector::horizontal_shake},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    time::{Duration, Instant},
};
use url::Url;
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
    System::SystemInformation::GetTickCount64,
    UI::{
        Input::KeyboardAndMouse::{GetDoubleClickTime, VK_ESCAPE, VK_LBUTTON},
        WindowsAndMessaging::*,
    },
};

pub const EVENT: u32 = WM_APP + 42;
pub const TIMER: usize = 39;
const BAR_DURATION: Duration = Duration::from_secs(6);
const PENDING_LIMIT: usize = 64;
const BAY_DRAG_DISTANCE: u32 = 5;
const SAMPLE_WINDOW_MS: u64 = 1000;
const SAMPLE_LIMIT: usize = 128;

/// 拖拽暂存配置。保留旧字段以无损兼容既有配置：
/// `files` 归并入暂存舱统一右键菜单后不再参与行为；`search`/`local_only` 仅服务划词工具栏。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DragConfig {
    pub edge: Edge,
    #[allow(dead_code)]
    pub files: FileAction,
    pub search: Search,
    pub local_only: bool,
    pub shake_summon: bool,
    pub auto_remove_on_drag_out: bool,
    pub auto_hide_when_empty: bool,
}

impl Default for DragConfig {
    fn default() -> Self {
        Self {
            edge: Edge::Right,
            files: FileAction::Reveal,
            search: Search::Bing,
            local_only: false,
            shake_summon: true,
            auto_remove_on_drag_out: true,
            auto_hide_when_empty: true,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Edge {
    Left,
    #[default]
    Right,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileAction {
    #[default]
    Reveal,
    CopyPaths,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Search {
    #[default]
    Bing,
    Baidu,
    Google,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Copy,
    Search,
}

impl Search {
    fn target(self, text: &str) -> Result<Url> {
        let value = text.trim();
        ensure!(!value.is_empty(), "请先选择文字");
        ensure!(
            value.encode_utf16().count() <= 2048,
            "请将在线操作的文字限制在 2048 字以内"
        );
        let (base, key) = match self {
            Self::Bing => ("https://www.bing.com/search", "q"),
            Self::Baidu => ("https://www.baidu.com/s", "wd"),
            Self::Google => ("https://www.google.com/search", "q"),
        };
        let mut url = Url::parse(base)?;
        url.query_pairs_mut().append_pair(key, value);
        ensure!(
            url.as_str().len() <= 16_384,
            "在线操作的地址过长，请缩短选区"
        );
        Ok(url)
    }
}

impl Command {
    fn buttons(local_only: bool) -> &'static [Self] {
        if local_only {
            &[Self::Copy]
        } else {
            &[Self::Copy, Self::Search]
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Copy => "复制",
            Self::Search => "搜索",
        }
    }

    fn execute(self, owner: HWND, text: &str, cfg: DragConfig) -> Result<()> {
        match self {
            Self::Copy => copy_text(owner, text),
            Self::Search => launcher::shell(cfg.search.target(text)?.as_str(), "", "", false),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Origin {
    window: HWND,
    start: POINT,
}

impl Origin {
    fn allowed(self, cfg: &Config, id: ModuleId) -> bool {
        if self.window.is_invalid() || self.window != unsafe { GetForegroundWindow() } {
            return false;
        }
        let process = context::process_name(self.window);
        !process.is_empty() && cfg.enabled_for(id, &process)
    }
}

#[derive(Clone, Copy)]
enum Event {
    Close,
    Start(Origin),
    Finish(Origin, POINT),
    Click(Command),
    Bay(BayEvent),
    DismissPreview,
}

#[derive(Clone, Copy)]
enum BayEvent {
    Hover(Option<BayHit>),
    Act(BayHit),
    Preview(u64),
    Open(u64),
    Menu(u64),
    Wheel(i32),
    DragOut(Option<u64>),
}

#[derive(Default)]
struct Input {
    owner: HWND,
    origin: Option<Origin>,
    dragging: bool,
    pending: VecDeque<Event>,
    bar: Option<surface::Buttons>,
    pressed: Option<Command>,
    hover: Option<Command>,
    samples: Vec<(u64, i32, i32)>,
    bay_press: Option<(BayHit, POINT)>,
    bay_dragging: bool,
    bay_hover: Option<BayHit>,
    last_click: Option<(Instant, u64, POINT)>,
}

thread_local! {
    static INPUT: RefCell<Input> = RefCell::new(Input::default());
    static MENU_OPEN: Cell<bool> = const { Cell::new(false) };
}

/// 原生右键菜单弹出期间暂停事件派发与鼠标钩子转发，避免模态循环里误取消暂存舱。
pub(super) fn set_menu_open(on: bool) {
    MENU_OPEN.with(|flag| flag.set(on));
}

fn menu_open() -> bool {
    MENU_OPEN.with(Cell::get)
}

impl Input {
    fn reset(&mut self) {
        let owner = self.owner;
        *self = Input {
            owner,
            ..Default::default()
        };
    }

    fn post(&mut self, event: Event) {
        if self.owner.is_invalid() || self.pending.len() >= PENDING_LIMIT {
            return;
        }
        if self.pending.is_empty()
            && unsafe { PostMessageW(Some(self.owner), EVENT, WPARAM(0), LPARAM(0)) }.is_err()
        {
            return;
        }
        self.pending.push_back(event);
    }

    fn pop_front(&mut self) -> Option<Event> {
        self.pending.pop_front()
    }

    fn clear_origin(&mut self) {
        self.origin = None;
        self.pressed = None;
        self.dragging = false;
        self.samples.clear();
    }

    fn cancel(&mut self) {
        self.clear_origin();
        self.bar = None;
        self.hover = None;
        self.bay_press = None;
        self.bay_dragging = false;
        self.bay_hover = None;
        self.post(Event::Close);
    }

    fn mouse(&mut self, msg: u32, point: POINT, mouse_data: u32) {
        if self.owner.is_invalid() || menu_open() || drag_source::internal_drag() {
            return;
        }
        match msg {
            WM_LBUTTONDOWN => {
                if let Some(command) = self.bar.and_then(|bar| bar.hit(point)) {
                    self.pressed = Some(command);
                    return;
                }
                if let Some(hit) = bay::hit_test(point) {
                    self.clear_origin();
                    self.bay_hover = match hit {
                        BayHit::Panel => None,
                        other => Some(other),
                    };
                    match hit {
                        BayHit::Panel => {}
                        BayHit::DragAll => self.post(Event::Bay(BayEvent::DragOut(None))),
                        other => {
                            self.bay_press = Some((other, point));
                            self.bay_dragging = false;
                        }
                    }
                    return;
                }
                if bay::preview_open() {
                    self.post(Event::DismissPreview);
                    return;
                }
                self.cancel();
                let window = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
                if !window.is_invalid() {
                    self.origin = Some(Origin {
                        window,
                        start: point,
                    });
                }
            }
            WM_MOUSEMOVE => {
                if let Some((hit, start)) = self.bay_press {
                    if !self.bay_dragging
                        && let BayHit::Row(id) = hit
                        && (start.x.abs_diff(point.x) >= BAY_DRAG_DISTANCE
                            || start.y.abs_diff(point.y) >= BAY_DRAG_DISTANCE)
                    {
                        self.bay_dragging = true;
                        self.post(Event::Bay(BayEvent::DragOut(Some(id))));
                    }
                    return;
                }
                if let Some(bar) = self.bar {
                    self.hover = bar.hit(point);
                    return;
                }
                let hit = bay::hit_test(point).and_then(|hit| match hit {
                    BayHit::Panel => None,
                    other => Some(other),
                });
                if hit != self.bay_hover {
                    self.bay_hover = hit;
                    self.post(Event::Bay(BayEvent::Hover(hit)));
                }
                if !self.dragging
                    && let Some(origin) = self.origin
                    && (origin.start.x.abs_diff(point.x) >= 8
                        || origin.start.y.abs_diff(point.y) >= 8)
                {
                    self.dragging = true;
                    self.samples.clear();
                    self.post(Event::Start(origin));
                }
                if self.origin.is_some() && self.dragging {
                    let now = unsafe { GetTickCount64() };
                    self.samples.push((now, point.x, point.y));
                    self.samples
                        .retain(|sample| now.saturating_sub(sample.0) <= SAMPLE_WINDOW_MS);
                    if self.samples.len() > SAMPLE_LIMIT {
                        let excess = self.samples.len() - SAMPLE_LIMIT;
                        self.samples.drain(..excess);
                    }
                }
            }
            WM_LBUTTONUP => {
                if let Some((hit, _)) = self.bay_press.take() {
                    if self.bay_dragging {
                        self.bay_dragging = false;
                        return;
                    }
                    match hit {
                        BayHit::Row(id) => {
                            let now = Instant::now();
                            let double_click_ms = unsafe { GetDoubleClickTime() } as u64;
                            let width = unsafe { GetSystemMetrics(SM_CXDOUBLECLK) }.max(1) as u32;
                            let height = unsafe { GetSystemMetrics(SM_CYDOUBLECLK) }.max(1) as u32;
                            let is_double = self.last_click.is_some_and(|(at, last, p)| {
                                last == id
                                    && now.duration_since(at)
                                        <= Duration::from_millis(double_click_ms)
                                    && p.x.abs_diff(point.x) <= width
                                    && p.y.abs_diff(point.y) <= height
                            });
                            if is_double {
                                self.last_click = None;
                                self.post(Event::Bay(BayEvent::Open(id)));
                            } else {
                                self.last_click = Some((now, id, point));
                                self.post(Event::Bay(BayEvent::Preview(id)));
                            }
                        }
                        other => self.post(Event::Bay(BayEvent::Act(other))),
                    }
                    return;
                }
                if let Some(command) = self.pressed.take() {
                    if self.bar.take().and_then(|bar| bar.hit(point)) == Some(command) {
                        self.post(Event::Click(command));
                    } else {
                        self.cancel();
                    }
                } else if let Some(origin) = self.origin.take()
                    && self.dragging
                {
                    self.dragging = false;
                    self.samples.clear();
                    self.post(Event::Finish(origin, point));
                }
            }
            WM_RBUTTONDOWN => {
                if let Some(BayHit::Row(id)) = bay::hit_test(point) {
                    self.clear_origin();
                    self.bay_press = None;
                    self.bay_dragging = false;
                    self.bay_hover = Some(BayHit::Row(id));
                    self.post(Event::Bay(BayEvent::Menu(id)));
                    return;
                }
                if bay::preview_open() {
                    self.post(Event::DismissPreview);
                    return;
                }
                self.cancel();
            }
            WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                if bay::preview_open() {
                    self.post(Event::DismissPreview);
                    return;
                }
                self.cancel();
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let delta = (mouse_data >> 16) as i16 as i32;
                if delta != 0 && bay::hit_test(point).is_some() {
                    self.post(Event::Bay(BayEvent::Wheel(delta)));
                    return;
                }
                self.cancel();
            }
            _ => {}
        }
    }
}

pub fn observe_mouse(msg: u32, info: &MSLLHOOKSTRUCT) {
    INPUT.with(|cell| {
        if let Ok(mut state) = cell.try_borrow_mut() {
            state.mouse(msg, info.pt, info.mouseData);
        }
    });
}

pub fn cancel() {
    if menu_open() {
        return;
    }
    INPUT.with(|cell| {
        let mut state = cell.borrow_mut();
        if !state.owner.is_invalid() {
            state.cancel();
        }
    });
}

pub struct DragTools {
    owner: HWND,
    target: Option<drop_target::Target>,
    bay: Option<bay::Bay>,
    worker: Option<selection::Worker>,
    bar: Option<surface::Surface>,
    origin: Option<Origin>,
    finish_fallback: Option<(Origin, POINT)>,
    generation: u64,
    deadline: Option<Instant>,
    timer_ms: Option<u32>,
}

impl DragTools {
    pub fn new(owner: HWND) -> Self {
        Self {
            owner,
            target: None,
            bay: None,
            worker: None,
            bar: None,
            origin: None,
            finish_fallback: None,
            generation: 0,
            deadline: None,
            timer_ms: None,
        }
    }

    pub fn sync(&mut self, cfg: &Config, suspended: bool) -> Result<()> {
        self.close(Some(cfg));
        INPUT.with(|cell| {
            let mut input = cell.borrow_mut();
            input.reset();
            input.owner = self.owner;
        });
        let want_bay = !suspended && cfg.needs_listener(ModuleId::SuperDrag);
        if want_bay {
            if self.bay.is_none() {
                let bay = bay::Bay::new(self.owner)?;
                match drop_target::Target::new(bay.window(), self.owner) {
                    Ok(target) => {
                        self.target = Some(target);
                        self.bay = Some(bay);
                    }
                    Err(error) => {
                        drop(bay);
                        return Err(error);
                    }
                }
            }
        } else {
            // 先注销 OLE 投放区，再销毁浮层窗口。
            self.target = None;
            self.bay = None;
        }
        if !suspended && cfg.needs_listener(ModuleId::SelectionBar) {
            if self.worker.is_none() {
                self.worker = Some(selection::Worker::new(self.owner)?);
            }
        } else {
            self.worker = None;
            self.bar = None;
        }
        if self.worker.is_some() || self.bay.is_some() {
            INPUT.with(|cell| cell.borrow_mut().owner = self.owner);
        } else {
            INPUT.with(|cell| cell.borrow_mut().owner = HWND::default());
        }
        if let Some(bay) = &mut self.bay {
            bay.refresh(cfg)?;
        }
        self.schedule(cfg)
    }

    fn close(&mut self, cfg: Option<&Config>) {
        self.generation = self.generation.wrapping_add(1);
        self.origin = None;
        self.finish_fallback = None;
        self.deadline = None;
        if let Some(worker) = &self.worker {
            worker.cancel();
        }
        if let Some(surface) = &self.bar {
            surface.hide();
        }
        if let Some(bay) = &mut self.bay
            && let Some(cfg) = cfg
        {
            let _ = bay.set_hover(None, cfg);
            let _ = bay.end_drag(cfg);
        }
        INPUT.with_borrow_mut(|input| {
            input.bar = None;
            input.pressed = None;
            input.hover = None;
            input.bay_press = None;
            input.bay_dragging = false;
            input.bay_hover = None;
        });
        self.set_timer(None);
    }

    fn abort(&mut self, cfg: &Config) {
        INPUT.with_borrow_mut(Input::reset);
        self.close(Some(cfg));
    }

    fn set_timer(&mut self, ms: Option<u32>) {
        if self.timer_ms == ms {
            return;
        }
        match ms {
            Some(ms) => {
                if unsafe { SetTimer(Some(self.owner), TIMER, ms, None) } == 0 {
                    self.timer_ms = None;
                    return;
                }
            }
            None => unsafe {
                let _ = KillTimer(Some(self.owner), TIMER);
            },
        }
        self.timer_ms = ms;
    }

    fn schedule(&mut self, _cfg: &Config) -> Result<()> {
        let bay_busy = self
            .bay
            .as_ref()
            .is_some_and(|bay| bay.animating() || bay.is_dragging_out());
        let bar_busy = self.bar.as_ref().is_some_and(surface::Surface::animating);
        let preview_open = self.bay.as_ref().is_some_and(bay::Bay::preview_open);
        let polling = self.bay.as_ref().is_some_and(bay::Bay::wants_poll);
        let ms = if (self.origin.is_some() && self.deadline.is_none()) || bay_busy || bar_busy {
            Some(16)
        } else if self.origin.is_some()
            || self.deadline.is_some()
            || self.bar.is_some()
            || preview_open
        {
            Some(50)
        } else if polling {
            Some(2000)
        } else {
            None
        };
        self.set_timer(ms);
        Ok(())
    }

    fn arm(&mut self, origin: Origin, duration: Option<Duration>) -> Result<()> {
        self.set_timer(Some(16));
        ensure!(self.timer_ms.is_some(), "无法启动拖拽暂存计时器");
        self.deadline = duration.map(|d| Instant::now() + d);
        self.origin = Some(origin);
        Ok(())
    }

    pub fn dispatch(&mut self, cfg: &Config) -> Result<()> {
        if menu_open() {
            return Ok(());
        }
        let result = self.process(cfg);
        if result.is_err() {
            self.abort(cfg);
        }
        let scheduled = self.schedule(cfg);
        result.and(scheduled)
    }

    fn process(&mut self, cfg: &Config) -> Result<()> {
        if pointer::down(VK_ESCAPE.0) {
            if self.bay.as_ref().is_some_and(bay::Bay::preview_open) {
                if let Some(bay) = &mut self.bay {
                    bay.close_preview();
                }
            } else {
                self.abort(cfg);
                return Ok(());
            }
        }
        if let Some(bay) = &mut self.bay {
            bay.drain_thumbs(cfg)?;
        }
        while let Some(event) = INPUT.with(|cell| cell.borrow_mut().pop_front()) {
            self.handle_event(cfg, event)?;
        }
        // 先消化 Start/Finish 等钩子事件，再读取 OLE Drop 结果，避免丢失拖入来源。
        self.handle_drop(cfg)?;
        self.handle_worker_replies(cfg)?;
        Ok(())
    }

    fn handle_drop(&mut self, cfg: &Config) -> Result<bool> {
        let Some(result) = self.target.as_ref().and_then(drop_target::Target::take) else {
            return Ok(false);
        };
        let source = self.origin.take();
        self.finish_fallback = None;
        self.deadline = None;
        let allowed = source.is_some_and(|origin| origin.allowed(cfg, ModuleId::SuperDrag));
        let Some(bay) = &mut self.bay else {
            return Ok(true);
        };
        if bay.is_dragging_out() {
            return Ok(true);
        }
        if allowed {
            let kinds = result?;
            bay.add_items(kinds, cfg)?;
        }
        bay.end_drag(cfg)?;
        Ok(true)
    }

    fn handle_event(&mut self, cfg: &Config, event: Event) -> Result<()> {
        match event {
            Event::Close => self.close(Some(cfg)),
            Event::Start(origin) => {
                self.close(Some(cfg));
                let ready = self.target.is_some()
                    && self.bay.is_some()
                    && origin.allowed(cfg, ModuleId::SuperDrag);
                if ready {
                    self.arm(origin, None)?;
                    if let Some(bay) = &mut self.bay {
                        bay.begin_drag();
                    }
                    self.update(cfg)?;
                }
            }
            Event::Finish(origin, point) => {
                if self.origin != Some(origin) {
                    return Ok(());
                }
                let over_bay = self.target.is_some() && bay::over(point);
                if over_bay {
                    // 来源进程的 OLE Drop 可能晚于物理松手到达。
                    self.arm(origin, Some(Duration::from_millis(500)))?;
                    return Ok(());
                }
                let awaits_drop = self.target.is_some()
                    && origin.allowed(cfg, ModuleId::SuperDrag)
                    && self.bay.as_ref().is_some_and(bay::Bay::is_visible);
                if awaits_drop {
                    // 命中检测可能因窗口边距或动画帧漏判，短等 OLE Drop；超时再回落划词栏。
                    self.finish_fallback = Some((origin, point));
                    self.arm(origin, Some(Duration::from_millis(400)))?;
                    return Ok(());
                }
                self.finish_selection(origin, point, cfg)?;
            }
            Event::Click(command) => {
                if let Some(bar) = &self.bar {
                    bar.hide();
                }
                if let (Some(origin), Some(worker)) = (self.origin, &self.worker)
                    && origin.allowed(cfg, ModuleId::SelectionBar)
                    && (!cfg.drag_tools.local_only || command == Command::Copy)
                {
                    worker.request(self.generation, origin, origin.start, Some(command))?;
                } else {
                    self.close(Some(cfg));
                }
            }
            Event::DismissPreview => {
                if let Some(bay) = &mut self.bay {
                    bay.close_preview();
                }
            }
            Event::Bay(event) => self.handle_bay_event(cfg, event)?,
        }
        Ok(())
    }

    fn finish_selection(&mut self, origin: Origin, point: POINT, cfg: &Config) -> Result<()> {
        self.close(Some(cfg));
        if self.worker.is_some() && origin.allowed(cfg, ModuleId::SelectionBar) {
            self.arm(origin, Some(BAR_DURATION))?;
            if let Some(worker) = &self.worker {
                worker.request(self.generation, origin, point, None)?;
            }
        }
        Ok(())
    }

    fn handle_bay_event(&mut self, cfg: &Config, event: BayEvent) -> Result<()> {
        match event {
            BayEvent::Hover(hit) => {
                if let Some(bay) = &mut self.bay {
                    bay.set_hover(hit, cfg)?;
                }
            }
            BayEvent::Act(hit) => match hit {
                BayHit::DragAll => self.drag_out(None, cfg)?,
                BayHit::CopyAll => {
                    let Some(bay) = &mut self.bay else {
                        return Ok(());
                    };
                    bay.refresh_missing(cfg)?;
                    let items = bay.snapshot(None);
                    if !items.is_empty() {
                        let refs: Vec<&stage::StagedItem> = items.iter().collect();
                        drag_source::copy_items(self.owner, &refs)?;
                    }
                }
                BayHit::Pin | BayHit::Collapse | BayHit::Clear | BayHit::Expand => {
                    let Some(bay) = &mut self.bay else {
                        return Ok(());
                    };
                    match hit {
                        BayHit::Pin => bay.toggle_pin(cfg)?,
                        BayHit::Collapse => bay.collapse(cfg)?,
                        BayHit::Clear => bay.clear(cfg)?,
                        BayHit::Expand => bay.expand(cfg)?,
                        _ => {}
                    }
                }
                BayHit::Row(_) | BayHit::Panel => {}
            },
            BayEvent::Preview(id) => {
                if let Some(bay) = &mut self.bay {
                    bay.show_preview(id, cfg)?;
                }
            }
            BayEvent::Open(id) => {
                let item = self
                    .bay
                    .as_ref()
                    .and_then(|bay| bay.snapshot(Some(id)).into_iter().next());
                if let Some(bay) = &mut self.bay {
                    bay.close_preview();
                }
                if let Some(item) = item {
                    drag_source::open_item(self.owner, &item)?;
                }
            }
            BayEvent::Menu(id) => {
                if let Some(bay) = &mut self.bay {
                    bay.context_menu(id, self.owner, cfg)?;
                }
            }
            BayEvent::Wheel(delta) => {
                if let Some(bay) = &mut self.bay {
                    bay.scroll_by(delta, cfg)?;
                }
            }
            BayEvent::DragOut(id) => self.drag_out(id, cfg)?,
        }
        Ok(())
    }

    fn drag_out(&mut self, id: Option<u64>, cfg: &Config) -> Result<()> {
        let Some(bay) = &mut self.bay else {
            return Ok(());
        };
        bay.refresh_missing(cfg)?;
        let items = bay.snapshot(id);
        if items.is_empty() {
            return Ok(());
        }
        let ids: Vec<u64> = items.iter().map(|item| item.id).collect();
        bay.set_dragging_out(true);
        let refs: Vec<&stage::StagedItem> = items.iter().collect();
        let effect = drag_source::drag(&refs);
        INPUT.with_borrow_mut(|input| {
            input.bay_press = None;
            input.bay_dragging = false;
            input.bay_hover = None;
        });
        let effect = match effect {
            Ok(effect) => effect,
            Err(error) => {
                if let Some(bay) = &mut self.bay {
                    bay.set_dragging_out(false);
                }
                return Err(error);
            }
        };
        if let Some(bay) = &mut self.bay {
            bay.finish_drag_out(effect, &ids, cfg)?;
        }
        Ok(())
    }

    fn handle_worker_replies(&mut self, cfg: &Config) -> Result<()> {
        while let Some(reply) = self.worker.as_ref().and_then(selection::Worker::take) {
            if self.generation != reply.generation {
                continue;
            }
            let Some(origin) = self
                .origin
                .filter(|origin| origin.allowed(cfg, ModuleId::SelectionBar))
            else {
                self.close(Some(cfg));
                continue;
            };
            match reply.result? {
                None => self.close(Some(cfg)),
                Some(selection::Response::Show { point, bounds }) => {
                    if self.bar.is_none() {
                        self.bar = Some(surface::Surface::new()?);
                    }
                    let buttons = self
                        .bar
                        .as_ref()
                        .unwrap()
                        .show_buttons(cfg, point, bounds)?;
                    INPUT.with(|cell| {
                        let mut input = cell.borrow_mut();
                        input.bar = Some(buttons);
                        input.hover = None;
                    });
                    self.arm(origin, Some(BAR_DURATION))?;
                    self.set_timer(Some(16));
                }
                Some(selection::Response::Run(command, text)) => {
                    self.close(Some(cfg));
                    command.execute(self.owner, &text, cfg.drag_tools)?;
                }
            }
        }
        Ok(())
    }

    pub fn tick(&mut self, cfg: &Config) -> Result<()> {
        if menu_open() {
            return Ok(());
        }
        let result = self.update(cfg);
        if result.is_err() {
            self.abort(cfg);
        }
        let scheduled = self.schedule(cfg);
        result.and(scheduled)
    }

    fn update(&mut self, cfg: &Config) -> Result<()> {
        if let Some(bay) = &mut self.bay {
            bay.tick(cfg, Instant::now())?;
        }
        let Some(origin) = self.origin else {
            if let Some(surface) = &self.bar {
                let hover = INPUT.with_borrow(|input| input.hover);
                surface.tick(cfg, hover)?;
            }
            return Ok(());
        };
        if self.deadline.is_some_and(|end| Instant::now() >= end) {
            if let Some((origin, point)) = self.finish_fallback.take() {
                self.finish_selection(origin, point, cfg)?;
            } else {
                self.abort(cfg);
            }
            return Ok(());
        }
        if origin.window != unsafe { GetForegroundWindow() } || pointer::down(VK_ESCAPE.0) {
            self.abort(cfg);
            return Ok(());
        }
        if self.deadline.is_none() {
            if !pointer::down(VK_LBUTTON.0) {
                self.arm(origin, Some(Duration::from_millis(500)))?;
            } else if self.target.is_some()
                && self.bay.is_some()
                && origin.allowed(cfg, ModuleId::SuperDrag)
            {
                self.track_drag_bay(cfg)?;
            }
        }
        if let Some(surface) = &self.bar {
            let hover = INPUT.with_borrow(|input| input.hover);
            surface.tick(cfg, hover)?;
        }
        Ok(())
    }

    fn track_drag_bay(&mut self, cfg: &Config) -> Result<()> {
        let cursor = context::cursor_pos()?;
        let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
        let work = context::monitor_info(monitor)?.rcWork;
        let (screen, dpi) = context::screen(cursor)?;
        let area = bay::Area {
            work,
            unit: (dpi as f32 / 96.0).clamp(0.75, 4.0),
            width: (screen.right - screen.left).max(1),
        };
        let shaken = cfg.drag_tools.shake_summon
            && INPUT.with_borrow(|input| {
                horizontal_shake(
                    &input.samples,
                    unsafe { GetTickCount64() },
                    cfg.pointer.shake_window_ms,
                    area.width,
                    cfg.pointer.shake_amplitude_ratio,
                    cfg.pointer.shake_min_reversals,
                )
            });
        let Some(bay) = &mut self.bay else {
            return Ok(());
        };
        if shaken {
            bay.summon_floating(cursor, area, cfg)
        } else {
            bay.drag_near_edge(area, cursor, cfg.drag_tools.edge, cfg)
        }
    }
}

impl Drop for DragTools {
    fn drop(&mut self) {
        self.target = None;
        self.bay = None;
        self.worker = None;
        self.bar = None;
        self.close(None);
        INPUT.with(|cell| *cell.borrow_mut() = Input::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abort_discards_pending_drag_and_button_state() {
        let owner = HWND(1usize as _);
        let origin = Origin {
            window: owner,
            start: POINT::default(),
        };
        let mut tools = DragTools::new(owner);
        INPUT.with_borrow_mut(|input| {
            *input = Input {
                owner,
                origin: Some(origin),
                pressed: Some(Command::Copy),
                dragging: true,
                pending: VecDeque::from([Event::Start(origin)]),
                samples: vec![(0, 0, 0)],
                bay_press: Some((BayHit::Row(1), POINT::default())),
                bay_dragging: true,
                ..Default::default()
            };
        });
        tools.abort(&Config::default());
        INPUT.with_borrow(|input| {
            assert_eq!(input.owner, owner);
            assert!(input.pending.is_empty());
            assert!(input.origin.is_none());
            assert!(input.pressed.is_none());
            assert!(!input.dragging);
            assert!(input.samples.is_empty());
            assert!(input.bay_press.is_none());
            assert!(!input.bay_dragging);
        });
        assert!(tools.timer_ms.is_none());
    }

    #[test]
    fn close_keeps_hook_capture_state_for_ongoing_drag() {
        let owner = HWND(1usize as _);
        let origin = Origin {
            window: owner,
            start: POINT { x: 10, y: 20 },
        };
        let mut tools = DragTools::new(owner);
        INPUT.with_borrow_mut(|input| {
            *input = Input {
                owner,
                origin: Some(origin),
                pressed: Some(Command::Copy),
                hover: Some(Command::Copy),
                dragging: true,
                pending: VecDeque::from([Event::Close]),
                samples: vec![(1, 10, 20), (2, 12, 20)],
                bay_press: Some((BayHit::Row(1), POINT::default())),
                bay_dragging: true,
                bay_hover: Some(BayHit::Row(1)),
                ..Default::default()
            };
        });
        tools.close(None);
        INPUT.with_borrow(|input| {
            assert!(input.origin == Some(origin));
            assert!(input.dragging);
            assert_eq!(input.samples.len(), 2);
            assert_eq!(input.pending.len(), 1);
            assert!(input.pressed.is_none());
            assert!(input.hover.is_none());
            assert!(input.bar.is_none());
            assert!(input.bay_press.is_none());
            assert!(!input.bay_dragging);
            assert!(input.bay_hover.is_none());
        });
        assert!(tools.origin.is_none());
        assert!(tools.finish_fallback.is_none());
        assert!(tools.timer_ms.is_none());
    }

    #[test]
    fn legacy_drag_config_keeps_old_fields_and_defaults_new_switches() {
        let legacy: DragConfig = serde_json::from_str(
            r#"{"edge":"Left","files":"CopyPaths","search":"Google","local_only":true}"#,
        )
        .unwrap();
        assert_eq!(legacy.edge, Edge::Left);
        assert_eq!(legacy.files, FileAction::CopyPaths);
        assert_eq!(legacy.search, Search::Google);
        assert!(legacy.local_only);
        assert!(legacy.shake_summon);
        assert!(legacy.auto_remove_on_drag_out);
        assert!(legacy.auto_hide_when_empty);

        let minimal: DragConfig = serde_json::from_str(r#"{"edge":"Right"}"#).unwrap();
        assert_eq!(minimal.files, FileAction::Reveal);
        assert_eq!(minimal.search, Search::Bing);
        assert!(!minimal.local_only);
        assert!(minimal.shake_summon);
        assert!(minimal.auto_remove_on_drag_out);
        assert!(minimal.auto_hide_when_empty);
    }

    #[test]
    fn new_drag_switches_are_explicit_and_unknown_fields_rejected() {
        let cfg: DragConfig = serde_json::from_str(
            r#"{"shake_summon":false,"auto_remove_on_drag_out":false,"auto_hide_when_empty":false}"#,
        )
        .unwrap();
        assert!(!cfg.shake_summon);
        assert!(!cfg.auto_remove_on_drag_out);
        assert!(!cfg.auto_hide_when_empty);
        assert!(serde_json::from_str::<DragConfig>(r#"{"bogus":true}"#).is_err());
    }

    #[test]
    fn selection_buttons_respect_local_only() {
        assert_eq!(Command::buttons(true), &[Command::Copy]);
        assert_eq!(Command::buttons(false), &[Command::Copy, Command::Search]);
    }

    #[test]
    fn search_encodes_text_as_one_parameter() -> Result<()> {
        let text = "中文 + a&b=1#fragment";
        for engine in [Search::Bing, Search::Baidu, Search::Google] {
            let url = engine.target(text)?;
            assert_eq!(url.scheme(), "https");
            assert_eq!(url.query_pairs().count(), 1);
            assert_eq!(url.query_pairs().next().unwrap().1, text);
            assert!(url.fragment().is_none());
            assert!(engine.target(&"a".repeat(2049)).is_err());
        }
        Ok(())
    }
}
