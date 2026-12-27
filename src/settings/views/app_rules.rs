use super::*;
use crate::actions::window_ops::layout::window_frame_rect;
use crate::config::GestureConfig;
use std::{collections::HashSet, sync::Arc};
use windows::Win32::{
    Foundation::{HWND, POINT},
    Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
    System::Threading::GetCurrentProcessId,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        Input::KeyboardAndMouse::VK_LBUTTON,
        WindowsAndMessaging::{
            EVENT_SYSTEM_FOREGROUND, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetForegroundWindow,
            GetWindowLongW, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic,
            IsWindowVisible, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WS_EX_TOOLWINDOW,
            WindowFromPoint,
        },
    },
};

#[derive(Default)]
pub(in crate::settings) struct AppList {
    names: Vec<String>,
    selected: Option<usize>,
    scroll: UniformListScrollHandle,
    dirty: bool,
    page_size: usize,
}

impl AppList {
    pub(in crate::settings) fn invalidate(&mut self) {
        self.dirty = true;
    }

    fn sync(&mut self, cfg: &Config, app: &mut String) -> bool {
        let profiles = &cfg.app_profiles;
        let mut removed = false;
        if self.names.len() != profiles.len() || self.dirty {
            self.dirty = false;
            if self.names.len() != profiles.len() || self.names.iter().ne(profiles.keys()) {
                let previous = self
                    .selected
                    .filter(|&index| self.names.get(index) == Some(app));
                self.names = profiles.keys().cloned().collect();
                if let Some(index) = previous
                    && !profiles.contains_key(app)
                {
                    *app = self
                        .names
                        .get(index.min(self.names.len().saturating_sub(1)))
                        .cloned()
                        .unwrap_or_default();
                    removed = true;
                }
                self.selected = None;
            }
        }
        let index = self.names.binary_search(app).ok();
        if self.selected != index {
            self.selected = index;
            if let Some(index) = index {
                self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            }
        }
        removed
    }

    fn navigate(&self, key: &str, page: usize) -> Option<&String> {
        let last = self.names.len().checked_sub(1)?;
        let index = match key {
            "home" => 0,
            "end" => last,
            "up" => self.selected.map_or(last, |index| index.saturating_sub(1)),
            "down" => self.selected.map_or(0, |index| (index + 1).min(last)),
            "pageup" => self.selected.unwrap_or(0).saturating_sub(page),
            "pagedown" => self.selected.map_or(0, |index| (index + page).min(last)),
            _ => return None,
        };
        self.names.get(index)
    }
}

struct ScannedApp {
    name: String,
    title: String,
    icon: Option<tiny_skia::Pixmap>,
}

fn scan_running_apps() -> Result<Vec<ScannedApp>> {
    let windows = crate::actions::background::list_windows()?;
    let current = std::process::id();
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for window in windows {
        let hwnd = HWND(window.hwnd as *mut _);
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == current {
            continue;
        }
        let Some(name) = process_key(&window.process_name) else {
            continue;
        };
        if !seen.insert(name.clone()) {
            continue;
        }
        let path = crate::modules::context::process_path(hwnd).ok();
        let icon = crate::radial::icons::extract(path.as_deref().unwrap_or(&name)).ok();
        apps.push(ScannedApp {
            name,
            title: window.title,
            icon,
        });
    }
    apps.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(apps)
}

fn icon_image(pix: tiny_skia::Pixmap) -> Option<Arc<RenderImage>> {
    let (width, height) = (pix.width(), pix.height());
    let mut bytes = pix.take();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let rgba = image::RgbaImage::from_raw(width, height, bytes)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

fn icon_box(icon: Option<Arc<RenderImage>>, size: f32, cx: &App) -> Div {
    match icon {
        Some(image) => div().size(px(size)).flex_shrink_0().child(
            canvas(
                |_, _, _| (),
                move |bounds, _, win, _| {
                    let _ = win.paint_image(bounds, bounds, Corners::default(), image, 0, false);
                },
            )
            .size_full(),
        ),
        None => div().size(px(size)).flex_shrink_0().child(
            Icon::empty()
                .data(nav_svg(3))
                .size(px(size))
                .text_color(cx.theme().muted_foreground),
        ),
    }
}

fn pick_window_at(point: POINT) -> Option<HWND> {
    application_window(unsafe { WindowFromPoint(point) })
}

thread_local! {
    static LAST_APP: std::cell::Cell<Option<(HWND, u32)>> = const { std::cell::Cell::new(None) };
}

pub(in crate::settings) struct ForegroundWatch(HWINEVENTHOOK);

impl ForegroundWatch {
    pub(in crate::settings) fn start() -> Self {
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(remember_foreground),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        Self(hook)
    }
}

impl Drop for ForegroundWatch {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = UnhookWinEvent(self.0);
            }
        }
        LAST_APP.set(None);
    }
}

unsafe extern "system" fn remember_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if !hwnd.is_invalid() && !crate::modules::context::shell_window(hwnd) {
        LAST_APP.set(Some((hwnd, crate::modules::context::window_pid(hwnd))));
    }
}

pub(in crate::settings) fn foreground_app() -> Option<String> {
    let window = application_window(unsafe { GetForegroundWindow() })?;
    LAST_APP.set(Some((window, crate::modules::context::window_pid(window))));
    process_key(&crate::modules::context::process_name(window))
}

impl ForegroundWatch {
    pub(in crate::settings) fn pause_target(
        &self,
    ) -> Result<Option<(crate::modules::context::ProcessStamp, String)>> {
        use crate::modules::context;
        ensure!(!self.0.is_invalid(), "无法跟踪前台程序");
        let (hwnd, pid) = if let Some((hwnd, pid)) = LAST_APP.get() {
            if application_window(hwnd) != Some(hwnd) || context::window_pid(hwnd) != pid {
                return Ok(None);
            }
            (hwnd, pid)
        } else {
            let mut only = None;
            for window in crate::actions::background::list_windows()? {
                let Some(hwnd) = application_window(HWND(window.hwnd as *mut _)) else {
                    continue;
                };
                let pid = context::window_pid(hwnd);
                if only.is_some_and(|(_, previous)| previous != pid) {
                    return Ok(None);
                }
                only = Some((hwnd, pid));
            }
            let Some(target) = only else { return Ok(None) };
            target
        };
        let stamp = context::ProcessStamp::read(pid)?;
        let name = context::process_name(hwnd);
        ensure!(
            context::window_pid(hwnd) == pid && stamp.current(),
            "目标程序已退出"
        );
        Ok(Some((stamp, name)))
    }
}

fn application_window(raw: HWND) -> Option<HWND> {
    if raw.0.is_null() {
        return None;
    }
    let root = unsafe { GetAncestor(raw, GA_ROOT) };
    let hwnd = if root.0.is_null() { raw } else { root };
    if hwnd.0.is_null() || crate::modules::context::shell_window(hwnd) {
        return None;
    }
    if !unsafe { IsWindowVisible(hwnd).as_bool() } || unsafe { IsIconic(hwnd).as_bool() } {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 || pid == unsafe { GetCurrentProcessId() } {
        return None;
    }
    let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    if ex & WS_EX_TOOLWINDOW.0 != 0 {
        return None;
    }
    let mut cloaked = 0u32;
    let cloaked =
        unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4).is_ok() }
            && cloaked != 0;
    if cloaked || unsafe { GetWindowTextLengthW(hwnd) } <= 0 {
        return None;
    }
    window_frame_rect(hwnd)?;
    let name = crate::modules::context::process_name(hwnd);
    process_key(&name)?;
    Some(hwnd)
}

fn highlight_pixmap(w: i32, h: i32, accent: u32) -> Option<tiny_skia::Pixmap> {
    use tiny_skia::*;
    let mut pix = Pixmap::new(w as u32, h as u32)?;
    let [r, g, b] = crate::theme::hex_rgb(accent);
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(r, g, b, 32));
    pix.fill_rect(
        Rect::from_xywh(0., 0., w as f32, h as f32)?,
        &paint,
        Transform::identity(),
        None,
    );
    paint.set_color(Color::from_rgba8(r, g, b, 240));
    let inset = 1.5;
    let mut path = PathBuilder::new();
    path.push_rect(Rect::from_xywh(
        inset,
        inset,
        (w as f32 - inset * 2.).max(0.),
        (h as f32 - inset * 2.).max(0.),
    )?);
    let stroke = Stroke {
        width: 3.,
        ..Default::default()
    };
    pix.stroke_path(
        &path.finish()?,
        &paint,
        &stroke,
        Transform::identity(),
        None,
    );
    Some(pix)
}

pub(in crate::settings) use crate::search::process_key;

#[cfg(test)]
fn process_names(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut names: Vec<_> = names.filter_map(|name| process_key(&name)).collect();
    names.sort_unstable();
    names.dedup();
    names
}

pub(in crate::settings) fn profile_name<'a>(cfg: &'a Config, name: &str) -> Option<&'a str> {
    if name.is_empty() {
        return None;
    }
    cfg.app_profiles
        .keys()
        .find(|key| key.eq_ignore_ascii_case(name))
        .map(String::as_str)
}

fn open_profile(cfg: &mut Config, name: &str) -> Result<String> {
    let Some(key) = process_key(name) else {
        bail!("请填写进程文件名，如 chrome.exe");
    };
    if let Some(existing) = profile_name(cfg, &key) {
        return Ok(existing.to_owned());
    }
    cfg.app_profiles.insert(key.clone(), Default::default());
    Ok(key)
}

fn fix_gesture_policy(
    cfg: &mut Config,
    name: &str,
    source: config::ModulePolicySource,
) -> Result<()> {
    let id = ModuleId::MouseGesture;
    cfg.require_installed(id)?;
    let policy = cfg.module_policy(id, name);
    ensure!(
        policy.source == source && !policy.effective,
        "应用规则已变更，请重新确认"
    );
    ensure!(process_key(name).is_some(), "请选择有效的目标应用");
    if policy.excluded {
        cfg.gesture
            .excluded_apps
            .retain(|entry| !entry.eq_ignore_ascii_case(name));
    } else {
        let key = open_profile(cfg, name)?;
        cfg.app_profiles
            .entry(key)
            .or_default()
            .modules
            .insert(id, true);
    }
    Ok(())
}

fn gesture_scope(gesture: &GestureConfig, app: &str) -> Option<usize> {
    gesture
        .app_groups
        .iter()
        .position(|group| {
            group
                .match_apps
                .iter()
                .any(|name| name.eq_ignore_ascii_case(app))
        })
        .map(|index| index + 1)
}

pub(in crate::settings) fn ensure_gesture_scope(
    gesture: &mut GestureConfig,
    app: &str,
) -> Result<usize> {
    if let Some(scope) = gesture_scope(gesture, app) {
        return Ok(scope);
    }
    let key = process_key(app).ok_or_else(|| anyhow::anyhow!("请先选择有效的应用进程"))?;
    Ok(schemes::dedicated_group(gesture, &key) + 1)
}

pub(in crate::settings) fn rule_status(policy: config::ModulePolicy) -> String {
    use config::ModulePolicySource;
    let source = match policy.source {
        ModulePolicySource::ExclusionList => "排除名单",
        ModulePolicySource::RecordingPrivacy => "录屏隐私保护",
        ModulePolicySource::UnknownProcess => "无法识别前台应用",
        ModulePolicySource::NotAdded => "未添加",
        ModulePolicySource::ExternalIntegration => return "外部集成".into(),
        ModulePolicySource::ApplicationRule => "应用规则",
        ModulePolicySource::Scenario => "自动场景",
        ModulePolicySource::GlobalDefault => "全局开关",
    };
    let state = if policy.effective { "开启" } else { "关闭" };
    format!("{state} · {source}")
}

fn rule_summary(cfg: &Config, name: &str, policy: &config::AppPolicy) -> String {
    let mut parts = Vec::new();
    if let Some(scenario) = &policy.scenario {
        parts.push(format!("场景 · {scenario}"));
    }
    if let Some(profile) = &policy.profile_id {
        parts.push(format!("圆盘 · {profile}"));
    }
    if gesture_scope(&cfg.gesture, name).is_some() {
        parts.push("自定义手势".to_owned());
    }
    if let Some((module, enabled)) = policy.modules.first_key_value() {
        if policy.modules.len() == 1 {
            let action = if *enabled { "开启" } else { "关闭" };
            parts.push(format!("{action}{}", module.label()));
        } else {
            parts.push(format!("{} 项模块规则", policy.modules.len()));
        }
    }
    if parts.is_empty() {
        return "跟随全局".into();
    }
    parts.join(" · ")
}

impl Settings {
    pub(in crate::settings) fn begin_trial(&mut self, name: &str) -> Result<()> {
        self.prepare_trial(name)?;
        self.go(4);
        Ok(())
    }

    pub(in crate::settings) fn prepare_trial(&mut self, name: &str) -> Result<()> {
        self.draft.require_installed(ModuleId::MouseGesture)?;
        let Some(name) = process_key(name) else {
            bail!("请输入有效的进程名，如 chrome.exe")
        };
        self.app = profile_name(&self.draft, &name).unwrap_or(&name).to_owned();
        self.trial_app = Some(name);
        self.choose_template(None);
        self.recording_preview = self.gesture_points.len() >= 2;
        Ok(())
    }

    pub(in crate::settings) fn gesture_fix(&self, app: &str, cx: &Context<Self>) -> Option<Button> {
        let policy = self.draft.module_policy(ModuleId::MouseGesture, app);
        if !policy.installed || policy.effective || app.is_empty() {
            return None;
        }
        let label = if policy.excluded {
            "移出排除名单"
        } else {
            "仅在此应用开启"
        };
        let target = app.to_owned();
        Some(
            button(cx, "fix-app-gesture", label, move |settings| {
                fix_gesture_policy(&mut settings.draft, &target, policy.source)?;
                settings.toast(format!("{target} · {label}"));
                Ok(())
            })
            .accessibility_label(format!("{app} · {label}")),
        )
    }

    pub(in crate::settings) fn correct_policy(&mut self, name: &str) -> Result<()> {
        self.choose_app(name)?;
        self.go(3);
        Ok(())
    }

    fn choose_app(&mut self, name: &str) -> Result<()> {
        self.app = open_profile(&mut self.draft, name)?;
        self.clear_controls();
        Ok(())
    }

    fn cache_icon(&mut self, key: &str, icon: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        if self.app_icons.len() >= 128 {
            let stale: Vec<_> = self
                .app_icons
                .drain()
                .filter_map(|(_, icon)| icon)
                .collect();
            for image in stale {
                cx.drop_image(image, None);
            }
        }
        self.app_icons.insert(key.to_lowercase(), icon);
    }

    fn icon_for(&self, name: &str) -> Option<Arc<RenderImage>> {
        if name.chars().any(char::is_uppercase) {
            return self.app_icons.get(&name.to_lowercase()).cloned().flatten();
        }
        self.app_icons.get(name).cloned().flatten()
    }

    fn start_picker(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.error.clear();
        self.cancel_picker();
        self.picker_active = true;
        self.picker_token = self.picker_token.wrapping_add(1);
        let token = self.picker_token;
        // 拖拽期间设置窗口可能不再收到鼠标事件，改为轮询全局左键与光标位置。
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let pressed = crate::pointer::down(VK_LBUTTON.0);
                let point = crate::modules::context::cursor_pos().ok();
                let mut stop = false;
                if this
                    .update(cx, |s, cx| {
                        if !s.picker_active || s.picker_token != token {
                            stop = true;
                            return;
                        }
                        if pressed {
                            s.update_picker_hover(point);
                        } else {
                            stop = true;
                            s.finish_picker(point, cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
                if stop {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn update_picker_hover(&mut self, point: Option<POINT>) {
        let Some(hwnd) = point.and_then(pick_window_at) else {
            if self.picker_hwnd.take().is_some()
                && let Some(overlay) = &self.picker_overlay
            {
                overlay.hide();
            }
            return;
        };
        if self.picker_hwnd == Some(hwnd.0 as isize) {
            return;
        }
        let Some(rect) = window_frame_rect(hwnd) else {
            return;
        };
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        if width > 8192 || height > 8192 {
            return;
        }
        let accent = crate::theme::BrandPalette::resolve(&self.draft.theme).accent;
        let Some(pix) = highlight_pixmap(width, height, accent) else {
            return;
        };
        if self.picker_overlay.is_none() {
            match crate::radial::overlay::Overlay::new(true) {
                Ok(overlay) => self.picker_overlay = Some(overlay),
                Err(e) => {
                    self.error = format!("无法创建窗口高亮层 · {e:#}");
                    return;
                }
            }
        }
        if let Some(overlay) = &self.picker_overlay
            && overlay.show(&pix, rect.left, rect.top, 255).is_ok()
        {
            self.picker_hwnd = Some(hwnd.0 as isize);
        }
    }

    fn finish_picker(&mut self, point: Option<POINT>, cx: &mut Context<Self>) {
        let target = point.and_then(pick_window_at);
        self.cancel_picker();
        if let Some(hwnd) = target {
            self.accept_picked(hwnd, cx);
        }
        cx.notify();
    }

    fn accept_picked(&mut self, hwnd: HWND, cx: &mut Context<Self>) {
        let name = crate::modules::context::process_name(hwnd);
        let Some(key) = process_key(&name) else {
            self.error = "无法识别目标窗口的进程名".into();
            return;
        };
        let path = crate::modules::context::process_path(hwnd).ok();
        let icon = crate::radial::icons::extract(path.as_deref().unwrap_or(&key))
            .ok()
            .and_then(icon_image);
        self.cache_icon(&key, icon, cx);
        self.run_control(|settings| settings.choose_app(&key), cx);
    }

    fn app_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let scanning = self.controls.scan_apps.is_some();
        let expanded = scanning || self.running_apps.is_some();
        let scanning_apps = self.picker_active;
        let scan = Button::new("scan-apps")
            .compact()
            .primary()
            .label(if expanded {
                "收起运行列表"
            } else {
                "添加应用"
            })
            .tooltip("从运行中选择应用")
            .on_click(cx.listener(|s, _, _, cx| {
                if s.controls.scan_apps.take().is_some() || s.running_apps.take().is_some() {
                    cx.notify();
                    return;
                }
                s.error.clear();
                s.controls.scan_apps = Some(cx.spawn(async move |this, cx| {
                    let result = cx.background_spawn(async { scan_running_apps() }).await;
                    let _ = this.update(cx, |s, cx| {
                        s.controls.scan_apps = None;
                        match result {
                            Ok(scanned) => {
                                let mut apps = Vec::with_capacity(scanned.len());
                                for app in scanned {
                                    let icon = app.icon.and_then(icon_image);
                                    s.cache_icon(&app.name, icon.clone(), cx);
                                    apps.push(RunningApp {
                                        name: app.name,
                                        title: app.title,
                                        icon,
                                    });
                                }
                                s.running_apps = Some(apps);
                            }
                            Err(e) => s.error = format!("读取运行中的应用失败 · {e:#}"),
                        }
                        cx.notify();
                    });
                }));
                cx.notify();
            }));
        let border = cx.theme().border;
        let muted = cx.theme().muted;
        let accent = cx.theme().accent;
        let primary = cx.theme().primary;
        let sidebar_accent = cx.theme().sidebar_accent;
        let foreground = cx.theme().foreground;
        let crosshair = div()
            .id("window-picker")
            .h(px(32.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(7.))
            .border_1()
            .border_color(if scanning_apps { primary } else { border })
            .bg(if scanning_apps { sidebar_accent } else { muted })
            .text_size(px(14.))
            .text_color(if scanning_apps { primary } else { foreground })
            .cursor_pointer()
            .when(!scanning_apps, move |line| {
                line.hover(move |style| style.bg(accent))
            })
            .child(
                Icon::empty()
                    .data(icon!(
                        "M12 2v5m0 10v5M2 12h5m10 0h5M4 12a8 8 0 1 0 16 0a8 8 0 1 0-16 0"
                    ))
                    .size(px(16.)),
            )
            .child(if scanning_apps {
                "拖到目标窗口…"
            } else {
                "准星抓窗"
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| s.start_picker(cx)),
            );
        let mut picker = col().gap_3().child(
            row()
                .flex_wrap()
                .child(heading(format!("应用 · {}", self.draft.app_profiles.len())).flex_1())
                .child(link_btn(
                    cx,
                    "manual-app",
                    if self.manual_app {
                        "收起手动输入"
                    } else {
                        "手动输入"
                    },
                    |settings| {
                        settings.manual_app = !settings.manual_app;
                        Ok(())
                    },
                ))
                .child(crosshair)
                .child(scan),
        );
        if self.manual_app {
            let (field, name) = self.new_name("进程名，如 chrome.exe", w, cx);
            let trial_name = name.clone();
            picker = picker.child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(field)
                    .child(button(cx, "new-rule", "添加或打开", move |s| {
                        s.choose_app(&name)
                    }))
                    .when(self.draft.installed(ModuleId::MouseGesture), |r| {
                        r.child(button(cx, "trial-process", "试画手势", move |s| {
                            let target = if trial_name.is_empty() {
                                s.app.clone()
                            } else {
                                trial_name.clone()
                            };
                            s.begin_trial(&target)
                        }))
                    }),
            );
        }
        if scanning {
            return picker.child(note("正在读取运行中的窗口…", cx));
        }
        if self.running_apps.as_ref().is_some_and(Vec::is_empty) {
            return picker.child(note("未找到可选应用", cx));
        }
        if let Some(apps) = &self.running_apps {
            let mut list = col()
                .gap_1()
                .id("running-apps")
                .max_h(px(196.))
                .overflow_y_scroll();
            for app in apps {
                let key = app.name.clone();
                let target = key.clone();
                let selected = app.name.eq_ignore_ascii_case(&self.app);
                let click = div()
                    .id(format!("running-{}", app.name))
                    .flex_1()
                    .min_w_0()
                    .h(px(34.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        primary
                    } else {
                        Hsla::transparent_black()
                    })
                    .when(selected, |d| d.bg(sidebar_accent))
                    .cursor_pointer()
                    .when(!selected, move |d| d.hover(move |s| s.bg(accent)))
                    .child(icon_box(app.icon.clone(), 20., cx))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(13.))
                            .child(app.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(app.title.clone()),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.run_control(|settings| settings.choose_app(&key), cx);
                    }));
                let mut line = row().items_center().gap_1().child(click);
                if self.draft.installed(ModuleId::MouseGesture) {
                    line = line.child(link_btn(
                        cx,
                        format!("trial-running-{target}"),
                        "试画",
                        move |s| s.begin_trial(&target),
                    ));
                }
                list = list.child(line);
            }
            return picker.child(list);
        }
        if self.draft.app_profiles.is_empty() {
            return picker.child(note("暂无应用规则", cx));
        }
        picker
    }

    fn saved_apps(&mut self, wide: bool, cx: &Context<Self>) -> Div {
        const ROW_HEIGHT: f32 = 54.;
        let count = self.app_list.names.len();
        let page = if wide || self.app.is_empty() { 8 } else { 4 };
        if self.app_list.page_size != page {
            self.app_list.page_size = page;
            if let Some(index) = self.app_list.selected {
                self.app_list
                    .scroll
                    .scroll_to_item(index, ScrollStrategy::Nearest);
            }
        }
        let primary = cx.theme().primary;
        let list = uniform_list(
            "saved-apps",
            count,
            cx.processor(move |settings, range: std::ops::Range<usize>, _, cx| {
                let accent = cx.theme().accent;
                let sidebar_accent = cx.theme().sidebar_accent;
                range
                    .filter_map(|index| {
                        let name = settings.app_list.names.get(index)?;
                        let policy = settings.draft.app_profiles.get(name)?;
                        let key = name.clone();
                        let selected = name == &settings.app;
                        let summary = rule_summary(&settings.draft, name, policy);
                        let text = if wide {
                            col().gap_0()
                        } else {
                            row().justify_between()
                        };
                        Some(
                            row()
                                .id(("app", index))
                                .w_full()
                                .aria_label(format!("{name} · {summary}"))
                                .h(px(ROW_HEIGHT))
                                .px_3()
                                .gap_2()
                                .border_color(cx.theme().border.opacity(0.7))
                                .when(index > 0, |line| line.border_t_1())
                                .cursor_pointer()
                                .when(selected, |line| line.bg(sidebar_accent).text_color(primary))
                                .when(!selected, |line| line.hover(move |style| style.bg(accent)))
                                .child(icon_box(settings.icon_for(name), 22., cx))
                                .child(
                                    text.flex_1()
                                        .min_w_0()
                                        .child(div().min_w_0().truncate().child(name.clone()))
                                        .child(
                                            note(summary, cx)
                                                .min_w_0()
                                                .truncate()
                                                .when(!wide, |label| label.max_w(relative(0.52))),
                                        ),
                                )
                                .child(
                                    Icon::empty()
                                        .data(if selected {
                                            icon!("M5 12l4 4L19 6")
                                        } else {
                                            icon!("M9 5l7 7-7 7")
                                        })
                                        .size(px(15.))
                                        .text_color(if selected {
                                            primary
                                        } else {
                                            cx.theme().muted_foreground
                                        }),
                                )
                                .on_click(cx.listener(move |settings, _, window, cx| {
                                    if settings.busy {
                                        return;
                                    }
                                    window.focus(&settings.app_focus, cx);
                                    if settings.app != key {
                                        settings.app.clone_from(&key);
                                        settings.clear_controls();
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.app_list.scroll)
        .h(px(count.min(page) as f32 * ROW_HEIGHT))
        .w_full();
        div().min_w_0().child(
            settings_group(cx)
                .id("app-selector")
                .aria_label(format!("已保存应用 · {count}"))
                .track_focus(&self.app_focus)
                .focus(move |style| style.border_color(primary).border_1())
                .on_key_down(
                    cx.listener(move |settings, event: &KeyDownEvent, window, cx| {
                        if settings.busy
                            || settings.query.is_some()
                            || !settings.app_focus.is_focused(window)
                        {
                            return;
                        }
                        let Some(name) = settings.app_list.navigate(&event.keystroke.key, page)
                        else {
                            return;
                        };
                        if name != &settings.app {
                            settings.app.clone_from(name);
                            settings.clear_controls();
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }),
                )
                .child(list),
        )
    }

    pub fn rules(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        if let Some(options) = self.scheme.clone() {
            return self.scheme_view(options, w, cx);
        }
        let removed = self.app_list.sync(&self.draft, &mut self.app);
        let picker = self.app_picker(w, cx);
        let mut body = col().gap_3().child(picker);
        let count = self.app_list.names.len();
        let show_saved = count > 0
            && (count > 1 || self.app_list.selected.is_none())
            && self.running_apps.is_none()
            && self.controls.scan_apps.is_none();
        if removed && show_saved {
            w.focus(&self.app_focus, cx);
        }
        let wide = show_saved && !self.app.is_empty() && w.viewport_size().width >= px(1120.);
        let list = show_saved.then(|| self.saved_apps(wide, cx));
        let editor = if self.draft.app_profiles.contains_key(&self.app) {
            self.app_editor(w, cx)
        } else if self.app.is_empty() {
            if let Some(list) = list {
                return body.child(list);
            }
            return body;
        } else {
            let name = self.app.clone();
            row()
                .child(heading(name.clone()).min_w_0().truncate())
                .child(button(
                    cx,
                    "add-trial-app",
                    "添加应用规则",
                    move |settings| settings.choose_app(&name),
                ))
        };
        if let Some(list) = list {
            if wide {
                return body.child(
                    row()
                        .items_start()
                        .gap_4()
                        .child(list.w(px(244.)).flex_shrink_0())
                        .child(editor.flex_1().min_w_0()),
                );
            }
            body = body.child(list);
        }
        body.child(editor)
    }

    fn app_editor(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let policy = self.draft.app_profiles[&self.app].clone();
        let title = row()
            .min_w_0()
            .when(self.app_list.names.len() == 1, |header| {
                header.child(icon_box(self.icon_for(&self.app), 22., cx))
            })
            .child(heading(self.app.clone()).flex_1().min_w_0().truncate())
            .when(
                self.draft.installed(ModuleId::MouseGesture)
                    || self.draft.installed(ModuleId::RadialMenu),
                |header| {
                    header.child(button(cx, "add-scheme", "添加方案", |settings| {
                        settings.open_scheme(&settings.app.clone())
                    }))
                },
            )
            .child(
                danger_btn(cx, "delete-rule", "删除规则", |settings| {
                    settings.draft.app_profiles.remove(&settings.app);
                    settings.clear_controls();
                    Ok(())
                })
                .aria_label(format!("删除应用规则 {}", self.app)),
            );
        let scenarios = self.draft.scenario_names();
        let selected = scenarios
            .iter()
            .position(|name| Some(name) == policy.scenario.as_ref())
            .map_or(0, |index| index + 1);
        let mut labels = vec!["跟随全局".to_owned()];
        labels.extend(scenarios.iter().map(|name| {
            if self.draft.scenarios.contains_key(name) {
                format!("自定义 · {name}")
            } else {
                name.clone()
            }
        }));
        let scenario = self.select(
            "rule-scenario",
            labels,
            selected,
            w,
            cx,
            move |settings, index| {
                if let Some(rule) = settings.draft.app_profiles.get_mut(&settings.app) {
                    rule.scenario = (index > 0).then(|| scenarios[index - 1].clone());
                }
            },
        );
        let mut details = settings_group(cx).child(
            settings_row(cx)
                .child("自动场景")
                .child(div().w(px(252.)).child(scenario)),
        );
        if self.draft.installed(ModuleId::RadialMenu) {
            let mut profiles = vec!["跟随全局默认".to_owned()];
            profiles.extend(self.draft.radial.profiles.keys().cloned());
            let index = profiles
                .iter()
                .position(|id| Some(id) == policy.profile_id.as_ref())
                .unwrap_or(0);
            details = details.child(
                settings_row(cx)
                    .border_t_1()
                    .child("灵控圆盘配置")
                    .child(div().flex_1())
                    .child(link_btn(
                        cx,
                        "edit-bound-radial",
                        "编辑圆盘",
                        |settings| {
                            let profile = settings.draft.app_profiles[&settings.app]
                                .profile_id
                                .clone();
                            settings.go(1);
                            settings.pos = Position {
                                profile,
                                ..Default::default()
                            };
                            Ok(())
                        },
                    ))
                    .child(div().w(px(252.)).child(self.select(
                        "rule-profile",
                        profiles.clone(),
                        index,
                        w,
                        cx,
                        move |settings, index| {
                            if let Some(rule) = settings.draft.app_profiles.get_mut(&settings.app) {
                                rule.profile_id = (index > 0).then(|| profiles[index].clone());
                            }
                        },
                    ))),
            );
        }
        for id in ModuleId::builtins().filter(|&id| self.draft.installed(id)) {
            let module_policy = self.draft.module_policy(id, &self.app);
            let mut seg = segment_group(cx);
            let (source, inherited) = match module_policy.scenario_override {
                Some(enabled) => ("跟随场景", enabled),
                None => ("跟随全局", module_policy.global_enabled),
            };
            let inherit = format!("{source} · {}", if inherited { "开" } else { "关" });
            for (value, title) in [
                (None, inherit.as_str()),
                (Some(true), "强制开"),
                (Some(false), "强制关"),
            ] {
                seg = seg.child(
                    tab_button(
                        cx,
                        format!("policy-{id:?}-{value:?}"),
                        title.to_owned(),
                        module_policy.application_override == value,
                        move |s| {
                            if let Some(rule) = s.draft.app_profiles.get_mut(&s.app) {
                                match value {
                                    Some(on) => rule.modules.insert(id, on),
                                    None => rule.modules.remove(&id),
                                };
                            }
                            Ok(())
                        },
                    )
                    .accessibility_label(format!("{} · {title}", id.label())),
                );
            }
            let mut description = row()
                .min_w_0()
                .flex_wrap()
                .child(
                    Icon::empty()
                        .data(module_icon(id))
                        .size(px(18.))
                        .text_color(cx.theme().muted_foreground),
                )
                .child(id.label());
            if !matches!(
                module_policy.source,
                config::ModulePolicySource::ApplicationRule
                    | config::ModulePolicySource::Scenario
                    | config::ModulePolicySource::GlobalDefault
            ) {
                description = description
                    .child(note(rule_status(module_policy), cx).text_color(cx.theme().warning));
            }
            if module_policy.excluded {
                if id == ModuleId::MouseGesture
                    && let Some(fix) = self.gesture_fix(&self.app, cx)
                {
                    description = description.child(fix);
                }
                description = description.child(link_btn(
                    cx,
                    format!("open-exclusions-{id:?}"),
                    "查看排除名单",
                    move |s| {
                        let target = search::module_target(id);
                        s.go(target.view());
                        match target {
                            search::Target::Enhancement { tab, .. } => s.select_enhancement(tab),
                            search::Target::Page(2) => s.advanced = true,
                            search::Target::Page(4) => s.gesture_advanced = true,
                            _ => {}
                        }
                        s.page_scroll.scroll_to_bottom();
                        Ok(())
                    },
                ));
            }
            if id == ModuleId::MouseGesture {
                let exists = gesture_scope(&self.draft.gesture, &self.app).is_some();
                let actions = row()
                    .flex_wrap()
                    .child(link_btn(cx, "trial-selected", "试画手势", |settings| {
                        settings.begin_trial(&settings.app.clone())
                    }))
                    .child(link_btn(
                        cx,
                        "open-app-gestures",
                        if exists {
                            "编辑手势组"
                        } else {
                            "新建手势组"
                        },
                        |settings| {
                            let scope =
                                ensure_gesture_scope(&mut settings.draft.gesture, &settings.app)?;
                            settings.trial_app = None;
                            settings.go(4);
                            settings.open_gesture_rule(scope, None);
                            settings.gesture_groups_open = true;
                            Ok(())
                        },
                    ));
                description = col().gap_1().child(description).child(actions);
            }
            let line = settings_row(cx)
                .flex_wrap()
                .border_t_1()
                .child(description.flex_1().min_w(px(186.)))
                .child(seg.flex_shrink_0());
            details = details.child(line);
        }
        let editor = col().child(title).child(details);
        col()
            .gap_4()
            .child(editor)
            .when(self.draft.installed(ModuleId::MouseGesture), |body| {
                body.child(self.installed_packs(cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, ModuleId, ensure_gesture_scope, open_profile, process_names, rule_status};

    #[test]
    fn app_list_keeps_keyboard_selection_and_refreshes_only_changed_keys() {
        let mut cfg = Config {
            app_profiles: (0..1000)
                .map(|index| (format!("app-{index:04}.exe"), Default::default()))
                .collect(),
            ..Default::default()
        };
        let mut list = super::AppList::default();
        let mut selection = String::new();
        assert!(!list.sync(&cfg, &mut selection));
        assert_eq!(list.navigate("down", 8).unwrap(), "app-0000.exe");
        assert_eq!(list.navigate("up", 8).unwrap(), "app-0999.exe");
        selection = list.navigate("end", 8).unwrap().clone();
        list.sync(&cfg, &mut selection);
        assert_eq!(list.navigate("pageup", 8).unwrap(), "app-0991.exe");
        assert_eq!(list.navigate("home", 8).unwrap(), "app-0000.exe");
        let original = list.names.as_ptr();
        cfg.app_profiles.get_mut(&selection).unwrap().scenario = Some("录屏".into());
        list.invalidate();
        assert!(!list.sync(&cfg, &mut selection));
        assert_eq!(list.names.as_ptr(), original);
        cfg.app_profiles.remove(&selection);
        assert!(list.sync(&cfg, &mut selection));
        assert_eq!(selection, "app-0998.exe");
        selection = "app-0500.exe".into();
        list.sync(&cfg, &mut selection);
        cfg.app_profiles.remove(&selection);
        cfg.app_profiles
            .insert("other.exe".into(), Default::default());
        list.invalidate();
        assert!(list.sync(&cfg, &mut selection));
        assert_eq!(selection, "app-0501.exe");
        assert_eq!(list.navigate("end", 4).unwrap(), "other.exe");
        cfg.app_profiles.clear();
        assert!(list.sync(&cfg, &mut selection));
        assert!(selection.is_empty());
        assert!(list.navigate("down", 8).is_none());
    }

    #[::core::prelude::v1::test]
    fn gesture_fix_only_changes_the_selected_application() -> anyhow::Result<()> {
        use crate::config::ModulePolicySource;
        let mut config = Config::default();
        let id = ModuleId::MouseGesture;
        config.set_enabled(id, false)?;
        config
            .app_profiles
            .entry("Edge.EXE".into())
            .or_default()
            .modules
            .insert(id, false);
        config.gesture.excluded_apps = vec!["EDGE.exe".into(), "other.exe".into()];
        let mut expected = config.clone();
        expected.gesture.excluded_apps.remove(0);
        super::fix_gesture_policy(&mut config, "edge.exe", ModulePolicySource::ExclusionList)?;
        assert!(config == expected);
        assert!(
            super::fix_gesture_policy(&mut config, "edge.exe", ModulePolicySource::ExclusionList)
                .is_err()
        );
        super::fix_gesture_policy(&mut config, "edge.exe", ModulePolicySource::ApplicationRule)?;
        expected
            .app_profiles
            .get_mut("Edge.EXE")
            .unwrap()
            .modules
            .insert(id, true);
        assert!(config == expected);
        assert!(config.enabled_for(id, "edge.exe"));
        assert!(!config.enabled_for(id, "other.exe"));
        assert!(
            super::fix_gesture_policy(&mut config, "", ModulePolicySource::UnknownProcess).is_err()
        );
        Ok(())
    }

    #[test]
    fn app_gestures_reuse_membership_and_never_overwrite_same_named_groups() {
        let mut cfg = Config::default();
        let original = cfg.app_profiles.clone();
        let gesture = &mut cfg.gesture;
        assert_eq!(ensure_gesture_scope(gesture, "msedge.exe").unwrap(), 1);
        assert!(!gesture.app_groups[0].ignore_global);
        assert_eq!(ensure_gesture_scope(gesture, "MSEDGE.EXE").unwrap(), 1);
        gesture.app_groups[0].match_apps = vec!["other.exe".into()];
        assert_eq!(ensure_gesture_scope(gesture, "msedge.exe").unwrap(), 2);
        assert_eq!(gesture.app_groups[0].match_apps, ["other.exe"]);
        assert_ne!(gesture.app_groups[0].name, gesture.app_groups[1].name);
        assert!(cfg.app_profiles == original);
    }

    #[test]
    fn app_picker_filters_duplicates_and_preserves_existing_policy() {
        let names = process_names(
            [
                "",
                "Editor.EXE",
                "editor.exe",
                "b.exe",
                "C:\\bad.exe",
                ".exe",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        assert_eq!(names, ["b.exe", "editor.exe"]);
        let mut cfg = Config::default();
        let id = ModuleId::ClipboardTools;
        cfg.app_profiles
            .entry("Editor.EXE".into())
            .or_default()
            .modules
            .insert(id, true);
        let before = cfg.app_profiles.clone();
        let key = open_profile(&mut cfg, " editor.exe ").unwrap();
        assert_eq!(key, "Editor.EXE");
        assert!(cfg.app_profiles == before);
        assert_eq!(rule_status(cfg.module_policy(id, &key)), "开启 · 应用规则");
        cfg.clipboard.excluded_apps.push("EDITOR.EXE".into());
        assert_eq!(rule_status(cfg.module_policy(id, &key)), "关闭 · 排除名单");
    }

    #[test]
    fn application_rows_explain_the_active_policy_after_switching_scenarios() {
        let mut cfg = Config::default();
        let app = "editor.exe";
        let id = ModuleId::MouseGesture;
        assert_eq!(rule_status(cfg.module_policy(id, app)), "关闭 · 全局开关");
        cfg.app_profiles.entry(app.into()).or_default().scenario = Some("工作".into());
        assert_eq!(rule_status(cfg.module_policy(id, app)), "开启 · 自动场景");
        cfg.app_profiles
            .get_mut(app)
            .unwrap()
            .modules
            .insert(id, false);
        assert_eq!(rule_status(cfg.module_policy(id, app)), "关闭 · 应用规则");
        cfg.app_profiles.get_mut(app).unwrap().modules.remove(&id);
        cfg.app_profiles.get_mut(app).unwrap().scenario = Some("游戏".into());
        assert_eq!(rule_status(cfg.module_policy(id, app)), "关闭 · 自动场景");
        cfg.app_profiles.get_mut(app).unwrap().scenario = None;
        assert_eq!(rule_status(cfg.module_policy(id, app)), "关闭 · 全局开关");
    }
}
