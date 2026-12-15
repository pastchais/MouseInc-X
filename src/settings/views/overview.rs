use super::*;

fn detail(cfg: &Config, id: ModuleId) -> String {
    match id {
        ModuleId::PointerLocator => {
            let p = &cfg.pointer;
            match (p.fast_move_enabled, p.shake_enabled) {
                (true, true) => format!("快甩 {:.0}% 屏宽或来回摇动", p.fast_move_ratio * 100.),
                (true, false) => format!(
                    "{} 毫秒内快甩 {:.0}% 屏宽",
                    p.window_ms,
                    p.fast_move_ratio * 100.
                ),
                (false, true) => "来回摇动鼠标定位指针".into(),
                _ => "请先选择快甩或摇动作为触发方式".into(),
            }
        }
        ModuleId::RadialMenu => format!(
            "{} 呼出 · {} 页快捷操作",
            cfg.radial.hotkey,
            cfg.radial.pages.len()
        ),
        ModuleId::MouseGesture => {
            let count = cfg.gesture.global_rules.len()
                + cfg
                    .gesture
                    .app_groups
                    .iter()
                    .map(|g| g.rules.len())
                    .sum::<usize>();
            if count == 0 {
                "按住右键划动，可先试画再绑定动作".into()
            } else {
                format!("{count} 条规则 · {} 个应用组", cfg.gesture.app_groups.len())
            }
        }
        ModuleId::Hotkeys => format!("已配置 {} 条快捷键规则", cfg.hotkeys.rules.len()),
        ModuleId::WheelEdge => "在屏幕边缘滚动或按下滚轮".into(),
        ModuleId::HotCorner => format!("在屏幕角落停留 {} 毫秒触发", cfg.hot_corner.dwell_ms),
        ModuleId::WindowEnhance => "设置窗口拖动、缩放和滚轮行为".into(),
        ModuleId::ClipboardTools => format!("仅在内存保留最近 {} 条记录", cfg.clipboard.max_items),
        ModuleId::Keycast => unreachable!("未发布的模块不会进入管理列表"),
    }
}

fn module_target(id: ModuleId) -> search::Target {
    use search::Target;
    match id {
        ModuleId::PointerLocator => Target::Page(2),
        ModuleId::RadialMenu => Target::Page(1),
        ModuleId::MouseGesture => Target::Page(4),
        _ => Target::Enhancement {
            tab: search::ENHANCEMENTS
                .iter()
                .position(|&m| m == id)
                .expect("增强模块页签"),
            item: 0,
        },
    }
}

fn list_row(cx: &App) -> Div {
    row()
        .min_h(px(60.))
        .px_4()
        .py_2()
        .gap_3()
        .border_color(cx.theme().border)
}

impl Settings {
    fn module_status(&self, id: ModuleId) -> (&'static str, bool) {
        if id == ModuleId::Hotkeys && !self.status.hotkey_conflicts.is_empty() {
            return ("热键冲突", true);
        }
        if id == ModuleId::RadialMenu && self.status.hotkey_error.is_some() {
            return ("快捷键占用", true);
        }
        let enabled = self.draft.needs_listener(id);
        if enabled && !self.draft.modules[&id] {
            return ("仅按应用", false);
        }
        if enabled
            && self.status.online
            && !self.status.paused
            && !self.busy
            && !self.status.running.contains(&id)
        {
            return ("未运行", true);
        }
        ("", false)
    }

    pub fn overview(&self, cx: &Context<Self>) -> Div {
        let installed = ModuleId::AVAILABLE
            .into_iter()
            .filter(|&id| self.draft.installed(id))
            .count();
        let enabled = ModuleId::AVAILABLE
            .into_iter()
            .filter(|&id| self.draft.needs_listener(id))
            .count();
        let mut bar = row().gap_2();
        if self.managing {
            bar = bar.child(note("卸载后保留设置，重新安装时默认关闭。", cx));
        } else {
            let mut filter = segment_group(cx);
            for (only, title) in [
                (false, format!("全部 {installed}")),
                (true, format!("已启用 {enabled}")),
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
            bar = bar.child(filter);
        }
        bar = bar
            .child(div().flex_1())
            .when(!self.managing, |d| {
                d.child(button(cx, "setup", "起始配置", |s| s.open_setup()))
            })
            .child(button(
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
        let mut body = col().gap_3().child(bar);
        if !self.managing && installed == 0 {
            return body.child(note("在「管理模块」中选择要安装的功能。", cx));
        }
        if self.enabled_only && enabled == 0 {
            return body.child(note("暂时没有启用的模块。选择「全部」可开启功能。", cx));
        }
        let mut group = card(cx).p_0().gap_0().overflow_hidden();
        let mut count = 0;
        for id in ModuleId::AVAILABLE {
            let present = self.draft.installed(id);
            if !self.managing && (!present || (self.enabled_only && !self.draft.needs_listener(id)))
            {
                continue;
            }
            let on = self.draft.modules[&id];
            let name = row()
                .flex_1()
                .min_w_0()
                .gap_3()
                .child(
                    Icon::empty()
                        .data(module_icon(id))
                        .size(px(20.))
                        .text_color(if self.draft.needs_listener(id) {
                            cx.theme().primary
                        } else {
                            cx.theme().muted_foreground
                        }),
                )
                .child(
                    col()
                        .flex_1()
                        .gap_0()
                        .child(heading(id.label()).text_size(px(14.)))
                        .child(note(detail(&self.draft, id), cx)),
                );
            let mut line = list_row(cx).when(count > 0, |d| d.border_t_1());
            count += 1;
            if self.managing {
                line = line.child(name);
            } else {
                let hover = cx.theme().primary;
                line = line.child(
                    name.id(SharedString::from(format!("open-{id:?}")))
                        .cursor_pointer()
                        .hover(move |d| d.text_color(hover))
                        .on_click(cx.listener(move |s, _, w, c| s.jump(module_target(id), w, c))),
                );
            }
            if self.removing == Some(id) {
                line = line
                    .child(note("保留参数，清除强制开启例外。", cx))
                    .child(button(cx, "cancel-remove", "取消", |s| {
                        s.removing = None;
                        Ok(())
                    }))
                    .child(danger_btn(cx, "remove-confirm", "确认卸载", move |s| {
                        s.draft.set_installed(id, false)?;
                        s.removing = None;
                        if id == ModuleId::ClipboardTools {
                            s.clipboard_items.clear();
                        }
                        s.clear_controls();
                        Ok(())
                    }));
            } else if self.managing {
                line = if present {
                    line.child(button(cx, format!("remove-{id:?}"), "卸载", move |s| {
                        s.removing = Some(id);
                        Ok(())
                    }))
                } else {
                    line.child(note("未安装", cx)).child(button(
                        cx,
                        format!("install-{id:?}"),
                        "重新安装",
                        move |s| {
                            s.draft.set_installed(id, true)?;
                            s.clear_controls();
                            s.toast(format!("{}已安装，可在模块列表开启", id.label()));
                            Ok(())
                        },
                    ))
                };
            } else {
                let (status, issue) = self.module_status(id);
                if !status.is_empty() {
                    line = line
                        .child(note(status, cx).when(issue, |d| d.text_color(cx.theme().danger)));
                }
                let practice = match id {
                    ModuleId::PointerLocator => Some((practice::Kind::Pointer, "自动校准")),
                    ModuleId::RadialMenu => Some((practice::Kind::Radial, "试用圆盘")),
                    ModuleId::WheelEdge => Some((practice::Kind::WheelEdge, "试用滚轮")),
                    ModuleId::HotCorner => Some((practice::Kind::HotCorner, "试用边角")),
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
                line = line.child(module_switch(cx, id, on, true)).child(
                    Button::new(SharedString::from(format!("edit-{id:?}")))
                        .compact()
                        .ghost()
                        .label("设置 ›")
                        .on_click(cx.listener(move |s, _, w, c| s.jump(module_target(id), w, c))),
                );
            }
            group = group.child(line);
            if id == ModuleId::MouseGesture && count > 0 {
                body = body.child(group);
                group = card(cx).p_0().gap_0().overflow_hidden();
                count = 0;
            }
        }
        if count > 0 {
            body = body.child(group);
        }
        if self.managing {
            body = body.child(self.maintenance_modules(cx));
        }
        body
    }

    pub fn practice_page(&self, cx: &Context<Self>) -> Div {
        use practice::Kind::*;
        let mut list = col()
            .gap_0()
            .child(note("练习期间仅预览动作。按 Esc 返回设置。", cx).mb_3());
        let mut count = 0;
        for (kind, hint) in [
            (Pointer, "按平常速度移动，再快速甩动两次"),
            (Radial, "使用当前快捷键，练习松键和点击选择"),
            (Gesture(0), "按住右键试画全局手势，应用组练习请从手势页进入"),
            (WheelEdge, "将指针移至屏幕边缘，滚动滚轮"),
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
                            .child(heading(id.label()))
                            .child(note(hint, cx)),
                    )
                    .child(practice_button(cx, kind)),
            );
        }
        if count == 0 {
            list = list.child(button(
                cx,
                "install-practice",
                "选择要安装的模块",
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
