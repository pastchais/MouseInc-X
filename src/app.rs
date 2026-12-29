use crate::{
    actions,
    clipboard::ClipboardHistory,
    config::{self, *},
    enhance::{self, hot_corner::HotCornerEngine},
    gesture::{self, GestureEngine},
    hotkeys::{self, Hotkeys},
    ipc::{Reply, Request, server},
    modules::{
        FeatureModule, ModuleId,
        context::{self, InvocationContext},
        pause::PauseState,
    },
    mouse_hook::{self, MouseHook},
    pointer::{self, Pointer},
    presentation::{self, Operation, Outcome, Presentation, Source},
    radial::{self, Choice, Radial},
    tray::{self, Tray},
};
use anyhow::{Context, Result, ensure};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    process::Child,
    sync::OnceLock,
    time::Instant,
};
use windows::{
    Win32::{
        Foundation::*,
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{
                GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, WaitForSingleObject,
            },
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, w},
};

const CLASS: windows::core::PCWSTR = w!("MouseIncX.MVP");
const DELAY: usize = 13;
const FULLSCREEN_TIMER: usize = 26;
const TEMPORARY_TIMER: usize = 30;
const PET_TIMER: usize = 27;
const TASKBAR: u32 = WM_APP + 14;
const SHUTDOWN: u32 = WM_APP + 15;
const NOTIFY: u32 = WM_APP + 16;
const FULLSCREEN_CHECK: u32 = WM_APP + 26;
const DISPLAY_CHANGED: u32 = WM_APP + 44;
const SETTINGS_SHUTDOWN_TIMER: usize = 28;
#[cfg(feature = "settings-ui")]
const UPDATE_TIMER: usize = 29;
#[cfg(test)]
const SETTINGS_TITLE: windows::core::PCWSTR = w!("MouseInc-X 设置中心");
const SETTINGS_IDENTITY_PREFIX: &str = "MouseIncX.Settings.v1.";

fn settings_identity(path: &std::path::Path) -> Result<HSTRING> {
    Ok(HSTRING::from(format!(
        "{SETTINGS_IDENTITY_PREFIX}{}.{}",
        env!("CARGO_PKG_VERSION"),
        crate::ipc::pipe_name(path)?
    )))
}

fn core_identity(path: &std::path::Path) -> Result<HSTRING> {
    Ok(HSTRING::from(format!(
        "MouseIncX.Core.v1.{}.{}",
        env!("CARGO_PKG_VERSION"),
        crate::ipc::pipe_name(path)?
    )))
}

fn find_settings_window(path: &std::path::Path) -> Result<Option<(HWND, u32)>> {
    struct Search {
        key: HSTRING,
        found: Option<HWND>,
    }
    unsafe extern "system" fn find_identity(hwnd: HWND, data: LPARAM) -> windows::core::BOOL {
        let search = unsafe { &mut *(data.0 as *mut Search) };
        if !unsafe { GetPropW(hwnd, &search.key) }.is_invalid() {
            search.found = Some(hwnd);
        }
        windows::core::BOOL(1)
    }
    let mut search = Search {
        key: settings_identity(path)?,
        found: None,
    };
    unsafe { EnumWindows(Some(find_identity), LPARAM((&raw mut search) as isize))? };
    let Some(hwnd) = search.found else {
        return Ok(None);
    };
    Ok(settings_window_pid(hwnd, &search.key)?.map(|pid| (hwnd, pid)))
}

fn settings_window_pid(hwnd: HWND, identity: &HSTRING) -> Result<Option<u32>> {
    let pid = context::window_pid(hwnd);
    let marker = unsafe { GetPropW(hwnd, identity) };
    if pid == 0 || marker.is_invalid() {
        return Ok(None);
    }
    ensure!(marker.0 as usize == pid as usize, "设置中心身份校验失败");
    let owner = context::query_process_path_by_pid(pid);
    if unsafe { GetPropW(hwnd, identity) } != marker || context::window_pid(hwnd) != pid {
        return Ok(None);
    }
    let owner = owner?;
    ensure!(
        config::storage::paths_equal(std::path::Path::new(&owner), &std::env::current_exe()?),
        "设置中心程序路径与常驻核心不一致"
    );
    Ok(Some(pid))
}

thread_local! {
    static RESTART: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    static FULLSCREEN_OWNER: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static FULLSCREEN_QUEUED: Cell<bool> = const { Cell::new(false) };
    static IPC_PENDING: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static PENDING_MESSAGES: RefCell<VecDeque<MSG>> = const { RefCell::new(VecDeque::new()) };
}

fn deferred_event_message(hwnd: HWND, message: u32, word: WPARAM, long: LPARAM) -> Option<MSG> {
    let event = match message {
        WM_CLOSE | WM_ENDSESSION => SHUTDOWN,
        WM_DISPLAYCHANGE => DISPLAY_CHANGED,
        tray::CALLBACK => NOTIFY,
        value if is_deferred_event(value) => value,
        value if value >= 0xc000 && RESTART.with(|restart| value == *restart) => TASKBAR,
        _ => return None,
    };
    Some(MSG {
        hwnd,
        message: event,
        wParam: word,
        lParam: long,
        ..Default::default()
    })
}

fn take_deferred_event() -> Option<MSG> {
    PENDING_MESSAGES.with(|messages| messages.borrow_mut().pop_front())
}

fn queue_deferred_event(hwnd: HWND, message: u32, word: WPARAM, long: LPARAM) -> bool {
    let Some(event) = deferred_event_message(hwnd, message, word, long) else {
        return false;
    };
    PENDING_MESSAGES.with(|pending| pending.borrow_mut().push_back(event));
    true
}

fn is_deferred_event(message: u32) -> bool {
    matches!(
        message,
        SHUTDOWN
            | TASKBAR
            | NOTIFY
            | FULLSCREEN_CHECK
            | DISPLAY_CHANGED
            | gesture::EVENT
            | enhance::WHEEL_EDGE_EVENT
            | enhance::WINDOW_ENHANCE_EVENT
            | crate::drag_tools::EVENT
            | hotkeys::side::EVENT
            | presentation::UPDATE
            | radial::KEY
    )
}
#[cfg(test)]
static SETTINGS_EXIT_REQUESTS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
static CORE_WINDOWS: std::sync::Mutex<Vec<(isize, u32, String)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
pub(crate) fn core_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap()
}

unsafe extern "system" fn fullscreen_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let relevant = match event {
        EVENT_SYSTEM_FOREGROUND | EVENT_SYSTEM_MINIMIZESTART | EVENT_SYSTEM_MINIMIZEEND => true,
        EVENT_OBJECT_LOCATIONCHANGE => {
            id_object == OBJID_WINDOW.0
                && !hwnd.is_invalid()
                && hwnd == unsafe { GetForegroundWindow() }
        }
        _ => false,
    };
    if !relevant {
        return;
    }
    let owner = FULLSCREEN_OWNER.get();
    if owner.is_invalid() || FULLSCREEN_QUEUED.replace(true) {
        return;
    }
    if unsafe { PostMessageW(Some(owner), FULLSCREEN_CHECK, WPARAM(0), LPARAM(0)) }.is_err() {
        FULLSCREEN_QUEUED.set(false);
    }
}

#[derive(Default)]
struct FullscreenMonitor {
    hooks: Vec<HWINEVENTHOOK>,
    fullscreen: bool,
}

impl FullscreenMonitor {
    fn sync(&mut self, owner: HWND, fullscreen: bool, foreground: bool) -> Result<()> {
        let needed = fullscreen || foreground;
        let active = !self.hooks.is_empty();
        if self.fullscreen == fullscreen && active == needed {
            return Ok(());
        }
        self.stop();
        if !needed {
            return Ok(());
        }
        FULLSCREEN_OWNER.set(owner);
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let mut events = vec![(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND)];
        if fullscreen {
            events.push((EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND));
            events.push((EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE));
        }
        for (min, max) in events {
            let hook = unsafe {
                SetWinEventHook(min, max, None, Some(fullscreen_event_proc), 0, 0, flags)
            };
            if hook.is_invalid() {
                self.stop();
                anyhow::bail!("无法监听前台窗口变化");
            }
            self.hooks.push(hook);
        }
        self.fullscreen = fullscreen;
        Ok(())
    }

    fn stop(&mut self) {
        for hook in self.hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        FULLSCREEN_OWNER.set(HWND::default());
        FULLSCREEN_QUEUED.set(false);
        self.fullscreen = false;
    }
}

impl Drop for FullscreenMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_SETTINGCHANGE => {
                crate::theme::invalidate_system_cache();
                return DefWindowProcW(hwnd, msg, w, l);
            }
            server::WAKE => {
                IPC_PENDING.set(hwnd);
                return LRESULT(0);
            }
            _ => {}
        }
        if !queue_deferred_event(hwnd, msg, w, l) {
            return DefWindowProcW(hwnd, msg, w, l);
        }
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        LRESULT(0)
    }
}
pub fn register_class() -> Result<()> {
    static CLASS_INIT: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    let result = CLASS_INIT.get_or_init(|| unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(hinstance) => hinstance,
            Err(error) => return Err(format!("获取窗口模块句柄失败：{error}")),
        };
        let cursor = match LoadCursorW(None, IDC_ARROW) {
            Ok(cursor) => cursor,
            Err(error) => return Err(format!("加载窗口光标失败：{error}")),
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            lpszClassName: CLASS,
            hInstance: hinstance.into(),
            hCursor: cursor,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            Err(format!(
                "窗口类注册失败：{}",
                windows::core::Error::from_thread()
            ))
        } else {
            Ok(())
        }
    });
    if let Err(error) = result {
        anyhow::bail!("{error}");
    }
    Ok(())
}
pub fn window(flags: WINDOW_EX_STYLE) -> Result<HWND> {
    Ok(unsafe {
        CreateWindowExW(
            flags,
            CLASS,
            w!("MouseInc-X"),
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
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ShortcutScope {
    radial: bool,
    hotkeys: bool,
    pause: bool,
}

impl ShortcutScope {
    fn for_process(cfg: &Config, pause: PauseState, name: &str) -> Self {
        let active = !pause.interactive_paused();
        Self {
            radial: active && cfg.enabled_for(ModuleId::RadialMenu, name),
            hotkeys: active && cfg.enabled_for(ModuleId::Hotkeys, name),
            pause: pause.practice_owner.is_none() && cfg.needs_listener(ModuleId::Hotkeys),
        }
    }
}

struct App {
    hwnd: HWND,
    path: PathBuf,
    cfg: Config,
    config_revision: u64,
    pause: PauseState,
    fullscreen_timer: bool,
    temporary_timer: bool,
    pet: crate::bongocat::Pet,
    pet_timer: bool,
    fullscreen_monitor: FullscreenMonitor,
    shortcut_scope: Option<ShortcutScope>,
    preview: Option<(u64, Config)>,
    hotkey_error: Option<String>,
    clock: Instant,
    modules: BTreeMap<ModuleId, FeatureModule>,
    pointer: Pointer,
    radial: Radial,
    gesture: GestureEngine,
    hotkeys: Hotkeys,
    presentation: Presentation,
    drag_tools: crate::drag_tools::DragTools,
    hot_corner: HotCornerEngine,
    clipboard: ClipboardHistory,
    mouse_hook: MouseHook,
    tray: Tray,
    picker: Option<(tray::ExtensionPicker, InvocationContext, u32, Source)>,
    pending: Option<(InvocationContext, VecDeque<Action>, Source)>,
    settings_child: Option<Child>,
    settings_window: Option<HWND>,
    settings_process: Option<HANDLE>,
    settings_pid: Option<u32>,
    settings_launch: SettingsLaunchState,
    settings_shutdown: bool,
    settings_close_posted: bool,
    settings_shutdown_reported: bool,
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(handle) = self.settings_process.take() {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsExitAction {
    Wait,
    QuitCore,
    KeepCoreRunning,
}

fn settings_exit_action(
    shutdown_requested: bool,
    child_running: bool,
    child_succeeded: Option<bool>,
    window_closed: bool,
) -> SettingsExitAction {
    if child_running || !window_closed {
        return SettingsExitAction::Wait;
    }
    match child_succeeded {
        Some(false) => SettingsExitAction::KeepCoreRunning,
        Some(true) if shutdown_requested => SettingsExitAction::QuitCore,
        Some(true) => SettingsExitAction::Wait,
        None => SettingsExitAction::Wait,
    }
}

fn settings_poll_or_wait(
    result: Result<SettingsExitAction>,
    issue_reported: &mut bool,
) -> (SettingsExitAction, Option<String>) {
    match result {
        Ok(action) => (action, None),
        Err(error) => {
            let message = if std::mem::replace(issue_reported, true) {
                None
            } else {
                Some(format!("无法查询设置中心退出状态，核心保持运行：{error:#}"))
            };
            (SettingsExitAction::Wait, message)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsLaunchAction {
    Spawn(Option<ModuleId>),
    Wait,
    Focus,
    Forward(ModuleId),
}

#[derive(Default)]
struct SettingsLaunchState {
    pending_module: Option<ModuleId>,
}

impl SettingsLaunchState {
    fn request(
        &mut self,
        launcher_running: bool,
        window_ready: bool,
        module: Option<ModuleId>,
    ) -> SettingsLaunchAction {
        if module.is_some() {
            self.pending_module = module;
        }
        if window_ready {
            return self
                .pending_module
                .take()
                .map_or(SettingsLaunchAction::Focus, SettingsLaunchAction::Forward);
        }
        if launcher_running {
            return SettingsLaunchAction::Wait;
        }
        SettingsLaunchAction::Spawn(self.pending_module.take())
    }

    fn deliver_pending(&mut self, path: &std::path::Path) -> Result<()> {
        if self.pending_module.is_some()
            && let Some((hwnd, _)) = find_settings_window(path)?
        {
            self.forward(hwnd, None)?;
        }
        Ok(())
    }

    fn forward(&mut self, hwnd: HWND, module: Option<ModuleId>) -> Result<()> {
        let SettingsLaunchAction::Forward(id) = self.request(false, true, module) else {
            return Ok(());
        };
        #[cfg(feature = "settings-ui")]
        if let Err(error) = crate::settings::request_module(hwnd, id) {
            if context::window_pid(hwnd) != 0 {
                return Err(error);
            }
            self.pending_module = Some(id);
        }
        #[cfg(not(feature = "settings-ui"))]
        let _ = (hwnd, id);
        Ok(())
    }
}

fn module_listener_changed(previous: Option<&Config>, current: &Config, id: ModuleId) -> bool {
    previous.is_none_or(|previous| {
        previous.modules[&id] != current.modules[&id]
            || previous.installed(id) != current.installed(id)
            || previous.needs_listener(id) != current.needs_listener(id)
    })
}

const FOREGROUND_MONITOR_MODULES: [ModuleId; 4] = [
    ModuleId::RadialMenu,
    ModuleId::SuperDrag,
    ModuleId::SelectionBar,
    ModuleId::PointerLocator,
];

fn foreground_monitor_needed(config: &Config) -> bool {
    config.has_scoped_shortcuts()
        || FOREGROUND_MONITOR_MODULES
            .into_iter()
            .any(|id| config.needs_listener(id))
}

fn foreground_monitor_changed(previous: Option<&Config>, current: &Config) -> bool {
    previous.is_none_or(|previous| {
        foreground_monitor_needed(previous) != foreground_monitor_needed(current)
    })
}

#[cfg(test)]
#[test]
fn foreground_monitor_tracks_overlay_module_listener_changes() {
    let mut disabled = Config::default();
    for module_id in FOREGROUND_MONITOR_MODULES {
        disabled.modules.insert(module_id, false);
    }
    assert!(!foreground_monitor_needed(&disabled));
    assert!(!foreground_monitor_changed(Some(&disabled), &disabled));

    for module_id in FOREGROUND_MONITOR_MODULES {
        let mut enabled = disabled.clone();
        enabled.modules.insert(module_id, true);
        assert!(foreground_monitor_needed(&enabled), "{module_id:?}");
        assert!(
            foreground_monitor_changed(Some(&disabled), &enabled),
            "{module_id:?}"
        );
        assert!(
            !foreground_monitor_changed(Some(&enabled), &enabled),
            "{module_id:?}"
        );
        assert!(
            foreground_monitor_changed(Some(&enabled), &disabled),
            "{module_id:?}"
        );
    }
}

impl App {
    fn saved_config(&self) -> &Config {
        self.preview.as_ref().map_or(&self.cfg, |(_, saved)| saved)
    }

    fn sync_pet(&mut self) -> Result<()> {
        self.pet.sync(&self.cfg, self.pause)?;
        let enabled = self.cfg.modules[&ModuleId::BongoCat]
            && !self.pause.manual
            && !self.pause.temporary_active()
            && !self.pause.fullscreen_latched
            && self.pause.practice_owner.is_none();
        if enabled != self.pet_timer {
            if enabled {
                ensure!(
                    unsafe { SetTimer(Some(self.hwnd), PET_TIMER, 350, None) } != 0,
                    "桌宠窗口同步定时器启动失败"
                );
            } else {
                unsafe { KillTimer(Some(self.hwnd), PET_TIMER)? };
            }
            self.pet_timer = enabled;
        }
        Ok(())
    }

    fn collect_placement(&mut self) -> Result<()> {
        if self.preview.is_some() {
            return Ok(());
        }
        let mut pet = self.cfg.pet.clone();
        if self.pet.take_placement(&mut pet) && pet != self.cfg.pet {
            let mut next = self.cfg.clone();
            next.pet = pet;
            config::save_checked(&self.path, &self.cfg, &next)
                .context("桌宠位置保存失败，请检查配置后重新拖动")?;
            self.cfg = next;
            self.config_revision = self.config_revision.wrapping_add(1);
            self.sync_pet()?;
        }
        Ok(())
    }

    fn cancel_interactions(&mut self) {
        hotkeys::side::cancel();
        let _ = self.radial.close();
        mouse_hook::set_radial_visible(false);
        self.gesture.cancel();
        crate::drag_tools::cancel();
        enhance::window_enhance::cancel();
        self.pointer.interrupt();
    }
    fn sync_temporary_timer(&mut self) -> Result<()> {
        if let Some(delay) = self.pause.next_check(Instant::now()) {
            ensure!(
                unsafe { SetTimer(Some(self.hwnd), TEMPORARY_TIMER, delay, None) } != 0,
                "无法启动临时暂停计时器"
            );
            self.temporary_timer = true;
        } else if self.temporary_timer {
            unsafe { KillTimer(Some(self.hwnd), TEMPORARY_TIMER)? };
            self.temporary_timer = false;
        }
        Ok(())
    }

    fn sync_fullscreen_timer(&mut self) {
        let want = self.cfg.fullscreen_pause.enabled
            && (self.pause.fullscreen || self.pause.resumed_window().is_some());
        if want && !self.fullscreen_timer {
            if unsafe { SetTimer(Some(self.hwnd), FULLSCREEN_TIMER, 1000, None) } != 0 {
                self.fullscreen_timer = true;
            }
        } else if !want && self.fullscreen_timer {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), FULLSCREEN_TIMER);
            }
            self.fullscreen_timer = false;
        }
    }
    fn current_fullscreen_window(&self) -> (isize, bool) {
        let fg = unsafe { GetForegroundWindow() };
        if fg == self.hwnd
            && let Some(resumed) = self.pause.resumed_window()
        {
            return (resumed, true);
        }
        let fs = self.cfg.fullscreen_pause.enabled
            && context::fullscreen_matches(fg, &self.cfg.fullscreen_pause.excluded_apps);
        (fg.0 as isize, fs)
    }
    fn refresh_fullscreen(&mut self) -> Result<()> {
        self.refresh_foreground(false)
    }
    fn refresh_foreground(&mut self, check_exit: bool) -> Result<()> {
        let (fg_raw, is_fs) = self.current_fullscreen_window();
        let before = self.pause;
        if self.temporary_timer {
            let pid = if self.pause.watches_process() {
                context::window_pid(HWND(fg_raw as *mut _))
            } else {
                0
            };
            self.pause
                .refresh_temporary(Instant::now(), pid, check_exit);
        }
        let temporary_changed = self.pause != before;
        let was_fullscreen = self.pause.fullscreen;
        let resumed = self.pause.resumed_window();
        if self.pet_timer
            && (was_fullscreen != is_fs || resumed.is_some_and(|window| window != fg_raw))
            && let Err(error) = self.collect_placement()
        {
            self.report(&format!("{error:#}"));
        }
        let changed = self.pause.update_fullscreen(
            self.cfg.fullscreen_pause.enabled,
            self.cfg.fullscreen_pause.auto_resume,
            fg_raw,
            is_fs,
        );
        if changed || temporary_changed {
            if self.pause.interactive_paused() {
                self.cancel_interactions();
                self.cancel_pending();
            }
            self.sync_pause_change(before)?;
        } else if resumed != self.pause.resumed_window() || was_fullscreen != self.pause.fullscreen
        {
            self.pause.sync_input_rule(&self.cfg.fullscreen_pause);
            self.sync_pet()?;
            self.sync_fullscreen_timer();
            self.tray.update_tooltip(self.pause.tray_pause_label());
        }
        if check_exit && !temporary_changed && !changed {
            self.sync_temporary_timer()?;
        }
        if !changed && !temporary_changed && self.cfg.has_scoped_shortcuts() {
            self.sync_shortcuts(false)?;
        }
        Ok(())
    }
    fn cancel_pending(&mut self) {
        if self.pending.take().is_some() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), DELAY);
            }
        }
    }
    fn report(&self, msg: &str) {
        crate::diagnostics::record(crate::diagnostics::Event::DispatchFailed);
        self.tray.notify(msg);
    }
    fn claim_hotkey(&mut self, params: LPARAM) {
        if let Err(error) = self.presentation.claim_hotkey(params, &self.cfg) {
            self.report(&format!("键鼠回显失败：{error:#}"));
        }
    }
    fn sync_shortcuts(&mut self, force: bool) -> Result<()> {
        self.sync_shortcuts_parts(force, true, true)
    }

    fn sync_shortcuts_parts(
        &mut self,
        force: bool,
        update_radial: bool,
        update_hotkeys: bool,
    ) -> Result<()> {
        use crate::diagnostics::{Event, record};
        let process = if self.cfg.has_scoped_shortcuts() {
            context::process_name(unsafe { GetForegroundWindow() })
        } else {
            String::new()
        };
        let scope = ShortcutScope::for_process(&self.cfg, self.pause, &process);
        let scope_changed = self.shortcut_scope != Some(scope);
        if !force && !scope_changed {
            return Ok(());
        }
        let update_radial = update_radial
            || self
                .shortcut_scope
                .is_none_or(|previous| previous.radial != scope.radial);
        let update_hotkeys = update_hotkeys
            || self
                .shortcut_scope
                .is_none_or(|previous| previous.hotkeys != scope.hotkeys);
        let update_radial = update_radial || (update_hotkeys && self.hotkey_error.is_some());
        let update_hotkeys =
            update_hotkeys || (update_radial && !self.hotkeys.conflicts().is_empty());
        if update_radial && update_hotkeys {
            self.hotkeys.disable();
        }
        if update_radial {
            self.hotkey_error = None;
            let hotkey = &self.cfg.radial.hotkey;
            let radial = self.modules.entry(ModuleId::RadialMenu).or_default();
            if let Err(error) = radial.sync(scope.radial, false, |on| {
                if on {
                    self.radial.register(hotkey)
                } else {
                    self.radial.disable()
                }
            }) {
                self.radial.disable()?;
                record(Event::ModuleFailed(ModuleId::RadialMenu));
                record(Event::HotkeyConflict);
                let message = format!("{hotkey} 注册失败，可能已被占用。{error:#}");
                self.report(&message);
                self.hotkey_error = Some(message);
            }
        }
        if update_hotkeys {
            self.modules.entry(ModuleId::Hotkeys).or_default().running = scope.hotkeys;
            self.hotkeys
                .sync(scope.hotkeys || scope.pause, !scope.hotkeys, &self.cfg);
        }
        self.shortcut_scope = Some(scope);
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        self.sync_with_previous(None)
    }

    fn sync_config_change(&mut self, previous: &Config, previous_pause: PauseState) -> Result<()> {
        self.sync_with_previous(Some((previous, previous_pause)))
    }

    fn sync_with_previous(&mut self, previous: Option<(&Config, PauseState)>) -> Result<()> {
        crate::theme::set_active_palette(crate::theme::BrandPalette::radial(&self.cfg));
        let full = previous.is_none();
        let previous_config = previous.map(|(config, _)| config);
        let pause_changed = previous.is_none_or(|(_, pause)| pause != self.pause);
        let interactive_pause_changed = previous
            .is_none_or(|(_, pause)| pause.interactive_paused() != self.pause.interactive_paused());
        let module_policy_changed = previous_config.is_none_or(|config| {
            config.modules != self.cfg.modules || config.uninstalled != self.cfg.uninstalled
        });
        let privacy_changed = previous_config.is_none_or(|config| {
            config.recording_privacy.is_some() != self.cfg.recording_privacy.is_some()
        });
        let app_policy_changed = previous_config.is_none_or(|config| {
            config.scenarios != self.cfg.scenarios || config.app_profiles != self.cfg.app_profiles
        });
        let theme_changed = previous_config.is_none_or(|config| config.theme != self.cfg.theme);
        let pointer_config_changed =
            previous_config.is_none_or(|config| config.pointer != self.cfg.pointer);
        let hotkeys_config_changed =
            previous_config.is_none_or(|config| config.hotkeys != self.cfg.hotkeys);
        let radial_config_changed =
            previous_config.is_none_or(|config| config.radial != self.cfg.radial);
        let gesture_config_changed =
            previous_config.is_none_or(|config| config.gesture != self.cfg.gesture);
        let wheel_edge_config_changed = previous_config.is_none_or(|config| {
            config.wheel_edge != self.cfg.wheel_edge || config.displays != self.cfg.displays
        });
        let hot_corner_config_changed = previous_config.is_none_or(|config| {
            config.hot_corner != self.cfg.hot_corner || config.displays != self.cfg.displays
        });
        let window_config_changed = previous_config.is_none_or(|config| {
            config.window_enhance != self.cfg.window_enhance || config.displays != self.cfg.displays
        });
        let live_echo_config_changed = previous_config.is_none_or(|config| {
            config.live_echo != self.cfg.live_echo
                || config.demo_shortcuts != self.cfg.demo_shortcuts
                || privacy_changed
                || (self.cfg.recording_privacy.is_some()
                    && config.clipboard.excluded_apps != self.cfg.clipboard.excluded_apps)
        });
        let drag_config_changed =
            previous_config.is_none_or(|config| config.drag_tools != self.cfg.drag_tools);
        let pet_config_changed = previous_config.is_none_or(|config| {
            config.pet != self.cfg.pet
                || config.pet_library != self.cfg.pet_library
                || config.modules[&ModuleId::BongoCat] != self.cfg.modules[&ModuleId::BongoCat]
                || config.installed(ModuleId::BongoCat) != self.cfg.installed(ModuleId::BongoCat)
                || config.fullscreen_pause.hide_bongocat != self.cfg.fullscreen_pause.hide_bongocat
        });
        let fullscreen_config_changed = previous_config
            .is_none_or(|config| config.fullscreen_pause != self.cfg.fullscreen_pause);
        let module_sync_changed = full
            || module_policy_changed
            || app_policy_changed
            || pause_changed
            || pointer_config_changed
            || live_echo_config_changed;
        let radial_shortcuts_force = full || pause_changed || radial_config_changed;
        let keyboard_shortcuts_force = full || pause_changed || hotkeys_config_changed;
        let shortcuts_changed = radial_shortcuts_force
            || keyboard_shortcuts_force
            || module_policy_changed
            || app_policy_changed;
        let radial_changed = full
            || privacy_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::ClipboardTools)
            || radial_config_changed
            || theme_changed
            || app_policy_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::RadialMenu)
            || pause_changed;
        let gesture_changed = full
            || privacy_changed
            || gesture_config_changed
            || theme_changed
            || app_policy_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::MouseGesture)
            || interactive_pause_changed;
        let pointer_changed = full
            || pointer_config_changed
            || theme_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::PointerLocator)
            || interactive_pause_changed;
        let wheel_edge_changed = full
            || wheel_edge_config_changed
            || theme_changed
            || app_policy_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::WheelEdge)
            || interactive_pause_changed;
        let hot_corner_changed = full
            || hot_corner_config_changed
            || theme_changed
            || app_policy_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::HotCorner)
            || interactive_pause_changed;
        let window_changed = full
            || window_config_changed
            || theme_changed
            || app_policy_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::WindowEnhance)
            || interactive_pause_changed;
        let live_echo_changed = full
            || app_policy_changed
            || live_echo_config_changed
            || theme_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::LiveEcho)
            || interactive_pause_changed;
        let drag_tools_changed = full
            || privacy_changed
            || drag_config_changed
            || theme_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::SuperDrag)
            || module_listener_changed(previous_config, &self.cfg, ModuleId::SelectionBar)
            || interactive_pause_changed;
        let pet_changed =
            full || privacy_changed || pet_config_changed || theme_changed || pause_changed;
        let volume_changed = full
            || previous_config
                .is_none_or(|config| config.wheel_edge.volume != self.cfg.wheel_edge.volume)
            || theme_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::WheelEdge)
            || interactive_pause_changed;
        let fullscreen_monitor_changed = full
            || fullscreen_config_changed
            || foreground_monitor_changed(previous_config, &self.cfg);

        if full || pause_changed || fullscreen_config_changed {
            self.pause.sync_input_rule(&self.cfg.fullscreen_pause);
        }
        if volume_changed {
            if self.pause.interactive_paused()
                || !self.cfg.wheel_edge.volume.preview_sound
                || self
                    .modules
                    .get(&ModuleId::WheelEdge)
                    .is_some_and(|module| module.running)
                    && !self.cfg.needs_listener(ModuleId::WheelEdge)
            {
                actions::volume::reset(self.hwnd);
            } else {
                actions::volume::hide_overlay(self.hwnd);
            }
        }
        if full
            || window_changed
            || previous_config.is_some_and(|config| config.extensions != self.cfg.extensions)
        {
            self.picker = None;
        }
        if radial_changed {
            self.radial.close()?;
            mouse_hook::set_radial_visible(false);
        }
        if gesture_changed {
            self.gesture.cancel();
        }
        if drag_tools_changed {
            crate::drag_tools::cancel();
        }
        if window_changed {
            enhance::window_enhance::cancel();
        }
        if pointer_changed || app_policy_changed || module_policy_changed {
            self.pointer.invalidate_policy();
        }
        if pointer_changed {
            self.pointer.interrupt();
        }
        if fullscreen_monitor_changed {
            self.fullscreen_monitor.sync(
                self.hwnd,
                self.cfg.fullscreen_pause.enabled,
                self.pause.watches_process() || foreground_monitor_needed(&self.cfg),
            )?;
        }
        if shortcuts_changed {
            self.sync_shortcuts_parts(
                radial_shortcuts_force || keyboard_shortcuts_force,
                radial_shortcuts_force,
                keyboard_shortcuts_force,
            )?;
        }
        if gesture_changed {
            self.gesture.sync_config(&self.cfg);
        }
        let interactive_paused = self.pause.interactive_paused();
        if module_sync_changed {
            for id in ModuleId::builtins() {
                use crate::diagnostics::{Event, record};
                if matches!(id, ModuleId::Hotkeys | ModuleId::RadialMenu) {
                    continue;
                }
                let running = self.modules.get(&id).is_some_and(|m| m.running);
                let mut enabled = self.cfg.needs_listener(id);
                // 剪贴板仅在手动暂停时停用；全屏暂停和桌面练习绝不清空用户的剪贴板历史。
                let suspended = if id == ModuleId::ClipboardTools {
                    self.pause.clipboard_paused()
                } else {
                    interactive_paused
                };
                if id == ModuleId::PointerLocator {
                    enabled &= self.cfg.pointer.fast_move_enabled || self.cfg.pointer.shake_enabled;
                }
                if id == ModuleId::LiveEcho {
                    let echo = &self.cfg.live_echo;
                    enabled &= echo.keyboard || echo.mouse || echo.actions;
                }
                let result = self
                    .modules
                    .entry(id)
                    .or_default()
                    .sync(enabled, suspended, |on| match id {
                        ModuleId::PointerLocator => self.pointer.enable(on),
                        ModuleId::MouseGesture => self.gesture.enable(on),
                        ModuleId::HotCorner => self.hot_corner.enable(on),
                        ModuleId::ClipboardTools
                            if !on
                                && self.cfg.recording_privacy.is_some()
                                && self.cfg.installed(id) =>
                        {
                            self.clipboard.suspend()
                        }
                        ModuleId::ClipboardTools => self.clipboard.enable(on),
                        _ => Ok(()),
                    });
                if let Err(error) = result {
                    record(Event::ModuleFailed(id));
                    return Err(error);
                } else if running != self.modules[&id].running {
                    record(if running {
                        Event::ModuleStopped(id)
                    } else {
                        Event::ModuleStarted(id)
                    });
                }
            }
        }
        if !self.cfg.installed(ModuleId::ClipboardTools) {
            self.clipboard.clear();
        }
        if radial_changed && self.modules[&ModuleId::RadialMenu].running {
            self.radial.warm(&self.cfg)?;
        }
        if wheel_edge_changed {
            enhance::wheel_edge::sync(self.modules[&ModuleId::WheelEdge].running, &self.cfg);
        }
        if hot_corner_changed {
            self.hot_corner.reset_display();
        }
        if window_changed {
            enhance::window_enhance::sync(
                self.modules[&ModuleId::WindowEnhance].running,
                &self.cfg,
            );
        }
        if full
            || previous_config
                .is_none_or(|config| config.clipboard.max_items != self.cfg.clipboard.max_items)
        {
            self.clipboard.trim_to(self.cfg.clipboard.max_items);
        }
        if drag_tools_changed {
            self.drag_tools.sync(&self.cfg, interactive_paused)?;
        }

        let side_keys = if full
            || hotkeys_config_changed
            || app_policy_changed
            || pause_changed
            || module_listener_changed(previous_config, &self.cfg, ModuleId::Hotkeys)
        {
            hotkeys::side::sync(self.hwnd, !interactive_paused, &self.cfg)
        } else {
            hotkeys::side::needed()
        };
        let need_mouse_hook = !interactive_paused
            && (self.modules[&ModuleId::MouseGesture].running
                || side_keys
                || self.modules[&ModuleId::WheelEdge].running
                || self.modules[&ModuleId::WindowEnhance].running
                || self.modules[&ModuleId::SuperDrag].running
                || self.modules[&ModuleId::SelectionBar].running
                || self.modules[&ModuleId::HotCorner].running
                || (self.modules[&ModuleId::LiveEcho].running
                    && self.cfg.live_echo.mouse
                    && self.cfg.recording_privacy.is_none()));
        self.mouse_hook.sync(need_mouse_hook)?;
        mouse_hook::set_active(
            mouse_hook::DRAG_ACTIVE,
            !interactive_paused && crate::drag_tools::mouse_move_needed(),
        );
        mouse_hook::set_active(
            mouse_hook::WHEEL_ACTIVE,
            !interactive_paused
                && (self.modules[&ModuleId::WheelEdge].running
                    || self.modules[&ModuleId::WindowEnhance].running),
        );
        mouse_hook::set_active(
            mouse_hook::HOT_CORNER_ACTIVE,
            !interactive_paused && self.modules[&ModuleId::HotCorner].running,
        );
        if live_echo_changed {
            self.presentation
                .sync(&self.cfg, self.modules[&ModuleId::LiveEcho].running)?;
        }
        if pet_changed || fullscreen_config_changed {
            self.sync_pet()?;
        }
        if fullscreen_monitor_changed || pause_changed {
            self.sync_fullscreen_timer();
        }
        if pause_changed {
            self.sync_temporary_timer()?;
            self.tray.update_tooltip(self.pause.tray_pause_label());
        }
        Ok(())
    }
    fn configure(&mut self, mut new: Config, persist: bool) -> Result<()> {
        ensure!(
            !persist || self.preview.is_none(),
            "请先保存或取消设置中心预览"
        );
        if persist && self.pet_timer && new.pet == self.cfg.pet {
            self.collect_placement()?;
            new.pet.clone_from(&self.cfg.pet);
        }
        self.apply(new, persist)?;
        self.preview = None;
        Ok(())
    }
    fn persist(&mut self, previous: Option<&Config>) -> Result<()> {
        let expected = self
            .preview
            .as_ref()
            .map(|(_, saved)| saved)
            .or(previous)
            .unwrap_or(&self.cfg);
        if expected != &self.cfg {
            config::save_checked(&self.path, expected, &self.cfg)?;
            self.config_revision = self.config_revision.wrapping_add(1);
        }
        Ok(())
    }
    fn apply(&mut self, new: Config, persist: bool) -> Result<()> {
        config::validate(&new)?;
        if self.cfg == new && (persist || self.preview.is_some()) {
            if persist {
                self.persist(None)?;
            }
            return Ok(());
        }
        if (self.cfg.pet != new.pet || self.cfg.pet_library != new.pet_library)
            && (Config {
                pet: new.pet.clone(),
                pet_library: new.pet_library.clone(),
                ..self.cfg.clone()
            }) == new
        {
            let previous = std::mem::replace(&mut self.cfg, new);
            let result = self.sync_pet().and_then(|()| {
                if persist {
                    self.persist(Some(&previous))
                } else {
                    Ok(())
                }
            });
            if let Err(error) = result {
                self.cfg = previous;
                self.sync_pet()?;
                return Err(error);
            }
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.cfg, new);
        let previous_pause = self.pause;
        let result = (|| -> Result<()> {
            if previous.radial.hotkey != self.cfg.radial.hotkey {
                self.modules
                    .get_mut(&ModuleId::RadialMenu)
                    .unwrap()
                    .sync(false, false, |_| self.radial.disable())?;
            }
            if previous.fullscreen_pause != self.cfg.fullscreen_pause {
                let (fg_raw, is_fs) = self.current_fullscreen_window();
                self.pause.update_fullscreen(
                    self.cfg.fullscreen_pause.enabled,
                    self.cfg.fullscreen_pause.auto_resume,
                    fg_raw,
                    is_fs,
                );
            }
            self.sync_config_change(&previous, previous_pause)?;
            if previous.theme != self.cfg.theme {
                self.tray.update_icon(&self.cfg);
            }
            if persist {
                self.persist(Some(&previous))?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            if previous.radial.hotkey != self.cfg.radial.hotkey {
                self.modules
                    .entry(ModuleId::RadialMenu)
                    .or_default()
                    .sync(false, false, |_| self.radial.disable())?;
            }
            self.cfg = previous;
            self.pause = previous_pause;
            self.sync()?;
            self.tray.update_icon(&self.cfg);
            return Err(e);
        }
        if previous.extensions != self.cfg.extensions
            || ModuleId::builtins().any(|id| {
                (previous.modules[&id] && !self.cfg.modules[&id])
                    || (previous.installed(id) && !self.cfg.installed(id))
                    || (previous.needs_listener(id) && !self.cfg.needs_listener(id))
            })
        {
            self.cancel_pending();
        }
        Ok(())
    }
    fn toggle(&mut self, id: ModuleId) -> Result<()> {
        let mut cfg = self.cfg.clone();
        cfg.require_installed(id)?;
        cfg.set_enabled(id, !cfg.modules[&id])?;
        self.configure(cfg, true)
    }
    fn toggle_pause(&mut self, fullscreen: Option<isize>) -> Result<()> {
        let mut next = self.pause;
        next.toggle_manual(fullscreen);
        self.change_pause(next)
    }

    fn change_pause(&mut self, next: PauseState) -> Result<()> {
        if next == self.pause {
            return Ok(());
        }
        self.collect_placement()?;
        self.cancel_interactions();
        let before = std::mem::replace(&mut self.pause, next);
        self.sync_pause_change(before)?;
        if self.pause.interactive_paused() {
            self.cancel_pending();
        }
        Ok(())
    }

    fn sync_pause_change(&mut self, before: PauseState) -> Result<()> {
        let result = if before.interactive_paused() != self.pause.interactive_paused()
            || before.clipboard_paused() != self.pause.clipboard_paused()
        {
            self.sync()
        } else {
            self.sync_pause_reasons(before)
        };
        if let Err(error) = result {
            self.pause = before;
            self.sync()
                .with_context(|| format!("切换暂停状态失败（{error:#}），恢复原状态也失败"))?;
            return Err(error);
        }
        Ok(())
    }

    fn sync_pause_reasons(&mut self, before: PauseState) -> Result<()> {
        self.pause.sync_input_rule(&self.cfg.fullscreen_pause);
        if before.watches_process() != self.pause.watches_process() {
            self.fullscreen_monitor.sync(
                self.hwnd,
                self.cfg.fullscreen_pause.enabled,
                self.pause.watches_process() || foreground_monitor_needed(&self.cfg),
            )?;
        }
        self.sync_pet()?;
        self.sync_fullscreen_timer();
        self.sync_temporary_timer()?;
        self.tray.update_tooltip(self.pause.tray_pause_label());
        if !self.pause.interactive_paused() && self.cfg.has_scoped_shortcuts() {
            self.sync_shortcuts(false)?;
        }
        Ok(())
    }

    fn internal(&mut self, command: Internal) -> Result<()> {
        match command {
            Internal::OpenConfigFile => {
                actions::launcher::shell(&self.path.to_string_lossy(), "", "", false)
            }
            Internal::ReloadConfig => {
                self.configure(config::load(&self.path)?, false)?;
                self.config_revision = self.config_revision.wrapping_add(1);
                Ok(())
            }
            Internal::TogglePointerStyle => {
                self.cfg.require_installed(ModuleId::PointerLocator)?;
                let mut c = self.cfg.clone();
                c.pointer.style = match c.pointer.style {
                    Style::MagnifyCursor => Style::HaloRing,
                    Style::HaloRing => Style::MagnifyWithHalo,
                    Style::MagnifyWithHalo => Style::Spotlight,
                    Style::Spotlight => Style::MagnifyCursor,
                };
                self.configure(c, true)
            }
            Internal::OpenSettings => self.settings(),
            Internal::ExcludeCurrentApp => {
                self.cfg.require_installed(ModuleId::MouseGesture)?;
                let process = InvocationContext::capture()?.process_name;
                ensure!(!process.is_empty(), "无法识别当前应用进程");
                if !self
                    .cfg
                    .gesture
                    .excluded_apps
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&process))
                {
                    let mut cfg = self.cfg.clone();
                    cfg.gesture.excluded_apps.push(process.clone());
                    self.configure(cfg, true)?;
                }
                self.report(&format!("已排除 {process} 的鼠标手势"));
                Ok(())
            }
            Internal::PauseAll => {
                let (window, fullscreen) = self.current_fullscreen_window();
                self.toggle_pause(fullscreen.then_some(window))
            }
            Internal::Exit => self.request_exit(),
        }
    }
    fn execute(
        &mut self,
        ctx: InvocationContext,
        mut queue: VecDeque<Action>,
        source: Source,
    ) -> Result<()> {
        let is_pause_command =
            queue.len() == 1 && hotkeys::is_pause_command(queue.make_contiguous());
        ensure!(
            self.pending.is_none() || is_pause_command,
            "上一动作序列仍在等待"
        );
        ensure!(
            (!self.pause.interactive_paused() && self.pause.practice_owner.is_none())
                || (is_pause_command && self.pause.practice_owner.is_none()),
            "动作执行已暂停"
        );
        while let Some(action) = queue.pop_front() {
            match action {
                Action::Sequence { steps } => {
                    for a in steps.into_iter().rev() {
                        queue.push_front(a);
                    }
                    continue;
                }
                Action::Delay { ms } if ms > 0 => {
                    ensure!(ms <= i32::MAX as u64, "Delay 超出系统定时器范围");
                    ensure!(
                        unsafe { SetTimer(Some(self.hwnd), DELAY, ms as u32, None) } != 0,
                        "动作定时器"
                    );
                    self.pending = Some((ctx, queue, source));
                    return Ok(());
                }
                Action::Delay { .. } => continue,
                _ => (),
            }
            let result = match action {
                Action::ToggleModule { module } => self.toggle(module).map(|()| None),
                Action::Internal { command } => self.internal(command).map(|()| None),
                _ => actions::execute(self.hwnd, &ctx, &action, &self.cfg),
            };
            let has_volume_hud = result.is_ok()
                && actions::volume_op(&action).is_some()
                && self.cfg.wheel_edge.volume.effective_osd_mode() != VolumeOsdMode::Off;
            if self.presentation.active() && !has_volume_hud {
                let op = Operation::from_action(&action, result.as_ref().ok().copied().flatten());
                let outcome = if result.is_ok() {
                    Outcome::Succeeded
                } else {
                    Outcome::Failed
                };
                if let Err(error) = self
                    .presentation
                    .emit(&self.cfg, &ctx, &source, op, outcome)
                {
                    self.report(&format!("键鼠回显失败：{error:#}"));
                }
            }
            result?;
            if self.pause.interactive_paused()
                || matches!(
                    action,
                    Action::Internal {
                        command: Internal::Exit
                    }
                )
            {
                break;
            }
        }
        Ok(())
    }
    fn open(&mut self, ctx: InvocationContext, preview: bool) -> Result<()> {
        self.cfg.require_installed(ModuleId::RadialMenu)?;
        ensure!(self.pause.practice_owner.is_none(), "请先退出桌面练习");
        if !preview {
            self.refresh_fullscreen()?;
        }
        ensure!(!self.pause.interactive_paused(), "请先恢复全部模块");
        if self.radial.visible() {
            return self.radial.close();
        }
        if !preview
            && (!self.modules[&ModuleId::RadialMenu].running
                || !self
                    .cfg
                    .enabled_for(ModuleId::RadialMenu, &ctx.process_name))
        {
            return Ok(());
        }
        self.pointer.interrupt();
        self.gesture.cancel();
        hotkeys::side::cancel();
        crate::drag_tools::cancel();
        enhance::window_enhance::cancel();
        self.radial.set_clipboard_context(
            self.clipboard.snapshot(&self.cfg),
            self.clipboard.listening(),
        );
        self.radial.open(
            ctx,
            &self.cfg,
            preview,
            self.modules[&ModuleId::PointerLocator].running,
            None,
        )
    }
    fn menu(&mut self) -> Result<()> {
        use tray::Command;
        let mut ctx = InvocationContext::capture()?;
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(ctx.target_hwnd, Some(&mut pid)) };
        self.radial.close()?;
        mouse_hook::set_radial_visible(false);
        self.gesture.cancel();
        crate::drag_tools::cancel();
        enhance::window_enhance::cancel();
        self.pointer.interrupt();
        let suspended = self.pause.is_paused();
        let (window, fullscreen) = self.current_fullscreen_window();
        match self.tray.menu(&self.cfg, suspended)? {
            Some(Command::Settings) => self.settings(),
            Some(Command::OpenConfig) => self.internal(Internal::OpenConfigFile),
            Some(Command::ReloadConfig) => self.internal(Internal::ReloadConfig),
            Some(Command::Pause) => self.toggle_pause(fullscreen.then_some(window)),
            Some(Command::Exit) => self.internal(Internal::Exit),
            Some(Command::Pin(TrayPin::ToggleModule { module })) => self.toggle(module),
            Some(Command::Pin(TrayPin::OpenRadial)) => {
                ctx.open_cursor_pos = context::cursor_pos()?;
                if !ctx.target_hwnd.is_invalid() && !context::shell_window(ctx.target_hwnd) {
                    actions::launcher::activate(ctx.target_hwnd)?;
                }
                self.open(ctx, true)
            }
            Some(Command::Extensions) => {
                if let Some((picker, ..)) = &self.picker
                    && picker.is_window(ctx.target_hwnd)
                {
                    picker.focus();
                    return Ok(());
                }
                ensure!(pid != 0, "找不到当前窗口，请切换到目标应用后再打开扩展");
                self.picker = None;
                self.picker = Some((
                    tray::ExtensionPicker::open(self.hwnd, &self.cfg)?,
                    ctx,
                    pid,
                    Source::Extension,
                ));
                Ok(())
            }
            None => Ok(()),
        }
    }

    fn finish_picker(&mut self) -> Result<()> {
        let Some(result) = self
            .picker
            .as_ref()
            .and_then(|(picker, ..)| picker.take_result())
        else {
            return Ok(());
        };
        let (_, ctx, pid, source) = self.picker.take().expect("面板已经返回选择");
        let Some(selection) = result? else {
            return Ok(());
        };
        let tray::Selection::Extension(index) = selection;
        let Some(extension) = self.cfg.extensions.get(index).filter(|item| item.enabled) else {
            anyhow::bail!("扩展已变化，请重新选择");
        };
        let actions = extension.actions.clone();
        ensure!(self.pending.is_none(), "上一动作序列仍在等待");
        let mut current = 0;
        unsafe { GetWindowThreadProcessId(ctx.target_hwnd, Some(&mut current)) };
        ensure!(current == pid, "原目标窗口已关闭，请重新选择指令");
        if !context::shell_window(ctx.target_hwnd) {
            actions::launcher::activate(ctx.target_hwnd)?;
        }
        self.execute(ctx, actions.into(), source)
    }
    fn raw(&mut self, msg: &MSG, now: u64) -> Result<()> {
        let Some((flags, delta)) = pointer::buttons(msg.lParam) else {
            return Ok(());
        };
        if self.radial.visible() {
            let pt = context::cursor_pos()?;
            self.radial.motion(pt);
            if flags & 0x400 != 0 {
                self.radial.wheel(delta, msg.time, true, &self.cfg)?;
            }
            if flags & 0x05 != 0 && unsafe { WindowFromPoint(pt) } != self.radial.window.0 {
                self.radial.close()?;
            }
        } else if self.modules[&ModuleId::PointerLocator].running {
            self.pointer.input(flags, now, &self.cfg)?;
        }
        Ok(())
    }
    fn route(&mut self, msg: &MSG) -> Result<()> {
        let now = self.clock.elapsed().as_millis() as u64;
        let w = msg.wParam.0;
        let mut choice: Choice = None;
        if msg.hwnd == self.radial.window.0 {
            match msg.message {
                WM_LBUTTONDOWN => choice = self.radial.click(msg.pt, &self.cfg)?,
                WM_RBUTTONDOWN => self.radial.back_or_close(&self.cfg)?,
                WM_MOUSEWHEEL => self
                    .radial
                    .wheel((w >> 16) as i16, msg.time, false, &self.cfg)?,
                _ => {}
            }
        } else if msg.hwnd == self.hwnd {
            match msg.message {
                WM_INPUT => self.raw(msg, now)?,
                DISPLAY_CHANGED => {
                    context::invalidate_display();
                    self.hot_corner.reset_display();
                    enhance::wheel_edge::sync(
                        self.modules[&ModuleId::WheelEdge].running,
                        &self.cfg,
                    );
                    enhance::window_enhance::sync(
                        self.modules[&ModuleId::WindowEnhance].running,
                        &self.cfg,
                    );
                    self.refresh_fullscreen()?;
                }
                FULLSCREEN_CHECK => {
                    FULLSCREEN_QUEUED.set(false);
                    self.refresh_fullscreen()?;
                    self.radial.raise_topmost()?;
                    self.drag_tools.raise_topmost()?;
                }
                WM_TIMER if w == FULLSCREEN_TIMER => {
                    self.refresh_fullscreen()?;
                }
                WM_TIMER if w == TEMPORARY_TIMER => self.refresh_foreground(true)?,
                WM_TIMER if w == PET_TIMER => self.collect_placement()?,
                #[cfg(feature = "settings-ui")]
                WM_TIMER if w == UPDATE_TIMER => crate::update::background_check(),
                WM_TIMER if w == SETTINGS_SHUTDOWN_TIMER => {
                    self.poll_settings_child_or_wait();
                    if self.settings_shutdown {
                        self.request_settings_close()?;
                    }
                }
                hotkeys::side::EVENT | WM_TIMER
                    if msg.message == hotkeys::side::EVENT || w == hotkeys::side::TIMER =>
                {
                    for (ctx, actions) in hotkeys::side::drain(&self.cfg)? {
                        self.execute(ctx, actions.into(), Source::Hotkey)?;
                    }
                }
                WM_HOTKEY if self.pause.practice_owner.is_none() && w == radial::ID as usize => {
                    self.refresh_fullscreen()?;
                    if !self.pause.interactive_paused() {
                        let was_visible = self.radial.visible();
                        self.open(InvocationContext::capture()?, false)?;
                        if self.cfg.live_echo.actions && (was_visible || self.radial.visible()) {
                            self.claim_hotkey(msg.lParam);
                        }
                    }
                }
                WM_HOTKEY
                    if self.pause.practice_owner.is_none() && w >= hotkeys::BASE_ID as usize =>
                {
                    self.refresh_fullscreen()?;
                    if let Some((ctx, list)) = self.hotkeys.handle(w as i32, &self.cfg) {
                        let pause_hotkey = hotkeys::is_pause_command(&list);
                        if pause_hotkey || !self.pause.interactive_paused() {
                            if self.pending.is_none()
                                && (self.cfg.live_echo.actions
                                    || has_volume_feedback(&list, &self.cfg))
                            {
                                self.claim_hotkey(msg.lParam);
                            }
                            self.execute(ctx, VecDeque::from(list), Source::Hotkey)?;
                        }
                    }
                }
                radial::KEY => choice = self.radial.key(w, &self.cfg)?,
                gesture::EVENT => {
                    let pointer = &mut self.pointer;
                    let fired = self.gesture.drain(&self.cfg, now, || pointer.interrupt())?;
                    for (ctx, list, source) in fired {
                        self.execute(ctx, VecDeque::from(list), source)?;
                    }
                }
                enhance::WHEEL_EDGE_EVENT => {
                    for (ctx, list) in enhance::wheel_edge::drain(&self.cfg)? {
                        self.execute(ctx, VecDeque::from(list), Source::WheelEdge)?;
                    }
                }
                enhance::WINDOW_ENHANCE_EVENT => enhance::window_enhance::drain()?,
                WM_TIMER if w == enhance::window_enhance::SNAP_TIMER => {
                    enhance::window_enhance::tick()?
                }
                enhance::HOT_CORNER_MOVE => {
                    if let Some(point) = enhance::hot_corner::take_mouse_move()
                        && let Some((ctx, list)) =
                            self.hot_corner
                                .moved(point, now, &self.cfg, self.radial.visible())?
                    {
                        self.execute(ctx, VecDeque::from(list), Source::HotCorner)?;
                    }
                }
                crate::drag_tools::EVENT => self.drag_tools.dispatch(&self.cfg)?,
                WM_TIMER if w == crate::drag_tools::TIMER => self.drag_tools.tick(&self.cfg)?,
                WM_CLIPBOARDUPDATE if !self.pause.temporary_active() => {
                    self.clipboard.on_update(&self.cfg);
                }
                WM_TIMER if w == gesture::TIMER => self.gesture.timeout(&self.cfg),
                WM_TIMER if w == actions::volume::TIMER => actions::volume::tick(self.hwnd)?,
                WM_TIMER if w == presentation::TIMER => self.presentation.tick(&self.cfg)?,
                presentation::UPDATE => self.presentation.update(&self.cfg)?,
                WM_TIMER if w == enhance::HOT_CORNER_TIMER => {
                    if let Some((ctx, list)) =
                        self.hot_corner
                            .tick(now, &self.cfg, self.radial.visible())?
                    {
                        self.execute(ctx, VecDeque::from(list), Source::HotCorner)?;
                    }
                }
                radial::FRAME => choice = self.radial.frame(&self.cfg)?,
                WM_TIMER if w == pointer::TIMER => self.pointer.frame(now, &self.cfg)?,
                WM_TIMER if w == DELAY => {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), DELAY);
                    }
                    if let Some((ctx, queue, source)) = self.pending.take() {
                        self.execute(ctx, queue, source)?;
                    }
                }
                NOTIFY if matches!(msg.lParam.0 as u32, WM_RBUTTONUP | WM_CONTEXTMENU) => {
                    self.menu()?
                }
                NOTIFY if msg.lParam.0 as u32 == WM_LBUTTONDBLCLK => self.settings()?,
                TASKBAR => self.tray.add()?,
                SHUTDOWN => self.internal(Internal::Exit)?,
                _ => {}
            }
        }
        if let Some((ctx, action)) = choice {
            self.execute(ctx, VecDeque::from([action]), Source::Radial)?;
        }
        mouse_hook::set_radial_visible(self.radial.visible());
        Ok(())
    }
    fn settings(&mut self) -> Result<()> {
        self.open_settings(None)
    }

    fn report_settings_issue(&mut self, message: String) {
        if !self.settings_shutdown_reported {
            self.report(&message);
            self.settings_shutdown_reported = true;
        }
    }

    fn poll_settings_child_or_wait(&mut self) -> SettingsExitAction {
        let (action, issue) = settings_poll_or_wait(
            self.poll_settings_child(),
            &mut self.settings_shutdown_reported,
        );
        if let Some(message) = issue {
            self.report(&message);
        }
        action
    }

    fn discover_settings_window(&mut self) -> Result<Option<HWND>> {
        self.settings_window = None;
        let Some((hwnd, pid)) = find_settings_window(&self.path)? else {
            return Ok(None);
        };
        if self.settings_pid != Some(pid) {
            let handle = match unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    false,
                    pid,
                )
            } {
                Ok(handle) => handle,
                Err(_) if context::window_pid(hwnd) != pid => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            if let Some(previous) = self.settings_process.replace(handle) {
                unsafe {
                    let _ = CloseHandle(previous);
                }
            }
        }
        self.settings_window = Some(hwnd);
        self.settings_pid = Some(pid);
        Ok(Some(hwnd))
    }

    fn open_settings(&mut self, module: Option<ModuleId>) -> Result<()> {
        if let Err(error) = self.poll_settings_child() {
            self.report_settings_issue(format!("无法查询设置中心状态，核心保持运行：{error:#}"));
            return Ok(());
        }
        if let Some(hwnd) = self.discover_settings_window()? {
            self.settings_launch.forward(hwnd, module)?;
            unsafe {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
            return Ok(());
        }
        let SettingsLaunchAction::Spawn(module) =
            self.settings_launch
                .request(self.settings_child.is_some(), false, module)
        else {
            return Ok(());
        };
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command.arg("--settings").arg("--config").arg(&self.path);
        if let Some(id) = module {
            command.arg("--settings-module").arg(format!("{id:?}"));
        }
        let child = command.spawn()?;
        self.settings_child = Some(child);
        self.settings_shutdown = false;
        self.settings_close_posted = false;
        self.settings_shutdown_reported = false;
        Ok(())
    }
    fn poll_settings_child(&mut self) -> Result<SettingsExitAction> {
        let status = if let Some(child) = self.settings_child.as_mut() {
            child.try_wait()?.map(|status| Some(status.success()))
        } else if let Some(handle) = self.settings_process {
            match unsafe { WaitForSingleObject(handle, 0) } {
                WAIT_TIMEOUT => Some(None),
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    unsafe {
                        GetExitCodeProcess(handle, &mut code)?;
                    }
                    Some(Some(code == 0))
                }
                _ => return Err(anyhow::anyhow!("查询设置中心进程状态失败")),
            }
        } else {
            return Ok(SettingsExitAction::Wait);
        };
        let Some(status) = status else {
            return Ok(SettingsExitAction::Wait);
        };
        if status.is_none() {
            return Ok(SettingsExitAction::Wait);
        }
        let window_closed = self
            .settings_window
            .is_none_or(|hwnd| Some(context::window_pid(hwnd)) != self.settings_pid);
        if window_closed
            && self
                .settings_child
                .as_ref()
                .is_none_or(|child| Some(child.id()) == self.settings_pid)
            && let Some(handle) = self.settings_process.take()
        {
            self.settings_pid = None;
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
        self.settings_child = None;
        if window_closed {
            self.settings_window = None;
            self.settings_close_posted = false;
            self.settings_launch.pending_module = None;
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SETTINGS_SHUTDOWN_TIMER);
        }
        let action = settings_exit_action(self.settings_shutdown, false, status, window_closed);
        match action {
            SettingsExitAction::QuitCore => {
                self.settings_shutdown = false;
                unsafe {
                    PostQuitMessage(0);
                }
            }
            SettingsExitAction::KeepCoreRunning => {
                self.settings_shutdown = false;
                let code = if status == Some(false) {
                    "非零或未知".to_owned()
                } else {
                    "未知".to_owned()
                };
                self.report(&format!("设置中心异常退出（退出码 {code}），核心保持运行"));
            }
            SettingsExitAction::Wait => {}
        }
        Ok(action)
    }
    fn request_settings_close(&mut self) -> Result<()> {
        #[cfg(test)]
        SETTINGS_EXIT_REQUESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if self.settings_close_posted {
            return Ok(());
        }
        if self.settings_window.is_none() {
            let _ = self.discover_settings_window()?;
        }
        let hwnd = self.settings_window;
        let Some(hwnd) = hwnd else {
            self.report_settings_issue("设置中心窗口尚未就绪，核心保持运行并等待关闭".into());
            return Ok(());
        };
        if let Err(error) = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) } {
            self.report_settings_issue(format!("无法请求设置中心关闭，核心保持运行：{error}"));
            return Ok(());
        }
        self.settings_close_posted = true;
        Ok(())
    }
    fn request_exit(&mut self) -> Result<()> {
        #[cfg(test)]
        SETTINGS_EXIT_REQUESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let found_settings = self.discover_settings_window()?;
        match self.poll_settings_child_or_wait() {
            SettingsExitAction::KeepCoreRunning | SettingsExitAction::QuitCore => return Ok(()),
            SettingsExitAction::Wait => {}
        }
        if found_settings.is_none()
            && self.settings_child.is_none()
            && self.settings_process.is_none()
        {
            unsafe { PostQuitMessage(0) };
            return Ok(());
        }
        if !self.settings_shutdown {
            self.settings_shutdown = true;
            self.settings_close_posted = false;
            self.settings_shutdown_reported = false;
        }
        self.request_settings_close()?;
        ensure!(
            unsafe { SetTimer(Some(self.hwnd), SETTINGS_SHUTDOWN_TIMER, 100, None) } != 0,
            "设置中心关闭轮询定时器启动失败"
        );
        Ok(())
    }
    fn drain_ipc(&mut self, calls: &std::sync::mpsc::Receiver<server::Call>) {
        while let Ok(call) = calls.try_recv() {
            let reply = self
                .request(call.owner, call.request)
                .unwrap_or_else(|error| Reply::Error(format!("{error:#}")));
            mouse_hook::set_radial_visible(self.radial.visible());
            let _ = call.reply.send(reply);
        }
    }
    fn request(&mut self, owner: u64, request: Request) -> Result<Reply> {
        use Request::*;
        let now = self.clock.elapsed().as_millis() as u64;
        if matches!(
            request,
            ApplyPreview(_)
                | SaveConfig(_)
                | SaveChanges { .. }
                | PetCommand(_)
                | CancelPreview
                | ReloadConfig
                | SetModule(..)
                | SetPractice(true)
        ) {
            ensure!(
                self.preview.as_ref().is_none_or(|(id, _)| *id == owner),
                "另一个连接正在预览"
            );
        }
        if self.pause.practice_owner.is_some() {
            ensure!(
                matches!(
                    request,
                    Ping | GetStatus
                        | GetConfig
                        | GetSavedConfig
                        | SetPractice(false)
                        | GetClipboardHistory
                        | CancelPreview
                ),
                "请先退出桌面练习"
            );
        }
        match request {
            Ping => (),
            ExitForUpdate(exe) => {
                ensure!(self.preview.is_none(), "请先退出配置预览");
                ensure!(
                    exe == std::env::current_exe()?,
                    "另一目录的常驻核心正在运行"
                );
            }
            GetStatus => {
                self.pet.refresh();
                return Ok(Reply::Status {
                    supports_pet: true,
                    supports_recording_privacy: true,
                    supports_window_layouts: true,
                    supports_layout_displays: true,
                    supports_changes: true,
                    config_revision: self.config_revision,
                    pet_error: self.pet.error.clone(),
                    version: env!("CARGO_PKG_VERSION").into(),
                    supports_custom_colors: true,
                    paused: self.pause.is_paused(),
                    manual_paused: self.pause.manual,
                    fullscreen_paused: self.pause.fullscreen,
                    temporary: Some(self.pause.temporary_status(Instant::now())),
                    preview_active: self.preview.is_some(),
                    config_path: self.path.display().to_string(),
                    module_switches: self
                        .preview
                        .as_ref()
                        .map_or(&self.cfg, |(_, saved)| saved)
                        .modules
                        .clone(),
                    running: self
                        .modules
                        .iter()
                        .filter_map(|(&id, m)| m.running.then_some(id))
                        .chain(self.pet.running.then_some(ModuleId::BongoCat))
                        .collect(),
                    hotkey_error: self.hotkey_error.clone(),
                    hotkey_conflicts: self.hotkeys.conflicts().to_vec(),
                });
            }
            GetConfig => return Ok(Reply::Config(Box::new(self.cfg.clone()))),
            GetSavedConfig => {
                self.collect_placement()?;
                return Ok(Reply::Config(Box::new(self.saved_config().clone())));
            }
            PreviewVolume(options) => {
                return actions::volume::preview_once(&options).map(Reply::VolumeOutput);
            }
            PetCommand(command) => {
                self.cfg.require_installed(ModuleId::BongoCat)?;
                ensure!(self.cfg.modules[&ModuleId::BongoCat], "请先开启桌宠");
                self.pet.command(command)?;
            }
            GetClipboardHistory => {
                self.cfg.require_installed(ModuleId::ClipboardTools)?;
                return Ok(Reply::ClipboardHistory(self.clipboard.items(&self.cfg)));
            }
            ClearClipboardHistory => {
                self.cfg.require_installed(ModuleId::ClipboardTools)?;
                ensure!(
                    self.cfg.recording_privacy.is_none(),
                    "录屏保护期间不能清空剪贴板历史"
                );
                self.radial.close()?;
                mouse_hook::set_radial_visible(false);
                self.clipboard.clear();
            }
            ApplyPreview(cfg) => {
                let baseline = self.preview.is_none().then(|| self.cfg.clone());
                self.apply(*cfg, false)?;
                if let Some(saved) = baseline {
                    self.preview = Some((owner, saved))
                }
            }
            CancelPreview => {
                if let Some((_, saved)) = &self.preview {
                    self.configure(saved.clone(), false)?
                }
            }
            SaveConfig(cfg) => {
                self.apply(*cfg, true)?;
                self.preview = None;
            }
            SaveChanges { base, edited } => {
                self.collect_placement()?;
                let mut next = config::merge_changes(&base, &edited, self.saved_config())?;
                if self.preview.is_some() && next.pet == self.cfg.pet {
                    self.pet.take_placement(&mut next.pet);
                }
                self.apply(next, true)?;
                self.preview = None;
                return Ok(Reply::Config(Box::new(self.cfg.clone())));
            }
            ReloadConfig => self.internal(Internal::ReloadConfig)?,
            RelocateConfig(new_path) => {
                ensure!(self.preview.is_none(), "请先保存或取消设置中心预览");
                let resolved = config::resolve(Some(new_path))?;
                let loaded = config::load(&resolved)?;
                let previous_path = std::mem::replace(&mut self.path, resolved.clone());
                config::storage::sync_active_for_config(&resolved);
                if let Err(err) = self.apply(loaded, false) {
                    self.path = previous_path;
                    config::storage::sync_active_for_config(&self.path);
                    return Err(err);
                }
                self.config_revision = self.config_revision.wrapping_add(1);
            }
            SetModule(id, enabled) => {
                let mut cfg = self.cfg.clone();
                cfg.set_enabled(id, enabled)?;
                if self.preview.is_some() {
                    self.apply(cfg, false)?
                } else {
                    self.configure(cfg, true)?
                }
            }
            SetPaused(paused) => {
                let (fg_raw, is_fs) = self.current_fullscreen_window();
                let mut next = self.pause;
                next.set_manual(paused, is_fs.then_some(fg_raw));
                self.change_pause(next)?;
            }
            TemporaryPause(request) => {
                let mut next = self.pause;
                let pid = context::window_pid(unsafe { GetForegroundWindow() });
                next.set_temporary(request, Instant::now(), pid)?;
                self.change_pause(next)?;
            }
            SetPractice(true) => {
                ensure!(self.pending.is_none(), "请等待当前动作完成");
                self.collect_placement()?;
                self.cancel_interactions();
                self.pause.set_practice(Some(owner));
                if let Err(err) = self.sync() {
                    self.pause.set_practice(None);
                    self.sync()?;
                    return Err(err);
                }
            }
            SetPractice(false) => {
                ensure!(
                    self.pause.practice_owner.is_none_or(|id| id == owner),
                    "其他窗口正在练习"
                );
                self.pause.set_practice(None);
                self.sync()?;
            }
            TriggerPointerPreview => {
                self.cfg.require_installed(ModuleId::PointerLocator)?;
                ensure!(!self.pause.interactive_paused(), "请先恢复全部模块");
                self.radial.close()?;
                self.pointer.preview(now, &self.cfg)?;
            }
            #[cfg(feature = "settings-ui")]
            TriggerEchoPreview => {
                ensure!(!self.pause.interactive_paused(), "请先恢复全部模块");
                self.presentation.preview(&self.cfg)?;
            }
            TriggerRadialPreview {
                profile_id,
                page_index,
            } => {
                self.cfg.require_installed(ModuleId::RadialMenu)?;
                ensure!(!self.pause.interactive_paused(), "请先恢复全部模块");
                self.radial.close()?;
                self.pointer.interrupt();
                self.radial.set_clipboard_context(
                    self.clipboard.snapshot(&self.cfg),
                    self.clipboard.listening(),
                );
                self.radial.open(
                    InvocationContext::capture()?,
                    &self.cfg,
                    true,
                    self.modules[&ModuleId::PointerLocator].running,
                    Some((profile_id.as_deref(), page_index)),
                )?;
            }
        }
        Ok(Reply::Ok)
    }
    fn pump(&mut self) -> Result<()> {
        // 启动时前台可能已经全屏（重启/开机自启），先完成一次判定再同步模块。
        let (fg_raw, is_fs) = self.current_fullscreen_window();
        self.pause.update_fullscreen(
            self.cfg.fullscreen_pause.enabled,
            self.cfg.fullscreen_pause.auto_resume,
            fg_raw,
            is_fs,
        );
        self.sync()?;
        let calls = server::start(&self.path, self.hwnd)?;
        crate::diagnostics::record(crate::diagnostics::Event::CoreStarted);
        #[cfg(feature = "settings-ui")]
        if !cfg!(test) && unsafe { SetTimer(Some(self.hwnd), UPDATE_TIMER, 15 * 60_000, None) } == 0
        {
            crate::diagnostics::record(crate::diagnostics::Event::UpdateFailed);
            self.report("无法启用定期更新检查，可在「关于」中手动检查");
        }
        #[cfg(all(feature = "settings-ui", not(test)))]
        if self.cfg.setup_pending {
            self.settings()?;
        }
        let mut msg = MSG::default();
        loop {
            self.poll_settings_child_or_wait();
            if !self.settings_shutdown
                && let Err(error) = self.settings_launch.deliver_pending(&self.path)
            {
                self.report_settings_issue(format!("无法转发设置中心模块请求：{error:#}"));
            }
            if IPC_PENDING.replace(HWND::default()) == self.hwnd {
                self.drain_ipc(&calls);
            }
            if let Some(deferred) = take_deferred_event() {
                msg = deferred;
            } else {
                // WM_TIMER clamps periods below 10 ms. Always drain queued Win32 messages first so
                // low-level keyboard/mouse hooks are never starved during animations.
                if let Some(ms) = self.radial.wait_ms() {
                    if unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                        if msg.message == WM_QUIT {
                            return Ok(());
                        }
                    } else if ms == 0 {
                        msg = MSG {
                            hwnd: self.hwnd,
                            message: radial::FRAME,
                            ..Default::default()
                        };
                    } else {
                        let ready = unsafe {
                            MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
                        };
                        if ready == WAIT_FAILED {
                            let err = windows::core::Error::from_thread();
                            let _ = self.radial.close();
                            mouse_hook::set_radial_visible(false);
                            self.report(&format!("消息等待异常，已自动恢复：{err}"));
                            continue;
                        }
                        if !unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                            continue;
                        }
                        if msg.message == WM_QUIT {
                            return Ok(());
                        }
                    }
                } else {
                    match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
                        -1 => {
                            let err = windows::core::Error::from_thread();
                            self.report(&format!("GetMessageW 异常：{err}"));
                            return Err(err.into());
                        }
                        0 => return Ok(()),
                        _ => {}
                    }
                }
            }
            if msg.message == server::WAKE && msg.hwnd == self.hwnd {
                IPC_PENDING.set(HWND::default());
                self.drain_ipc(&calls);
                continue;
            }
            let handled = self.drag_tools.search_message(&msg)
                || self
                    .picker
                    .as_ref()
                    .is_some_and(|(picker, ..)| picker.message(&msg));
            if !handled && let Err(e) = self.route(&msg) {
                self.pointer.interrupt();
                let _ = self.radial.close();
                mouse_hook::set_radial_visible(false);
                self.gesture.cancel();
                crate::drag_tools::cancel();
                enhance::window_enhance::cancel();
                self.report(&format!("{e:#}"));
            }
            if !handled && msg.message != radial::FRAME && !is_deferred_event(msg.message) {
                unsafe {
                    if self.picker.is_some() {
                        let _ = TranslateMessage(&msg);
                    }
                    DispatchMessageW(&msg);
                }
            }
            if let Err(error) = self.finish_picker() {
                self.report(&format!("{error:#}"));
            }
        }
    }
}
pub fn run(path: PathBuf, cfg: Config) -> Result<()> {
    register_class()?;
    let hwnd = window(WS_EX_TOOLWINDOW)?;
    let identity = core_identity(&path)?;
    unsafe { SetPropW(hwnd, &identity, Some(HANDLE(std::process::id() as _)))? };
    #[cfg(test)]
    CORE_WINDOWS.lock().unwrap().push((
        hwnd.0 as isize,
        unsafe { windows::Win32::System::Threading::GetCurrentThreadId() },
        crate::ipc::pipe_name(&path)?,
    ));
    enhance::wheel_edge::init(hwnd);
    enhance::window_enhance::init(hwnd);
    let tray = Tray::new(hwnd, &cfg)?;
    let mut app = App {
        hwnd,
        path,
        cfg,
        pause: PauseState::default(),
        fullscreen_timer: false,
        temporary_timer: false,
        pet: Default::default(),
        pet_timer: false,
        config_revision: u64::from(std::process::id()) << 32,
        fullscreen_monitor: FullscreenMonitor::default(),
        shortcut_scope: None,
        preview: None,
        hotkey_error: None,
        clock: Instant::now(),
        modules: BTreeMap::new(),
        pointer: Pointer::new(hwnd)?,
        radial: Radial::new(hwnd)?,
        tray,
        gesture: GestureEngine::with_hwnd(hwnd)?,
        hotkeys: Hotkeys::new(hwnd),
        presentation: Presentation::new(hwnd),
        drag_tools: crate::drag_tools::DragTools::new(hwnd),
        hot_corner: HotCornerEngine::new(hwnd),
        clipboard: ClipboardHistory::new(hwnd),
        mouse_hook: MouseHook::default(),
        picker: None,
        pending: None,
        settings_child: None,
        settings_window: None,
        settings_process: None,
        settings_pid: None,
        settings_launch: SettingsLaunchState::default(),
        settings_shutdown: false,
        settings_close_posted: false,
        settings_shutdown_reported: false,
    };
    let result = app.pump().and_then(|()| app.collect_placement());
    #[cfg(feature = "settings-ui")]
    if !cfg!(test) {
        unsafe {
            let _ = KillTimer(Some(hwnd), UPDATE_TIMER);
        }
    }
    if app.pet_timer {
        unsafe {
            let _ = KillTimer(Some(hwnd), PET_TIMER);
        }
    }
    if app.temporary_timer {
        unsafe {
            let _ = KillTimer(Some(hwnd), TEMPORARY_TIMER);
        }
        app.temporary_timer = false;
    }
    if app.fullscreen_timer {
        unsafe {
            let _ = KillTimer(Some(hwnd), FULLSCREEN_TIMER);
        }
        app.fullscreen_timer = false;
    }
    app.mouse_hook.disable();
    enhance::wheel_edge::sync(false, &app.cfg);
    app.hotkeys.disable();
    app.hot_corner.disable();
    app.clipboard.disable();
    app.gesture.disable();
    enhance::window_enhance::cancel();
    actions::volume::reset(hwnd);
    let _ = app.radial.disable();
    if app
        .modules
        .get(&ModuleId::PointerLocator)
        .is_some_and(|m| m.running)
    {
        let _ = app.pointer.enable(false);
    }
    drop(app);
    unsafe {
        DestroyWindow(hwnd)?;
    }
    result
}

#[test]
fn settings_exit_state_waits_for_child_and_keeps_core_on_failure() {
    assert_eq!(
        settings_exit_action(true, true, None, false),
        SettingsExitAction::Wait
    );
    assert_eq!(
        settings_exit_action(true, false, Some(true), false),
        SettingsExitAction::Wait
    );
    assert_eq!(
        settings_exit_action(true, false, Some(false), true),
        SettingsExitAction::KeepCoreRunning
    );
    assert_eq!(
        settings_exit_action(false, false, Some(false), true),
        SettingsExitAction::KeepCoreRunning
    );
    assert_eq!(
        settings_exit_action(false, false, Some(true), true),
        SettingsExitAction::Wait
    );
}

#[test]
fn settings_process_query_errors_keep_core_running_and_report_once() {
    let mut reported = false;
    let (action, message) = settings_poll_or_wait(
        Err(anyhow::anyhow!("injected process query failure")),
        &mut reported,
    );
    assert_eq!(action, SettingsExitAction::Wait);
    assert!(message.is_some_and(|message| {
        message.contains("核心保持运行") && message.contains("injected process query failure")
    }));

    let (action, message) = settings_poll_or_wait(
        Err(anyhow::anyhow!("same persistent failure")),
        &mut reported,
    );
    assert_eq!(action, SettingsExitAction::Wait);
    assert!(message.is_none(), "polling failures must not spam the user");
}

#[test]
fn dispatched_ipc_wake_remains_pending_until_core_pump_resumes() -> Result<()> {
    register_class()?;
    let hwnd = window(WS_EX_TOOLWINDOW)?;
    IPC_PENDING.set(HWND::default());
    let mut message = MSG::default();
    let dispatched = unsafe {
        PostMessageW(Some(hwnd), server::WAKE, WPARAM(0), LPARAM(0))?;
        let queued = PeekMessageW(
            &mut message,
            Some(hwnd),
            server::WAKE,
            server::WAKE,
            PM_REMOVE,
        )
        .as_bool();
        if queued {
            DispatchMessageW(&message);
        }
        queued
    };
    let pending = IPC_PENDING.replace(HWND::default());
    unsafe { DestroyWindow(hwnd)? };
    assert!(dispatched, "IPC 唤醒未进入嵌套消息分发");
    assert_eq!(pending, hwnd, "嵌套消息分发后 IPC 唤醒必须保留");
    assert!(IPC_PENDING.get().is_invalid());
    Ok(())
}

#[test]
fn nested_modal_dispatch_preserves_module_wake_messages() -> Result<()> {
    register_class()?;
    let hwnd = window(WS_EX_TOOLWINDOW)?;
    PENDING_MESSAGES.with(|pending| pending.borrow_mut().clear());
    let events = [
        crate::drag_tools::EVENT,
        gesture::EVENT,
        presentation::UPDATE,
        enhance::WHEEL_EDGE_EVENT,
        enhance::WINDOW_ENHANCE_EVENT,
        hotkeys::side::EVENT,
        radial::KEY,
        FULLSCREEN_CHECK,
        TASKBAR,
    ];
    for (index, event) in events.into_iter().enumerate() {
        let word = WPARAM(index + 1);
        let long = LPARAM(index as isize + 10);
        let mut message = MSG::default();
        unsafe {
            PostMessageW(Some(hwnd), event, word, long)?;
            ensure!(
                PeekMessageW(&mut message, Some(hwnd), event, event, PM_REMOVE).as_bool(),
                "唤醒消息未进入窗口队列"
            );
            DispatchMessageW(&message);
        }
        let queued = take_deferred_event().expect("嵌套分发丢失模块唤醒");
        assert_eq!(queued.hwnd, hwnd);
        assert_eq!(queued.message, event);
        assert_eq!(queued.wParam, word);
        assert_eq!(queued.lParam, long);
        assert!(is_deferred_event(event));
    }
    assert!(take_deferred_event().is_none());
    unsafe { DestroyWindow(hwnd)? };
    Ok(())
}

#[test]
fn core_window_class_registration_is_idempotent() -> Result<()> {
    register_class()?;
    register_class().context("重复初始化核心窗口类失败")?;
    Ok(())
}

#[cfg(test)]
mod settings_lifecycle_tests {
    use super::*;
    use crate::ipc::client::Client;
    use std::{
        cell::RefCell,
        process::{Child, Command, Stdio},
        sync::mpsc,
        thread,
        time::Duration,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::core::HSTRING;

    thread_local! {
        static HELPER: RefCell<Option<(PathBuf, u32)>> = const { RefCell::new(None) };
    }
    unsafe extern "system" fn helper_proc(
        hwnd: HWND,
        message: u32,
        word: WPARAM,
        long: LPARAM,
    ) -> LRESULT {
        match message {
            WM_CLOSE => {
                HELPER.with_borrow_mut(|state| {
                    let (directory, count) = state.as_mut().unwrap();
                    *count += 1;
                    std::fs::write(directory.join("close-count"), count.to_string()).unwrap();
                });
                LRESULT(0)
            }
            WM_TIMER => {
                let ready = HELPER.with_borrow(|state| {
                    let (directory, count) = state.as_ref().unwrap();
                    *count > 0 && directory.join("continue").is_file()
                });
                if ready {
                    unsafe { PostQuitMessage(0) };
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, message, word, long) },
        }
    }

    #[test]
    #[ignore = "Child-process fixture: requires settings window lifecycle handshake paths."]
    fn settings_window_helper() -> Result<()> {
        let directory = std::env::var_os("MOUSEINC_X_SETTINGS_HELPER")
            .context("settings child fixture requires MOUSEINC_X_SETTINGS_HELPER")?;
        let directory = PathBuf::from(directory);
        let path = directory.join("MouseInc-X.json");
        let identity = HSTRING::from(format!(
            "MouseIncX.Settings.v1.{}.{}",
            env!("CARGO_PKG_VERSION"),
            crate::ipc::pipe_name(&path)?
        ));
        let instance = unsafe { GetModuleHandleW(None)? };
        let class = WNDCLASSW {
            lpfnWndProc: Some(helper_proc),
            hInstance: instance.into(),
            lpszClassName: w!("MouseIncX.Settings.LifecycleTest"),
            ..Default::default()
        };
        ensure!(unsafe { RegisterClassW(&class) } != 0, "helper class");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.lpszClassName,
                SETTINGS_TITLE,
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                Some(instance.into()),
                None,
            )?
        };
        HELPER.with(|state| *state.borrow_mut() = Some((directory.clone(), 0)));
        unsafe {
            SetPropW(hwnd, &identity, Some(HANDLE(std::process::id() as _)))?;
            ensure!(SetTimer(Some(hwnd), 91, 20, None) != 0, "helper timer");
        }
        std::fs::write(directory.join("ready"), format!("{}", hwnd.0 as usize))?;
        let mut message = MSG::default();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                if message.message == WM_QUIT {
                    break;
                }
                unsafe { DispatchMessageW(&message) };
            } else {
                ensure!(Instant::now() < deadline, "helper watchdog expired");
                thread::sleep(Duration::from_millis(5));
            }
        }
        unsafe {
            KillTimer(Some(hwnd), 91)?;
            DestroyWindow(hwnd)?;
        }
        if directory.join("fail-exit").is_file() {
            std::process::exit(19);
        }
        Ok(())
    }

    struct Helper(Child);

    impl Drop for Helper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn wait_until(mut predicate: impl FnMut() -> bool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !predicate() {
            ensure!(
                Instant::now() < deadline,
                "settings lifecycle watchdog expired"
            );
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn external_settings_shutdown(failing: bool) -> Result<()> {
        let _guard = super::core_test_lock();
        SETTINGS_EXIT_REQUESTS.store(0, std::sync::atomic::Ordering::Relaxed);
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("MouseInc-X.json");
        let config = Config {
            setup_pending: false,
            ..Config::default()
        };
        crate::config::save(&path, &config)?;
        if failing {
            std::fs::write(directory.path().join("fail-exit"), [])?;
        }
        let mut helper = Helper(
            Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "app::settings_lifecycle_tests::settings_window_helper",
                    "--nocapture",
                ])
                .env("MOUSEINC_X_SETTINGS_HELPER", directory.path())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        wait_until(|| directory.path().join("ready").is_file()).context("等待设置 helper ready")?;
        let helper_hwnd = HWND(
            std::fs::read_to_string(directory.path().join("ready"))?.parse::<usize>()? as *mut _,
        );
        let helper_identity = settings_identity(&path)?;
        let marker = unsafe { GetPropW(helper_hwnd, &helper_identity) };
        ensure!(
            marker.0 as usize != 0,
            "helper identity marker missing before core starts"
        );
        ensure!(
            context::process_path(helper_hwnd)? == std::env::current_exe()?.to_string_lossy(),
            "helper process path differs"
        );
        ensure!(
            find_settings_window(&path)? == Some((helper_hwnd, helper.0.id())),
            "core enumeration did not find helper HWND"
        );
        let worker_path = path.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (finished_tx, finished_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            started_tx.send(unsafe { GetCurrentThreadId() }).unwrap();
            let result = run(worker_path, config);
            finished_tx
                .send(result.map_err(|error| format!("{error:#}")))
                .unwrap();
        });
        let thread_id = started_rx.recv_timeout(Duration::from_secs(4))?;
        let result = (|| -> Result<()> {
            wait_until(|| Client::connect(&path).is_ok()).context("等待核心 IPC")?;
            wait_until(|| {
                CORE_WINDOWS
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(_, _, pipe)| pipe == &crate::ipc::pipe_name(&path).unwrap())
            })
            .context("等待核心泵窗口")?;
            let (core_value, pump_thread, _) = CORE_WINDOWS
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|(_, _, pipe)| pipe == &crate::ipc::pipe_name(&path).unwrap())
                .unwrap()
                .to_owned();
            let core = HWND(core_value as *mut _);
            ensure!(!core.is_invalid(), "core HWND was not published");
            let identity = core_identity(&path)?;
            ensure!(
                unsafe { GetPropW(core, &identity) }.0 as usize == std::process::id() as usize,
                "published HWND belongs to another process"
            );
            let mut core_pid = 0;
            let core_thread = unsafe { GetWindowThreadProcessId(core, Some(&mut core_pid)) };
            ensure!(
                core_thread == pump_thread
                    && pump_thread == thread_id
                    && core_pid == std::process::id(),
                "core HWND owner does not match pump worker: window={core_thread}, pump={pump_thread}, worker={thread_id}, pid={core_pid}"
            );
            unsafe { PostMessageW(Some(core), WM_CLOSE, WPARAM(0), LPARAM(0))? };
            wait_until(|| SETTINGS_EXIT_REQUESTS.load(std::sync::atomic::Ordering::Relaxed) > 0)
                .context("等待核心路由 WM_CLOSE")?;
            wait_until(|| directory.path().join("close-count").is_file())
                .context("等待 WM_CLOSE")?;
            ensure!(
                matches!(Client::connect(&path)?.request(Request::Ping)?, Reply::Ok),
                "core must keep serving while settings refuses close"
            );
            thread::sleep(Duration::from_millis(250));
            ensure!(
                std::fs::read_to_string(directory.path().join("close-count"))? == "1",
                "close must not be repeatedly posted while the user resolves a save error"
            );
            std::fs::write(directory.path().join("continue"), [])?;
            wait_until(|| helper.0.try_wait().is_ok_and(|status| status.is_some()))
                .context("等待设置 helper 退出")?;
            if failing {
                ensure!(
                    matches!(Client::connect(&path)?.request(Request::Ping)?, Reply::Ok),
                    "abnormal settings exit must leave the core running"
                );
                unsafe { PostMessageW(Some(core), WM_CLOSE, WPARAM(0), LPARAM(0))? };
            }
            let result = finished_rx.recv_timeout(Duration::from_secs(4))?;
            ensure!(result.is_ok(), "core failed: {result:?}");
            Ok(())
        })();
        if result.is_err() {
            unsafe {
                let _ = PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            let _ = finished_rx.recv_timeout(Duration::from_secs(4));
        }
        worker.join().unwrap();
        result
    }

    #[test]
    fn external_settings_close_waits_for_window_completion_and_keeps_ipc_alive() -> Result<()> {
        external_settings_shutdown(false)
    }

    #[test]
    fn abnormal_external_settings_exit_keeps_the_core_running() -> Result<()> {
        external_settings_shutdown(true)
    }
}

#[test]
fn foreground_rules_release_shortcuts_and_preserve_the_pause_key() -> Result<()> {
    let mut config = Config::default();
    config.set_enabled(ModuleId::Hotkeys, true)?;
    let mut pause = PauseState::default();
    assert!(!config.has_scoped_shortcuts());
    let editor = config.app_profiles.entry("editor.exe".into()).or_default();
    editor.modules.insert(ModuleId::Hotkeys, false);
    editor.modules.insert(ModuleId::RadialMenu, false);
    assert!(config.has_scoped_shortcuts());
    let pause_only = ShortcutScope {
        radial: false,
        hotkeys: false,
        pause: true,
    };
    assert_eq!(
        ShortcutScope::for_process(&config, pause, "EDITOR.EXE"),
        pause_only
    );
    assert_eq!(ShortcutScope::for_process(&config, pause, ""), pause_only);
    let other = ShortcutScope::for_process(&config, pause, "other.exe");
    assert!(other.radial && other.hotkeys);
    pause.manual = true;
    assert_eq!(
        ShortcutScope::for_process(&config, pause, "other.exe"),
        pause_only
    );
    pause.set_practice(Some(7));
    assert_eq!(
        ShortcutScope::for_process(&config, pause, "other.exe"),
        ShortcutScope::default()
    );
    Ok(())
}

#[test]
fn global_module_change_is_detected_when_an_app_rule_keeps_the_listener_active() -> Result<()> {
    let mut previous = Config::default();
    previous
        .app_profiles
        .entry("editor.exe".into())
        .or_default()
        .modules
        .insert(ModuleId::Hotkeys, true);
    let mut current = previous.clone();
    current.modules.insert(ModuleId::Hotkeys, true);

    assert!(previous.needs_listener(ModuleId::Hotkeys));
    assert!(current.needs_listener(ModuleId::Hotkeys));
    assert!(module_listener_changed(
        Some(&previous),
        &current,
        ModuleId::Hotkeys
    ));
    assert!(!module_listener_changed(
        Some(&previous),
        &current,
        ModuleId::WheelEdge
    ));

    let pause = PauseState::default();
    assert!(!ShortcutScope::for_process(&previous, pause, "other.exe").hotkeys);
    assert!(ShortcutScope::for_process(&current, pause, "other.exe").hotkeys);
    Ok(())
}

fn has_volume_feedback(actions: &[Action], cfg: &Config) -> bool {
    cfg.wheel_edge.volume.effective_osd_mode() != VolumeOsdMode::Off
        && actions.iter().any(|action| match action {
            Action::Sequence { steps } => has_volume_feedback(steps, cfg),
            _ => actions::volume_op(action).is_some(),
        })
}

#[cfg(test)]
#[path = "app/settings_launch_tests.rs"]
mod settings_launch_tests;
