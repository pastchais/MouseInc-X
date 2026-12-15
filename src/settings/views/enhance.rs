use super::*;
use crate::{
    actions::hotkey_parse,
    config::{Action, EdgeBinding, HotkeyRule},
};

impl Settings {
    pub fn enhance(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        if !search::page_available(&self.draft, 5, Some(self.enhance_tab)) {
            let Some(first) = search::ENHANCEMENTS
                .iter()
                .position(|&id| self.draft.installed(id))
            else {
                return self.overview(cx);
            };
            self.select_enhancement(first);
        }
        let mut bar = row()
            .flex_wrap()
            .gap_4()
            .border_b_1()
            .border_color(cx.theme().border)
            .pb_1();
        for (i, id) in search::ENHANCEMENTS.into_iter().enumerate() {
            if !self.draft.installed(id) {
                continue;
            }
            let title = id.label();
            let active = self.enhance_tab == i;
            let primary = cx.theme().primary;
            bar = bar.child(
                div()
                    .id(("etab", i))
                    .pb_2()
                    .px_1()
                    .cursor_pointer()
                    .text_size(px(13.5))
                    .border_b_2()
                    .border_color(if active {
                        primary
                    } else {
                        Hsla::transparent_black()
                    })
                    .text_color(if active {
                        cx.theme().foreground
                    } else {
                        cx.theme().muted_foreground
                    })
                    .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(title)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.select_enhancement(i);
                        cx.notify();
                    })),
            );
        }
        if let Some(builtin) = self.legacy.clone() {
            bar = bar.child(div().flex_1()).child(button(
                cx,
                "import-enhance-legacy",
                "导入旧版增强设置",
                move |s| {
                    let suite = config::legacy_import::import_suite(&builtin)?;
                    s.draft.hotkeys = suite.hotkeys;
                    s.draft.wheel_edge = suite.wheel_edge;
                    s.draft.hot_corner = suite.hot_corner;
                    s.draft.window_enhance = suite.window_enhance;
                    s.clear_controls();
                    let mut summary = format!("已导入增强设置 · {} 条热键", suite.report.hotkeys);
                    if suite.report.unsupported_enhancements > 0 {
                        summary.push_str(&format!(
                            " · {} 个动作待适配",
                            suite.report.unsupported_enhancements
                        ));
                    }
                    if suite.report.rejected_hotkeys > 0 {
                        summary.push_str(&format!(
                            " · {} 条热键未导入",
                            suite.report.rejected_hotkeys
                        ));
                    }
                    s.toast(summary);
                    Ok(())
                },
            ));
        }

        let content = match self.enhance_tab {
            0 => self.tab_hotkeys(win, cx),
            1 => self.tab_wheel_edge(win, cx),
            2 => self.tab_hot_corner(win, cx),
            3 => self.tab_window_enhance(win, cx),
            _ => self.tab_clipboard(win, cx),
        };
        col().gap_3().child(bar).child(content)
    }

    fn tab_hotkeys(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let on = self.draft.modules[&ModuleId::Hotkeys];
        let mut head = card(cx).gap_2().child(
            row()
                .justify_between()
                .child(
                    row()
                        .child(module_switch(cx, ModuleId::Hotkeys, on, false))
                        .child(heading("全局热键")),
                )
                .child(
                    row()
                        .child(toggle(
                            cx,
                            "hk-full",
                            self.draft.hotkeys.pause_in_fullscreen,
                            |s, v| s.draft.hotkeys.pause_in_fullscreen = v,
                        ))
                        .child(note("全屏暂停", cx)),
                ),
        );
        if !self.status.hotkey_conflicts.is_empty() {
            head = head.child(
                div()
                    .text_size(px(12.))
                    .text_color(cx.theme().danger)
                    .child(format!(
                        "热键冲突：{}",
                        self.status.hotkey_conflicts.join("；")
                    )),
            );
        }

        let rules = &self.draft.hotkeys.rules;
        if !rules.is_empty() && self.enhance_item >= rules.len() {
            self.enhance_item = rules.len() - 1;
        }
        let active = cx.theme().primary;
        let mut left = card(cx).flex_1().min_w_0().gap_2().child(
            row()
                .justify_between()
                .child(heading(format!("热键列表（{}）", rules.len())))
                .child(
                    button(cx, "hk-add", "+ 新增热键", |s| {
                        s.draft.hotkeys.rules.push(HotkeyRule {
                            name: "新热键".into(),
                            keys: "Ctrl+Alt+K".into(),
                            valid: true,
                            actions: vec![Action::SendKeys {
                                keys: "Ctrl+C".into(),
                            }],
                        });
                        s.enhance_item = s.draft.hotkeys.rules.len() - 1;
                        s.enhance_action = 0;
                        s.clear_controls();
                        Ok(())
                    })
                    .primary(),
                ),
        );
        for (i, rule) in rules.iter().enumerate() {
            let sel = self.enhance_item == i;
            let summary = rule
                .actions
                .first()
                .map(Self::action_summary)
                .unwrap_or_else(|| "无动作".into());
            left = left.child(
                div()
                    .id(("hk-row", i))
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if sel { active } else { cx.theme().border })
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .cursor_pointer()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(rule.name.clone()),
                                    )
                                    .child(
                                        row()
                                            .min_w_0()
                                            .child(
                                                note(rule.keys.clone(), cx)
                                                    .text_color(active)
                                                    .truncate(),
                                            )
                                            .child(note(summary, cx).flex_1().min_w_0().truncate()),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |s, _, _, cx| {
                                            s.enhance_item = i;
                                            s.enhance_action = 0;
                                            s.clear_controls();
                                            cx.notify();
                                        }),
                                    ),
                            )
                            .child(toggle(cx, format!("hk-on-{i}"), rule.valid, move |s, v| {
                                s.draft.hotkeys.rules[i].valid = v;
                            }))
                            .child(danger_btn(cx, format!("hk-del-{i}"), "删除", move |s| {
                                s.draft.hotkeys.rules.remove(i);
                                if s.enhance_item > i {
                                    s.enhance_item -= 1;
                                }
                                s.enhance_action = 0;
                                s.clear_controls();
                                Ok(())
                            })),
                    ),
            );
        }

        let mut right = card(cx).w(px(360.)).gap_2().child(heading("编辑选中热键"));
        if let Some(rule) = rules.get(self.enhance_item).cloned() {
            let idx = self.enhance_item;
            right = right
                .child(note("名称", cx))
                .child(
                    self.input("热键名称", rule.name.clone(), win, cx, move |s, v| {
                        s.draft.hotkeys.rules[idx].name = v;
                    }),
                )
                .child(note("组合键", cx))
                .child(
                    row()
                        .child(div().flex_1().min_w_0().child(self.input(
                            "热键组合",
                            rule.keys.clone(),
                            win,
                            cx,
                            move |s, v| {
                                s.draft.hotkeys.rules[idx].keys = v;
                            },
                        )))
                        .child(self.hotkey_recorder_btn(
                            format!("record-hk-{idx}"),
                            HotkeyTarget::GlobalRule(idx),
                            cx,
                        )),
                );
            if let Err(e) = hotkey_parse::parse(&rule.keys) {
                right = right.child(
                    div()
                        .text_size(px(12.))
                        .text_color(cx.theme().danger)
                        .child(e.to_string()),
                );
            }
            right = self.append_action_list_editor(right, rule.actions, win, cx, move |s| {
                &mut s.draft.hotkeys.rules[idx].actions
            });
        } else {
            right = right.child(note("点击左侧「+ 新增热键」开始配置", cx));
        }

        col()
            .gap_3()
            .child(head)
            .child(row().items_start().gap_3().child(left).child(right))
    }

    fn tab_wheel_edge(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let on = self.draft.modules[&ModuleId::WheelEdge];
        let we = self.draft.wheel_edge.clone();
        let head = card(cx).gap_2().child(
            row()
                .flex_wrap()
                .justify_between()
                .child(
                    row()
                        .child(module_switch(cx, ModuleId::WheelEdge, on, false))
                        .child(heading("屏幕边缘滚轮"))
                        .child(practice_button(cx, practice::Kind::WheelEdge)),
                )
                .child(
                    row()
                        .child(note("边缘宽度 dp", cx))
                        .child(div().w(px(68.)).child(self.input(
                            "边缘宽度",
                            we.edge_width_dp.to_string(),
                            win,
                            cx,
                            |s, v| {
                                if let Ok(n) = v.parse::<u32>() {
                                    s.numbers.remove("边缘宽度");
                                    s.draft.wheel_edge.edge_width_dp = n;
                                } else {
                                    s.numbers.insert("边缘宽度", v);
                                }
                            },
                        )))
                        .child(toggle(cx, "we-full", we.pause_in_fullscreen, |s, v| {
                            s.draft.wheel_edge.pause_in_fullscreen = v;
                        }))
                        .child(note("全屏暂停", cx)),
                ),
        );

        let edges: [(&str, EdgeBinding); 4] = [
            ("左边缘", we.left),
            ("右边缘", we.right),
            ("上边缘", we.top),
            ("下边缘", we.bottom),
        ];
        let idx = self.enhance_item.min(3);
        self.enhance_item = idx;
        let active = cx.theme().primary;

        let mut left = card(cx).w(px(260.)).gap_2().child(heading("四条屏幕边缘"));
        for (i, (side, binding)) in edges.iter().enumerate() {
            let sel = idx == i;
            left = left.child(
                div()
                    .id(("edge-card", i))
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if sel { active } else { cx.theme().border })
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .flex_1()
                                    .cursor_pointer()
                                    .child(format!("{side} · {}", binding.name))
                                    .child(note(
                                        format!(
                                            "上 {} / 下 {} / 按 {}",
                                            binding.up_actions.len(),
                                            binding.down_actions.len(),
                                            binding.press_actions.len()
                                        ),
                                        cx,
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |s, _, _, cx| {
                                            s.enhance_item = i;
                                            s.enhance_slot = 0;
                                            s.enhance_action = 0;
                                            s.clear_controls();
                                            cx.notify();
                                        }),
                                    ),
                            )
                            .child(toggle(
                                cx,
                                format!("edge-on-{i}"),
                                binding.valid,
                                move |s, v| match i {
                                    0 => s.draft.wheel_edge.left.valid = v,
                                    1 => s.draft.wheel_edge.right.valid = v,
                                    2 => s.draft.wheel_edge.top.valid = v,
                                    _ => s.draft.wheel_edge.bottom.valid = v,
                                },
                            )),
                    ),
            );
        }

        let current = edges[idx].1.clone();
        let slot = self.enhance_slot.min(2);
        self.enhance_slot = slot;
        let mut slot_tabs = segment_group(cx);
        for (si, name) in ["向上滚动", "向下滚动", "中键按压"].into_iter().enumerate() {
            slot_tabs = slot_tabs.child(
                segment(cx, format!("eslot-{si}"), name, slot == si, move |s| {
                    s.enhance_slot = si;
                    s.enhance_action = 0;
                    s.clear_controls();
                    Ok(())
                })
                .flex_1(),
            );
        }
        let actions = match slot {
            0 => current.up_actions.clone(),
            1 => current.down_actions.clone(),
            _ => current.press_actions.clone(),
        };
        let mut right = card(cx)
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(heading(format!("编辑 {}", edges[idx].0)))
            .child(
                self.input("边缘名称", current.name, win, cx, move |s, v| match idx {
                    0 => s.draft.wheel_edge.left.name = v,
                    1 => s.draft.wheel_edge.right.name = v,
                    2 => s.draft.wheel_edge.top.name = v,
                    _ => s.draft.wheel_edge.bottom.name = v,
                }),
            )
            .child(slot_tabs);
        right = self.append_action_list_editor(right, actions, win, cx, move |s| {
            let e = match idx {
                0 => &mut s.draft.wheel_edge.left,
                1 => &mut s.draft.wheel_edge.right,
                2 => &mut s.draft.wheel_edge.top,
                _ => &mut s.draft.wheel_edge.bottom,
            };
            match slot {
                0 => &mut e.up_actions,
                1 => &mut e.down_actions,
                _ => &mut e.press_actions,
            }
        });

        col()
            .gap_3()
            .child(head)
            .child(row().items_start().gap_3().child(left).child(right))
    }

    fn tab_hot_corner(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let on = self.draft.modules[&ModuleId::HotCorner];
        let hc = self.draft.hot_corner.clone();
        let head = card(cx).gap_2().child(
            row()
                .flex_wrap()
                .justify_between()
                .child(
                    row()
                        .child(module_switch(cx, ModuleId::HotCorner, on, false))
                        .child(heading("屏幕触发角"))
                        .child(practice_button(cx, practice::Kind::HotCorner)),
                )
                .child(
                    row()
                        .gap_2()
                        .child(note("角落尺寸 dp", cx))
                        .child(div().w(px(62.)).child(self.input(
                            "触发角尺寸",
                            hc.corner_size_dp.to_string(),
                            win,
                            cx,
                            |s, v| {
                                if let Ok(n) = v.parse::<u32>() {
                                    s.numbers.remove("触发角尺寸");
                                    s.draft.hot_corner.corner_size_dp = n;
                                } else {
                                    s.numbers.insert("触发角尺寸", v);
                                }
                            },
                        )))
                        .child(note("停留 ms", cx))
                        .child(div().w(px(72.)).child(self.input(
                            "停留毫秒",
                            hc.dwell_ms.to_string(),
                            win,
                            cx,
                            |s, v| {
                                if let Ok(n) = v.parse::<u64>() {
                                    s.numbers.remove("停留毫秒");
                                    s.draft.hot_corner.dwell_ms = n;
                                } else {
                                    s.numbers.insert("停留毫秒", v);
                                }
                            },
                        )))
                        .child(toggle(cx, "hc-full", hc.pause_in_fullscreen, |s, v| {
                            s.draft.hot_corner.pause_in_fullscreen = v;
                        }))
                        .child(note("全屏暂停", cx)),
                ),
        );

        let corners = [
            ("左上角", hc.top_left),
            ("右上角", hc.top_right),
            ("左下角", hc.bottom_left),
            ("右下角", hc.bottom_right),
        ];
        let idx = self.enhance_item.min(3);
        self.enhance_item = idx;
        let active = cx.theme().primary;

        let make_corner = |i: usize| {
            let (title, binding) = &corners[i];
            let sel = idx == i;
            let summary = binding
                .actions
                .first()
                .map(Self::action_summary)
                .unwrap_or_else(|| "无动作".into());
            card(cx)
                .flex_1()
                .gap_1()
                .p_3()
                .border_color(if sel { active } else { cx.theme().border })
                .child(
                    row()
                        .justify_between()
                        .child(
                            div()
                                .flex_1()
                                .cursor_pointer()
                                .child(format!("{title} · {}", binding.name))
                                .child(note(summary, cx))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |s, _, _, cx| {
                                        s.enhance_item = i;
                                        s.enhance_action = 0;
                                        s.clear_controls();
                                        cx.notify();
                                    }),
                                ),
                        )
                        .child(toggle(
                            cx,
                            format!("hc-on-{i}"),
                            binding.valid,
                            move |s, v| match i {
                                0 => s.draft.hot_corner.top_left.valid = v,
                                1 => s.draft.hot_corner.top_right.valid = v,
                                2 => s.draft.hot_corner.bottom_left.valid = v,
                                _ => s.draft.hot_corner.bottom_right.valid = v,
                            },
                        )),
                )
        };

        let grid = col()
            .flex_1()
            .min_w_0()
            .gap_3()
            .child(note("防误触：需停留在角落达到指定毫秒后触发，且拖拽按键时自动抑制；离开角落 24dp 后重新就绪。", cx))
            .child(row().gap_3().child(make_corner(0)).child(make_corner(1)))
            .child(row().gap_3().child(make_corner(2)).child(make_corner(3)));

        let current = corners[idx].1.clone();
        let mut right = card(cx)
            .w(px(360.))
            .gap_2()
            .child(heading(format!("编辑 {}", corners[idx].0)))
            .child(
                self.input("触发角名称", current.name, win, cx, move |s, v| match idx {
                    0 => s.draft.hot_corner.top_left.name = v,
                    1 => s.draft.hot_corner.top_right.name = v,
                    2 => s.draft.hot_corner.bottom_left.name = v,
                    _ => s.draft.hot_corner.bottom_right.name = v,
                }),
            );
        right =
            self.append_action_list_editor(right, current.actions, win, cx, move |s| match idx {
                0 => &mut s.draft.hot_corner.top_left.actions,
                1 => &mut s.draft.hot_corner.top_right.actions,
                2 => &mut s.draft.hot_corner.bottom_left.actions,
                _ => &mut s.draft.hot_corner.bottom_right.actions,
            });

        col()
            .gap_3()
            .child(head)
            .child(row().items_start().gap_3().child(grid).child(right))
    }

    fn tab_window_enhance(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let on = self.draft.modules[&ModuleId::WindowEnhance];
        let we = self.draft.window_enhance.clone();
        let (excl_in, excl_val) = self.new_name("排除窗口增强进程，如 game.exe", win, cx);
        let mut excl_card =
            card(cx)
                .gap_2()
                .child(heading("排除应用"))
                .child(
                    row()
                        .child(excl_in)
                        .child(button(cx, "we-add-excl", "添加", move |s| {
                            ensure!(
                                !excl_val.is_empty()
                                    && !s
                                        .draft
                                        .window_enhance
                                        .excluded_apps
                                        .iter()
                                        .any(|a| a.eq_ignore_ascii_case(&excl_val)),
                                "请填写未添加的进程名"
                            );
                            s.draft.window_enhance.excluded_apps.push(excl_val.clone());
                            s.controls.inputs.remove("排除窗口增强进程，如 game.exe");
                            Ok(())
                        })),
                );
        if !we.excluded_apps.is_empty() {
            let mut tags = row().flex_wrap().gap_2();
            for (i, app) in we.excluded_apps.into_iter().enumerate() {
                tags = tags.child(tag_remove(
                    cx,
                    format!("we-rm-{i}"),
                    format!("{app} ×"),
                    move |s| {
                        s.draft.window_enhance.excluded_apps.remove(i);
                        Ok(())
                    },
                ));
            }
            excl_card = excl_card.child(tags);
        }

        col()
            .gap_3()
            .child(
                card(cx).gap_3().child(
                    row()
                        .justify_between()
                        .child(
                            row()
                                .child(module_switch(cx, ModuleId::WindowEnhance, on, false))
                                .child(heading("窗口与滚轮增强"))
                                .child(practice_button(cx,practice::Kind::Window)),
                        )
                        .child(
                            row()
                                .child(toggle(cx, "winenh-full", we.pause_in_fullscreen, |s, v| {
                                    s.draft.window_enhance.pause_in_fullscreen = v;
                                }))
                                .child(note("全屏暂停", cx)),
                        ),
                ),
            )
            .child(
                card(cx)
                    .gap_3()
                    .child(
                        row()
                            .justify_between()
                            .child(
                                col()
                                    .gap_0()
                                    .child("Alt + 左键任意处拖动窗口")
                                    .child(note("按住 Alt 在窗口任意位置按下左键即可平滑移动窗口", cx)),
                            )
                            .child(toggle(cx, "winenh-drag", we.alt_drag, |s, v| {
                                s.draft.window_enhance.alt_drag = v;
                            })),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(
                                col()
                                    .gap_0()
                                    .child("Alt + 右键任意处调整窗口大小")
                                    .child(note("按住 Alt 在窗口四角象限按住右键即可自由缩放（优先于右键手势）", cx)),
                            )
                            .child(toggle(cx, "winenh-resize", we.alt_resize, |s, v| {
                                s.draft.window_enhance.alt_resize = v;
                            })),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(
                                col()
                                    .gap_0()
                                    .child("非激活窗口滚轮穿透")
                                    .child(note("鼠标悬停在后台窗口上滚动时直接滚动该窗口，不抢夺当前焦点", cx)),
                            )
                            .child(toggle(cx, "winenh-through", we.wheel_through, |s, v| {
                                s.draft.window_enhance.wheel_through = v;
                            })),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(
                                col()
                                    .gap_0()
                                    .child("自然滚动方向（反转滚轮）")
                                    .child(note("类似 macOS 触控板的滚动方向反转", cx)),
                            )
                            .child(toggle(cx, "winenh-nat", we.wheel_natural, |s, v| {
                                s.draft.window_enhance.wheel_natural = v;
                            })),
                    ),
            )
            .child(excl_card)
    }

    fn tab_clipboard(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let on = self.draft.modules[&ModuleId::ClipboardTools];
        let running = self.status.online && self.status.running.contains(&ModuleId::ClipboardTools);
        let cb = self.draft.clipboard.clone();
        let (excl_in, excl_val) = self.new_name("隐私排除进程，如 KeePass.exe", win, cx);

        let mut head = card(cx).gap_2().child(
            row()
                .flex_wrap()
                .justify_between()
                .child(
                    row()
                        .child(module_switch(cx, ModuleId::ClipboardTools, on, false))
                        .child(heading("剪贴板历史"))
                        .child(note(
                            if running {
                                format!("监听中 · 已缓存 {} 条", self.clipboard_items.len())
                            } else {
                                "关闭后清空历史".into()
                            },
                            cx,
                        )),
                )
                .child(
                    row()
                        .child(button(cx, "clip-refresh", "刷新历史", |s| {
                            ensure!(s.status.online, "常驻核心未运行");
                            s.submit(Job::FetchClipboard);
                            Ok(())
                        }))
                        .child(button(cx, "clip-clear", "清空历史", |s| {
                            ensure!(s.status.online, "常驻核心未运行");
                            s.submit(Job::ClearClipboard);
                            Ok(())
                        })),
                ),
        );
        head = head.child(note("历史仅保存在内存中，可从圆盘选择并粘贴。", cx));

        let mut settings_card = card(cx).gap_2().child(
            row()
                .flex_wrap()
                .gap_3()
                .child(note("最大保留条数 (6~100)", cx))
                .child(div().w(px(76.)).child(self.input(
                    "剪贴板条数",
                    cb.max_items.to_string(),
                    win,
                    cx,
                    |s, v| {
                        if let Ok(n) = v.parse::<usize>() {
                            s.numbers.remove("剪贴板条数");
                            s.draft.clipboard.max_items = n;
                        } else {
                            s.numbers.insert("剪贴板条数", v);
                        }
                    },
                )))
                .child(note("单条最大字符数", cx))
                .child(div().w(px(96.)).child(self.input(
                    "剪贴板字符上限",
                    cb.max_chars.to_string(),
                    win,
                    cx,
                    |s, v| {
                        if let Ok(n) = v.parse::<usize>() {
                            s.numbers.remove("剪贴板字符上限");
                            s.draft.clipboard.max_chars = n;
                        } else {
                            s.numbers.insert("剪贴板字符上限", v);
                        }
                    },
                ))),
        );
        settings_card = settings_card.child(row().child(excl_in).child(button(
            cx,
            "cb-add-excl",
            "添加隐私排除",
            move |s| {
                ensure!(
                    !excl_val.is_empty()
                        && !s
                            .draft
                            .clipboard
                            .excluded_apps
                            .iter()
                            .any(|a| a.eq_ignore_ascii_case(&excl_val)),
                    "请填写未添加的进程名"
                );
                s.draft.clipboard.excluded_apps.push(excl_val.clone());
                s.controls.inputs.remove("隐私排除进程，如 KeePass.exe");
                Ok(())
            },
        )));
        if !cb.excluded_apps.is_empty() {
            let mut tags = row().flex_wrap().gap_2();
            for (i, app) in cb.excluded_apps.into_iter().enumerate() {
                tags = tags.child(tag_remove(
                    cx,
                    format!("cb-rm-{i}"),
                    format!("{app} ×"),
                    move |s| {
                        s.draft.clipboard.excluded_apps.remove(i);
                        Ok(())
                    },
                ));
            }
            settings_card = settings_card.child(tags);
        }

        let mut history_card = card(cx).gap_2().child(heading(format!(
            "当前内存历史（{} 条）",
            self.clipboard_items.len()
        )));
        if self.clipboard_items.is_empty() {
            history_card = history_card.child(note(
                if running {
                    "暂无记录，在任意应用复制文字后即可在此或灵控圆盘中看到"
                } else {
                    "请先开启上方「剪贴板历史」开关并保持常驻核心运行"
                },
                cx,
            ));
        } else {
            for (i, text) in self.clipboard_items.iter().take(12).enumerate() {
                let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let mut snippet = String::new();
                for (n, ch) in compact.chars().enumerate() {
                    if n >= 64 {
                        snippet.push('…');
                        break;
                    }
                    snippet.push(ch);
                }
                history_card = history_card.child(
                    row()
                        .gap_2()
                        .child(note(format!("#{}", i + 1), cx))
                        .child(div().flex_1().min_w_0().truncate().child(snippet)),
                );
            }
        }

        col()
            .gap_3()
            .child(head)
            .child(settings_card)
            .child(history_card)
    }

    pub(super) fn append_action_list_editor(
        &mut self,
        mut container: Div,
        actions: Vec<Action>,
        win: &mut Window,
        cx: &mut Context<Self>,
        mut_list: impl Fn(&mut Self) -> &mut Vec<Action> + Copy + 'static,
    ) -> Div {
        let len = actions.len();
        let mut bar = row().flex_wrap().gap_1().child(note("动作列表", cx));
        for ai in 0..len {
            bar = bar.child(pill_chip(
                cx,
                format!("eact-{ai}"),
                format!("#{}", ai + 1),
                self.enhance_action == ai,
                move |s| {
                    s.enhance_action = ai;
                    s.clear_controls();
                    Ok(())
                },
            ));
        }
        bar = bar.child(button(cx, "eact-add", "+ 动作", move |s| {
            let list = mut_list(s);
            list.push(Action::SendKeys {
                keys: "Ctrl+C".into(),
            });
            s.enhance_action = list.len() - 1;
            s.clear_controls();
            Ok(())
        }));
        if len > 0 {
            let cur = self.enhance_action.min(len - 1);
            self.enhance_action = cur;
            bar = bar.child(danger_btn(cx, "eact-del", "删除动作", move |s| {
                let list = mut_list(s);
                if cur < list.len() {
                    list.remove(cur);
                }
                if list.is_empty() && s.view == 9 && s.draft.extensions[s.extension].enabled {
                    s.draft.extensions[s.extension].enabled = false;
                    s.toast("已移除全部动作，扩展已关闭");
                }
                s.enhance_action = cur.saturating_sub(1);
                s.clear_controls();
                Ok(())
            }));
            container =
                container
                    .child(bar)
                    .child(self.action_editor(actions[cur].clone(), win, cx));
        } else {
            container = container
                .child(bar)
                .child(note("当前未配置动作，点击「+ 动作」添加", cx));
        }
        container
    }
}
