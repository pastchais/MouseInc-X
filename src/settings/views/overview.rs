use super::*;
use config::{MAX_TRAY_PINS, TrayPin};

fn detail(cfg: &Config, id: ModuleId, cx: &App) -> Div {
    let text = match id {
        ModuleId::PointerLocator => {
            let pointer = &cfg.pointer;
            match (pointer.fast_move_enabled, pointer.shake_enabled) {
                (true, true) => "快甩、摇动".into(),
                (true, false) => format!("快甩 {:.0}%", pointer.fast_move_ratio * 100.),
                (false, true) => "摇动".into(),
                _ => "未启用".into(),
            }
        }
        ModuleId::RadialMenu => return keycaps(&cfg.radial.hotkey, cx),
        ModuleId::MouseGesture => {
            let label = gesture::trigger_label(&cfg.gesture);
            if cfg
                .gesture
                .triggers
                .iter()
                .filter(|binding| binding.enabled)
                .count()
                == 1
            {
                return keycaps(&label, cx);
            }
            label
        }
        ModuleId::Hotkeys => format!("{} 条", cfg.hotkeys.rules.len()),
        ModuleId::WheelEdge => {
            let edges = &cfg.wheel_edge;
            let count = [&edges.left, &edges.right, &edges.top, &edges.bottom]
                .into_iter()
                .filter(|edge| edge.valid)
                .count();
            format!("{count} 边缘")
        }
        ModuleId::HotCorner => format!("{} ms", cfg.hot_corner.dwell_ms),
        ModuleId::WindowEnhance => {
            let options = &cfg.window_enhance;
            let count = [
                options.alt_drag,
                options.alt_resize,
                options.wheel_through,
                options.wheel_natural,
                options.snap.enabled,
            ]
            .into_iter()
            .filter(|enabled| *enabled)
            .count();
            format!("{count} 项")
        }
        ModuleId::ClipboardTools => format!("最多 {} 条", cfg.clipboard.max_items),
        ModuleId::BongoCat => cfg.pet.model.label().into(),
        ModuleId::LiveEcho => {
            return row()
                .child(note(format!("{} ms", cfg.live_echo.hold_ms), cx))
                .child(
                    presentation::echo_marker(cfg.live_echo.position, cx)
                        .id("overview-echo")
                        .role(Role::Image)
                        .aria_label(presentation::position_label(cfg.live_echo.position)),
                );
        }
        ModuleId::SuperDrag => {
            let label = match cfg.drag_tools.edge {
                crate::drag_tools::Edge::Left => "左侧停靠",
                crate::drag_tools::Edge::Right => "右侧停靠",
            };
            return row().child(
                drag_tools::dock_marker(cfg.drag_tools.edge, cx)
                    .id("overview-dock")
                    .role(Role::Image)
                    .aria_label(label),
            );
        }
        ModuleId::SelectionBar if cfg.drag_tools.local_only => "仅复制".into(),
        ModuleId::SelectionBar => "复制、搜索".into(),
    };
    note(text, cx)
}

fn app_module_profile(
    cfg: &Config,
    id: ModuleId,
    selected: &str,
    foreground: Option<&str>,
) -> Option<String> {
    for name in [Some(selected), foreground].into_iter().flatten() {
        if let Some(key) = super::app_rules::profile_name(cfg, name) {
            return Some(key.to_owned());
        }
    }
    let policies = cfg.application_policies(id);
    let mut candidates = policies
        .into_iter()
        .filter(|(name, enabled)| !name.is_empty() && *enabled);
    let (single, _) = candidates.next()?;
    candidates.next().is_none().then_some(single)
}

fn exception_target(id: ModuleId, label: &str) -> search::Target {
    match label {
        "仅按应用" => search::Target::Page(3),
        "核心不匹配" | "核心需更新" => search::Target::Page(search::ABOUT),
        _ => search::module_target(id),
    }
}

fn module_enabled(cfg: &Config, id: ModuleId) -> bool {
    if id == ModuleId::BongoCat {
        return cfg.installed(id) && cfg.modules[&id];
    }
    cfg.configured(id)
}

fn module_exception(
    cfg: &Config,
    status: &Status,
    busy: bool,
    id: ModuleId,
) -> Option<(&'static str, bool)> {
    if !cfg.installed(id) {
        return None;
    }
    if status.compatibility_error.is_some() {
        return module_enabled(cfg, id).then_some(("核心不匹配", true));
    }
    if id == ModuleId::BongoCat && cfg.modules[&id] && status.online {
        if !status.supports_pet {
            return Some(("核心需更新", true));
        }
        if status.pet_error.is_some() {
            return Some((
                if status.running.contains(&id) {
                    "桌宠异常"
                } else {
                    "桌宠未启动"
                },
                true,
            ));
        }
        if status.running.contains(&id) {
            return None;
        }
        return Some((status.pause_label().unwrap_or("启动中"), false));
    }
    let app_only = !cfg.modules[&id] && module_enabled(cfg, id);
    if app_only {
        return Some(("仅按应用", false));
    }
    if !cfg.modules[&id] {
        return None;
    }
    if status.online && status.paused {
        return Some((status.pause_label().unwrap_or("已暂停"), false));
    }
    if !status.online {
        return None;
    }
    if id == ModuleId::Hotkeys && !status.hotkey_conflicts.is_empty() {
        return Some(("热键冲突", true));
    }
    if id == ModuleId::RadialMenu && status.hotkey_error.is_some() {
        return Some(("热键冲突", true));
    }
    if cfg.listener_blocked_by_recording(id) {
        return Some(("录屏保护中", false));
    }
    if !busy && !status.running.contains(&id) {
        return Some(("需要修复", true));
    }
    None
}

fn status_badge(label: &'static str, issue: bool, cx: &App) -> Div {
    let color = if issue {
        cx.theme().danger
    } else if matches!(label, "仅按应用" | "已暂停" | "全屏自动暂停") {
        cx.theme().warning
    } else {
        cx.theme().muted_foreground
    };
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .px_2()
        .py(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(color.opacity(0.32))
        .bg(color.opacity(0.12))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(label)
}

impl Settings {
    fn module_exception(&self, id: ModuleId) -> Option<(&'static str, bool)> {
        module_exception(&self.draft, &self.status, self.busy, id)
    }

    pub(crate) fn open_app_only_rule(
        &mut self,
        id: ModuleId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id == ModuleId::MouseGesture
            && let Some(target) = self.trial_target()
            && super::app_rules::profile_name(&self.draft, target).is_none()
        {
            self.jump(search::Target::AppTrial(target.to_owned()), window, cx);
            return;
        }
        self.app = app_module_profile(&self.draft, id, &self.app, self.foreground_app.as_deref())
            .unwrap_or_default();
        self.jump(exception_target(id, "仅按应用"), window, cx);
    }

    fn fix_exception(
        &mut self,
        id: ModuleId,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if label == "仅按应用" {
            self.open_app_only_rule(id, window, cx);
            return;
        }
        if id == ModuleId::Hotkeys
            && label == "热键冲突"
            && let Some(item) =
                super::enhance::hotkey_issues(&self.draft, &self.status.hotkey_conflicts)
                    .into_iter()
                    .find_map(|(_, target)| target)
        {
            self.jump(search::Target::Enhancement { tab: 0, item }, window, cx);
            return;
        }
        self.jump(exception_target(id, label), window, cx);
    }

    fn exception_badge(
        &self,
        id: ModuleId,
        label: &'static str,
        issue: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let badge = status_badge(label, issue, cx).id(SharedString::from(format!("badge-{id:?}")));
        if !issue && label != "仅按应用" {
            return badge;
        }
        badge
            .cursor_pointer()
            .aria_label(format!("{label} {}", id.label()))
            .on_click(cx.listener(move |settings, _, window, cx| {
                settings.fix_exception(id, label, window, cx)
            }))
    }

    pub fn overview_filter(&self, cx: &Context<Self>) -> Div {
        let installed = ModuleId::AVAILABLE
            .into_iter()
            .filter(|&id| self.draft.installed(id))
            .count();
        if self.managing {
            return note(
                format!("已安装 {installed} / {}", ModuleId::AVAILABLE.len()),
                cx,
            );
        }
        let configured = ModuleId::AVAILABLE
            .into_iter()
            .filter(|&id| module_enabled(&self.draft, id))
            .count();
        let count = format!("已配置 {configured} / {installed}");
        let mut filter = segment_group(cx);
        for (only, title) in [(false, "全部"), (true, count.as_str())] {
            filter = filter.child(tab_button(
                cx,
                format!("filter-{only}"),
                title.to_owned(),
                self.enabled_only == only,
                move |settings| {
                    settings.enabled_only = only;
                    Ok(())
                },
            ));
        }
        filter
    }

    pub fn overview(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut body = col()
            .w_full()
            .gap_5()
            .when(w.viewport_size().height < px(700.), |body| body.gap_3());
        let mut bar = row().flex_wrap().gap_2();
        let manage = button(
            cx,
            "manage",
            if self.managing {
                "完成管理"
            } else {
                "管理模块"
            },
            |settings| {
                settings.managing = !settings.managing;
                settings.enabled_only = false;
                settings.removing = None;
                Ok(())
            },
        );
        if self.show_setup_completion && !self.managing {
            let mut completion = card(cx).child(heading("起始配置已保存"));
            let trials = crate::settings::setup::immediate_trials(&self.draft);
            let has_trials = !trials.is_empty();
            if has_trials {
                let mut actions = row().flex_wrap().gap_2();
                for (kind, label) in trials {
                    actions =
                        actions.child(button(cx, format!("setup-try-{kind:?}"), label, move |s| {
                            s.show_setup_completion = false;
                            s.start_practice(kind)
                        }));
                }
                completion = completion.child(actions);
            }
            completion = completion.child(button(
                cx,
                "setup-manage-modules",
                if !has_trials {
                    "管理模块"
                } else {
                    "进入设置中心"
                },
                move |s| {
                    s.show_setup_completion = false;
                    s.go(0);
                    if !has_trials {
                        s.managing = true;
                    }
                    Ok(())
                },
            ));
            body = body.child(completion);
        }
        let visible = |id: &ModuleId| {
            if self.enabled_only {
                return module_enabled(&self.draft, *id);
            }
            self.managing || self.draft.installed(*id)
        };
        let (core, enhancements): (Vec<_>, Vec<_>) = ModuleId::AVAILABLE
            .into_iter()
            .filter(|id| !search::EXTENSION_NAV.contains(id))
            .filter(visible)
            .partition(|&id| {
                self.managing || matches!(search::module_target(id), search::Target::Page(_))
            });
        let extensions: Vec<_> = search::EXTENSION_NAV.into_iter().filter(visible).collect();
        let has_core = !core.is_empty() || !enhancements.is_empty();
        if has_core {
            bar = bar.child(heading("核心功能"));
        }
        if self.managing {
            body = body
                .child(row().justify_end().child(manage))
                .child(self.tray_pins(w, cx));
        } else {
            bar = bar
                .child(div().flex_1())
                .child(link_btn(cx, "open-practice", "桌面练习", |settings| {
                    settings.go(8);
                    Ok(())
                }))
                .child(
                    Button::new("open-privacy")
                        .compact()
                        .label(if self.draft.recording_privacy.is_some() {
                            "录屏保护中"
                        } else {
                            "录屏保护"
                        })
                        .on_click(cx.listener(|settings, _, window, cx| {
                            settings.jump(
                                search::Target::Setting(search::Setting::RecordingPrivacy),
                                window,
                                cx,
                            );
                        })),
                )
                .child(manage);
        }
        if has_core {
            let mut group = self.module_list(&core, cx);
            if !enhancements.is_empty() {
                group = group.child(self.enhancement_summary(&enhancements, !core.is_empty(), cx));
            }
            body = body.child(col().gap_2().child(bar).child(group));
        } else {
            body = body.child(bar);
            if extensions.is_empty() {
                return body.child(note("没有已配置的模块", cx));
            }
        }
        if !extensions.is_empty() {
            let title =
                row()
                    .justify_between()
                    .child(heading("扩展功能"))
                    .when(!self.managing, |header| {
                        header.child(link_btn(
                            cx,
                            "manage-extensions",
                            "管理扩展",
                            |settings| {
                                settings.go(9);
                                Ok(())
                            },
                        ))
                    });
            body = body.child(
                col()
                    .gap_2()
                    .child(title)
                    .child(self.module_list(&extensions, cx)),
            );
        }
        if self.managing {
            body = body.child(self.maintenance_modules(cx));
        }
        body
    }

    fn enhancement_summary(&self, modules: &[ModuleId], divider: bool, cx: &Context<Self>) -> Div {
        let enabled = modules
            .iter()
            .filter(|&&id| module_enabled(&self.draft, id))
            .count();
        let problem = modules
            .iter()
            .filter_map(|&id| {
                self.module_exception(id)
                    .map(|(label, issue)| (id, label, issue))
            })
            .find(|(_, _, issue)| *issue);
        let hover = cx.theme().primary;
        settings_row(cx)
            .when(divider, |line| line.border_t_1())
            .gap_4()
            .child(
                row()
                    .id("overview-enhancements")
                    .flex_1()
                    .h(px(36.))
                    .gap_3()
                    .cursor_pointer()
                    .hover(move |style| style.text_color(hover))
                    .child(
                        Icon::empty()
                            .data(nav_svg(5))
                            .size(px(19.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(PAGES[5])
                    .child(div().flex_1())
                    .child(note(format!("已配置 {enabled} 项"), cx))
                    .when_some(problem, |line, (id, label, issue)| {
                        line.child(self.exception_badge(id, label, issue, cx))
                    })
                    .on_click(cx.listener(|settings, _, window, cx| {
                        settings.jump(search::Target::Page(5), window, cx)
                    })),
            )
            .child(
                Button::new("open-enhancements")
                    .compact()
                    .ghost()
                    .icon(Icon::empty().data(icon!("M9 5l7 7-7 7")))
                    .accessibility_label("打开效率增强设置")
                    .on_click(cx.listener(|settings, _, window, cx| {
                        settings.jump(search::Target::Page(5), window, cx)
                    })),
            )
    }

    fn trial_target(&self) -> Option<&str> {
        if self.app.is_empty() {
            self.foreground_app.as_deref()
        } else {
            Some(&self.app)
        }
    }

    fn toggle_overview_trial(&mut self) -> Result<()> {
        if self.overview_trial {
            self.overview_trial = false;
            self.gesture_drawing = false;
            return Ok(());
        }
        let target = self
            .trial_target()
            .map(str::to_owned)
            .or_else(|| app_module_profile(&self.draft, ModuleId::MouseGesture, "", None));
        if let Some(target) = target {
            self.prepare_trial(&target)?;
        } else {
            self.gesture_template = None;
            self.trial_app = None;
            self.gesture_scope = Some(0);
            self.gesture_tab = 0;
        }
        self.overview_trial = true;
        Ok(())
    }

    fn overview_gesture_pad(&self, app: &str, cx: &Context<Self>) -> Div {
        use crate::settings::gesture_canvas::Trial;
        let mut trial = Trial::default();
        let title = if app.is_empty() { "全局规则" } else { app };
        let mut info = col().min_w_0().flex_1().gap_2().child(
            row()
                .flex_wrap()
                .child(heading(title.to_owned()).flex_1().min_w_0().truncate())
                .child(link_btn(
                    cx,
                    "trial-app-switch",
                    "切换应用",
                    |settings| {
                        settings.go(3);
                        Ok(())
                    },
                )),
        );
        if !app.is_empty() {
            let policy = self.draft.module_policy(ModuleId::MouseGesture, app);
            if policy.effective || self.gesture_points.is_empty() || self.gesture_drawing {
                info = info.child(note(super::app_rules::rule_status(policy), cx));
            }
        }
        if self.status.ready() && self.status.paused {
            if self.status.manual_paused {
                info = info.child(button(
                    cx,
                    "trial-resume",
                    "恢复常驻核心",
                    |settings| {
                        settings.submit(Job::Pause(false));
                        Ok(())
                    },
                ));
            } else if let Some(reason) = self.status.pause_label() {
                info = info.child(note(reason, cx));
            }
        }
        if !self.gesture_drawing && !self.gesture_points.is_empty() {
            trial = Trial::evaluate(&self.draft.gesture, &self.gesture_points);
            let bindings =
                crate::gesture::resolver::resolve(&self.draft, (!app.is_empty()).then_some(app));
            let matched = trial.select_binding(&bindings);
            info = info.child(heading(trial.summary(&self.draft, app, matched)));
            if let Some(rule) = matched.filter(|_| !app.is_empty()) {
                info = info.child(self.app_rule_actions(app, rule, cx));
            }
        }
        let target = app.to_owned();
        info = info.child(
            row()
                .flex_wrap()
                .when_some(self.gesture_fix(app, cx), |actions, fix| actions.child(fix))
                .child(link_btn(
                    cx,
                    "trial-editor",
                    "查看手势规则",
                    move |settings| {
                        if target.is_empty() {
                            settings.go(4);
                            return Ok(());
                        }
                        settings.begin_trial(&target)
                    },
                )),
        );
        row()
            .items_start()
            .gap_5()
            .p_4()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(self.trial_board(&trial, cx).flex_shrink_0())
            .child(info)
    }

    pub(super) fn module_list(&self, ids: &[ModuleId], cx: &Context<Self>) -> Div {
        let mut group = settings_group(cx);
        for (position, &id) in ids.iter().enumerate() {
            let present = self.draft.installed(id);
            let removing = self.removing == Some(id);
            let name = row()
                .flex_1()
                .min_w_0()
                .gap_3()
                .child(
                    Icon::empty()
                        .data(module_icon(id))
                        .size(px(19.))
                        .flex_shrink_0()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(div().flex_shrink_0().child(id.label()))
                .child(div().flex_1())
                .when(!removing && present, |name| {
                    if id == ModuleId::MouseGesture
                        && self.view == 0
                        && !self.managing
                        && !self.overview_trial
                        && let Some(app) = self.trial_target()
                        && let Some(reason) =
                            crate::gesture::resolver::blocked_reason(&self.draft, app)
                    {
                        return name
                            .child(note(app.to_owned(), cx).min_w_0().truncate())
                            .child(
                                note(reason, cx)
                                    .text_color(cx.theme().warning)
                                    .flex_shrink_0(),
                            );
                    }
                    name.child(detail(&self.draft, id, cx).flex_shrink_0())
                });
            let mut line = settings_row(cx)
                .gap_4()
                .when(position > 0, |line| line.border_t_1());
            if !present || self.managing || removing {
                line = line.child(name);
            } else {
                let hover = cx.theme().primary;
                line = line.child(
                    name.id(SharedString::from(format!("open-{id:?}")))
                        .h(px(36.))
                        .cursor_pointer()
                        .hover(move |style| style.text_color(hover))
                        .on_click(cx.listener(move |settings, _, window, cx| {
                            settings.jump(search::module_target(id), window, cx)
                        })),
                );
            }
            if removing {
                line = line
                    .child(
                        button(cx, format!("cancel-remove-{id:?}"), "取消", |settings| {
                            settings.removing = None;
                            Ok(())
                        })
                        .accessibility_label(format!("取消移除 {}", id.label())),
                    )
                    .child(
                        danger_btn(
                            cx,
                            format!("remove-confirm-{id:?}"),
                            "确认移除",
                            move |settings| settings.set_module_installed(id, false),
                        )
                        .aria_label(format!("确认移除 {}", id.label())),
                    );
            } else if !present {
                line = line.child(
                    button(cx, format!("install-{id:?}"), "添加", move |settings| {
                        settings.set_module_installed(id, true)
                    })
                    .accessibility_label(format!("添加 {}", id.label())),
                );
            } else {
                if !self.managing {
                    if let Some((label, issue)) = self.module_exception(id)
                        && self.status.pause_label() != Some(label)
                        && self.status.compatibility_error.is_none()
                    {
                        line = line.child(self.exception_badge(id, label, issue, cx));
                    }
                    if id == ModuleId::MouseGesture && self.view == 0 {
                        let label = if self.overview_trial {
                            "收起试画"
                        } else {
                            "试画手势"
                        };
                        line = line.child(
                            button(cx, "overview-trial", label, Settings::toggle_overview_trial)
                                .ghost(),
                        );
                    }
                    let mut open = Button::new(SharedString::from(format!("edit-{id:?}")))
                        .compact()
                        .ghost()
                        .accessibility_label(format!("打开 {} 设置", id.label()))
                        .on_click(cx.listener(move |settings, _, window, cx| {
                            settings.jump(search::module_target(id), window, cx)
                        }));
                    if self.view == 9 {
                        open = open.label("设置");
                    } else {
                        open = open.icon(Icon::empty().data(icon!("M9 5l7 7-7 7")));
                    }
                    line = line
                        .child(module_switch(cx, id, self.draft.modules[&id]))
                        .child(open);
                }
                if self.managing || self.view == 9 {
                    line = line.child(
                        button(cx, format!("remove-{id:?}"), "移除", move |settings| {
                            settings.removing = Some(id);
                            Ok(())
                        })
                        .ghost()
                        .accessibility_label(format!("移除 {}", id.label())),
                    );
                }
            }
            if id == ModuleId::BongoCat && !present {
                line = self.anchor_setting(search::Setting::PetInstall, line, cx);
            }
            group = group.child(line);
            if id == ModuleId::MouseGesture && present && self.overview_trial && !self.managing {
                group = group.child(
                    self.overview_gesture_pad(self.trial_app.as_deref().unwrap_or_default(), cx),
                );
            }
        }
        group
    }

    fn set_module_installed(&mut self, id: ModuleId, installed: bool) -> Result<()> {
        self.draft.set_installed(id, installed)?;
        self.removing = None;
        self.clear_controls();
        if installed && id == ModuleId::BongoCat {
            self.go(search::BONGOCAT);
        }
        if !installed && id == ModuleId::ClipboardTools {
            self.clipboard_items.clear();
        }
        if installed {
            self.toast(format!("已添加 {}", id.label()));
        }
        Ok(())
    }

    fn tray_pins(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let pins = self.draft.tray_pins.clone();
        let mut options: Vec<_> = ModuleId::AVAILABLE
            .into_iter()
            .map(|module| TrayPin::ToggleModule { module })
            .chain([TrayPin::OpenRadial])
            .filter(|pin| self.draft.tray_pin_available(*pin) || pins.contains(pin))
            .collect();
        options.sort_by_key(|pin| pin.label());
        let mut slots = row().flex_wrap().gap_3();
        for (slot, key) in ["tray-pin-first", "tray-pin-second"]
            .into_iter()
            .enumerate()
        {
            if slot > pins.len() {
                break;
            }
            let current = pins.get(slot).copied();
            let mut choices = vec![None];
            choices.extend(
                options
                    .iter()
                    .copied()
                    .filter(|pin| Some(*pin) == current || !pins.contains(pin))
                    .map(Some),
            );
            let labels = choices
                .iter()
                .map(|pin| match pin {
                    None => "不置顶".into(),
                    Some(pin) if !self.draft.tray_pin_available(*pin) => {
                        format!("{}（暂不可用）", pin.label())
                    }
                    Some(pin) => pin.label().into(),
                })
                .collect();
            let index = choices
                .iter()
                .position(|choice| *choice == current)
                .unwrap_or_default();
            let select = self.select(key, labels, index, w, cx, move |s, i| {
                if s.busy {
                    return;
                }
                let pins = &mut s.draft.tray_pins;
                match choices[i] {
                    Some(pin) if slot < pins.len() => pins[slot] = pin,
                    Some(pin) if slot == pins.len() && pins.len() < MAX_TRAY_PINS => pins.push(pin),
                    None if slot < pins.len() => {
                        pins.remove(slot);
                    }
                    _ => return,
                }
                s.clear_tray_pins();
            });
            slots = slots.child(
                col()
                    .gap_1()
                    .min_w(px(156.))
                    .child(note(if slot == 0 { "置顶 1" } else { "置顶 2" }, cx))
                    .child(select),
            );
        }
        card(cx)
            .child(heading("托盘置顶"))
            .child(slots.when(pins.len() == MAX_TRAY_PINS, |d| {
                d.child(button(cx, "tray-pin-swap", "交换顺序", |s| {
                    s.draft.tray_pins.swap(0, 1);
                    s.clear_tray_pins();
                    Ok(())
                }))
            }))
    }

    fn clear_tray_pins(&mut self) {
        self.controls.selects.remove("tray-pin-first");
        self.controls.selects.remove("tray-pin-second");
    }

    pub fn practice_page(&self, cx: &Context<Self>) -> Div {
        use practice::Kind::*;
        let mut list = settings_group(cx);
        let mut count = 0;
        for kind in [Pointer, Radial, Gesture(0), WheelEdge, HotCorner, Window] {
            let id = kind.module();
            if !self.draft.installed(id) {
                continue;
            }
            count += 1;
            list = list.child(
                settings_row(cx)
                    .when(count > 1, |line| line.border_t_1())
                    .child(
                        Icon::empty()
                            .data(module_icon(id))
                            .size(px(19.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(div().flex_1().child(id.label()))
                    .child(detail(&self.draft, id, cx))
                    .when(id == ModuleId::MouseGesture, |line| {
                        line.child(link_btn(cx, "try-gesture", "试画手势", |settings| {
                            settings.go(4);
                            settings.trial_app = None;
                            settings.choose_template(None);
                            Ok(())
                        }))
                    })
                    .child(practice_button(cx, kind)),
            );
        }
        if count == 0 {
            list = list.child(button(
                cx,
                "install-practice",
                "选择要添加的模块",
                |s| {
                    s.go(0);
                    s.managing = true;
                    Ok(())
                },
            ));
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn configured_modules_include_recording_suspended_and_app_only_entries() -> anyhow::Result<()> {
        let mut cfg = Config::default();
        let clipboard = ModuleId::ClipboardTools;
        let bay = ModuleId::SuperDrag;
        cfg.set_installed(bay, true)?;
        cfg.set_enabled(bay, false)?;
        cfg.app_profiles
            .entry("editor.exe".into())
            .or_default()
            .modules
            .insert(bay, true);
        cfg.set_enabled(clipboard, true)?;
        let enabled = |cfg: &Config| {
            ModuleId::AVAILABLE
                .into_iter()
                .filter(|&id| module_enabled(cfg, id))
                .collect::<Vec<_>>()
        };
        let before = enabled(&cfg);
        assert!(before.contains(&bay) && before.contains(&clipboard));
        cfg.recording_privacy = Some(Default::default());
        assert_eq!(enabled(&cfg), before);
        assert!(!cfg.needs_listener(clipboard) && !cfg.needs_listener(bay));
        assert_eq!(
            module_exception(&cfg, &Status::default(), false, bay),
            Some(("仅按应用", false))
        );
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn privacy_suspension_is_not_reported_as_a_broken_module() -> anyhow::Result<()> {
        let mut cfg = Config {
            recording_privacy: Some(Default::default()),
            ..Config::default()
        };
        let mut runtime = Status::default();
        runtime.online = true;
        for id in [
            ModuleId::ClipboardTools,
            ModuleId::SelectionBar,
            ModuleId::SuperDrag,
            ModuleId::LiveEcho,
        ] {
            cfg.set_installed(id, true)?;
            cfg.set_enabled(id, true)?;
            assert!(!cfg.needs_listener(id));
            assert_eq!(
                module_exception(&cfg, &runtime, false, id),
                Some(("录屏保护中", false))
            );
        }
        cfg.demo_shortcuts
            .insert(crate::presentation::Shortcut::Save);
        assert!(cfg.needs_listener(ModuleId::LiveEcho));
        assert_eq!(
            module_exception(&cfg, &runtime, false, ModuleId::LiveEcho),
            Some(("需要修复", true))
        );
        cfg.live_echo.keyboard = false;
        assert!(!cfg.needs_listener(ModuleId::LiveEcho));
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn module_status_describes_install_enable_and_runtime_states() -> anyhow::Result<()> {
        let mut cfg = Config::default();
        let mut runtime = Status::default();
        let id = ModuleId::ClipboardTools;
        cfg.set_installed(id, false)?;
        assert_eq!(module_exception(&cfg, &runtime, false, id), None);
        cfg.set_installed(id, true)?;
        assert_eq!(module_exception(&cfg, &runtime, false, id), None);
        cfg.set_enabled(id, true)?;
        assert_eq!(module_exception(&cfg, &runtime, false, id), None);

        runtime.online = true;
        assert_eq!(
            module_exception(&cfg, &runtime, false, id),
            Some(("需要修复", true))
        );
        runtime.running.push(id);
        assert_eq!(module_exception(&cfg, &runtime, false, id), None);

        runtime.paused = true;
        assert_eq!(
            module_exception(&cfg, &runtime, false, id),
            Some(("已暂停", false))
        );
        runtime.fullscreen_paused = true;
        assert_eq!(
            module_exception(&cfg, &runtime, false, id),
            Some(("全屏自动暂停", false))
        );
        runtime.manual_paused = true;
        assert_eq!(
            module_exception(&cfg, &runtime, false, id),
            Some(("已暂停", false))
        );
        runtime.manual_paused = false;
        runtime.fullscreen_paused = false;
        runtime.paused = false;

        runtime.compatibility_error = Some("需更新".into());
        assert_eq!(
            module_exception(&cfg, &runtime, false, id),
            Some(("核心不匹配", true))
        );
        runtime.compatibility_error = None;

        cfg.set_enabled(id, false)?;
        cfg.app_profiles
            .entry("editor.exe".into())
            .or_default()
            .modules
            .insert(id, true);
        assert_eq!(
            module_exception(&cfg, &runtime, false, id),
            Some(("仅按应用", false))
        );

        let mut cfg = Config::default();
        cfg.set_enabled(ModuleId::Hotkeys, true)?;
        runtime.running.push(ModuleId::Hotkeys);
        runtime.hotkey_conflicts.push("Ctrl+K 冲突".into());
        assert_eq!(
            module_exception(&cfg, &runtime, false, ModuleId::Hotkeys),
            Some(("热键冲突", true))
        );
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn app_only_uses_an_explicit_target_or_a_unique_match() -> anyhow::Result<()> {
        let mut cfg = Config::default();
        let id = ModuleId::MouseGesture;
        cfg.set_enabled(id, false)?;
        for name in ["alpha.exe", "beta.exe", "edge.exe"] {
            cfg.app_profiles
                .entry(name.into())
                .or_default()
                .modules
                .insert(id, true);
        }
        cfg.gesture.excluded_apps.push("EDGE.EXE".into());
        assert_eq!(app_module_profile(&cfg, id, "", None), None);
        assert_eq!(
            app_module_profile(&cfg, id, "", Some("BETA.EXE")).as_deref(),
            Some("beta.exe")
        );
        assert_eq!(
            app_module_profile(&cfg, id, "edge.exe", Some("beta.exe")).as_deref(),
            Some("edge.exe")
        );
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn app_only_badge_resolves_the_profile_that_enables_the_module() -> anyhow::Result<()> {
        let mut cfg = Config::default();
        let id = ModuleId::ClipboardTools;
        cfg.set_enabled(id, false)?;
        assert_eq!(app_module_profile(&cfg, id, "", None), None);
        cfg.app_profiles
            .entry("editor.exe".into())
            .or_default()
            .modules
            .insert(id, true);
        assert_eq!(
            app_module_profile(&cfg, id, "", None).as_deref(),
            Some("editor.exe")
        );

        cfg.app_profiles.clear();
        cfg.scenarios
            .insert("专注".into(), [(id, true)].into_iter().collect());
        cfg.app_profiles
            .entry("player.exe".into())
            .or_default()
            .scenario = Some("专注".into());
        assert_eq!(
            app_module_profile(&cfg, id, "", None).as_deref(),
            Some("player.exe")
        );

        cfg.app_profiles.clear();
        cfg.scenarios
            .insert("休息".into(), [(id, false)].into_iter().collect());
        cfg.app_profiles
            .entry("quiet.exe".into())
            .or_default()
            .scenario = Some("休息".into());
        assert_eq!(app_module_profile(&cfg, id, "", None), None);
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn exception_badges_target_the_module_that_can_fix_them() {
        assert_eq!(
            exception_target(ModuleId::Hotkeys, "热键冲突"),
            search::Target::Enhancement { tab: 0, item: 0 }
        );
        assert_eq!(
            exception_target(ModuleId::RadialMenu, "热键冲突"),
            search::Target::Page(1)
        );
        for label in ["桌宠异常", "桌宠未启动"] {
            assert_eq!(
                exception_target(ModuleId::BongoCat, label),
                search::Target::Page(search::BONGOCAT)
            );
        }
        assert_eq!(
            exception_target(ModuleId::ClipboardTools, "仅按应用"),
            search::Target::Page(3)
        );
        assert_eq!(
            exception_target(ModuleId::Hotkeys, "核心不匹配"),
            search::Target::Page(search::ABOUT)
        );
    }

    #[::core::prelude::v1::test]
    fn pet_status_tracks_the_render_process() -> anyhow::Result<()> {
        let mut cfg = Config::default();
        let id = ModuleId::BongoCat;
        cfg.set_installed(id, true)?;
        cfg.set_enabled(id, true)?;
        let mut status = Status::default();
        status.online = true;
        status.supports_pet = true;
        assert_eq!(
            module_exception(&cfg, &status, false, id),
            Some(("启动中", false))
        );
        status.running.push(id);
        assert_eq!(module_exception(&cfg, &status, false, id), None);
        status.pet_error = Some("表情试播失败".into());
        assert_eq!(
            module_exception(&cfg, &status, false, id),
            Some(("桌宠异常", true))
        );
        status.running.clear();
        status.pet_error = Some("桌宠进程已退出".into());
        assert_eq!(
            module_exception(&cfg, &status, false, id),
            Some(("桌宠未启动", true))
        );
        cfg.set_enabled(id, false)?;
        assert_eq!(module_exception(&cfg, &status, false, id), None);
        Ok(())
    }
}
