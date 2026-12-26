mod bay;
mod drag_source;
mod drop_target;
mod relocate;
mod search;
mod selection;
mod stage;
mod surface;

use self::bay::BayHit;
use crate::{
    actions::{launcher, selection::copy_text},
    config::Config,
    gesture::trigger,
    modules::{ModuleId, context, pause::fullscreen_blocks_input},
    pointer::{self, detector::drag_horizontal_shake},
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
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint},
    System::SystemInformation::GetTickCount64,
    UI::{
        Input::KeyboardAndMouse::{GetDoubleClickTime, VK_ESCAPE, VK_LBUTTON},
        WindowsAndMessaging::*,
    },
};

pub const EVENT: u32 = WM_APP + 42;
pub const TIMER: usize = 39;
const BAR_DURATION: Duration = Duration::from_secs(6);
const ACTIVATION_GRACE: Duration = Duration::from_millis(200);
const PENDING_LIMIT: usize = 64;
const DRAG_START_DP: f32 = 8.0;
const BAY_DRAG_DP: f32 = 5.0;
const SAMPLE_MIN_INTERVAL_MS: u64 = 8;
const SAMPLE_WINDOW_MS: u64 = 1000;
const SAMPLE_LIMIT: usize = 128;
const SHAKE_WINDOW_MS: u64 = 450;
const SHAKE_AMPLITUDE_DP: f64 = 52.0;
const SHAKE_MIN_REVERSALS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookAction {
    Continue,
    Consume,
    BypassToTarget,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DragSummonButton {
    #[default]
    Right,
    Middle,
}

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
    pub click_summon: bool,
    pub click_summon_button: DragSummonButton,
    // 旧版模块级全屏暂停已收敛至顶层 fullscreen_pause；保留字段仅用于兼容直接反序列化，保存时不再写出。
    #[serde(default, skip_serializing)]
    pub pause_in_fullscreen: Option<bool>,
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
            click_summon: false,
            click_summon_button: DragSummonButton::Right,
            pause_in_fullscreen: None,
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
    fn own_window(self) -> bool {
        if self.window.is_invalid() {
            return false;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(self.window, Some(&mut pid)) };
        pid != 0 && pid == std::process::id()
    }

    /// 跨窗/桌面拖拽允许来源窗与前台窗不同（如桌面 Progman/WorkerW、非前台资源管理器或 Alt+Tab 切窗）。
    fn allowed_for_drag(self, cfg: &Config) -> bool {
        if self.window.is_invalid() || self.own_window() {
            return false;
        }
        let process = context::process_name(self.window);
        !process.is_empty() && cfg.enabled_for(ModuleId::SuperDrag, &process)
    }

    /// 划词栏查询焦点控件 UIA 选区，要求目标窗仍处于前台（启动初期留 200ms 激活宽限）。
    fn allowed_for_selection(self, cfg: &Config, require_foreground: bool) -> bool {
        if self.window.is_invalid() || self.own_window() {
            return false;
        }
        if require_foreground && self.window != unsafe { GetForegroundWindow() } {
            return false;
        }
        let process = context::process_name(self.window);
        !process.is_empty() && cfg.enabled_for(ModuleId::SelectionBar, &process)
    }
}

fn is_in_move_size(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let tid = unsafe { GetWindowThreadProcessId(hwnd, None) };
    if tid == 0 {
        return false;
    }
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetGUIThreadInfo(tid, &mut gui) }.is_ok() && gui.flags.contains(GUI_INMOVESIZE)
}

fn outer_edge_probe(edge: Edge, screen: RECT, cursor_y: i32) -> POINT {
    let y = cursor_y.clamp(screen.top + 1, (screen.bottom - 1).max(screen.top + 1));
    let x = match edge {
        Edge::Left => screen.left - 16,
        Edge::Right => screen.right + 16,
    };
    POINT { x, y }
}

/// 多屏环境下仅在虚拟桌面外侧边缘触发，相邻显示器内接缝不误弹。
fn is_outer_edge(edge: Edge, screen: RECT, cursor_y: i32) -> bool {
    let probe = outer_edge_probe(edge, screen, cursor_y);
    unsafe { MonitorFromPoint(probe, MONITOR_DEFAULTTONULL) }.is_invalid()
}

#[cfg(test)]
fn outer_edge_against(edge: Edge, screen: RECT, cursor_y: i32, monitors: &[RECT]) -> bool {
    let probe = outer_edge_probe(edge, screen, cursor_y);
    !monitors
        .iter()
        .any(|m| (m.left..m.right).contains(&probe.x) && (m.top..m.bottom).contains(&probe.y))
}

#[derive(Clone, Copy)]
enum Event {
    Close,
    Start(Origin),
    Finish(Origin, POINT),
    SummonAt(POINT),
    Click(Command),
    Bay(BayEvent),
    DismissPreview,
}

#[derive(Clone, Copy)]
enum BayEvent {
    Hover(Option<BayHit>),
    Act(BayHit),
    Select(u64, u8),
    Open(u64),
    Menu(u64),
    Wheel(i32),
    DragOut(Option<u64>),
    SearchChanged(HWND),
    SearchEnded(HWND, bool),
}

#[derive(Default)]
struct Input {
    owner: HWND,
    super_drag_enabled: bool,
    click_summon: bool,
    click_summon_button: DragSummonButton,
    swallow_summon_up: Option<DragSummonButton>,
    swallow_bay_rbutton_up: bool,
    drag_start_px: u32,
    bay_drag_px: u32,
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

/// 当前是否处于外部左键拖拽中（供指针定位模块抑制放大动画冲突）。
pub fn is_dragging() -> bool {
    INPUT.with(|cell| cell.try_borrow().is_ok_and(|s| s.dragging))
}

impl Input {
    fn reset(&mut self) {
        let owner = self.owner;
        let super_drag_enabled = self.super_drag_enabled;
        let click_summon = self.click_summon;
        let click_summon_button = self.click_summon_button;
        *self = Input {
            owner,
            super_drag_enabled,
            click_summon,
            click_summon_button,
            drag_start_px: DRAG_START_DP as u32,
            bay_drag_px: BAY_DRAG_DP as u32,
            ..Default::default()
        };
    }

    fn move_needed(&self) -> bool {
        !self.owner.is_invalid()
            && (self.origin.is_some()
                || self.dragging
                || self.bay_press.is_some()
                || self.bay_dragging
                || self.bar.is_some()
                || self.bay_hover.is_some()
                || bay::visible())
    }

    fn post(&mut self, event: Event) {
        if self.owner.is_invalid() || self.pending.len() >= PENDING_LIMIT {
            return;
        }
        #[cfg(not(test))]
        if self.pending.is_empty()
            && unsafe { PostMessageW(Some(self.owner), EVENT, WPARAM(0), LPARAM(0)) }.is_err()
        {
            return;
        }
        #[cfg(test)]
        if self.pending.is_empty() {
            let _ = unsafe { PostMessageW(Some(self.owner), EVENT, WPARAM(0), LPARAM(0)) };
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

    fn push_sample(&mut self, now: u64, point: POINT) {
        // 8ms 时间抽稀，兼容 1000–8000Hz 高回报率鼠标，不截断 450ms 摇动窗口。
        if self
            .samples
            .last()
            .is_some_and(|last| now.saturating_sub(last.0) < SAMPLE_MIN_INTERVAL_MS)
        {
            return;
        }
        self.samples.push((now, point.x, point.y));
        self.samples
            .retain(|sample| now.saturating_sub(sample.0) <= SAMPLE_WINDOW_MS);
        if self.samples.len() > SAMPLE_LIMIT {
            let excess = self.samples.len() - SAMPLE_LIMIT;
            self.samples.drain(..excess);
        }
    }

    fn summon_button_down(&self, msg: u32) -> Option<DragSummonButton> {
        match (self.click_summon_button, msg) {
            (DragSummonButton::Right, WM_RBUTTONDOWN) => Some(DragSummonButton::Right),
            (DragSummonButton::Middle, WM_MBUTTONDOWN) => Some(DragSummonButton::Middle),
            _ => None,
        }
    }

    fn summon_button_up(&self, msg: u32) -> Option<DragSummonButton> {
        match (self.swallow_summon_up, msg) {
            (Some(DragSummonButton::Right), WM_RBUTTONUP) => Some(DragSummonButton::Right),
            (Some(DragSummonButton::Middle), WM_MBUTTONUP) => Some(DragSummonButton::Middle),
            _ => None,
        }
    }

    /// 高优先级钩子入口：优先于手势与边缘滚轮拦截暂存舱交互与按需点按唤出。
    fn intercept(&mut self, msg: u32, point: POINT, mouse_data: u32) -> HookAction {
        if self.owner.is_invalid() || menu_open() || drag_source::internal_drag() {
            return HookAction::Continue;
        }
        if self.summon_button_up(msg).is_some() {
            self.swallow_summon_up = None;
            return HookAction::Consume;
        }
        if self.swallow_bay_rbutton_up && msg == WM_RBUTTONUP {
            self.swallow_bay_rbutton_up = false;
            return HookAction::Consume;
        }
        if self.origin.is_none() && self.bay_press.is_none() && bay::over_editor(point) {
            return HookAction::BypassToTarget;
        }
        // 左键拖拽期间按需点按右键或中键就地弹出暂存舱，并消费按键避免中断系统拖拽。
        if self.super_drag_enabled
            && self.click_summon
            && self.dragging
            && self.origin.is_some()
            && let Some(btn) = self.summon_button_down(msg)
        {
            self.swallow_summon_up = Some(btn);
            self.post(Event::SummonAt(point));
            return HookAction::Consume;
        }
        let over_bar =
            self.pressed.is_some() || self.bar.is_some_and(|bar| bar.hit(point).is_some());
        if over_bar {
            self.mouse(msg, point, mouse_data);
            return HookAction::BypassToTarget;
        }
        let over_bay = self.bay_press.is_some() || bay::hit_test(point).is_some();
        if over_bay {
            match msg {
                WM_RBUTTONDOWN => {
                    self.swallow_bay_rbutton_up = true;
                    self.mouse(msg, point, mouse_data);
                    return HookAction::Consume;
                }
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                    self.mouse(msg, point, mouse_data);
                    return HookAction::Consume;
                }
                _ => {
                    self.mouse(msg, point, mouse_data);
                    return HookAction::BypassToTarget;
                }
            }
        }
        HookAction::Continue
    }

    fn mouse(&mut self, msg: u32, point: POINT, mouse_data: u32) {
        if self.owner.is_invalid() || menu_open() || drag_source::internal_drag() {
            return;
        }
        match msg {
            WM_LBUTTONDOWN => {
                let scale = context::screen(point)
                    .map(|(_, dpi)| (dpi as f32 / 96.0).clamp(1.0, 4.0))
                    .unwrap_or(1.0);
                self.drag_start_px = (DRAG_START_DP * scale).round().max(4.0) as u32;
                self.bay_drag_px = (BAY_DRAG_DP * scale).round().max(3.0) as u32;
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
                        BayHit::Panel => self.post(Event::Bay(BayEvent::Act(hit))),
                        // DragAll 与 Row 一致：移动超过 DPI 缩放阈值后再发起 DoDragDrop。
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
                    let origin = Origin {
                        window,
                        start: point,
                    };
                    if !origin.own_window() {
                        self.origin = Some(origin);
                    }
                }
            }
            WM_MOUSEMOVE => {
                if let Some((hit, start)) = self.bay_press {
                    let thresh = self.bay_drag_px.max(3);
                    if !self.bay_dragging
                        && matches!(hit, BayHit::Row(_) | BayHit::DragAll)
                        && (start.x.abs_diff(point.x) >= thresh
                            || start.y.abs_diff(point.y) >= thresh)
                    {
                        self.bay_dragging = true;
                        let target = match hit {
                            BayHit::Row(id) => Some(id),
                            _ => None,
                        };
                        self.post(Event::Bay(BayEvent::DragOut(target)));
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
                let start_thresh = self.drag_start_px.max(4);
                if !self.dragging
                    && let Some(origin) = self.origin
                    && (origin.start.x.abs_diff(point.x) >= start_thresh
                        || origin.start.y.abs_diff(point.y) >= start_thresh)
                {
                    self.dragging = true;
                    self.samples.clear();
                    self.post(Event::Start(origin));
                }
                if self.origin.is_some() && self.dragging {
                    let now = unsafe { GetTickCount64() };
                    self.push_sample(now, point);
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
                            let modifiers = trigger::modifiers() & (trigger::CTRL | trigger::SHIFT);
                            if modifiers != 0 {
                                self.last_click = None;
                                self.post(Event::Bay(BayEvent::Select(id, modifiers)));
                                return;
                            }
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
                                self.post(Event::Bay(BayEvent::Select(id, 0)));
                            }
                        }
                        // DragAll 需拖拽超过阈值触发，单击松手时不空跑 DoDragDrop。
                        BayHit::DragAll | BayHit::Panel => {}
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
                if bay::hit_test(point).is_some() {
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

pub fn on_mouse_hook(msg: u32, info: &MSLLHOOKSTRUCT) -> HookAction {
    INPUT.with(|cell| {
        if let Ok(mut state) = cell.try_borrow_mut() {
            let action = state.intercept(msg, info.pt, info.mouseData);
            crate::mouse_hook::set_active(crate::mouse_hook::DRAG_ACTIVE, state.move_needed());
            action
        } else {
            HookAction::Continue
        }
    })
}

pub fn observe_mouse(msg: u32, info: &MSLLHOOKSTRUCT) {
    INPUT.with(|cell| {
        if let Ok(mut state) = cell.try_borrow_mut() {
            state.mouse(msg, info.pt, info.mouseData);
            crate::mouse_hook::set_active(crate::mouse_hook::DRAG_ACTIVE, state.move_needed());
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
        crate::mouse_hook::set_active(crate::mouse_hook::DRAG_ACTIVE, state.move_needed());
    });
}

pub(crate) fn mouse_move_needed() -> bool {
    INPUT.with(|cell| cell.try_borrow().is_ok_and(|state| state.move_needed()))
}

#[derive(Clone, Copy)]
struct ActiveDrag {
    origin: Origin,
    drop_deadline: Option<Instant>,
}

#[derive(Clone, Copy)]
struct ActiveSelection {
    origin: Origin,
    started_at: Instant,
    deadline: Option<Instant>,
}

pub struct DragTools {
    owner: HWND,
    stage: stage::Stage,
    target: Option<drop_target::Target>,
    bay: Option<bay::Bay>,
    worker: Option<selection::Worker>,
    bar: Option<surface::Surface>,
    drag: Option<ActiveDrag>,
    selection: Option<ActiveSelection>,
    finish_fallback: Option<(Origin, POINT)>,
    generation: u64,
    timer_ms: Option<u32>,
}

impl DragTools {
    pub fn new(owner: HWND) -> Self {
        Self {
            owner,
            stage: stage::Stage::new(),
            target: None,
            bay: None,
            worker: None,
            bar: None,
            drag: None,
            selection: None,
            finish_fallback: None,
            generation: 0,
            timer_ms: None,
        }
    }

    pub fn sync(&mut self, cfg: &Config, suspended: bool) -> Result<()> {
        self.close(Some(cfg));
        let super_drag_installed = cfg.needs_listener(ModuleId::SuperDrag);
        let want_bay = !suspended && super_drag_installed;
        let want_selection = !suspended && cfg.needs_listener(ModuleId::SelectionBar);
        INPUT.with(|cell| {
            let mut input = cell.borrow_mut();
            input.super_drag_enabled = want_bay;
            input.click_summon = cfg.drag_tools.click_summon;
            input.click_summon_button = cfg.drag_tools.click_summon_button;
            input.reset();
            input.owner = self.owner;
        });
        if want_bay {
            let recreated = self.bay.is_none();
            if recreated {
                let bay = bay::Bay::new(self.owner)?;
                match drop_target::Target::new(bay.window(), self.owner) {
                    Ok(target) => {
                        self.target = Some(target);
                        self.bay = Some(bay);
                    }
                    Err(error) => {
                        drop(bay);
                        crate::mouse_hook::set_active(
                            crate::mouse_hook::DRAG_ACTIVE,
                            mouse_move_needed(),
                        );
                        return Err(error);
                    }
                }
            }
            if recreated && let Some(bay) = &mut self.bay {
                bay.restore_from_stage(&self.stage, cfg)?;
            }
        } else {
            // 先注销 OLE 投放区，再销毁浮层窗口；暂停或进入练习时保留暂存条目。
            self.target = None;
            self.bay = None;
            if !super_drag_installed
                && (cfg.recording_privacy.is_none() || !cfg.installed(ModuleId::SuperDrag))
            {
                self.stage.clear();
            }
        }
        if want_selection {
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
            bay.refresh(&self.stage, cfg)?;
        }
        let result = self.schedule(cfg);
        crate::mouse_hook::set_active(crate::mouse_hook::DRAG_ACTIVE, mouse_move_needed());
        result
    }

    fn close_selection(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.selection = None;
        self.finish_fallback = None;
        if let Some(worker) = &self.worker {
            worker.cancel();
        }
        if let Some(surface) = &self.bar {
            surface.hide();
        }
        INPUT.with_borrow_mut(|input| {
            input.bar = None;
            input.pressed = None;
            input.hover = None;
        });
    }

    fn close_drag(&mut self, cfg: Option<&Config>) {
        self.drag = None;
        self.finish_fallback = None;
        if let Some(bay) = &mut self.bay
            && let Some(cfg) = cfg
        {
            let _ = bay.set_hover(None, &self.stage, cfg);
            let _ = bay.end_drag(&self.stage, cfg);
        }
        INPUT.with_borrow_mut(|input| {
            input.bay_press = None;
            input.bay_dragging = false;
            input.bay_hover = None;
        });
    }

    fn close(&mut self, cfg: Option<&Config>) {
        self.close_selection();
        self.close_drag(cfg);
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
        let drop_feedback = self.bay.as_ref().is_some_and(bay::Bay::has_drop_feedback);
        let bar_busy = self.bar.as_ref().is_some_and(surface::Surface::animating);
        let bar_visible = self.bar.as_ref().is_some_and(surface::Surface::visible);
        let preview_open = self.bay.as_ref().is_some_and(bay::Bay::preview_open);
        let polling = self
            .bay
            .as_ref()
            .is_some_and(|bay| bay.wants_poll(&self.stage));
        let drag_tracking = self.drag.is_some_and(|d| d.drop_deadline.is_none());
        let awaiting_deadline = self.drag.is_some_and(|d| d.drop_deadline.is_some())
            || self.selection.is_some_and(|s| s.deadline.is_some());
        let ms = if drag_tracking || bay_busy || bar_busy {
            Some(16)
        } else if awaiting_deadline || bar_visible || preview_open || drop_feedback {
            Some(50)
        } else if polling {
            Some(2000)
        } else {
            None
        };
        self.set_timer(ms);
        Ok(())
    }

    fn arm_drag(&mut self, origin: Origin, drop_wait: Option<Duration>) -> Result<()> {
        self.set_timer(Some(16));
        ensure!(self.timer_ms.is_some(), "无法启动拖拽暂存计时器");
        self.drag = Some(ActiveDrag {
            origin,
            drop_deadline: drop_wait.map(|d| Instant::now() + d),
        });
        Ok(())
    }

    fn arm_selection(&mut self, origin: Origin, duration: Option<Duration>) -> Result<()> {
        let started_at = self
            .selection
            .filter(|s| s.origin == origin)
            .map_or_else(Instant::now, |s| s.started_at);
        self.selection = Some(ActiveSelection {
            origin,
            started_at,
            deadline: duration.map(|d| Instant::now() + d),
        });
        Ok(())
    }

    pub fn search_message(&self, msg: &MSG) -> bool {
        self.bay.as_ref().is_some_and(|bay| bay.search_message(msg))
    }

    fn search_active(&self) -> bool {
        self.bay.as_ref().is_some_and(bay::Bay::search_active)
    }

    pub fn dispatch(&mut self, cfg: &Config) -> Result<()> {
        if menu_open() {
            crate::mouse_hook::set_active(crate::mouse_hook::DRAG_ACTIVE, mouse_move_needed());
            return Ok(());
        }
        let result = self.process(cfg);
        if result.is_err() {
            self.abort(cfg);
        }
        let scheduled = self.schedule(cfg);
        crate::mouse_hook::set_active(crate::mouse_hook::DRAG_ACTIVE, mouse_move_needed());
        result.and(scheduled)
    }

    fn process(&mut self, cfg: &Config) -> Result<()> {
        if !self.search_active() && pointer::down(VK_ESCAPE.0) {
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
            bay.drain_worker(&mut self.stage, cfg)?;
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
        let source = self.drag.take().map(|d| d.origin);
        self.finish_fallback = None;
        self.close_selection();
        let known_source = source.is_some();
        let allowed = source.is_some_and(|origin| origin.allowed_for_drag(cfg));
        let Some(bay) = &mut self.bay else {
            anyhow::bail!("拖拽暂存已关闭，投放未保存");
        };
        if bay.is_dragging_out() {
            return Ok(true);
        }
        if !allowed {
            let message = if known_source {
                "当前应用已禁用拖拽暂存"
            } else {
                "无法确认来源应用"
            };
            let report = bay.report_drop_failure(message, &self.stage, cfg);
            let finish = bay.end_drag(&self.stage, cfg);
            report?;
            finish?;
            return Ok(true);
        }
        let kinds = match result {
            Ok(kinds) => kinds,
            Err(error) => {
                let report = bay.report_drop_failure(&format!("{error:#}"), &self.stage, cfg);
                let finish = bay.end_drag(&self.stage, cfg);
                report?;
                finish?;
                return Ok(true);
            }
        };
        let add = bay.add_items(&mut self.stage, kinds, cfg);
        let finish = bay.end_drag(&self.stage, cfg);
        add?;
        finish?;
        Ok(true)
    }

    fn handle_event(&mut self, cfg: &Config, event: Event) -> Result<()> {
        match event {
            Event::Close => self.close(Some(cfg)),
            Event::Start(origin) => {
                self.close(Some(cfg));
                // 离钩检测原生窗口移动/缩放，跳过暂存舱与划词栏。
                if is_in_move_size(origin.window) {
                    return Ok(());
                }
                let fg = unsafe { GetForegroundWindow() };
                let fullscreen_paused = fullscreen_blocks_input(fg);
                let super_drag_ready = self.target.is_some()
                    && self.bay.is_some()
                    && !fullscreen_paused
                    && origin.allowed_for_drag(cfg);
                let selection_ready = self.worker.is_some()
                    && !fullscreen_paused
                    && origin.allowed_for_selection(cfg, false);
                if super_drag_ready {
                    self.arm_drag(origin, None)?;
                    if let Some(bay) = &mut self.bay {
                        bay.begin_drag();
                    }
                    self.update(cfg)?;
                }
                if selection_ready {
                    self.arm_selection(origin, None)?;
                }
            }
            Event::SummonAt(point) => {
                let Some(drag) = self.drag else {
                    return Ok(());
                };
                if is_in_move_size(drag.origin.window) {
                    self.close_drag(Some(cfg));
                    return Ok(());
                }
                let fg = unsafe { GetForegroundWindow() };
                if fullscreen_blocks_input(fg) {
                    return Ok(());
                }
                if let Some(bay) = &mut self.bay {
                    let area = bay::area_at(point)?;
                    bay.summon_floating(point, area, &self.stage, cfg)?;
                }
            }
            Event::Finish(origin, point) => {
                let had_drag = self.drag.is_some_and(|d| d.origin == origin);
                let had_selection = self.selection.is_some_and(|s| s.origin == origin);
                if had_drag {
                    let over_bay = self.target.is_some() && bay::over(point);
                    if over_bay {
                        // 来源进程的 OLE Drop 可能晚于物理松手到达。
                        self.arm_drag(origin, Some(Duration::from_millis(500)))?;
                        return Ok(());
                    }
                    // 仅当指针实际邻近已展开的暂存舱时短等 OLE Drop，取消常规划词 400ms 延迟。
                    let awaits_drop = self.target.is_some()
                        && origin.allowed_for_drag(cfg)
                        && self
                            .bay
                            .as_ref()
                            .is_some_and(|b| b.is_expanded() && b.near_expanded(point, 24.0));
                    if awaits_drop {
                        if had_selection {
                            self.finish_fallback = Some((origin, point));
                        }
                        self.arm_drag(origin, Some(Duration::from_millis(400)))?;
                        return Ok(());
                    }
                    self.close_drag(Some(cfg));
                }
                if had_selection {
                    self.finish_selection(origin, point, cfg)?;
                }
            }
            Event::Click(command) => {
                if let Some(bar) = &self.bar {
                    bar.hide();
                }
                if let (Some(sel), Some(worker)) = (self.selection, &self.worker)
                    && sel.origin.allowed_for_selection(cfg, true)
                    && (!cfg.drag_tools.local_only || command == Command::Copy)
                {
                    worker.request(self.generation, sel.origin, sel.origin.start, Some(command))?;
                } else {
                    self.close_selection();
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
        self.close_selection();
        if self.worker.is_some() && origin.allowed_for_selection(cfg, true) {
            self.arm_selection(origin, Some(BAR_DURATION))?;
            if let Some(worker) = &self.worker {
                worker.request(self.generation, origin, point, None)?;
            }
        }
        Ok(())
    }

    fn handle_bay_event(&mut self, cfg: &Config, event: BayEvent) -> Result<()> {
        let Some(bay) = &mut self.bay else {
            return Ok(());
        };
        match event {
            BayEvent::Hover(hit) => bay.set_hover(hit, &self.stage, cfg)?,
            BayEvent::Act(hit) => match hit {
                BayHit::DragAll => self.drag_out(None, cfg)?,
                BayHit::CopyAll => {
                    bay.close_search();
                    bay.request_missing_check(&self.stage);
                    let items = bay.targets(&self.stage, None);
                    if !items.is_empty() {
                        drag_source::copy_items(self.owner, &items)?;
                    }
                }
                BayHit::Pin => bay.toggle_pin(&self.stage, cfg)?,
                BayHit::Collapse => bay.collapse(&self.stage, cfg)?,
                BayHit::Clear => bay.clear(&mut self.stage, cfg)?,
                BayHit::Expand => bay.expand(&self.stage, cfg)?,
                BayHit::Search => bay.start_search(&self.stage, cfg)?,
                BayHit::ClearSearch => bay.reset_search(&self.stage, cfg)?,
                BayHit::Filter => bay.filter_menu(&self.stage, cfg)?,
                BayHit::Panel => bay.clear_selection(&self.stage, cfg)?,
                BayHit::Row(_) => {}
            },
            BayEvent::Select(id, modifiers) => bay.select(&self.stage, id, modifiers, cfg)?,
            BayEvent::SearchChanged(window) => bay.update_search(window, &self.stage, cfg)?,
            BayEvent::SearchEnded(window, cancel) => {
                bay.finish_search(window, cancel, &self.stage, cfg)?;
            }
            BayEvent::Open(id) => {
                if let Some(item) = self.stage.get(id) {
                    bay.open_item(item, false)?;
                }
            }
            BayEvent::Menu(id) => bay.context_menu(&mut self.stage, id, self.owner, cfg)?,
            BayEvent::Wheel(delta) => bay.scroll_by(&self.stage, delta, cfg)?,
            BayEvent::DragOut(id) => self.drag_out(id, cfg)?,
        }
        Ok(())
    }

    fn drag_out(&mut self, id: Option<u64>, cfg: &Config) -> Result<()> {
        let Some(bay) = &mut self.bay else {
            return Ok(());
        };
        bay.close_search();
        let (items, missing) = bay.drag_targets(&self.stage, id);
        if items.is_empty() {
            if let Some(id) = missing {
                bay.reveal_missing(&self.stage, id);
                bay.refresh(&self.stage, cfg)?;
            }
            return Ok(());
        }
        let ids: Vec<u64> = items.iter().map(|item| item.id).collect();
        bay.set_dragging_out(true);
        let outcome = drag_source::drag(&items);
        INPUT.with_borrow_mut(|input| {
            input.bay_press = None;
            input.bay_dragging = false;
            input.bay_hover = None;
        });
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                if let Some(bay) = &mut self.bay {
                    bay.set_dragging_out(false);
                }
                return Err(error);
            }
        };
        if let Some(bay) = &mut self.bay {
            bay.finish_drag_out(
                &mut self.stage,
                outcome.effect,
                &ids,
                outcome.delivered_mask,
                missing,
                cfg,
            )?;
        }
        Ok(())
    }

    fn handle_worker_replies(&mut self, cfg: &Config) -> Result<()> {
        while let Some(reply) = self.worker.as_ref().and_then(selection::Worker::take) {
            if self.generation != reply.generation {
                continue;
            }
            let Some(sel) = self
                .selection
                .filter(|sel| sel.origin.allowed_for_selection(cfg, true))
            else {
                self.close_selection();
                continue;
            };
            match reply.result? {
                None => self.close_selection(),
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
                    self.arm_selection(sel.origin, Some(BAR_DURATION))?;
                    self.set_timer(Some(16));
                }
                Some(selection::Response::Run(command, text)) => {
                    self.close_selection();
                    command.execute(self.owner, &text, cfg.drag_tools)?;
                }
            }
        }
        Ok(())
    }

    pub fn tick(&mut self, cfg: &Config) -> Result<()> {
        if menu_open() {
            crate::mouse_hook::set_active(crate::mouse_hook::DRAG_ACTIVE, mouse_move_needed());
            return Ok(());
        }
        let result = self.update(cfg);
        if result.is_err() {
            self.abort(cfg);
        }
        let scheduled = self.schedule(cfg);
        crate::mouse_hook::set_active(crate::mouse_hook::DRAG_ACTIVE, mouse_move_needed());
        result.and(scheduled)
    }

    pub fn raise_topmost(&self) -> Result<()> {
        if let Some(bay) = &self.bay {
            bay.raise_topmost()?;
        }
        if let Some(bar) = &self.bar
            && bar.visible()
        {
            bar.window.raise_topmost()?;
        }
        Ok(())
    }

    fn update(&mut self, cfg: &Config) -> Result<()> {
        let now = Instant::now();
        if let Some(bay) = &mut self.bay {
            bay.tick(&self.stage, cfg, now)?;
        }
        if !self.search_active() && pointer::down(VK_ESCAPE.0) {
            self.abort(cfg);
            return Ok(());
        }
        // 更新划词栏状态：超过 200ms 激活宽限后若前台切换则隐藏。
        if let Some(sel) = self.selection
            && (sel.deadline.is_some_and(|end| now >= end)
                || (sel.started_at.elapsed() >= ACTIVATION_GRACE
                    && sel.origin.window != unsafe { GetForegroundWindow() }))
        {
            self.close_selection();
        }
        // 更新拖拽暂存：拖拽中允许 Alt+Tab / 桌面焦点变化，仅 Esc / GUI_INMOVESIZE / 松手超时取消。
        if let Some(drag) = self.drag {
            if let Some(end) = drag.drop_deadline {
                if now >= end {
                    if let Some((origin, point)) = self.finish_fallback.take() {
                        self.close_drag(Some(cfg));
                        self.finish_selection(origin, point, cfg)?;
                    } else {
                        self.close_drag(Some(cfg));
                    }
                }
            } else if is_in_move_size(drag.origin.window) {
                self.close_drag(Some(cfg));
            } else if !pointer::down(VK_LBUTTON.0) {
                let over_or_near = self.bay.as_ref().is_some_and(|b| b.is_expanded())
                    && context::cursor_pos().ok().is_some_and(|pt| {
                        bay::over(pt)
                            || self.bay.as_ref().is_some_and(|b| b.near_expanded(pt, 24.0))
                    });
                if over_or_near {
                    self.arm_drag(drag.origin, Some(Duration::from_millis(500)))?;
                } else {
                    self.close_drag(Some(cfg));
                }
            } else if self.target.is_some()
                && self.bay.is_some()
                && drag.origin.allowed_for_drag(cfg)
            {
                self.track_drag_bay(drag.origin, cfg)?;
            }
        }
        if let Some(surface) = &self.bar
            && surface.visible()
        {
            let hover = INPUT.with_borrow(|input| input.hover);
            surface.tick(cfg, hover)?;
        }
        Ok(())
    }

    fn track_drag_bay(&mut self, origin: Origin, cfg: &Config) -> Result<()> {
        let cursor = context::cursor_pos()?;
        let fg = unsafe { GetForegroundWindow() };
        if fullscreen_blocks_input(fg) {
            return Ok(());
        }
        let area = bay::area_at(cursor)?;
        let amplitude_px = SHAKE_AMPLITUDE_DP * f64::from(area.unit);
        let shaken = cfg.drag_tools.shake_summon
            && INPUT.with_borrow(|input| {
                drag_horizontal_shake(
                    &input.samples,
                    unsafe { GetTickCount64() },
                    SHAKE_WINDOW_MS,
                    amplitude_px,
                    SHAKE_MIN_REVERSALS,
                )
            });
        let outer = is_outer_edge(cfg.drag_tools.edge, area.screen, cursor.y);
        let Some(bay) = &mut self.bay else {
            return Ok(());
        };
        if shaken {
            bay.summon_floating(cursor, area, &self.stage, cfg)
        } else {
            bay.drag_near_edge(
                area,
                cursor,
                origin.start,
                cfg.drag_tools.edge,
                outer,
                &self.stage,
                cfg,
            )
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
    fn recording_privacy_suspends_bay_and_selection_without_clearing_stage() -> Result<()> {
        let mut cfg = Config::default();
        cfg.set_installed(ModuleId::SuperDrag, true)?;
        cfg.set_installed(ModuleId::SelectionBar, true)?;
        cfg.set_enabled(ModuleId::SuperDrag, true)?;
        cfg.set_enabled(ModuleId::SelectionBar, true)?;
        let mut tools = DragTools::new(HWND::default());
        tools.stage.push(stage::ItemKind::Text("保留内容".into()));
        cfg.recording_privacy = Some(Default::default());
        tools.sync(&cfg, false)?;
        assert!(tools.bay.is_none() && tools.worker.is_none() && tools.bar.is_none());
        assert_eq!(tools.stage.len(), 1);
        assert!(!mouse_move_needed());
        cfg.recording_privacy = None;
        tools.sync(&cfg, true)?;
        assert_eq!(tools.stage.len(), 1);
        Ok(())
    }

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
        assert!(tools.drag.is_none());
        assert!(tools.selection.is_none());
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
        assert!(!legacy.click_summon);
        assert_eq!(legacy.click_summon_button, DragSummonButton::Right);
        assert!(legacy.auto_remove_on_drag_out);
        assert!(legacy.auto_hide_when_empty);

        let minimal: DragConfig = serde_json::from_str(r#"{"edge":"Right"}"#).unwrap();
        assert_eq!(minimal.files, FileAction::Reveal);
        assert_eq!(minimal.search, Search::Bing);
        assert!(!minimal.local_only);
        assert!(minimal.shake_summon);
        assert!(!minimal.click_summon);
        assert_eq!(minimal.click_summon_button, DragSummonButton::Right);
        assert!(minimal.auto_remove_on_drag_out);
        assert!(minimal.auto_hide_when_empty);
    }

    #[test]
    fn new_drag_switches_are_explicit_and_unknown_fields_rejected() {
        let cfg: DragConfig = serde_json::from_str(
            r#"{"shake_summon":false,"click_summon":true,"click_summon_button":"Middle","pause_in_fullscreen":false,"auto_remove_on_drag_out":false,"auto_hide_when_empty":false}"#,
        )
        .unwrap();
        assert!(!cfg.shake_summon);
        assert!(cfg.click_summon);
        assert_eq!(cfg.click_summon_button, DragSummonButton::Middle);
        assert!(!cfg.auto_remove_on_drag_out);
        assert!(!cfg.auto_hide_when_empty);
        assert!(serde_json::from_str::<DragConfig>(r#"{"bogus":true}"#).is_err());
    }

    #[test]
    fn high_polling_rate_samples_are_decimated_to_8ms_intervals() {
        let mut input = Input::default();
        // 模拟 1000Hz 鼠标在 400ms 内上报 400 次移动，8ms 抽稀后仅约 50 点，完整覆盖 450ms 窗口。
        for t in 0..400u64 {
            input.push_sample(t, POINT { x: t as i32, y: 0 });
        }
        assert!(input.samples.len() <= 60);
        assert_eq!(input.samples.first().unwrap().0, 0);
        assert!(input.samples.last().unwrap().0 >= 392);
    }

    #[test]
    fn click_summon_consumes_configured_button_only_during_active_drag() {
        let owner = HWND(1usize as _);
        let origin = Origin {
            window: owner,
            start: POINT { x: 100, y: 100 },
        };
        let mut input = Input {
            owner,
            super_drag_enabled: true,
            click_summon: true,
            click_summon_button: DragSummonButton::Right,
            origin: Some(origin),
            dragging: true,
            ..Default::default()
        };
        assert_eq!(
            input.intercept(WM_MBUTTONDOWN, POINT { x: 200, y: 200 }, 0),
            HookAction::Continue
        );
        assert_eq!(
            input.intercept(WM_RBUTTONDOWN, POINT { x: 200, y: 200 }, 0),
            HookAction::Consume
        );
        assert_eq!(
            input.intercept(WM_RBUTTONUP, POINT { x: 200, y: 200 }, 0),
            HookAction::Consume
        );
        assert!(
            matches!(input.pending.pop_front(), Some(Event::SummonAt(pt)) if pt == POINT { x: 200, y: 200 })
        );
        // 关闭 click_summon 时不消费右键
        input.click_summon = false;
        assert_eq!(
            input.intercept(WM_RBUTTONDOWN, POINT { x: 200, y: 200 }, 0),
            HookAction::Continue
        );
    }

    #[test]
    fn multi_monitor_outer_edge_excludes_inner_seam() {
        let left_mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let right_mon = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        };
        let monitors = [left_mon, right_mon];
        // 左屏左边缘为虚拟桌面外侧边缘，右边缘为双屏内接缝
        assert!(outer_edge_against(Edge::Left, left_mon, 500, &monitors));
        assert!(!outer_edge_against(Edge::Right, left_mon, 500, &monitors));
        // 右屏左边缘为双屏内接缝，右边缘为虚拟桌面外侧边缘
        assert!(!outer_edge_against(Edge::Left, right_mon, 500, &monitors));
        assert!(outer_edge_against(Edge::Right, right_mon, 500, &monitors));
    }

    #[test]
    fn drag_all_requires_movement_past_threshold_before_drag_out() {
        let owner = HWND(1usize as _);
        let mut input = Input {
            owner,
            bay_drag_px: 8,
            bay_press: Some((BayHit::DragAll, POINT { x: 100, y: 100 })),
            ..Default::default()
        };
        // 小于 8px 抖动不触发 DragOut
        input.mouse(WM_MOUSEMOVE, POINT { x: 104, y: 103 }, 0);
        assert!(!input.bay_dragging);
        assert!(input.pending.is_empty());
        // 超过 8px 才触发 DragOut(None)
        input.mouse(WM_MOUSEMOVE, POINT { x: 110, y: 100 }, 0);
        assert!(input.bay_dragging);
        assert!(matches!(
            input.pending.pop_front(),
            Some(Event::Bay(BayEvent::DragOut(None)))
        ));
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
