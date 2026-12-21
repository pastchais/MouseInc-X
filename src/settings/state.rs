use super::*;
use crate::config::storage::{self, MigrationReport, StorageInfo, StorageSwitchMode};
use crate::update;
use component::select::SelectState;
use ipc::client::Client;
use semver::Version;
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    task::{Poll, Waker},
};

type ModuleSwitches = BTreeMap<ModuleId, bool>;

const HISTORY_LIMIT: usize = 30;
const AUTO_SAVE_DELAY: Duration = Duration::from_millis(180);
const FAST_TICK: Duration = Duration::from_millis(70);
const DOWNLOAD_TICK: Duration = Duration::from_millis(100);
const IDLE_TICK: Duration = Duration::from_millis(1500);
const TOAST_FADE_AT: Duration = Duration::from_millis(2550);
const TOAST_LIFETIME: Duration = Duration::from_secs(3);

// 会话级撤销栈：只保留内存中的前后配置快照，不写入磁盘，关闭设置窗口即清空。
#[derive(Clone)]
struct UndoEntry {
    before: Config,
    after: Config,
    label: String,
    at: Instant,
}

#[derive(Default)]
pub struct History {
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
}

impl History {
    fn push(&mut self, before: Config, after: Config, label: String, now: Instant) {
        if before == after {
            return;
        }
        self.redo.clear();
        // 高频滑块在防抖窗口内合并为同一步，避免 Ctrl+Z 需要按几十次。
        if let Some(last) = self.undo.last_mut()
            && last.after == before
            && last.label == label
            && now.saturating_duration_since(last.at) <= AUTO_SAVE_DELAY
        {
            last.after = after;
            last.at = now;
            return;
        }
        if self.undo.len() >= HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(UndoEntry {
            before,
            after,
            label,
            at: now,
        });
    }

    fn undo(&mut self) -> Option<UndoEntry> {
        let entry = self.undo.pop()?;
        self.redo.push(entry.clone());
        Some(entry)
    }

    fn redo(&mut self) -> Option<UndoEntry> {
        let entry = self.redo.pop()?;
        self.undo.push(entry.clone());
        Some(entry)
    }

    fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

#[derive(Clone)]
pub struct Toast {
    pub message: String,
    pub since: Instant,
    pub undo: bool,
}

fn describe_change(before: &Config, after: &Config) -> String {
    let module_changes: Vec<_> = before
        .modules
        .iter()
        .filter_map(|(&id, &was)| {
            let now = *after.modules.get(&id)?;
            (was != now).then_some((id, now))
        })
        .collect();
    if let [(id, enabled)] = module_changes.as_slice() {
        return format!(
            "{} {}",
            if *enabled { "已开启" } else { "已关闭" },
            id.label()
        );
    }
    if module_changes.len() > 1 {
        return format!("已更新 {} 个模块", module_changes.len());
    }
    let added: Vec<_> = before
        .uninstalled
        .difference(&after.uninstalled)
        .copied()
        .collect();
    let removed: Vec<_> = after
        .uninstalled
        .difference(&before.uninstalled)
        .copied()
        .collect();
    if let [id] = added.as_slice() {
        return format!("已添加 {}", id.label());
    }
    if let [id] = removed.as_slice() {
        return format!("已移除 {}", id.label());
    }
    if before.theme.preset != after.theme.preset {
        return format!("已切换主题 {}", after.theme.preset.label());
    }
    if before.theme.appearance != after.theme.appearance {
        return format!("已切换为 {}", after.theme.appearance.label());
    }
    let diff = config::diff::compute_diff(before, after);
    let Some(first) = diff.first() else {
        return "已更新设置".into();
    };
    let leaf = first
        .field
        .rsplit(" · ")
        .next()
        .unwrap_or(&first.field)
        .to_owned();
    match first.after.as_str() {
        "开" => format!("已开启 {leaf}"),
        "关" => format!("已关闭 {leaf}"),
        "已添加" => format!("已添加 {leaf}"),
        "已移除" => format!("已移除 {leaf}"),
        _ => format!("已更新 {leaf}"),
    }
}

fn running_mouseinc() -> Option<PathBuf> {
    use windows::{
        Win32::{
            Foundation::CloseHandle,
            System::{ProcessStatus::EnumProcesses, Threading::*},
        },
        core::PWSTR,
    };
    let mut pids = vec![0u32; 2048];
    let mut needed = 0u32;
    if unsafe { EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut needed) }.is_err() {
        return None;
    }
    let count = (needed as usize / 4).min(pids.len());
    let mut buf = [0u16; 1024];
    for &pid in &pids[..count] {
        if pid == 0 {
            continue;
        }
        let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            continue;
        };
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_FORMAT(0),
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .is_ok();
        unsafe {
            let _ = CloseHandle(handle);
        }
        if ok {
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            let base = full.rsplit(['\\', '/']).next().unwrap_or("");
            if base.eq_ignore_ascii_case("MouseInc.exe") {
                return Some(PathBuf::from(full));
            }
        }
    }
    None
}

pub enum Job {
    Poll,
    Preview(u64, Box<Config>, Option<Request>),
    Demo(Request),
    Practice(practice::Kind, Box<Config>),
    Cancel,
    Save(Box<Config>),
    Reload,
    Pause(bool),
    FetchClipboard,
    ClearClipboard,
    RefreshLegacy,
    DetectBongoCat(Box<Config>, BongoCatSnapshot),
    InspectStorage,
    MigrateStorage {
        target: PathBuf,
        mode: StorageSwitchMode,
    },
    ResetStorage {
        mode: StorageSwitchMode,
    },
    ClearCache,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BongoCatStatus {
    #[default]
    NotAdded,
    Pending,
    Bound,
    Running,
    NeedsRepair,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BongoCatSnapshot {
    pub status: BongoCatStatus,
    pub path: Option<PathBuf>,
    pub error: Option<String>,
}
pub struct BongoCatDownload {
    pub handle: crate::bongocat::ProgressHandle,
    pub progress: crate::bongocat::Progress,
}

#[derive(Default, PartialEq)]
pub struct Status {
    pub online: bool,
    pub version: String,
    supports_custom_colors: bool,
    pub compatibility_error: Option<String>,
    module_switches: ModuleSwitches,
    pub paused: bool,
    pub manual_paused: bool,
    pub fullscreen_paused: bool,
    pub running: Vec<ModuleId>,
    pub hotkey_error: Option<String>,
    pub hotkey_conflicts: Vec<String>,
}
impl Status {
    pub(super) fn ready(&self) -> bool {
        self.online && self.compatibility_error.is_none()
    }
    /// 区分手动暂停、全屏自动暂停与锁存暂停；锁存/练习态在界面归入手动暂停提示。
    pub fn pause_label(&self) -> Option<&'static str> {
        self.paused.then_some({
            if self.fullscreen_paused && !self.manual_paused {
                "全屏自动暂停"
            } else {
                "已暂停"
            }
        })
    }
}
enum Event {
    Status(Status),
    Legacy {
        running: bool,
        config: Option<PathBuf>,
        issue: Option<String>,
    },
    BongoCat(BongoCatSnapshot),
    Noop,
    Clipboard(Vec<String>),
    Preview(u64),
    Practiced(Option<f64>),
    Saved(Box<Config>),
    Loaded(Box<Config>),
    Storage(StorageInfo),
    StorageFailed(String),
    StorageMigrated {
        report: MigrationReport,
        config: Box<Config>,
        core_error: Option<String>,
    },
    CacheCleared(u64),
    Cancelled,
    Error(String),
}
fn send(client: &mut Client, r: Request) -> Result<Reply> {
    match client.request(r)? {
        Reply::Error(e) => bail!("{e}"),
        r => Ok(r),
    }
}
// 兼容 >= 0.1.0 的全部正式版核心（0.1.x / 0.2.x / 0.14.0+），拒绝更旧版本与预发布版本。
fn compatibility_error(version: &str) -> Option<String> {
    if Version::parse(version).is_ok_and(|v| v >= Version::new(0, 1, 0) && v.pre.is_empty()) {
        return None;
    }
    Some(format!(
        "常驻核心版本 {version} 与设置中心不兼容。请先从托盘退出旧核心，再启动新版 MouseInc-X。"
    ))
}

fn bongocat_status_from_binding(
    installed: bool,
    has_binding: bool,
    binding_valid: bool,
    running: bool,
) -> BongoCatStatus {
    if !installed {
        BongoCatStatus::NotAdded
    } else if !has_binding {
        BongoCatStatus::Pending
    } else if !binding_valid {
        BongoCatStatus::NeedsRepair
    } else if running {
        BongoCatStatus::Running
    } else {
        BongoCatStatus::Bound
    }
}

fn detect_bongocat_snapshot(cfg: &Config) -> BongoCatSnapshot {
    if !cfg.installed(ModuleId::BongoCat) {
        return BongoCatSnapshot {
            status: bongocat_status_from_binding(false, false, false, false),
            ..BongoCatSnapshot::default()
        };
    }
    if cfg.bongocat.is_none() {
        return BongoCatSnapshot {
            status: bongocat_status_from_binding(true, false, false, false),
            ..BongoCatSnapshot::default()
        };
    }
    match crate::bongocat::bound_path(cfg) {
        Ok(path) => BongoCatSnapshot {
            status: bongocat_status_from_binding(true, true, true, crate::bongocat::running(&path)),
            path: Some(path),
            error: None,
        },
        Err(error) => BongoCatSnapshot {
            status: bongocat_status_from_binding(true, true, false, false),
            path: None,
            error: Some(format!("{error:#}")),
        },
    }
}

fn read_status(pipe: &mut Client) -> Result<Status> {
    let Reply::Status {
        version,
        supports_custom_colors,
        paused,
        manual_paused,
        fullscreen_paused,
        running,
        module_switches,
        hotkey_error,
        hotkey_conflicts,
        ..
    } = send(pipe, Request::GetStatus)?
    else {
        bail!("常驻核心状态响应异常")
    };
    let compatibility_error = compatibility_error(&version);
    Ok(Status {
        online: true,
        version,
        supports_custom_colors,
        compatibility_error,
        module_switches,
        paused,
        manual_paused,
        fullscreen_paused,
        running,
        hotkey_error,
        hotkey_conflicts,
    })
}

fn legacy_event(path: &std::path::Path) -> Event {
    let running = running_mouseinc();
    let (config, issue) = legacy::detect_legacy(running.as_deref(), path);
    Event::Legacy {
        running: running.is_some(),
        config,
        issue,
    }
}

pub(super) fn update_release_available(maintenance: &maintenance::Maintenance) -> bool {
    if !maintenance.options.installed || maintenance.options.offline {
        return false;
    }
    update::Check::load(&maintenance.options)
        .ok()
        .and_then(|check| check.release)
        .is_some_and(|release| release.newer().unwrap_or(false))
}

fn merge_switches(baseline: &ModuleSwitches, draft: &mut Config, latest: &ModuleSwitches) {
    for (&id, &enabled) in latest {
        if draft.installed(id) && draft.modules.get(&id) == baseline.get(&id) {
            draft.modules.insert(id, enabled);
        }
    }
}

fn is_storage_job(job: &Job) -> bool {
    matches!(
        job,
        Job::InspectStorage
            | Job::MigrateStorage { .. }
            | Job::ResetStorage { .. }
            | Job::ClearCache
    )
}

fn finish_relocation(
    report: MigrationReport,
    client: Option<&mut Client>,
    path: &mut PathBuf,
) -> Result<Event> {
    *path = report.new_config_path.clone();
    let config = config::load(&report.new_config_path)?;
    let mut core_error = None;
    if let Some(pipe) = client
        && let Err(e) = send(
            pipe,
            Request::RelocateConfig(report.new_config_path.clone()),
        )
    {
        core_error = Some(format!("常驻核心重新加载配置失败：{e:#}"));
    }
    Ok(Event::StorageMigrated {
        report,
        config: Box::new(config),
        core_error,
    })
}

fn execute(job: Job, client: Option<&mut Client>, path: &mut PathBuf) -> Result<Event> {
    match job {
        Job::InspectStorage => {
            return storage::inspect_storage(path)
                .map(Event::Storage)
                .map_err(|e| anyhow::anyhow!("{e:#}"));
        }
        Job::ClearCache => {
            return storage::clear_cache(path)
                .map(Event::CacheCleared)
                .map_err(|e| anyhow::anyhow!("{e:#}"));
        }
        Job::MigrateStorage { target, mode } => {
            let report = storage::migrate_storage(path, &target, mode)
                .map_err(|e| anyhow::anyhow!("{e:#}"))?;
            return finish_relocation(report, client, path);
        }
        Job::ResetStorage { mode } => {
            let report = storage::reset_storage_to_default(path, mode)
                .map_err(|e| anyhow::anyhow!("{e:#}"))?;
            return finish_relocation(report, client, path);
        }
        _ => {}
    }
    if let Job::DetectBongoCat(cfg, current) = job {
        let snapshot = detect_bongocat_snapshot(&cfg);
        return Ok(if snapshot == current {
            Event::Noop
        } else {
            Event::BongoCat(snapshot)
        });
    }
    if matches!(job, Job::RefreshLegacy) {
        return Ok(legacy_event(path));
    }
    if let Job::Practice(kind, cfg) = job {
        let Some(pipe) = client else {
            return practice::run(kind, *cfg).map(Event::Practiced);
        };
        send(pipe, Request::SetPractice(true))?;
        let result = practice::run(kind, *cfg);
        send(pipe, Request::SetPractice(false))?;
        return result.map(Event::Practiced);
    }
    if let Job::Save(cfg) = job {
        if let Some(pipe) = client {
            send(pipe, Request::SaveConfig(cfg.clone()))?;
        } else {
            config::save(path, &cfg)?;
        }
        return Ok(Event::Saved(cfg));
    }
    if matches!(job, Job::Reload) {
        if let Some(pipe) = client {
            send(pipe, Request::ReloadConfig)?;
        }
        return Ok(Event::Loaded(Box::new(config::load(path)?)));
    }
    let Some(pipe) = client else {
        return match job {
            Job::Poll | Job::FetchClipboard => Ok(Event::Status(Status::default())),
            Job::Cancel => Ok(Event::Cancelled),
            _ => bail!("常驻核心已离线"),
        };
    };
    match job {
        Job::Demo(request) => {
            send(pipe, Request::CancelPreview)?;
            send(pipe, request)?;
        }
        Job::Preview(rev, cfg, trigger) => {
            send(pipe, Request::ApplyPreview(cfg))?;
            if let Some(request) = trigger {
                send(pipe, request)?;
            }
            return Ok(Event::Preview(rev));
        }
        Job::Cancel => {
            send(pipe, Request::CancelPreview)?;
            return Ok(Event::Cancelled);
        }
        Job::Pause(v) => {
            send(pipe, Request::SetPaused(v))?;
        }
        Job::FetchClipboard => {
            let Reply::ClipboardHistory(items) = send(pipe, Request::GetClipboardHistory)? else {
                bail!("剪贴板历史响应异常")
            };
            return Ok(Event::Clipboard(items));
        }
        Job::ClearClipboard => {
            send(pipe, Request::ClearClipboardHistory)?;
            return Ok(Event::Clipboard(vec![]));
        }
        Job::Poll => (),
        Job::Save(_)
        | Job::Reload
        | Job::Practice(..)
        | Job::RefreshLegacy
        | Job::DetectBongoCat(..)
        | Job::InspectStorage
        | Job::MigrateStorage { .. }
        | Job::ResetStorage { .. }
        | Job::ClearCache => unreachable!(),
    }
    read_status(pipe).map(Event::Status)
}
// Worker 写完事件后显式唤醒主线程，避免空转轮询。
#[derive(Default)]
struct WakeSignal {
    state: Mutex<WakeState>,
}
#[derive(Default)]
struct WakeState {
    pending: bool,
    waker: Option<Waker>,
}
impl WakeSignal {
    fn notify(&self) {
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.pending = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
    fn register(&self, waker: &Waker) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.pending {
            state.pending = false;
            true
        } else {
            state.waker = Some(waker.clone());
            false
        }
    }
    fn clear(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).pending = false;
    }
}
struct EventSender {
    tx: Sender<Event>,
    wake: Arc<WakeSignal>,
}
impl EventSender {
    fn send(&self, event: Event) -> Result<()> {
        self.tx
            .send(event)
            .map_err(|_| anyhow::anyhow!("设置中心已关闭"))?;
        self.wake.notify();
        Ok(())
    }
    fn send_or_exit(&self, event: Event) -> bool {
        self.send(event).is_ok()
    }
}
struct WaitTick<F> {
    signal: Arc<WakeSignal>,
    timer: std::pin::Pin<Box<F>>,
}
impl<F: Future<Output = ()>> Future for WaitTick<F> {
    type Output = ();
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        if this.signal.register(cx.waker()) {
            return Poll::Ready(());
        }
        if this.timer.as_mut().poll(cx).is_ready() {
            this.signal.clear();
            return Poll::Ready(());
        }
        Poll::Pending
    }
}
fn worker(
    mut path: PathBuf,
    name: String,
    rx: Receiver<(Job, ModuleSwitches)>,
    tx: Sender<Event>,
    wake: Arc<WakeSignal>,
) {
    let events = EventSender { tx, wake };
    let mut conn = None;
    let mut compatible = false;
    // 旧版配置扫描只做一次启动探测，之后由 RefreshLegacy 按需触发。
    if !events.send_or_exit(legacy_event(&path)) {
        return;
    }
    while let Ok((mut job, baseline)) = rx.recv() {
        if conn.is_none() {
            // 迁移后核心可能仍服务旧管道（当前进程）或重启后改绑新路径管道，两者都尝试。
            let opened = Client::open(&name).or_else(|first| match ipc::pipe_name(&path) {
                Ok(current) if current != name => Client::open(&current),
                _ => Err(first),
            });
            match opened {
                Ok(c) => {
                    conn = Some(c);
                    compatible = false;
                }
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
                Err(e) => {
                    if !events.send_or_exit(Event::Error(format!("连接失败 {e:#}"))) {
                        break;
                    }
                    continue;
                }
            }
        }
        let background = matches!(job, Job::Poll | Job::FetchClipboard);
        let storage = is_storage_job(&job);
        let result = (|| -> Result<Event> {
            if matches!(job, Job::RefreshLegacy | Job::DetectBongoCat(..)) {
                return execute(job, None, &mut path);
            }
            if is_storage_job(&job) {
                if let Some(pipe) = conn.as_mut()
                    && !compatible
                {
                    let status = read_status(pipe)?;
                    compatible = status.ready();
                    events.send(Event::Status(status))?;
                }
                let pipe = conn.as_mut().filter(|_| compatible);
                return execute(job, pipe, &mut path);
            }
            // 首次连接只发旧核心也支持的状态查询。写入前再核对一次，覆盖两次轮询之间的托盘操作。
            if let Some(pipe) = conn.as_mut()
                && (!compatible || !baseline.is_empty())
            {
                let status = read_status(pipe)?;
                compatible = status.ready();
                if matches!(job, Job::Poll) || !compatible {
                    return Ok(Event::Status(status));
                }
                if let Job::Save(cfg) | Job::Preview(_, cfg, _) = &mut job {
                    ensure!(
                        status.supports_custom_colors || !cfg.has_custom_colors(),
                        "旧版常驻核心不支持自定义颜色，请从托盘退出后启动新版 MouseInc-X"
                    );
                    merge_switches(&baseline, cfg, &status.module_switches);
                }
                events.send(Event::Status(status))?;
            }
            execute(job, conn.as_mut(), &mut path)
        })();
        let event = match result {
            Ok(event) => event,
            Err(e) => {
                if e.is::<std::io::Error>() {
                    conn = None;
                    let _ = events.send(Event::Status(Status::default()));
                    if background {
                        continue;
                    }
                }
                if storage {
                    Event::StorageFailed(format!("{e:#}"))
                } else {
                    Event::Error(format!("{e:#}"))
                }
            }
        };
        if !events.send_or_exit(event) {
            break;
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HotkeyTarget {
    Radial,
    GlobalRule(usize),
    ActionSendKeys,
}
pub struct RunningApp {
    pub name: String,
    pub title: String,
    pub icon: Option<std::sync::Arc<RenderImage>>,
}
#[derive(Default)]
pub struct Controls {
    pub confirm_extension_delete: bool,
    pub template_names: HashMap<String, Entity<InputState>>,
    pub scan_apps: Option<Task<()>>,
    pub inputs: HashMap<&'static str, Entity<InputState>>,
    pub selects: HashMap<&'static str, Entity<SelectState<Vec<String>>>>,
    pub sliders: HashMap<&'static str, Entity<SliderState>>,
    pub area: Option<Entity<component::input::TextareaState>>,
}
pub struct Settings {
    pub echo_preview: views::presentation::Preview,
    pub scheme: Option<schemes::Options>,
    pub reviewing: bool,
    pub maintenance: maintenance::Maintenance,
    pub path: PathBuf,
    pub saved: Config,
    pub draft: Config,
    pub status: Status,
    pub bongocat: BongoCatSnapshot,
    pub bongocat_download: Option<BongoCatDownload>,
    pub bongocat_failure: Option<crate::bongocat::InstallFailure>,
    pub bongocat_details: bool,
    pub bongocat_busy: bool,
    pub bongocat_confirm_uninstall: bool,
    pub preview: bool,
    pub busy: bool,
    pub error: String,
    pub view: usize,
    pub pos: Position,
    pub app: String,
    pub running_apps: Option<Vec<RunningApp>>,
    pub app_icons: HashMap<String, Option<std::sync::Arc<RenderImage>>>,
    pub manual_app: bool,
    pub picker_active: bool,
    pub picker_token: u64,
    pub picker_overlay: Option<crate::radial::overlay::Overlay>,
    pub picker_hwnd: Option<isize>,
    pub gesture_scope: Option<usize>,
    pub gesture_rule: Option<usize>,
    pub gesture_template: Option<usize>,
    pub gesture_action: usize,
    pub gesture_tab: usize,
    pub gesture_groups_open: bool,
    pub gesture_triggers_open: bool,
    pub radial_options_open: bool,
    pub gesture_drawing: bool,
    pub gesture_points: Vec<[f32; 2]>,
    pub trial_app: Option<String>,
    pub pending_global_pack: Option<schemes::Pack>,
    pub trial_details: bool,
    pub enhance_tab: Option<usize>,
    pub enhance_item: usize,
    pub enhance_slot: usize,
    pub enhance_action: usize,
    pub extension: usize,
    pub extension_tab: usize,
    pub clipboard_items: Vec<String>,
    pub legacy_running: bool,
    pub legacy: Option<PathBuf>,
    pub legacy_error: Option<String>,
    pub setup: Option<Setup>,
    pub setup_completion_pending: bool,
    pub show_setup_completion: bool,
    pub removing: Option<ModuleId>,
    pub managing: bool,
    pub enabled_only: bool,
    pub last_theme: ThemeConfig,
    pub gesture_advanced: bool,
    pub player: Entity<gif_player::Player>,
    pub exporting: bool,
    pub gesture_preview: Option<(String, String)>,
    pub gesture_gif: Option<(String, String)>,
    pub gif_modal_player: Option<Entity<gif_player::Player>>,
    pub recording_preview: bool,
    pub toast: Option<Toast>,
    pub echo_advanced: bool,
    pub title_dark: Option<(bool, crate::config::ThemePreset)>,
    pub recording_hotkey: Option<HotkeyTarget>,
    pub action_advanced: bool,
    pub controls: Controls,
    pub font_fallbacks: FontFallbacks,
    pub extensions_nav_open: bool,
    pub page_scroll: ScrollHandle,
    pub focus: FocusHandle,
    pub query: Option<SearchPalette>,
    pub advanced: bool,
    pub reset: bool,
    pub json: bool,
    pub hover: Option<usize>,
    pub radial_needle: f32,
    pub radial_scroll: f32,
    pub creating: bool,
    pub step: Vec<usize>,
    pub numbers: HashMap<&'static str, String>,
    pub backups: Vec<config::backup::Backup>,
    pub backup_error: Option<String>,
    pub storage: Option<StorageInfo>,
    pub storage_error: Option<String>,
    pub storage_target: Option<PathBuf>,
    pub storage_reset: bool,
    pub storage_busy: bool,
    pub update_available: bool,
    changes: std::cell::OnceCell<Vec<config::diff::DiffEntry>>,
    tx: Sender<(Job, ModuleSwitches)>,
    rx: Receiver<Event>,
    revision: u64,
    due: Option<Instant>,
    poll: Instant,
    autosave_blocked: bool,
    pub(super) undo_baseline: Config,
    history: History,
    last_change_at: Option<Instant>,
}
impl Settings {
    pub fn new(
        path: PathBuf,
        name: String,
        saved: Config,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (tx, jobs) = mpsc::channel();
        crate::diagnostics::record(crate::diagnostics::Event::SettingsOpened);
        let (events, rx) = mpsc::channel();
        let target = path.clone();
        let wake = Arc::new(WakeSignal::default());
        let worker_wake = wake.clone();
        std::thread::spawn(move || worker(target, name, jobs, events, worker_wake));
        let focus = cx.focus_handle();
        win.focus(&focus, cx);
        cx.spawn(async move |this, cx| {
            loop {
                let delay = match this.update(cx, |s, _| s.wake_delay()) {
                    Ok(delay) => delay,
                    Err(_) => break,
                };
                WaitTick {
                    signal: wake.clone(),
                    timer: Box::pin(cx.background_executor().timer(delay)),
                }
                .await;
                if this.update(cx, |s, cx| s.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let app = saved
            .app_profiles
            .keys()
            .next()
            .cloned()
            .unwrap_or_default();
        let last_theme = saved.theme.clone();
        let fonts = cx.text_system().all_font_names();
        let (_, fallback_fonts, _) = resolve_fonts(&fonts);
        let font_fallbacks = FontFallbacks::from_fonts(fallback_fonts);
        let mut maintenance = maintenance::Maintenance::new();
        maintenance.refresh();
        let update_available = update_release_available(&maintenance);
        let undo_baseline = saved.clone();
        let mut settings = Self {
            echo_preview: Default::default(),
            scheme: None,
            reviewing: false,
            path,
            maintenance,
            setup: saved.setup_pending.then(|| Setup::new(&saved)),
            setup_completion_pending: false,
            show_setup_completion: false,
            managing: false,
            enabled_only: false,
            removing: None,
            draft: saved.clone(),
            saved,
            status: Status::default(),
            bongocat: BongoCatSnapshot::default(),
            bongocat_download: None,
            bongocat_failure: None,
            bongocat_details: false,
            bongocat_busy: false,
            bongocat_confirm_uninstall: false,
            preview: false,
            busy: false,
            error: String::new(),
            view: 0,
            pos: Position::default(),
            app,
            running_apps: None,
            app_icons: HashMap::new(),
            manual_app: false,
            picker_active: false,
            picker_token: 0,
            picker_overlay: None,
            picker_hwnd: None,
            gesture_scope: Some(0),
            gesture_rule: None,
            gesture_template: None,
            gesture_action: 0,
            gesture_tab: 1,
            gesture_groups_open: false,
            gesture_triggers_open: false,
            radial_options_open: false,
            gesture_drawing: false,
            gesture_points: vec![],
            trial_app: None,
            pending_global_pack: None,
            trial_details: false,
            enhance_tab: None,
            enhance_item: 0,
            enhance_slot: 0,
            enhance_action: 0,
            extension: 0,
            extension_tab: 0,
            clipboard_items: vec![],
            legacy_running: false,
            legacy: None,
            legacy_error: None,
            last_theme,
            gesture_advanced: false,
            player: cx.new(|_| gif_player::Player::new()),
            exporting: false,
            gesture_preview: None,
            gesture_gif: None,
            gif_modal_player: None,
            recording_preview: false,
            toast: None,
            echo_advanced: false,
            title_dark: None,
            recording_hotkey: None,
            action_advanced: false,
            controls: Controls::default(),
            font_fallbacks,
            extensions_nav_open: false,
            page_scroll: ScrollHandle::new(),
            focus,
            query: None,
            advanced: false,
            reset: false,
            json: false,
            hover: None,
            radial_needle: -std::f32::consts::FRAC_PI_2,
            radial_scroll: 0.,
            creating: false,
            step: vec![],
            numbers: HashMap::new(),
            backups: vec![],
            backup_error: None,
            storage: None,
            storage_error: None,
            storage_target: None,
            storage_reset: false,
            storage_busy: false,
            update_available,
            changes: Default::default(),
            tx,
            rx,
            revision: 0,
            due: None,
            poll: Instant::now(),
            autosave_blocked: false,
            undo_baseline,
            history: History::default(),
            last_change_at: None,
        };
        settings.refresh_bongocat_status();
        settings
    }
    pub fn toast(&mut self, message: impl Into<String>) {
        let now = Instant::now();
        // 改动后紧跟着的显式提示（例如“请选择快捷键演示”）仍然可以撤销上一步。
        let undo = self
            .last_change_at
            .is_some_and(|at| now.saturating_duration_since(at) <= Duration::from_millis(200))
            && self.history.can_undo();
        self.toast = Some(Toast {
            message: message.into(),
            since: now,
            undo,
        });
    }
    pub fn submit(&mut self, job: Job) {
        if (self.storage_busy
            && matches!(
                job,
                Job::MigrateStorage { .. } | Job::ResetStorage { .. } | Job::ClearCache
            ))
            || (self.storage_target.is_none() && matches!(job, Job::MigrateStorage { .. }))
            || (!self.storage_reset && matches!(job, Job::ResetStorage { .. }))
        {
            return;
        }
        if let Some(message) = &self.status.compatibility_error
            && !matches!(
                job,
                Job::Poll
                    | Job::RefreshLegacy
                    | Job::DetectBongoCat(..)
                    | Job::InspectStorage
                    | Job::MigrateStorage { .. }
                    | Job::ResetStorage { .. }
                    | Job::ClearCache
            )
        {
            if matches!(job, Job::Cancel) {
                self.replace(self.saved.clone());
            } else {
                self.error.clone_from(message);
            }
            return;
        }
        if matches!(
            job,
            Job::Save(_) | Job::Reload | Job::Cancel | Job::Practice(..)
        ) {
            self.busy = true;
            self.due = None;
        }
        if matches!(
            job,
            Job::MigrateStorage { .. } | Job::ResetStorage { .. } | Job::ClearCache
        ) {
            self.storage_busy = true;
            self.storage_error = None;
            self.due = None;
        }
        let baseline = if matches!(job, Job::Save(_) | Job::Preview(..)) {
            self.saved.modules.clone()
        } else {
            ModuleSwitches::new()
        };
        if self.tx.send((job, baseline)).is_err() {
            self.busy = false;
            self.storage_busy = false;
            self.error = "设置通信线程已退出".into()
        }
    }
    pub fn clear_controls(&mut self) {
        self.echo_preview.stop();
        self.cancel_picker();
        self.controls = Controls::default();
        self.running_apps = None;
        self.manual_app = false;
        self.step.clear();
        self.hover = None;
        self.recording_hotkey = None;
        self.action_advanced = false;
    }
    pub fn cancel_picker(&mut self) {
        if !self.picker_active && self.picker_overlay.is_none() {
            return;
        }
        self.picker_active = false;
        self.picker_token = self.picker_token.wrapping_add(1);
        if let Some(overlay) = self.picker_overlay.take() {
            overlay.hide();
        }
        self.picker_hwnd = None;
    }
    pub fn replace(&mut self, cfg: Config) {
        self.scheme = None;
        self.pending_global_pack = None;
        self.reviewing = false;
        self.history.clear();
        self.undo_baseline = cfg.clone();
        self.due = None;
        self.autosave_blocked = false;
        self.last_change_at = None;
        self.query = None;
        self.changes.take();
        self.clear_controls();
        self.numbers.clear();
        self.pos = Position::default();
        self.app = cfg.app_profiles.keys().next().cloned().unwrap_or_default();
        self.gesture_scope = Some(0);
        self.gesture_rule = None;
        self.gesture_template = None;
        self.gesture_action = 0;
        self.gesture_drawing = false;
        if self.trial_app.is_none() || !cfg.installed(ModuleId::MouseGesture) {
            self.gesture_points.clear();
            self.trial_app = None;
        }
        self.gesture_tab = usize::from(self.trial_app.is_none());
        self.gesture_preview = None;
        self.recording_preview = false;
        self.draft = cfg;
        self.reset = false;
        self.storage_target = None;
        self.storage_reset = false;
        self.preview = false;
        self.creating = false;
        self.removing = None;
        self.enhance_action = 0;
        self.enhance_item = 0;
        self.enhance_slot = 0;
        self.extension = 0;
        self.clipboard_items.clear();
        self.poll = Instant::now();
        self.refresh_bongocat_status();
    }
    pub fn go(&mut self, view: usize) {
        if matches!(view, 0 | 9 | search::BONGOCAT) {
            self.refresh_bongocat_status();
        }
        self.scheme = None;
        self.pending_global_pack = None;
        if self.view == 9 || view == 9 {
            self.enhance_action = 0;
        }
        self.view = view;
        self.page_scroll.set_offset(Point::default());
        if view == 5 {
            self.enhance_tab = None;
        }
        if view == 9 {
            self.extension_tab = 0;
        }
        if matches!(view, 7 | 9)
            || search::module_on_page(view).is_some_and(|id| search::EXTENSION_NAV.contains(&id))
        {
            self.extensions_nav_open = true;
        }
        if view == 6 {
            self.refresh_backups();
            self.storage_error = None;
            self.submit(Job::RefreshLegacy);
            self.submit(Job::InspectStorage);
        }
        if view == search::ABOUT {
            self.maintenance.section = None;
            self.maintenance.refresh();
            self.update_available = update_release_available(&self.maintenance);
            self.poll = Instant::now();
        }
        if view == search::PRESENTATION {
            self.poll = Instant::now();
        }
        self.removing = None;
        self.managing = false;
        self.enabled_only = false;
        self.gesture_preview = None;
        self.gesture_drawing = false;
        self.clear_controls();
        self.reset = false;
        self.storage_target = None;
        self.storage_reset = false;
    }
    pub fn refresh_bongocat_status(&mut self) {
        let current = self.bongocat.clone();
        self.submit(Job::DetectBongoCat(Box::new(self.draft.clone()), current));
    }
    pub fn refresh_backups(&mut self) {
        match config::backup::list(&self.path) {
            Ok(entries) => {
                self.backups = entries;
                self.backup_error = None;
            }
            Err(e) => {
                self.backups.clear();
                self.backup_error = Some(format!("读取备份失败 · {e:#}"));
            }
        }
    }
    pub fn read_backup(&self, stamp: &str) -> Result<Config> {
        self.backups
            .iter()
            .find(|backup| backup.stamp == stamp)
            .ok_or_else(|| anyhow::anyhow!("备份不存在"))?
            .read()
    }
    pub fn select_enhancement(&mut self, tab: usize) {
        self.enhance_tab = Some(tab);
        self.page_scroll.set_offset(Point::default());
        if search::enhancement_module(tab) == Some(ModuleId::ClipboardTools) {
            self.extensions_nav_open = true;
        }
        self.enhance_item = 0;
        self.enhance_slot = 0;
        self.enhance_action = 0;
        self.clear_controls();
        if tab == 4 && self.status.online && self.draft.installed(ModuleId::ClipboardTools) {
            self.submit(Job::FetchClipboard);
        }
    }
    pub fn validation(&self) -> Result<()> {
        if let Some((name, _)) = self.numbers.iter().next() {
            bail!("{name} 数值无效")
        }
        config::validate(&self.draft)
    }
    pub fn dirty(&self) -> bool {
        self.saved != self.draft || !self.numbers.is_empty()
    }
    pub fn changes(&self) -> &[config::diff::DiffEntry] {
        self.changes
            .get_or_init(|| config::diff::compute_diff(&self.saved, &self.draft))
    }
    pub fn open_review(&mut self) {
        self.go(6);
        self.reviewing = true;
        self.due = None;
    }
    pub fn save_draft(&mut self) -> Result<()> {
        if self.reviewing && self.view != 6 {
            self.open_review();
            return Ok(());
        }
        if self.busy || !self.dirty() {
            return Ok(());
        }
        self.validation()?;
        if !self.reviewing && self.needs_review() {
            self.open_review();
            return Ok(());
        }
        self.submit(Job::Save(Box::new(self.draft.clone())));
        Ok(())
    }
    pub fn changed(&mut self) {
        if self.draft == self.undo_baseline {
            self.changes.take();
            self.revision += 1;
            return;
        }
        let before = std::mem::replace(&mut self.undo_baseline, self.draft.clone());
        let label = describe_change(&before, &self.draft);
        let now = Instant::now();
        self.history
            .push(before, self.draft.clone(), label.clone(), now);
        self.after_change(Some(label), now);
    }
    fn after_change(&mut self, label: Option<String>, now: Instant) {
        self.changes.take();
        self.revision += 1;
        self.preview = false;
        self.error.clear();
        if self.setup.is_none() && !self.reviewing {
            self.due = Some(now + AUTO_SAVE_DELAY);
            if let Some(label) = label {
                self.last_change_at = Some(now);
                let preserve = self.toast.as_ref().is_some_and(|toast| {
                    !toast.undo
                        && now.saturating_duration_since(toast.since) < Duration::from_millis(120)
                });
                if preserve {
                    if let Some(toast) = &mut self.toast {
                        toast.undo = true;
                    }
                } else {
                    self.toast = Some(Toast {
                        message: label,
                        since: now,
                        undo: true,
                    });
                }
            }
        } else {
            self.due = None;
        }
    }
    // 批量确认/导入等一次性替换配置后调用：替换本身不触发自动保存，这里补记撤销并安排保存。
    pub fn commit_replaced(&mut self, before: Config, label: impl Into<String>) {
        let label = label.into();
        let now = Instant::now();
        self.history
            .push(before, self.draft.clone(), label.clone(), now);
        self.undo_baseline = self.draft.clone();
        self.after_change(Some(label), now);
    }
    fn restore_history(&mut self, cfg: Config, message: String, cx: &mut Context<Self>) {
        self.clear_controls();
        self.numbers.clear();
        self.autosave_blocked = false;
        self.pending_global_pack = None;
        self.draft = cfg;
        self.undo_baseline = self.draft.clone();
        self.changes.take();
        self.revision += 1;
        self.preview = false;
        self.error.clear();
        self.sync_theme(cx);
        let now = Instant::now();
        self.last_change_at = Some(now);
        if self.setup.is_none() && !self.reviewing {
            self.due = Some(now + AUTO_SAVE_DELAY);
        }
        self.toast = Some(Toast {
            message,
            since: now,
            undo: false,
        });
        self.refresh_bongocat_status();
    }
    pub(super) fn sync_theme(&mut self, cx: &mut Context<Self>) {
        if self.draft.theme != self.last_theme {
            self.last_theme = self.draft.theme.clone();
            apply_theme(&self.last_theme, cx);
        }
    }
    pub fn undo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy || self.setup.is_some() || self.reviewing {
            return false;
        }
        let Some(entry) = self.history.undo() else {
            return false;
        };
        self.restore_history(entry.before, format!("已撤销 · {}", entry.label), cx);
        true
    }
    pub fn redo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy || self.setup.is_some() || self.reviewing {
            return false;
        }
        let Some(entry) = self.history.redo() else {
            return false;
        };
        self.restore_history(entry.after, format!("已重做 · {}", entry.label), cx);
        true
    }
    pub fn demo(&mut self, request: Request) -> Result<()> {
        self.validation()?;
        ensure!(self.status.online, "请先启动常驻核心");
        ensure!(
            self.status.compatibility_error.is_none(),
            "请先启动兼容版本的常驻核心"
        );
        ensure!(!self.status.paused, "请先恢复常驻核心");
        self.due = None;
        if !self.dirty() {
            self.submit(Job::Demo(request));
            return Ok(());
        }
        self.submit(Job::Preview(
            self.revision,
            Box::new(self.draft.clone()),
            Some(request),
        ));
        Ok(())
    }
    pub fn start_practice(&mut self, kind: practice::Kind) -> Result<()> {
        self.validation()?;
        self.draft.require_installed(kind.module())?;
        let mut cfg = self.draft.clone();
        if kind == practice::Kind::Radial && self.view == 1 && self.setup.is_none() {
            if let Some(name) = &self.pos.profile {
                cfg.radial.pages = cfg.radial.profiles[name].clone();
            }
            for &(page, slot) in &self.pos.parents {
                if let config::RadialItem::SubMenu { pages, .. } =
                    &cfg.radial.pages[page].items[slot]
                {
                    cfg.radial.pages = pages.clone();
                }
            }
            cfg.radial.pages.rotate_left(self.pos.page);
        }
        self.submit(Job::Practice(kind, Box::new(cfg)));
        Ok(())
    }
    pub(super) fn open_module(&mut self, id: ModuleId) {
        if self.setup.is_some() || !self.draft.installed(id) {
            self.toast("请完成起始配置并确认模块已添加");
            return;
        }
        self.query = None;
        let target = search::module_target(id);
        self.go(target.view());
        if let search::Target::Enhancement { tab, .. } = target {
            self.select_enhancement(tab);
        }
    }

    // 空闲时只做低频心跳；仅在防抖保存、Toast 淡出、下载进度或等待 Worker 响应时收紧到 70ms。
    // Worker 每次回传事件都会通过 WakeSignal 立即唤醒主线程，无需固定轮询。
    fn wake_delay(&self) -> Duration {
        let now = Instant::now();
        let until_poll = self
            .poll
            .saturating_duration_since(now)
            .max(Duration::from_millis(1));
        let mut delay = IDLE_TICK.min(until_poll);
        if let Some(due) = self.due {
            let until_due = due
                .saturating_duration_since(now)
                .max(Duration::from_millis(1));
            delay = delay.min(until_due.min(FAST_TICK));
        }
        if self.busy || self.storage_busy || self.bongocat_busy || self.bongocat_download.is_some()
        {
            delay = delay.min(FAST_TICK);
        }
        if self.maintenance.is_downloading() {
            delay = delay.min(DOWNLOAD_TICK);
        }
        if let Some(toast) = &self.toast {
            let elapsed = toast.since.elapsed();
            if elapsed >= TOAST_FADE_AT {
                delay = delay.min(FAST_TICK);
            } else {
                delay = delay.min(TOAST_FADE_AT - elapsed);
            }
        }
        delay
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.maintenance.restart {
            cx.quit();
            return;
        }
        if let Some(download) = &mut self.bongocat_download {
            let progress = download.handle.snapshot();
            if progress != download.progress {
                download.progress = progress;
                cx.notify();
            }
        }
        if self.maintenance.sync_download_progress() {
            cx.notify();
        }
        if let Some(toast) = &self.toast {
            let elapsed = toast.since.elapsed();
            if elapsed >= TOAST_FADE_AT {
                if elapsed >= TOAST_LIFETIME {
                    self.toast = None;
                }
                cx.notify();
            }
        }
        let active = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() };
        if !active.is_invalid()
            && !self.busy
            && let Some(id) = take_module(active)
        {
            self.open_module(id);
            cx.notify();
        }
        let mut redraw = false;
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Legacy {
                    running,
                    config,
                    issue,
                } => {
                    if self.legacy_running == running
                        && self.legacy == config
                        && self.legacy_error == issue
                    {
                        continue;
                    }
                    self.legacy_running = running;
                    self.legacy = config;
                    self.legacy_error = issue;
                    redraw = true;
                }
                Event::Status(status) => {
                    if status.compatibility_error.is_some() {
                        self.busy = false;
                    }
                    // 保存后托盘可能在下一轮查询前切回旧值，此时两次状态相同，本地基线却已变化。
                    let switches_changed = status.ready()
                        && status.module_switches.iter().any(|(id, enabled)| {
                            self.saved.installed(*id) && self.saved.modules.get(id) != Some(enabled)
                        });
                    if status == self.status && !switches_changed {
                        continue;
                    }
                    if self.status.compatibility_error.as_ref() == Some(&self.error) {
                        self.error.clear();
                    }
                    if !status.ready() {
                        self.preview = false;
                        self.clipboard_items.clear();
                    } else if switches_changed {
                        merge_switches(
                            &self.saved.modules,
                            &mut self.draft,
                            &status.module_switches,
                        );
                        for (&id, &enabled) in &status.module_switches {
                            if self.saved.installed(id) {
                                self.saved.modules.insert(id, enabled);
                            }
                        }
                        self.changes.take();
                    }
                    if status.ready() && !self.status.ready() && self.dirty() && !self.busy {
                        self.due = Some(Instant::now());
                    }
                    self.status = status;
                    redraw = true;
                }
                Event::BongoCat(snapshot) => {
                    if self.bongocat != snapshot {
                        self.bongocat = snapshot;
                        redraw = true;
                    }
                }
                Event::Noop => {}
                Event::Clipboard(items) => {
                    if self.draft.installed(ModuleId::ClipboardTools)
                        && self.clipboard_items != items
                    {
                        self.clipboard_items = items;
                        redraw = true;
                    }
                }
                Event::Practiced(ratio) => {
                    self.busy = false;
                    if let Some(value) = ratio {
                        self.draft.pointer.fast_move_ratio = value;
                        self.draft.pointer.fast_move_enabled = true;
                        self.clear_controls();
                        if let Some(wizard) = &mut self.setup {
                            wizard.calibrated = true;
                        }
                        self.toast(format!("快甩阈值已调整为 {:.0}%", value * 100.));
                    }
                    if ratio.is_some() || (self.dirty() && !self.preview) {
                        self.changed();
                    }
                    self.poll = Instant::now();
                    redraw = true;
                }
                Event::Preview(rev) => {
                    let preview = rev == self.revision;
                    if self.preview != preview {
                        self.preview = preview;
                        redraw = true;
                    }
                    self.poll = Instant::now();
                }
                Event::Saved(cfg) => {
                    let setup_completed = self.setup_completion_pending && !cfg.setup_pending;
                    self.saved = *cfg;
                    self.reviewing = false;
                    self.changes.take();
                    self.autosave_blocked = false;
                    if self.setup.is_some() && !self.saved.setup_pending {
                        self.setup = None;
                        self.replace(self.saved.clone());
                        self.go(0);
                    }
                    if setup_completed {
                        self.setup_completion_pending = false;
                        self.show_setup_completion = true;
                        self.go(0);
                    }
                    self.refresh_backups();
                    self.poll = Instant::now();
                    self.preview = false;
                    self.busy = false;
                    self.error.clear();
                    // 自动保存不弹通用提示，避免覆盖带“撤销”按钮的变更 Toast。
                    if self.setup.is_none()
                        && !self.reviewing
                        && self.draft != self.saved
                        && self.due.is_none()
                    {
                        self.due = Some(Instant::now() + AUTO_SAVE_DELAY);
                    }
                    redraw = true;
                }
                Event::Loaded(cfg) => {
                    self.saved = *cfg;
                    self.replace(self.saved.clone());
                    self.refresh_backups();
                    self.busy = false;
                    self.error.clear();
                    redraw = true;
                }
                Event::Storage(info) => {
                    if self.storage.as_ref() != Some(&info) {
                        self.storage = Some(info);
                        redraw = true;
                    }
                }
                Event::StorageFailed(message) => {
                    self.storage_busy = false;
                    self.storage_error = Some(message);
                    redraw = true;
                }
                Event::StorageMigrated {
                    report,
                    config,
                    core_error,
                } => {
                    let root = report.new_root.clone();
                    self.path = report.new_config_path;
                    self.saved = *config;
                    self.replace(self.saved.clone());
                    self.refresh_backups();
                    self.storage = None;
                    self.storage_busy = false;
                    self.storage_error = core_error;
                    self.maintenance.reload();
                    self.update_available = update_release_available(&self.maintenance);
                    self.submit(Job::InspectStorage);
                    self.toast(format!("已切换数据目录至 {}", root.display()));
                    redraw = true;
                }
                Event::CacheCleared(freed) => {
                    self.storage_busy = false;
                    self.storage_error = None;
                    self.submit(Job::InspectStorage);
                    self.toast(if freed == 0 {
                        "缓存已为空".to_string()
                    } else {
                        format!("已清理缓存 · {}", maintenance::format_bytes(freed))
                    });
                    redraw = true;
                }
                Event::Cancelled => {
                    self.setup_completion_pending = false;
                    self.show_setup_completion = false;
                    if self.dirty() {
                        self.replace(self.saved.clone());
                        if self.saved.setup_pending {
                            self.setup = Some(Setup::new(&self.saved));
                        }
                    } else {
                        self.preview = false;
                    }
                    self.busy = false;
                    self.error.clear();
                    redraw = true;
                }
                Event::Error(e) => {
                    crate::diagnostics::record(crate::diagnostics::Event::SettingsFailed);
                    self.busy = false;
                    self.storage_busy = false;
                    self.error = e;
                    self.preview = false;
                    redraw = true;
                }
            }
        }
        if redraw {
            cx.notify();
        }
        if self.draft.theme != self.last_theme {
            self.last_theme = self.draft.theme.clone();
            apply_theme(&self.last_theme, cx);
            cx.notify();
        }
        if !self.busy && Instant::now() >= self.poll {
            if self.draft.theme.appearance == config::ThemeAppearance::System
                && crate::theme::system_is_dark() != cx.theme().is_dark()
            {
                apply_theme(&self.draft.theme, cx);
                cx.notify();
            }
            self.poll = Instant::now() + Duration::from_secs(2);
            if self.view == search::ABOUT {
                let refreshed = self.maintenance.refresh();
                let available = update_release_available(&self.maintenance);
                if refreshed || available != self.update_available {
                    self.update_available = available;
                    cx.notify();
                }
            }
            if self.view == search::BONGOCAT {
                self.refresh_bongocat_status();
            }
            self.submit(Job::Poll);
            if self.status.ready()
                && self.view == 5
                && self.enhance_tab == Some(4)
                && self.draft.installed(ModuleId::ClipboardTools)
            {
                self.submit(Job::FetchClipboard);
            }
        }
        if self.setup.is_none() && !self.reviewing && !self.busy {
            if self.due.is_some_and(|due| Instant::now() >= due) {
                self.due = None;
                if self.validation().is_ok() {
                    if self.draft != self.saved {
                        self.submit(Job::Save(Box::new(self.draft.clone())));
                    } else if self.preview {
                        self.submit(Job::Cancel);
                    }
                } else {
                    self.autosave_blocked = true;
                }
            }
            if let Some(due) = schedule_recovered_autosave(
                &mut self.autosave_blocked,
                &self.draft,
                &self.saved,
                &self.numbers,
                self.due.is_some(),
                Instant::now(),
            ) {
                self.due = Some(due);
            }
        }
    }
}

// 数值输入暂时非法会让已到期的自动保存作废；修正后只要草稿仍偏离已保存配置就重新排队，
// 即使草稿回到了撤销基线（draft == undo_baseline）也不能丢保存。
fn schedule_recovered_autosave(
    blocked: &mut bool,
    draft: &Config,
    saved: &Config,
    numbers: &HashMap<&'static str, String>,
    due_pending: bool,
    now: Instant,
) -> Option<Instant> {
    if !*blocked || !numbers.is_empty() || config::validate(draft).is_err() {
        return None;
    }
    *blocked = false;
    (draft != saved && !due_pending).then_some(now + AUTO_SAVE_DELAY)
}

#[cfg(test)]
mod tests {
    use super::{
        BongoCatStatus, Config, History, ModuleId, bongocat_status_from_binding,
        compatibility_error, describe_change, merge_switches, schedule_recovered_autosave,
    };
    use std::{
        collections::HashMap,
        time::{Duration, Instant},
    };

    #[test]
    fn bongocat_status_distinguishes_connection_states() {
        assert_eq!(
            bongocat_status_from_binding(false, false, false, false),
            BongoCatStatus::NotAdded
        );
        assert_eq!(
            bongocat_status_from_binding(true, false, false, false),
            BongoCatStatus::Pending
        );
        assert_eq!(
            bongocat_status_from_binding(true, true, false, false),
            BongoCatStatus::NeedsRepair
        );
        assert_eq!(
            bongocat_status_from_binding(true, true, true, false),
            BongoCatStatus::Bound
        );
        assert_eq!(
            bongocat_status_from_binding(true, true, true, true),
            BongoCatStatus::Running
        );
    }

    #[test]
    fn version_gate_accepts_supported_cores_and_rejects_legacy_cores() {
        assert!(compatibility_error("0.0.9").is_some());
        assert!(compatibility_error("0.1.0-rc.1").is_some());
        assert!(compatibility_error("0.2.0-rc.1").is_some());
        assert!(compatibility_error("0.11.0-rc.1").is_some());
        assert!(compatibility_error("unknown").is_some());
        assert!(compatibility_error("0.1.0").is_none());
        assert!(compatibility_error("0.1.1").is_none());
        assert!(compatibility_error("0.2.0").is_none());
        assert!(compatibility_error("0.9.1").is_none());
        assert!(compatibility_error("0.10.0").is_none());
        assert!(compatibility_error("0.11.0").is_none());
        assert!(compatibility_error("0.14.0").is_none());
        assert!(compatibility_error(env!("CARGO_PKG_VERSION")).is_none());
    }

    #[test]
    fn recovered_valid_input_reschedules_autosave_even_at_undo_baseline() {
        let saved = Config::default();
        let mut draft = saved.clone();
        draft.pointer.max_scale = 3.0;
        let mut numbers = HashMap::new();
        numbers.insert("max_scale", "3.x".to_owned());
        let now = Instant::now();
        let mut blocked = true;

        // 输入仍非法时不恢复。
        assert!(
            schedule_recovered_autosave(&mut blocked, &draft, &saved, &numbers, false, now)
                .is_none()
        );
        assert!(blocked);

        // 输入被清空修正后，即使草稿仍合法且偏离已保存配置，也重新排队自动保存。
        numbers.clear();
        let due = schedule_recovered_autosave(&mut blocked, &draft, &saved, &numbers, false, now);
        assert_eq!(due, Some(now + Duration::from_millis(180)));
        assert!(!blocked);

        // 已偏离时草稿等于已保存配置则不再排队。
        blocked = true;
        assert!(
            schedule_recovered_autosave(&mut blocked, &saved, &saved, &numbers, false, now)
                .is_none()
        );
        assert!(!blocked);

        // 已有待执行的防抖任务无需重复排队。
        blocked = true;
        assert!(
            schedule_recovered_autosave(&mut blocked, &draft, &saved, &numbers, true, now)
                .is_none()
        );
        assert!(!blocked);
    }

    #[test]
    fn tray_updates_preserve_local_module_edits_and_uninstalls() -> anyhow::Result<()> {
        let mut draft = Config::default();
        let baseline = draft.modules.clone();
        draft.set_enabled(ModuleId::LiveEcho, true)?;
        draft.set_installed(ModuleId::SelectionBar, false)?;
        draft.gesture.sensitive = 73;
        let mut latest = baseline.clone();
        latest.insert(ModuleId::MouseGesture, true);
        latest.insert(ModuleId::SelectionBar, true);
        merge_switches(&baseline, &mut draft, &latest);
        assert!(draft.modules[&ModuleId::MouseGesture]);
        assert!(draft.modules[&ModuleId::LiveEcho]);
        assert!(!draft.modules[&ModuleId::SelectionBar]);
        assert_eq!(draft.gesture.sensitive, 73);
        crate::config::validate(&draft)
    }
    #[test]
    fn history_describes_changes_merges_slider_steps_and_round_trips_redo() {
        let base = Config::default();
        let mut toggled = base.clone();
        toggled.set_enabled(ModuleId::MouseGesture, true).unwrap();
        assert_eq!(describe_change(&base, &toggled), "已开启 鼠标手势");

        let mut themed = toggled.clone();
        themed.theme.preset = crate::config::ThemePreset::Tactile;
        assert_eq!(describe_change(&toggled, &themed), "已切换主题 素陶暖");
        let mut appearance = themed.clone();
        appearance.theme.appearance = crate::config::ThemeAppearance::Dark;
        assert_eq!(describe_change(&themed, &appearance), "已切换为 深色");
        let mut scaled = appearance.clone();
        scaled.pointer.max_scale = 3.0;
        assert_eq!(describe_change(&appearance, &scaled), "已更新 最大倍率");
        let mut added = base.clone();
        added
            .set_installed(ModuleId::ClipboardTools, false)
            .unwrap();
        assert_eq!(describe_change(&base, &added), "已移除 剪贴板历史");
        assert_eq!(describe_change(&added, &base), "已添加 剪贴板历史");

        let t0 = Instant::now();
        let mut history = History::default();
        let first = base.clone();
        let mut second = first.clone();
        second.pointer.max_scale = 3.0;
        let mut third = second.clone();
        third.pointer.max_scale = 3.5;
        history.push(first.clone(), second.clone(), "已更新 最大倍率".into(), t0);
        history.push(
            second.clone(),
            third.clone(),
            "已更新 最大倍率".into(),
            t0 + Duration::from_millis(120),
        );
        assert_eq!(history.undo.len(), 1);
        assert!(history.undo[0].before == first);
        assert!(history.undo[0].after == third);

        history.push(
            third.clone(),
            toggled.clone(),
            "已开启 鼠标手势".into(),
            t0 + Duration::from_secs(1),
        );
        assert_eq!(history.undo.len(), 2);
        let undone = history.undo().unwrap();
        assert!(undone.before == third);
        assert!(undone.after == toggled);
        assert_eq!(history.undo.len(), 1);
        assert_eq!(history.redo.len(), 1);
        let undone = history.undo().unwrap();
        assert!(undone.before == first);
        assert!(undone.after == third);
        let redone = history.redo().unwrap();
        assert!(redone.after == third);
        assert_eq!(history.undo.len(), 1);
        assert_eq!(history.redo.len(), 1);

        // 新改动会清空重做分支。
        history.push(
            first.clone(),
            added.clone(),
            "已移除 剪贴板历史".into(),
            t0 + Duration::from_secs(2),
        );
        assert!(history.redo.is_empty());
    }

    #[test]
    fn history_is_bounded_to_thirty_steps() {
        let base = Config::default();
        let mut history = History::default();
        let mut current = base;
        let t0 = Instant::now();
        for i in 0..40 {
            let mut next = current.clone();
            next.pointer.max_scale = i as f32 + 1.0;
            history.push(
                current.clone(),
                next.clone(),
                format!("step {i}"),
                t0 + Duration::from_secs(i + 1),
            );
            current = next;
        }
        assert_eq!(history.undo.len(), 30);
        assert_eq!(history.undo.first().unwrap().label, "step 10");
        assert_eq!(history.undo.last().unwrap().label, "step 39");
        for _ in 0..30 {
            assert!(history.undo().is_some());
        }
        assert!(history.undo().is_none());
        assert_eq!(history.redo.len(), 30);
    }
}
