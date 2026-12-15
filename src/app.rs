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
    },
    mouse_hook::{self, MouseHook},
    pointer::{self, Pointer},
    radial::{self, Choice, Radial},
    tray::{self, Tray},
};
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    time::Instant,
};
use windows::{
    Win32::{Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*},
    core::w,
};

const CLASS: windows::core::PCWSTR = w!("MouseIncX.MVP");
const DELAY: usize = 13;
const TASKBAR: u32 = WM_APP + 14;
const SHUTDOWN: u32 = WM_APP + 15;
const NOTIFY: u32 = WM_APP + 16;
thread_local! {static RESTART:u32=unsafe{RegisterWindowMessageW(w!("TaskbarCreated"))};}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let event = match msg {
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_CLOSE | WM_ENDSESSION => SHUTDOWN,
            tray::CALLBACK => NOTIFY,
            id if id >= 0xc000 && RESTART.with(|&restart| id == restart) => TASKBAR,
            _ => return DefWindowProcW(hwnd, msg, w, l),
        };
        let _ = PostMessageW(Some(hwnd), event, w, l);
        LRESULT(0)
    }
}
pub fn register_class() -> Result<()> {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            lpszClassName: CLASS,
            hInstance: GetModuleHandleW(None)?.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        ensure!(RegisterClassW(&class) != 0, "窗口类注册失败");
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

struct App {
    hwnd: HWND,
    path: PathBuf,
    cfg: Config,
    paused: bool,
    practice_owner: Option<u64>,
    preview: Option<(u64, Config)>,
    hotkey_error: Option<String>,
    clock: Instant,
    modules: BTreeMap<ModuleId, FeatureModule>,
    pointer: Pointer,
    radial: Radial,
    gesture: GestureEngine,
    hotkeys: Hotkeys,
    hot_corner: HotCornerEngine,
    clipboard: ClipboardHistory,
    mouse_hook: MouseHook,
    tray: Tray,
    pending: Option<(InvocationContext, VecDeque<Action>)>,
}
impl App {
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
    fn sync(&mut self) -> Result<()> {
        self.hotkey_error = None;
        self.gesture.sync_config(&self.cfg);
        for id in ModuleId::AVAILABLE {
            use crate::diagnostics::{Event, record};
            let running = self.modules.get(&id).is_some_and(|m| m.running);
            let mut enabled = self.cfg.needs_listener(id);
            // Practice takes over mouse input, but must not clear the clipboard history.
            let suspended =
                self.paused || (self.practice_owner.is_some() && id != ModuleId::ClipboardTools);
            if id == ModuleId::PointerLocator {
                enabled &= self.cfg.pointer.fast_move_enabled || self.cfg.pointer.shake_enabled;
            }
            let hotkey = &self.cfg.radial.hotkey;
            let result =
                self.modules
                    .entry(id)
                    .or_default()
                    .sync(enabled, suspended, |on| match id {
                        ModuleId::PointerLocator => self.pointer.enable(on),
                        ModuleId::RadialMenu if on => self.radial.register(hotkey),
                        ModuleId::RadialMenu => self.radial.disable(),
                        ModuleId::MouseGesture => self.gesture.enable(on),
                        ModuleId::HotCorner => self.hot_corner.enable(on),
                        ModuleId::ClipboardTools => self.clipboard.enable(on),
                        _ => Ok(()),
                    });
            if let Err(error) = result {
                record(Event::ModuleFailed(id));
                if id != ModuleId::RadialMenu || !enabled || suspended {
                    return Err(error);
                }
                let _ = self.radial.disable();
                record(Event::HotkeyConflict);
                self.hotkey_error = Some(format!("{hotkey} 注册失败，可能已被占用。{error:#}"));
                self.report(&format!("{hotkey} 注册失败，可能已被占用。请修改 MouseInc-X.json 的 radial.hotkey 并重新加载。{error:#}"));
            } else if running != self.modules[&id].running {
                record(if running {
                    Event::ModuleStopped(id)
                } else {
                    Event::ModuleStarted(id)
                });
            }
        }
        if self.modules[&ModuleId::RadialMenu].running {
            self.radial.warm(&self.cfg)?;
        }
        // Always refresh live configs for modules that stayed running across a preview/save.
        let hotkeys_running = self.modules[&ModuleId::Hotkeys].running;
        self.hotkeys.sync(hotkeys_running, &self.cfg);
        enhance::wheel_edge::sync(self.modules[&ModuleId::WheelEdge].running, &self.cfg);
        enhance::window_enhance::sync(self.modules[&ModuleId::WindowEnhance].running, &self.cfg);
        self.clipboard.trim_to(self.cfg.clipboard.max_items);

        let need_mouse_hook = !self.paused
            && (self.modules[&ModuleId::MouseGesture].running
                || self.modules[&ModuleId::WheelEdge].running
                || self.modules[&ModuleId::WindowEnhance].running);
        self.mouse_hook.sync(need_mouse_hook)?;
        Ok(())
    }
    fn configure(&mut self, new: Config, persist: bool) -> Result<()> {
        ensure!(
            !persist || self.preview.is_none(),
            "请先保存或取消设置中心预览"
        );
        self.apply(new, persist)?;
        self.preview = None;
        Ok(())
    }
    fn apply(&mut self, new: Config, persist: bool) -> Result<()> {
        config::validate(&new)?;
        self.radial.close()?;
        mouse_hook::set_radial_visible(false);
        self.gesture.cancel();
        enhance::window_enhance::cancel();
        self.pointer.interrupt();
        let previous = std::mem::replace(&mut self.cfg, new);
        let result = (|| -> Result<()> {
            if previous.radial.hotkey != self.cfg.radial.hotkey {
                self.modules
                    .get_mut(&ModuleId::RadialMenu)
                    .unwrap()
                    .sync(false, false, |_| self.radial.disable())?;
            }
            self.sync()?;
            if previous.theme != self.cfg.theme {
                self.tray.update_icon(&self.cfg);
            }
            if persist {
                config::save(&self.path, &self.cfg)?;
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
            self.sync()?;
            self.tray.update_icon(&self.cfg);
            return Err(e);
        }
        if previous.extensions != self.cfg.extensions
            || ModuleId::AVAILABLE.into_iter().any(|id| {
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
    fn internal(&mut self, command: Internal) -> Result<()> {
        match command {
            Internal::OpenConfigFile => {
                actions::launcher::shell(&self.path.to_string_lossy(), "", "", false)
            }
            Internal::ReloadConfig => self.configure(config::load(&self.path)?, false),
            Internal::TogglePointerStyle => {
                self.cfg.require_installed(ModuleId::PointerLocator)?;
                let mut c = self.cfg.clone();
                c.pointer.style = match c.pointer.style {
                    Style::MagnifyCursor => Style::HaloRing,
                    Style::HaloRing => Style::MagnifyWithHalo,
                    Style::MagnifyWithHalo => Style::MagnifyCursor,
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
                self.radial.close()?;
                mouse_hook::set_radial_visible(false);
                self.gesture.cancel();
                enhance::window_enhance::cancel();
                self.pointer.interrupt();
                self.paused = !self.paused;
                if let Err(e) = self.sync() {
                    self.paused = !self.paused;
                    self.sync()?;
                    return Err(e);
                }
                if self.paused {
                    self.cancel_pending();
                }
                Ok(())
            }
            Internal::Exit => {
                unsafe { PostQuitMessage(0) };
                Ok(())
            }
        }
    }
    fn execute(&mut self, ctx: InvocationContext, mut queue: VecDeque<Action>) -> Result<()> {
        ensure!(self.pending.is_none(), "上一动作序列仍在等待");
        ensure!(
            !self.paused && self.practice_owner.is_none(),
            "动作执行已暂停"
        );
        while let Some(action) = queue.pop_front() {
            match action {
                Action::Sequence { steps } => {
                    for a in steps.into_iter().rev() {
                        queue.push_front(a);
                    }
                }
                Action::Delay { ms } if ms > 0 => {
                    ensure!(ms <= i32::MAX as u64, "Delay 超出系统定时器范围");
                    ensure!(
                        unsafe { SetTimer(Some(self.hwnd), DELAY, ms as u32, None) } != 0,
                        "动作定时器"
                    );
                    self.pending = Some((ctx, queue));
                    return Ok(());
                }
                Action::Delay { .. } => {}
                Action::ToggleModule { module } => self.toggle(module)?,
                Action::Internal { command } => {
                    self.internal(command)?;
                    if self.paused || matches!(command, Internal::Exit) {
                        break;
                    }
                }
                _ => actions::execute(self.hwnd, &ctx, &action)?,
            }
        }
        Ok(())
    }
    fn open(&mut self, ctx: InvocationContext, preview: bool) -> Result<()> {
        self.cfg.require_installed(ModuleId::RadialMenu)?;
        ensure!(self.practice_owner.is_none(), "请先退出桌面练习");
        ensure!(!self.paused, "请先恢复全部模块");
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
        self.radial
            .set_clipboard_context(self.clipboard.items(), self.clipboard.listening());
        self.radial.open(
            ctx,
            &self.cfg,
            preview,
            self.modules[&ModuleId::PointerLocator].running,
            None,
        )
    }
    fn menu(&mut self) -> Result<()> {
        let mut ctx = InvocationContext::capture()?;
        self.radial.close()?;
        mouse_hook::set_radial_visible(false);
        self.gesture.cancel();
        enhance::window_enhance::cancel();
        self.pointer.interrupt();
        let suspended = self.paused || self.practice_owner.is_some();
        let cmd = self.tray.menu(&self.cfg, suspended)?;
        if let Some(index) = tray::extension_index(cmd) {
            ensure!(!suspended, "请先恢复运行");
            ensure!(self.pending.is_none(), "上一动作序列仍在等待");
            let Some(extension) = self.cfg.extensions.get(index).filter(|item| item.enabled) else {
                return Ok(());
            };
            let actions = extension.actions.clone();
            if !ctx.target_hwnd.is_invalid() && !context::shell_window(ctx.target_hwnd) {
                actions::launcher::activate(ctx.target_hwnd)?;
            }
            return self.execute(ctx, actions.into());
        }
        let now = self.clock.elapsed().as_millis() as u64;
        let mut c = self.cfg.clone();
        match cmd {
            tray::SETTINGS => return self.settings(),
            tray::POINTER => return self.toggle(ModuleId::PointerLocator),
            tray::FAST => c.pointer.fast_move_enabled ^= true,
            tray::SHAKE => c.pointer.shake_enabled ^= true,
            tray::RADIAL => return self.toggle(ModuleId::RadialMenu),
            tray::GESTURE => return self.toggle(ModuleId::MouseGesture),
            tray::HOTKEYS => return self.toggle(ModuleId::Hotkeys),
            tray::WHEEL_EDGE => return self.toggle(ModuleId::WheelEdge),
            tray::HOT_CORNER => return self.toggle(ModuleId::HotCorner),
            tray::WINDOW_ENHANCE => return self.toggle(ModuleId::WindowEnhance),
            tray::CLIPBOARD => return self.toggle(ModuleId::ClipboardTools),
            tray::PREVIEW => {
                self.cfg.require_installed(ModuleId::PointerLocator)?;
                ensure!(self.practice_owner.is_none(), "请先退出桌面练习");
                ensure!(!self.paused, "请先恢复全部模块");
                return self.pointer.preview(now, &self.cfg);
            }
            tray::OPEN => {
                ctx.open_cursor_pos = context::cursor_pos()?;
                if !ctx.target_hwnd.is_invalid() && !context::shell_window(ctx.target_hwnd) {
                    actions::launcher::activate(ctx.target_hwnd)?;
                }
                return self.open(ctx, true);
            }
            tray::MAGNIFY => c.pointer.style = Style::MagnifyCursor,
            tray::HALO => c.pointer.style = Style::HaloRing,
            tray::BOTH => c.pointer.style = Style::MagnifyWithHalo,
            tray::CONFIG => return self.internal(Internal::OpenConfigFile),
            tray::RELOAD => return self.internal(Internal::ReloadConfig),
            tray::PAUSE => return self.internal(Internal::PauseAll),
            tray::EXIT => return self.internal(Internal::Exit),
            _ => return Ok(()),
        }
        self.configure(c, true)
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
                WM_HOTKEY
                    if !self.paused
                        && self.practice_owner.is_none()
                        && w == radial::ID as usize =>
                {
                    self.open(InvocationContext::capture()?, false)?
                }
                WM_HOTKEY
                    if !self.paused
                        && self.practice_owner.is_none()
                        && w >= hotkeys::BASE_ID as usize =>
                {
                    if let Some((ctx, list)) = self.hotkeys.handle(w as i32, &self.cfg) {
                        self.execute(ctx, VecDeque::from(list))?;
                    }
                }
                radial::KEY => choice = self.radial.key(w, &self.cfg)?,
                gesture::EVENT => {
                    let pointer = &mut self.pointer;
                    let fired = self.gesture.drain(&self.cfg, now, || pointer.interrupt())?;
                    for (ctx, list) in fired {
                        self.execute(ctx, VecDeque::from(list))?;
                    }
                }
                enhance::WHEEL_EDGE_EVENT => {
                    for (ctx, list) in enhance::wheel_edge::drain(&self.cfg) {
                        self.execute(ctx, VecDeque::from(list))?;
                    }
                }
                enhance::WINDOW_ENHANCE_EVENT => enhance::window_enhance::drain(),
                WM_CLIPBOARDUPDATE => self.clipboard.on_update(&self.cfg),
                WM_TIMER if w == gesture::TIMER => self.gesture.timeout(),
                WM_TIMER if w == enhance::HOT_CORNER_TIMER => {
                    if let Some((ctx, list)) =
                        self.hot_corner
                            .tick(now, &self.cfg, self.radial.visible())?
                    {
                        self.execute(ctx, VecDeque::from(list))?;
                    }
                }
                radial::FRAME => choice = self.radial.frame(&self.cfg)?,
                WM_TIMER if w == pointer::TIMER => self.pointer.frame(now, &self.cfg)?,
                WM_TIMER if w == DELAY => {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), DELAY);
                    }
                    if let Some((ctx, queue)) = self.pending.take() {
                        self.execute(ctx, queue)?;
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
            self.execute(ctx, VecDeque::from([action]))?;
        }
        mouse_hook::set_radial_visible(self.radial.visible());
        Ok(())
    }
    fn settings(&self) -> Result<()> {
        std::process::Command::new(std::env::current_exe()?)
            .arg("--settings")
            .arg("--config")
            .arg(&self.path)
            .spawn()?;
        Ok(())
    }
    fn request(&mut self, owner: u64, request: Request) -> Result<Reply> {
        use Request::*;
        let now = self.clock.elapsed().as_millis() as u64;
        if matches!(
            request,
            ApplyPreview(_)
                | SaveConfig(_)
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
        if self.practice_owner.is_some() {
            ensure!(
                matches!(
                    request,
                    Ping | GetStatus
                        | GetConfig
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
                return Ok(Reply::Status {
                    version: env!("CARGO_PKG_VERSION").into(),
                    paused: self.paused || self.practice_owner.is_some(),
                    preview_active: self.preview.is_some(),
                    config_path: self.path.display().to_string(),
                    running: self
                        .modules
                        .iter()
                        .filter_map(|(&id, m)| m.running.then_some(id))
                        .collect(),
                    hotkey_error: self.hotkey_error.clone(),
                    hotkey_conflicts: self.hotkeys.conflicts().to_vec(),
                });
            }
            GetConfig => return Ok(Reply::Config(Box::new(self.cfg.clone()))),
            GetClipboardHistory => {
                self.cfg.require_installed(ModuleId::ClipboardTools)?;
                return Ok(Reply::ClipboardHistory(self.clipboard.items()));
            }
            ClearClipboardHistory => {
                self.cfg.require_installed(ModuleId::ClipboardTools)?;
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
            ReloadConfig => self.internal(Internal::ReloadConfig)?,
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
                if self.paused != paused {
                    self.internal(Internal::PauseAll)?
                }
            }
            SetPractice(true) => {
                ensure!(self.pending.is_none(), "请等待当前动作完成");
                self.radial.close()?;
                mouse_hook::set_radial_visible(false);
                self.gesture.cancel();
                enhance::window_enhance::cancel();
                self.pointer.interrupt();
                self.practice_owner = Some(owner);
                if let Err(err) = self.sync() {
                    self.practice_owner = None;
                    self.sync()?;
                    return Err(err);
                }
            }
            SetPractice(false) => {
                ensure!(
                    self.practice_owner.is_none_or(|id| id == owner),
                    "其他窗口正在练习"
                );
                self.practice_owner = None;
                self.sync()?;
            }
            TriggerPointerPreview => {
                self.cfg.require_installed(ModuleId::PointerLocator)?;
                ensure!(!self.paused, "请先恢复全部模块");
                self.radial.close()?;
                self.pointer.preview(now, &self.cfg)?;
            }
            TriggerRadialPreview {
                profile_id,
                page_index,
            } => {
                self.cfg.require_installed(ModuleId::RadialMenu)?;
                ensure!(!self.paused, "请先恢复全部模块");
                self.radial.close()?;
                self.pointer.interrupt();
                self.radial
                    .set_clipboard_context(self.clipboard.items(), self.clipboard.listening());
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
        self.sync()?;
        let calls = server::start(&self.path, self.hwnd)?;
        crate::diagnostics::record(crate::diagnostics::Event::CoreStarted);
        #[cfg(all(feature = "settings-ui", not(test)))]
        if self.cfg.setup_pending {
            self.settings()?;
        }
        let mut msg = MSG::default();
        loop {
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
            if msg.message == server::WAKE && msg.hwnd == self.hwnd {
                while let Ok(call) = calls.try_recv() {
                    let reply = self
                        .request(call.owner, call.request)
                        .unwrap_or_else(|e| Reply::Error(format!("{e:#}")));
                    mouse_hook::set_radial_visible(self.radial.visible());
                    let _ = call.reply.send(reply);
                }
                continue;
            }
            if let Err(e) = self.route(&msg) {
                self.pointer.interrupt();
                let _ = self.radial.close();
                mouse_hook::set_radial_visible(false);
                self.gesture.cancel();
                enhance::window_enhance::cancel();
                self.report(&format!("{e:#}"));
            }
            if msg.message != radial::FRAME {
                unsafe {
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}
pub fn run(path: PathBuf, cfg: Config) -> Result<()> {
    register_class()?;
    let hwnd = window(WS_EX_TOOLWINDOW)?;
    enhance::wheel_edge::init(hwnd);
    enhance::window_enhance::init(hwnd);
    let tray = Tray::new(hwnd, &cfg)?;
    let mut app = App {
        hwnd,
        path,
        cfg,
        paused: false,
        practice_owner: None,
        preview: None,
        hotkey_error: None,
        clock: Instant::now(),
        modules: BTreeMap::new(),
        pointer: Pointer::new(hwnd)?,
        radial: Radial::new(hwnd)?,
        tray,
        gesture: GestureEngine::with_hwnd(hwnd)?,
        hotkeys: Hotkeys::new(hwnd),
        hot_corner: HotCornerEngine::new(hwnd),
        clipboard: ClipboardHistory::new(hwnd),
        mouse_hook: MouseHook::default(),
        pending: None,
    };
    let result = app.pump();
    app.mouse_hook.disable();
    app.hotkeys.disable();
    app.hot_corner.disable();
    app.clipboard.disable();
    app.gesture.disable();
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
