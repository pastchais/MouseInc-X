use super::*;
use config::{MAX_TRAY_PINS, TrayPin};

fn detail(cfg: &Config, id: ModuleId) -> String {
    match id {
        ModuleId::PointerLocator => {
            let p = &cfg.pointer;
            match (p.fast_move_enabled, p.shake_enabled) {
                (true, true) => "快甩或摇动定位".into(),
                (true, false) => format!("快甩 {:.0}% 屏宽", p.fast_move_ratio * 100.),
                (false, true) => "来回摇动定位".into(),
                _ => "未配置触发方式".into(),
            }
        }
        ModuleId::RadialMenu => {
            format!("{} 呼出 · {} 页", cfg.radial.hotkey, cfg.radial.pages.len())
        }
        ModuleId::MouseGesture => {
            let count = cfg.gesture.global_rules.len()
                + cfg
                    .gesture
                    .app_groups
                    .iter()
                    .map(|g| g.rules.len())
                    .sum::<usize>();
            if count == 0 {
                "按住触发键划动".into()
            } else {
                format!("{count} 条规则")
            }
        }
        ModuleId::Hotkeys => format!("{} 条快捷键", cfg.hotkeys.rules.len()),
        ModuleId::WheelEdge => "屏幕边缘滚动".into(),
        ModuleId::HotCorner => format!("角落停留 {} 毫秒", cfg.hot_corner.dwell_ms),
        ModuleId::WindowEnhance => "窗口拖动与缩放".into(),
        ModuleId::ClipboardTools => format!("保留最近 {} 条", cfg.clipboard.max_items),
        ModuleId::BongoCat => "官方桌面版集成".into(),
        ModuleId::LiveEcho => "浮动键帽与鼠标提示".into(),
        ModuleId::SuperDrag => "拖拽暂存文件、链接与文字".into(),
        ModuleId::SelectionBar => "选中后复制或搜索".into(),
    }
}

fn list_row(cx: &App) -> Div {
    row()
        .min_h(px(50.))
        .px_4()
        .py_2()
        .gap_3()
        .border_color(cx.theme().border)
}

fn module_enabled(cfg: &Config, id: ModuleId) -> bool {
    if id == ModuleId::BongoCat {
        return cfg.installed(id) && cfg.modules[&id];
    }
    cfg.needs_listener(id)
}

// 首页只保留例外状态：常规的开启/关闭/离线由顶栏状态胶囊和首页顶部提示条统一表达，
// 每行不再重复“已停用/全局/运行中”等冗余文字。
fn module_exception(
    cfg: &Config,
    status: &Status,
    busy: bool,
    bongocat_status: BongoCatStatus,
    id: ModuleId,
) -> Option<(&'static str, bool)> {
    if !cfg.installed(id) {
        return None;
    }
    if id == ModuleId::BongoCat {
        if !cfg.modules.get(&id).copied().unwrap_or(false) {
            return None;
        }
        return match bongocat_status {
            BongoCatStatus::Pending => Some(("待绑定", false)),
            BongoCatStatus::NeedsRepair => Some(("需要修复", true)),
            _ => None,
        };
    }
    if status.compatibility_error.is_some() {
        return (cfg.needs_listener(id) || cfg.modules.get(&id).copied().unwrap_or(false))
            .then_some(("核心需更新", true));
    }
    let app_only = !cfg.modules[&id]
        && cfg
            .app_profiles
            .values()
            .any(|policy| policy.modules.get(&id) == Some(&true));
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
        module_exception(
            &self.draft,
            &self.status,
            self.busy,
            self.bongocat.status,
            id,
        )
    }

    pub fn overview(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let installed = ModuleId::AVAILABLE
            .into_iter()
            .filter(|&id| self.draft.installed(id))
            .count();
        let configured = ModuleId::AVAILABLE
            .into_iter()
            .filter(|&id| module_enabled(&self.draft, id))
            .count();
        let mut body = col().w_full().gap_4();
        let alert = if self.status.compatibility_error.is_some() {
            Some(("核心版本不兼容，请更新常驻核心", cx.theme().danger))
        } else if !self.status.online {
            Some(("常驻核心未启动，设置仅保存在本机", cx.theme().warning))
        } else if self.status.paused {
            Some((
                if self.status.fullscreen_paused && !self.status.manual_paused {
                    "全屏自动暂停中，退出全屏后恢复"
                } else {
                    "常驻核心已暂停，恢复后功能生效"
                },
                cx.theme().warning,
            ))
        } else {
            None
        };
        if let Some((text, color)) = alert {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(38.))
                    .px_4()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(color.opacity(0.38))
                    .bg(color.opacity(0.10))
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color)
                    .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(color))
                    .child(text),
            );
        }
        let mut bar = row().gap_2();
        if self.managing {
            bar = bar.child(div().flex_1());
        } else {
            let mut filter = segment_group(cx);
            for (only, title) in [
                (false, format!("全部 {installed}")),
                (true, format!("已配置 {configured}")),
            ] {
                filter = filter.child(
                    segment_item(
                        format!("filter-{only}"),
                        title,
                        self.enabled_only == only,
                        cx,
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.enabled_only = only;
                        cx.notify();
                    })),
                );
            }
            bar = bar
                .child(filter)
                .child(div().flex_1())
                .child(button(cx, "open-practice", "桌面练习", |s| {
                    s.go(8);
                    Ok(())
                }))
                .child(button(cx, "setup", "起始配置", |s| {
                    s.open_setup()?;
                    s.submit(Job::RefreshLegacy);
                    Ok(())
                }));
        }
        bar = bar.child(button(
            cx,
            "manage",
            if self.managing {
                "完成管理"
            } else {
                "管理模块"
            },
            |s| {
                s.managing = !s.managing;
                s.enabled_only = false;
                s.removing = None;
                Ok(())
            },
        ));
        body = body.child(bar);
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
        if self.managing {
            body = body.child(self.tray_pins(w, cx));
        }
        if self.enabled_only && configured == 0 {
            return body.child(note("没有已配置的模块", cx));
        }
        let groups = [
            (crate::modules::ProductGroup::MouseCore, "鼠标核心"),
            (
                crate::modules::ProductGroup::FeedbackIntegration,
                "反馈集成",
            ),
            (crate::modules::ProductGroup::DesktopInteraction, "桌面交互"),
            (crate::modules::ProductGroup::OptionalExtension, "可选扩展"),
        ];
        let mut list = col().w_full().gap_3();
        for (product_group, label) in groups {
            let ids: Vec<_> = ModuleId::AVAILABLE
                .into_iter()
                .filter(|&id| id.metadata().group == product_group)
                .filter(|&id| self.managing || self.draft.installed(id) || id == ModuleId::BongoCat)
                .filter(|&id| !self.enabled_only || module_enabled(&self.draft, id))
                .collect();
            if ids.is_empty() {
                continue;
            }
            let mut group = card(cx).p_0().gap_0().overflow_hidden().child(
                row()
                    .justify_between()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(heading(label))
                    .child(note(format!("{} 项", ids.len()), cx)),
            );
            for (position, id) in ids.into_iter().enumerate() {
                let present = self.draft.installed(id);
                let on = self.draft.modules[&id];
                let description = if self.removing != Some(id) {
                    detail(&self.draft, id)
                } else if id == ModuleId::BongoCat {
                    "确认移除本机集成？".into()
                } else {
                    "确认移除？参数会保留".into()
                };
                let name = row()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .child(
                        Icon::empty()
                            .data(module_icon(id))
                            .size(px(20.))
                            .flex_shrink_0()
                            .text_color(if module_enabled(&self.draft, id) {
                                cx.theme().primary
                            } else {
                                cx.theme().muted_foreground
                            }),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap_0()
                            .child(heading(id.label()).text_size(px(14.)).truncate())
                            .child(note(description, cx).truncate()),
                    );
                let mut line = list_row(cx).when(position > 0, |d| d.border_t_1());
                if self.managing {
                    line = line.child(name);
                } else {
                    let hover = cx.theme().primary;
                    line = line.child(
                        name.id(SharedString::from(format!("open-{id:?}")))
                            .cursor_pointer()
                            .hover(move |d| d.text_color(hover))
                            .on_click(cx.listener(move |s, _, w, c| {
                                s.jump(search::module_target(id), w, c)
                            })),
                    );
                }
                if self.removing == Some(id) {
                    let confirm_label = if id == ModuleId::BongoCat {
                        "确认移除 BongoCat 集成".to_owned()
                    } else {
                        format!("确认移除 {}", id.label())
                    };
                    line = line
                        .child(button(
                            cx,
                            "cancel-remove",
                            format!("取消移除 {}", id.label()),
                            |s| {
                                s.removing = None;
                                Ok(())
                            },
                        ))
                        .child(danger_btn(cx, "remove-confirm", confirm_label, move |s| {
                            s.draft.set_installed(id, false)?;
                            if id == ModuleId::BongoCat {
                                s.refresh_bongocat_status();
                            }
                            s.removing = None;
                            if id == ModuleId::ClipboardTools {
                                s.clipboard_items.clear();
                            }
                            s.clear_controls();
                            Ok(())
                        }));
                } else if self.managing {
                    line = if present {
                        line.child(
                            button(
                                cx,
                                format!("remove-{id:?}"),
                                if id == ModuleId::BongoCat {
                                    "移除集成"
                                } else {
                                    "移除"
                                },
                                move |s| {
                                    s.removing = Some(id);
                                    Ok(())
                                },
                            )
                            .accessibility_label(format!("移除 {}", id.label())),
                        )
                    } else {
                        line.child(
                            button(
                                cx,
                                format!("install-{id:?}"),
                                if id == ModuleId::BongoCat {
                                    "添加集成"
                                } else {
                                    "添加"
                                },
                                move |s| {
                                    s.draft.set_installed(id, true)?;
                                    if id == ModuleId::BongoCat {
                                        s.refresh_bongocat_status();
                                    }
                                    s.clear_controls();
                                    if id == ModuleId::BongoCat {
                                        s.toast("已添加 BongoCat 集成");
                                    } else {
                                        s.toast(format!("已添加 {}", id.label()));
                                    }
                                    Ok(())
                                },
                            )
                            .accessibility_label(format!("添加 {}", id.label())),
                        )
                    };
                } else if id == ModuleId::BongoCat && !present {
                    line = line.child(
                        button(cx, "add-bongocat-overview", "添加集成", |s| {
                            s.draft.set_installed(ModuleId::BongoCat, true)?;
                            s.refresh_bongocat_status();
                            s.clear_controls();
                            s.toast("已添加 BongoCat 集成");
                            Ok(())
                        })
                        .accessibility_label("添加 BongoCat 桌宠集成"),
                    );
                } else {
                    if let Some((label, issue)) = self.module_exception(id) {
                        line = line.child(status_badge(label, issue, cx));
                    } else if id == ModuleId::BongoCat && self.bongocat_failure.is_some() {
                        line = line.child(status_badge("安装失败", true, cx));
                    }
                    line = line.child(module_switch(cx, id, on));
                    let settings = Button::new(SharedString::from(format!("edit-{id:?}")))
                        .compact()
                        .ghost()
                        .label("设置 ›")
                        .accessibility_label(format!("打开 {} 设置", id.label()))
                        .on_click(
                            cx.listener(move |s, _, w, c| s.jump(search::module_target(id), w, c)),
                        );
                    let practice = match id {
                        ModuleId::PointerLocator => Some((practice::Kind::Pointer, "全屏快甩校准")),
                        ModuleId::RadialMenu => Some((practice::Kind::Radial, "全屏试手感")),
                        ModuleId::WheelEdge => Some((practice::Kind::WheelEdge, "全屏边角实测")),
                        ModuleId::HotCorner => Some((practice::Kind::HotCorner, "全屏边角实测")),
                        ModuleId::WindowEnhance => Some((practice::Kind::Window, "练习拖动")),
                        _ => None,
                    };
                    if let Some((kind, title)) = practice {
                        line = line.child(link_btn(cx, format!("try-{id:?}"), title, move |s| {
                            s.start_practice(kind)
                        }));
                    } else if id == ModuleId::MouseGesture {
                        line = line.child(link_btn(cx, "try-gesture", "试画手势", |s| {
                            s.go(4);
                            s.choose_template(None);
                            Ok(())
                        }));
                    }
                    line = line.child(settings);
                }
                group = group.child(line);
            }
            list = list.child(group);
        }
        body = body.child(list);
        if self.managing {
            body = body.child(self.maintenance_modules(cx));
        }
        body
    }

    fn tray_pins(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let pins = self.draft.tray_pins.clone();
        let mut options: Vec<_> = ModuleId::AVAILABLE
            .into_iter()
            .map(|module| TrayPin::ToggleModule { module })
            .chain([TrayPin::OpenRadial, TrayPin::OpenBongoCat])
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
        let mut list = col().gap_0();
        let mut count = 0;
        for (kind, hint) in [
            (Pointer, "按平常速度移动，再快速甩动两次"),
            (Radial, "使用当前快捷键练习松键和点击选择"),
            (Gesture(0), "按触发键试画全局手势"),
            (WheelEdge, "将指针移至屏幕边缘滚动滚轮"),
            (HotCorner, "将指针移到屏幕角落并停留"),
            (Window, "在练习窗口尝试拖动与缩放"),
        ] {
            let id = kind.module();
            if !self.draft.installed(id) {
                continue;
            }
            count += 1;
            list = list.child(
                list_row(cx)
                    .child(
                        Icon::empty()
                            .data(module_icon(id))
                            .size(px(19.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        col()
                            .gap_0()
                            .flex_1()
                            .min_w_0()
                            .child(heading(id.label()))
                            .child(note(hint, cx).truncate()),
                    )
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
    fn module_status_describes_install_enable_and_runtime_states() -> anyhow::Result<()> {
        let mut cfg = Config::default();
        let mut runtime = Status::default();
        let id = ModuleId::ClipboardTools;
        cfg.set_installed(id, false)?;
        assert_eq!(
            module_exception(&cfg, &runtime, false, BongoCatStatus::Pending, id),
            None
        );
        cfg.set_installed(id, true)?;
        assert_eq!(
            module_exception(&cfg, &runtime, false, BongoCatStatus::Pending, id),
            None
        );
        cfg.set_enabled(id, true)?;
        assert_eq!(
            module_exception(&cfg, &runtime, false, BongoCatStatus::Pending, id),
            None
        );

        runtime.online = true;
        assert_eq!(
            module_exception(&cfg, &runtime, false, BongoCatStatus::Pending, id),
            Some(("需要修复", true))
        );
        runtime.running.push(id);
        assert_eq!(
            module_exception(&cfg, &runtime, false, BongoCatStatus::Pending, id),
            None
        );

        runtime.paused = true;
        assert_eq!(
            module_exception(&cfg, &runtime, false, BongoCatStatus::Pending, id),
            Some(("已暂停", false))
        );
        runtime.fullscreen_paused = true;
        assert_eq!(
            module_exception(&cfg, &runtime, false, BongoCatStatus::Pending, id),
            Some(("全屏自动暂停", false))
        );
        runtime.manual_paused = true;
        assert_eq!(
            module_exception(&cfg, &runtime, false, BongoCatStatus::Pending, id),
            Some(("已暂停", false))
        );
        runtime.manual_paused = false;
        runtime.fullscreen_paused = false;
        runtime.paused = false;

        runtime.compatibility_error = Some("需更新".into());
        assert_eq!(
            module_exception(&cfg, &runtime, false, BongoCatStatus::Pending, id),
            Some(("核心需更新", true))
        );
        runtime.compatibility_error = None;

        cfg.set_enabled(id, false)?;
        cfg.app_profiles
            .entry("editor.exe".into())
            .or_default()
            .modules
            .insert(id, true);
        assert_eq!(
            module_exception(&cfg, &runtime, false, BongoCatStatus::Pending, id),
            Some(("仅按应用", false))
        );

        let mut cfg = Config::default();
        cfg.set_enabled(ModuleId::Hotkeys, true)?;
        runtime.running.push(ModuleId::Hotkeys);
        runtime.hotkey_conflicts.push("Ctrl+K 冲突".into());
        assert_eq!(
            module_exception(
                &cfg,
                &runtime,
                false,
                BongoCatStatus::Pending,
                ModuleId::Hotkeys
            ),
            Some(("热键冲突", true))
        );
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn bongocat_status_uses_the_external_integration_lifecycle() -> anyhow::Result<()> {
        let mut cfg = Config::default();
        let status = Status::default();
        cfg.set_installed(ModuleId::BongoCat, false)?;
        assert_eq!(
            module_exception(
                &cfg,
                &status,
                false,
                BongoCatStatus::NotAdded,
                ModuleId::BongoCat,
            ),
            None
        );
        cfg.set_installed(ModuleId::BongoCat, true)?;
        cfg.set_enabled(ModuleId::BongoCat, true)?;
        for state in [
            BongoCatStatus::Pending,
            BongoCatStatus::Bound,
            BongoCatStatus::Running,
        ] {
            assert_eq!(
                module_exception(&cfg, &status, false, state, ModuleId::BongoCat),
                (state == BongoCatStatus::Pending).then_some(("待绑定", false))
            );
        }
        assert_eq!(
            module_exception(
                &cfg,
                &status,
                false,
                BongoCatStatus::NeedsRepair,
                ModuleId::BongoCat,
            ),
            Some(("需要修复", true))
        );
        cfg.set_enabled(ModuleId::BongoCat, false)?;
        assert_eq!(
            module_exception(
                &cfg,
                &status,
                false,
                BongoCatStatus::Running,
                ModuleId::BongoCat,
            ),
            None
        );
        Ok(())
    }
}
