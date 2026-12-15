use super::*;
use component::select::SelectState;
use ipc::client::Client;
use std::sync::mpsc::{self, Receiver, Sender};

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
}
#[derive(Default, PartialEq)]
pub struct Status {
    pub online: bool,
    pub paused: bool,
    pub running: Vec<ModuleId>,
    pub hotkey_error: Option<String>,
    pub hotkey_conflicts: Vec<String>,
}
enum Event {
    Status(Status),
    Legacy {
        running: bool,
        config: Option<PathBuf>,
        issue: Option<String>,
    },
    Clipboard(Vec<String>),
    Preview(u64),
    Practiced(Option<f64>),
    Saved(Box<Config>),
    Loaded(Box<Config>),
    Cancelled,
    Error(String),
}
fn send(client: &mut Client, r: Request) -> Result<Reply> {
    match client.request(r)? {
        Reply::Error(e) => bail!("{e}"),
        r => Ok(r),
    }
}
fn execute(job: Job, client: Option<&mut Client>, path: &std::path::Path) -> Result<Event> {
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
            Job::Poll => Ok(Event::Status(Status::default())),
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
        Job::Save(_) | Job::Reload | Job::Practice(..) => unreachable!(),
    }
    let Reply::Status {
        paused,
        running,
        hotkey_error,
        hotkey_conflicts,
        ..
    } = send(pipe, Request::GetStatus)?
    else {
        bail!("常驻核心状态响应异常")
    };
    Ok(Event::Status(Status {
        online: true,
        paused,
        running,
        hotkey_error,
        hotkey_conflicts,
    }))
}
fn worker(path: PathBuf, name: String, rx: Receiver<Job>, tx: Sender<Event>) {
    let mut conn = None;
    let mut next_legacy_check = Instant::now();
    while let Ok(job) = rx.recv() {
        if matches!(job, Job::Poll) && Instant::now() >= next_legacy_check {
            next_legacy_check = Instant::now() + Duration::from_secs(4);
            let running = running_mouseinc();
            let (config, issue) = legacy::detect_legacy(running.as_deref(), &path);
            if tx
                .send(Event::Legacy {
                    running: running.is_some(),
                    config,
                    issue,
                })
                .is_err()
            {
                break;
            }
        }
        if conn.is_none() {
            match Client::open(&name) {
                Ok(c) => conn = Some(c),
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
                Err(e) => {
                    if tx.send(Event::Error(format!("连接失败 {e:#}"))).is_err() {
                        break;
                    }
                    continue;
                }
            }
        }
        let event = match execute(job, conn.as_mut(), &path) {
            Ok(event) => event,
            Err(e) => {
                if e.is::<std::io::Error>() {
                    conn = None;
                    let _ = tx.send(Event::Status(Status::default()));
                }
                Event::Error(format!("{e:#}"))
            }
        };
        if tx.send(event).is_err() {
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
#[derive(Default)]
pub struct Controls {
    pub scan_apps: Option<Task<()>>,
    pub inputs: HashMap<&'static str, Entity<InputState>>,
    pub selects: HashMap<&'static str, Entity<SelectState<Vec<String>>>>,
    pub sliders: HashMap<&'static str, Entity<SliderState>>,
    pub area: Option<Entity<component::input::TextareaState>>,
}
pub struct Settings {
    pub maintenance: maintenance::Maintenance,
    pub path: PathBuf,
    pub saved: Config,
    pub draft: Config,
    pub status: Status,
    pub preview: bool,
    pub busy: bool,
    pub error: String,
    pub view: usize,
    pub pos: Position,
    pub app: String,
    pub running_apps: Option<Vec<String>>,
    pub gesture_scope: Option<usize>,
    pub gesture_rule: Option<usize>,
    pub gesture_template: Option<usize>,
    pub gesture_action: usize,
    pub gesture_tab: usize,
    pub gesture_drawing: bool,
    pub gesture_points: Vec<[f32; 2]>,
    pub trial_app: Option<String>,
    pub trial_details: bool,
    pub enhance_tab: usize,
    pub enhance_item: usize,
    pub enhance_slot: usize,
    pub enhance_action: usize,
    pub extension: usize,
    pub clipboard_items: Vec<String>,
    pub legacy_running: bool,
    pub legacy: Option<PathBuf>,
    pub legacy_error: Option<String>,
    pub setup: Option<Setup>,
    pub removing: Option<ModuleId>,
    pub managing: bool,
    pub enabled_only: bool,
    pub last_theme: ThemeConfig,
    pub gesture_advanced: bool,
    pub player: Entity<gif_player::Player>,
    pub exporting: bool,
    pub gesture_preview: Option<(String, String)>,
    pub recording_preview: bool,
    pub toast: Option<(String, Instant)>,
    pub title_dark: Option<bool>,
    pub recording_hotkey: Option<HotkeyTarget>,
    pub action_advanced: bool,
    pub controls: Controls,
    pub focus: FocusHandle,
    pub query: Option<SearchPalette>,
    pub advanced: bool,
    pub reset: bool,
    pub json: bool,
    pub hover: Option<usize>,
    pub creating: bool,
    pub step: Vec<usize>,
    pub numbers: HashMap<&'static str, String>,
    changes: std::cell::OnceCell<Vec<config::diff::DiffEntry>>,
    tx: Sender<Job>,
    rx: Receiver<Event>,
    revision: u64,
    due: Option<Instant>,
    poll: Instant,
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
        std::thread::spawn(move || worker(target, name, jobs, events));
        let focus = cx.focus_handle();
        win.focus(&focus, cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(70))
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
        Self {
            path,
            maintenance: maintenance::Maintenance::new(),
            setup: saved.setup_pending.then(|| Setup::new(&saved)),
            managing: false,
            enabled_only: false,
            removing: None,
            draft: saved.clone(),
            saved,
            status: Status::default(),
            preview: false,
            busy: false,
            error: String::new(),
            view: 0,
            pos: Position::default(),
            app,
            running_apps: None,
            gesture_scope: Some(0),
            gesture_rule: None,
            gesture_template: None,
            gesture_action: 0,
            gesture_tab: 0,
            gesture_drawing: false,
            gesture_points: vec![],
            trial_app: None,
            trial_details: false,
            enhance_tab: 0,
            enhance_item: 0,
            enhance_slot: 0,
            enhance_action: 0,
            extension: 0,
            clipboard_items: vec![],
            legacy_running: false,
            legacy: None,
            legacy_error: None,
            last_theme,
            gesture_advanced: false,
            player: cx.new(|_| gif_player::Player::new()),
            exporting: false,
            gesture_preview: None,
            recording_preview: false,
            toast: None,
            title_dark: None,
            recording_hotkey: None,
            action_advanced: false,
            controls: Controls::default(),
            focus,
            query: None,
            advanced: false,
            reset: false,
            json: false,
            hover: None,
            creating: false,
            step: vec![],
            numbers: HashMap::new(),
            changes: Default::default(),
            tx,
            rx,
            revision: 0,
            due: None,
            poll: Instant::now(),
        }
    }
    pub fn toast(&mut self, message: impl Into<String>) {
        self.toast = Some((message.into(), Instant::now()));
    }
    pub fn submit(&mut self, job: Job) {
        if matches!(
            job,
            Job::Save(_) | Job::Reload | Job::Cancel | Job::Practice(..)
        ) {
            self.busy = true;
            self.due = None;
        }
        if self.tx.send(job).is_err() {
            self.busy = false;
            self.error = "设置通信线程已退出".into()
        }
    }
    pub fn clear_controls(&mut self) {
        self.controls = Controls::default();
        self.running_apps = None;
        self.step.clear();
        self.hover = None;
        self.recording_hotkey = None;
        self.action_advanced = false;
    }
    pub fn replace(&mut self, cfg: Config) {
        self.query = None;
        self.changes.take();
        self.clear_controls();
        self.numbers.clear();
        self.pos = Position::default();
        self.app = cfg.app_profiles.keys().next().cloned().unwrap_or_default();
        self.gesture_scope = Some(0);
        self.gesture_rule = None;
        self.gesture_template = None;
        self.gesture_tab = 0;
        self.gesture_action = 0;
        self.gesture_drawing = false;
        if self.trial_app.is_none() || !cfg.installed(ModuleId::MouseGesture) {
            self.gesture_points.clear();
            self.trial_app = None;
        }
        self.gesture_preview = None;
        self.recording_preview = false;
        self.draft = cfg;
        self.reset = false;
        self.preview = false;
        self.creating = false;
        self.removing = None;
        self.enhance_action = 0;
        self.enhance_item = 0;
        self.enhance_slot = 0;
        self.extension = 0;
        self.clipboard_items.clear();
    }
    pub fn go(&mut self, view: usize) {
        if self.view == 9 || view == 9 {
            self.enhance_action = 0;
        }
        self.view = view;
        self.removing = None;
        self.managing = false;
        self.enabled_only = false;
        self.gesture_preview = None;
        self.gesture_drawing = false;
        self.clear_controls();
        self.reset = false;
    }
    pub fn select_enhancement(&mut self, tab: usize) {
        self.enhance_tab = tab;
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
    pub fn save_draft(&mut self) -> Result<()> {
        if self.busy || !self.dirty() {
            return Ok(());
        }
        self.validation()?;
        self.submit(Job::Save(Box::new(self.draft.clone())));
        Ok(())
    }
    pub fn changed(&mut self) {
        self.changes.take();
        self.revision += 1;
        self.preview = false;
        self.error.clear();
        self.due = self
            .setup
            .is_none()
            .then(|| Instant::now() + Duration::from_millis(180));
    }
    pub fn quick_commit(&mut self, was_clean: bool) {
        if was_clean && !self.busy && self.validation().is_ok() {
            self.changes.take();
            self.submit(Job::Save(Box::new(self.draft.clone())));
        } else {
            self.changed();
        }
    }
    pub fn demo(&mut self, request: Request) -> Result<()> {
        self.validation()?;
        ensure!(self.status.online, "请先启动常驻核心");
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
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.maintenance.restart {
            cx.quit();
            return;
        }
        if let Some((_, since)) = &self.toast
            && since.elapsed() >= Duration::from_millis(2550)
        {
            if since.elapsed() >= Duration::from_secs(3) {
                self.toast = None;
            }
            cx.notify();
        }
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
                }
                Event::Status(status) => {
                    if status == self.status {
                        continue;
                    }
                    if !status.online {
                        self.preview = false;
                        self.clipboard_items.clear();
                    }
                    if status.online && !self.status.online && self.dirty() {
                        self.due = Some(Instant::now());
                    }
                    self.status = status;
                }
                Event::Clipboard(items) => {
                    if self.draft.installed(ModuleId::ClipboardTools) {
                        self.clipboard_items = items;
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
                }
                Event::Preview(rev) => {
                    self.preview = rev == self.revision;
                    self.poll = Instant::now();
                }
                Event::Saved(cfg) => {
                    self.saved = *cfg;
                    self.changes.take();
                    if self.setup.is_some() && !self.saved.setup_pending {
                        self.setup = None;
                        self.replace(self.saved.clone());
                        self.go(0);
                    }
                    self.toast(if !self.status.online {
                        "设置已保存到本机"
                    } else if self.status.paused {
                        "设置已保存，恢复运行后生效"
                    } else {
                        "设置已保存并生效"
                    });
                    self.poll = Instant::now();
                    self.preview = false;
                    self.busy = false;
                    self.error.clear();
                }
                Event::Loaded(cfg) => {
                    self.saved = *cfg;
                    self.replace(self.saved.clone());
                    self.busy = false;
                    self.error.clear();
                }
                Event::Cancelled => {
                    if self.dirty() {
                        self.replace(self.saved.clone());
                    } else {
                        self.preview = false;
                    }
                    self.busy = false;
                    self.error.clear();
                }
                Event::Error(e) => {
                    crate::diagnostics::record(crate::diagnostics::Event::SettingsFailed);
                    self.busy = false;
                    self.error = e;
                    self.preview = false;
                }
            }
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
            if self.view == 6 && self.maintenance.refresh() {
                cx.notify();
            }
            self.submit(Job::Poll);
            if self.status.online
                && self.view == 5
                && self.enhance_tab == 4
                && self.draft.installed(ModuleId::ClipboardTools)
            {
                self.submit(Job::FetchClipboard);
            }
        }
        if self.setup.is_none() && !self.busy && self.due.is_some_and(|due| Instant::now() >= due) {
            self.due = None;
            if self.status.online && self.validation().is_ok() {
                if self.dirty() {
                    self.submit(Job::Preview(
                        self.revision,
                        Box::new(self.draft.clone()),
                        None,
                    ))
                } else {
                    self.submit(Job::Cancel)
                }
            }
        }
    }
}
