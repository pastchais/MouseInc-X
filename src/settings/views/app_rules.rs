use super::*;
use crate::config::{GestureAppGroup, GestureConfig};
use std::{collections::HashSet, sync::Arc};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
    System::Threading::GetCurrentProcessId,
    UI::{
        Input::KeyboardAndMouse::VK_LBUTTON,
        WindowsAndMessaging::{
            GA_ROOT, GWL_EXSTYLE, GetAncestor, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW, WindowFromPoint,
        },
    },
};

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

fn window_frame_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    let dwm = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        )
    };
    if dwm.is_err() || rect.right <= rect.left || rect.bottom <= rect.top {
        rect = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut rect).ok()? };
    }
    (rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
}

fn pick_window_at(point: POINT) -> Option<HWND> {
    let raw = unsafe { WindowFromPoint(point) };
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

pub(in crate::settings) fn process_key(name: &str) -> Option<String> {
    let name = name.trim().to_lowercase();
    (name.len() > 4
        && name.ends_with(".exe")
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']))
    .then_some(name)
}

#[cfg(test)]
fn process_names(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut names: Vec<_> = names.filter_map(|name| process_key(&name)).collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn open_profile(cfg: &mut Config, name: &str) -> Result<String> {
    let Some(key) = process_key(name) else {
        bail!("请填写进程文件名，如 chrome.exe");
    };
    if let Some(existing) = cfg
        .app_profiles
        .keys()
        .find(|k| k.eq_ignore_ascii_case(&key))
    {
        return Ok(existing.clone());
    }
    cfg.app_profiles.insert(key.clone(), Default::default());
    Ok(key)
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
    let mut name = key.clone();
    let mut suffix = 2;
    while gesture
        .app_groups
        .iter()
        .any(|group| group.name.eq_ignore_ascii_case(&name))
    {
        name = format!("{key} ({suffix})");
        suffix += 1;
    }
    gesture.app_groups.push(GestureAppGroup {
        name,
        match_apps: vec![key],
        ignore_global: false,
        rules: vec![],
    });
    Ok(gesture.app_groups.len())
}

fn rule_status(policy: config::ModulePolicy) -> String {
    use config::ModulePolicySource;
    let source = match policy.source {
        ModulePolicySource::ExclusionList => "排除名单",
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
    pub(super) fn begin_trial(&mut self, name: &str) -> Result<()> {
        self.draft.require_installed(ModuleId::MouseGesture)?;
        let Some(name) = process_key(name) else {
            bail!("请输入有效的进程名，如 chrome.exe")
        };
        self.trial_app = Some(name);
        self.go(4);
        self.choose_template(None);
        self.recording_preview = self.gesture_points.len() >= 2;
        Ok(())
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
        self.app_icons
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .and_then(|(_, icon)| icon.clone())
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
        let before = self.draft.clone();
        if let Err(e) = self.choose_app(&key) {
            self.error = format!("{e:#}");
        } else if before != self.draft {
            self.changed();
        }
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
                .child(heading("应用").flex_1())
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
                        if s.busy {
                            return;
                        }
                        let previous = s.draft.clone();
                        s.error.clear();
                        if let Err(e) = s.choose_app(&key) {
                            s.error = format!("{e:#}");
                        } else if previous != s.draft {
                            s.changed();
                        }
                        cx.notify();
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
        let mut list = settings_group(cx)
            .id("saved-apps")
            .max_h(px(218.))
            .overflow_y_scroll();
        for (index, (name, policy)) in self.draft.app_profiles.iter().enumerate() {
            let key = name.clone();
            let selected = name == &self.app;
            list = list.child(
                settings_row(cx)
                    .id(format!("app-{name}"))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .when(index > 0, |line| line.border_t_1())
                    .when(selected, |line| line.bg(sidebar_accent).text_color(primary))
                    .when(!selected, move |line| {
                        line.hover(move |style| style.bg(accent))
                    })
                    .child(icon_box(self.icon_for(name), 22., cx))
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .child(
                        note(rule_summary(&self.draft, name, policy), cx)
                            .max_w(relative(0.52))
                            .truncate(),
                    )
                    .child(
                        Icon::empty()
                            .data(if selected {
                                icon!("M6 9l6 6 6-6")
                            } else {
                                icon!("M9 5l7 7-7 7")
                            })
                            .size(px(16.))
                            .text_color(if selected {
                                primary
                            } else {
                                cx.theme().muted_foreground
                            }),
                    )
                    .on_click(cx.listener(move |settings, _, _, cx| {
                        if settings.busy || settings.app == key {
                            return;
                        }
                        settings.app.clone_from(&key);
                        settings.clear_controls();
                        cx.notify();
                    })),
            );
        }
        picker.child(list)
    }

    pub fn rules(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        if let Some(options) = self.scheme.clone() {
            return self.scheme_view(options, w, cx);
        }
        let body = col().gap_5().child(self.app_picker(w, cx));
        let Some(policy) = self.draft.app_profiles.get(&self.app).cloned() else {
            return body;
        };
        let title = row()
            .min_w_0()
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
                    settings.app = settings
                        .draft
                        .app_profiles
                        .keys()
                        .next()
                        .cloned()
                        .unwrap_or_default();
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
            let inherit = if module_policy.scenario_override.is_some() {
                "跟随场景"
            } else {
                "跟随全局"
            };
            for (value, title) in [
                (None, inherit),
                (Some(true), "强制开启"),
                (Some(false), "强制关闭"),
            ] {
                seg = seg.child(segment(
                    cx,
                    format!("{id:?}-{title}"),
                    title,
                    policy.modules.get(&id).copied() == value,
                    move |s| {
                        if let Some(rule) = s.draft.app_profiles.get_mut(&s.app) {
                            match value {
                                Some(on) => rule.modules.insert(id, on),
                                None => rule.modules.remove(&id),
                            };
                        }
                        Ok(())
                    },
                ));
            }
            let mut description = row().min_w(px(186.)).flex_wrap().child(id.label()).child(
                note(rule_status(module_policy), cx).when(module_policy.excluded, |label| {
                    label.text_color(cx.theme().warning)
                }),
            );
            if module_policy.excluded {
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
            let line = settings_row(cx)
                .flex_wrap()
                .border_t_1()
                .child(description.flex_1())
                .when(id == ModuleId::MouseGesture, |line| {
                    let exists = gesture_scope(&self.draft.gesture, &self.app).is_some();
                    line.child(link_btn(cx, "trial-selected", "试画手势", |settings| {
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
                    ))
                })
                .child(seg.flex_shrink_0());
            details = details.child(line);
        }
        let editor = col().child(title).child(details);
        body.child(editor)
            .when(self.draft.installed(ModuleId::MouseGesture), |body| {
                body.child(self.installed_packs(cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, ModuleId, ensure_gesture_scope, open_profile, process_names, rule_status};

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
