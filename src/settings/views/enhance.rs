use super::*;
use crate::{
    actions::hotkey_parse,
    config::{Action, EdgeBinding, HotkeyRule, VolumeOp, VolumeOsdMode, VolumeSoundStyle},
    hotkeys::SideShortcut,
};
use windows::core::w;

fn choose_volume_sound(settings: &mut Settings, dialog: Dialog<'_, '_>, reuse: bool) -> Result<()> {
    let current = settings.draft.wheel_edge.volume.custom_sound_path.clone();
    settings.show_dialog(
        dialog,
        move |owner| {
            if reuse
                && let Some(path) = current
                && crate::actions::volume::validate_custom_sound(&path).is_ok()
            {
                return Ok(Some(path));
            }
            let Some(path) = dialogs::choose_file(owner, w!("PCM WAV 音频\0*.wav\0\0"), None)?
            else {
                return Ok(None);
            };
            crate::actions::volume::validate_custom_sound(&path)?;
            Ok(Some(path))
        },
        |settings, path| {
            let volume = &mut settings.draft.wheel_edge.volume;
            volume.custom_sound_path = Some(path);
            volume.sound_style = VolumeSoundStyle::Custom;
            Ok(())
        },
    )
}

fn truncated_file_name(path: &std::path::Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let mut chars = name.chars();
    let head: String = chars.by_ref().take(24).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn legacy_volume_triplet(edge: &EdgeBinding) -> bool {
    [
        (&edge.up_actions, VolumeOp::Up),
        (&edge.down_actions, VolumeOp::Down),
        (&edge.press_actions, VolumeOp::ToggleMute),
    ]
    .into_iter()
    .all(|(actions, op)| {
        matches!(actions.as_slice(), [Action::SendKeys { keys }] if VolumeOp::from_legacy_key(keys) == Some(op))
    })
}

#[::core::prelude::v1::test]
fn volume_migration_keeps_custom_bindings() {
    let send = |keys: &str| vec![Action::SendKeys { keys: keys.into() }];
    let mut edge = EdgeBinding {
        up_actions: send("VolumeUp"),
        down_actions: send("volumeDOWN"),
        press_actions: send("VolumeMute"),
        ..EdgeBinding::default()
    };
    assert!(legacy_volume_triplet(&edge));
    edge.press_actions.push(Action::Delay { ms: 50 });
    assert!(!legacy_volume_triplet(&edge));
    edge.press_actions = send("Ctrl+VolumeMute");
    assert!(!legacy_volume_triplet(&edge));
}

pub(super) fn hotkey_issues(cfg: &Config, runtime: &[String]) -> Vec<(String, Option<usize>)> {
    let mut issues: Vec<_> = super::review::hotkey_duplicates(cfg)
        .into_iter()
        .map(|(message, _, index)| (format!("软件内重复 · {message}"), Some(index)))
        .collect();
    if runtime.is_empty() {
        return issues;
    }
    let mut labels = HashMap::new();
    for (index, rule) in cfg.hotkeys.rules.iter().enumerate() {
        if !rule.valid || rule.actions.is_empty() || SideShortcut::parse(&rule.keys).is_some() {
            continue;
        }
        let message = crate::hotkeys::registration_message(
            &rule.name,
            &rule.keys,
            hotkey_parse::parse(&rule.keys).is_err(),
        );
        labels
            .entry(message)
            .and_modify(|target| *target = None)
            .or_insert(Some(index));
    }
    for message in runtime {
        let target = labels.get(message).copied().flatten();
        if target.is_some() && issues.iter().any(|(_, item)| *item == target) {
            continue;
        }
        issues.push((format!("系统注册 · {message}"), target));
    }
    issues
}

#[::core::prelude::v1::test]
fn hotkey_issues_distinguish_system_failures_and_duplicate_chords() -> Result<()> {
    let mut cfg = Config::default();
    cfg.set_enabled(ModuleId::Hotkeys, true)?;
    let mut rule = cfg.hotkeys.rules[0].clone();
    rule.valid = true;
    rule.keys = "Ctrl+Alt+F22".into();
    let mut other = rule.clone();
    other.keys = "Shift+F23".into();
    cfg.hotkeys.rules = vec![rule, other.clone()];
    let runtime = vec![crate::hotkeys::registration_message(
        &other.name,
        &other.keys,
        false,
    )];
    assert_eq!(hotkey_issues(&cfg, &runtime)[0].1, Some(1));
    cfg.hotkeys.rules[0].keys = "shift+f23".into();
    let duplicate = hotkey_issues(&cfg, &runtime);
    assert_eq!(duplicate.len(), 1);
    assert!(duplicate[0].0.contains("软件内重复"));
    assert_eq!(duplicate[0].1, Some(1));
    cfg.hotkeys.rules[0] = other;
    assert_eq!(hotkey_issues(&cfg, &runtime).last().unwrap().1, None);
    cfg.hotkeys.rules[0].valid = false;
    cfg.hotkeys.rules[1].keys = "Shift+F21".into();
    assert_eq!(hotkey_issues(&cfg, &runtime)[0].1, None);
    Ok(())
}

impl Settings {
    pub fn enhance(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        if !search::page_available(&self.draft, 5, self.enhance_tab) {
            self.go(5);
        }
        if let Some(tab) = self.enhance_tab {
            return match tab {
                0 => self.tab_hotkeys(win, cx),
                1 => self.tab_wheel_edge(win, cx),
                2 => self.tab_hot_corner(win, cx),
                3 => self.tab_window_enhance(win, cx),
                _ => self.tab_clipboard(win, cx),
            };
        }
        let mut body = col().gap(px(24.));
        let installed = |id: &ModuleId| self.draft.installed(*id);
        let edges: Vec<_> = [ModuleId::WheelEdge, ModuleId::HotCorner]
            .into_iter()
            .filter(installed)
            .collect();
        let others: Vec<_> = [
            ModuleId::WindowEnhance,
            ModuleId::Hotkeys,
            ModuleId::ClipboardTools,
        ]
        .into_iter()
        .filter(installed)
        .collect();
        if !edges.is_empty() {
            body = body.child(section("滚轮与屏幕边缘", self.module_list(&edges, cx)));
        }
        if self.draft.installed(ModuleId::WheelEdge) {
            body = body.child(self.volume_controls(cx));
        }
        if !others.is_empty() {
            body = body.child(section("窗口与快捷操作", self.module_list(&others, cx)));
        }
        if let Some(builtin) = self.legacy.clone() {
            body = body.child(row().child(button(
                cx,
                "import-enhance-legacy",
                "导入旧版增强设置",
                move |s| {
                    let suite = config::legacy_import::import_suite(&builtin)?;
                    let mut next = s.draft.clone();
                    next.hotkeys = suite.hotkeys;
                    next.wheel_edge = suite.wheel_edge;
                    next.hot_corner = suite.hot_corner;
                    next.window_enhance = suite.window_enhance;
                    s.review_changes(next)?;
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
            )));
        }
        body
    }

    fn tab_hotkeys(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut body = col().gap_3();
        if let Some(panel) = self.input_diagnosis(win, cx) {
            body = body.child(panel);
        }
        let issues = hotkey_issues(&self.draft, &self.status.hotkey_conflicts);
        if !issues.is_empty() {
            let mut alerts = col()
                .id("hotkey-issues")
                .max_h(px(108.))
                .overflow_y_scroll();
            for (order, (message, target)) in issues.into_iter().enumerate() {
                alerts = alerts.child(
                    row()
                        .min_h(px(34.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .flex_1()
                                .min_w_0()
                                .text_color(cx.theme().danger)
                                .child(message),
                        )
                        .when_some(target, |line, item| {
                            line.child(
                                Button::new(("hotkey-issue", order))
                                    .compact()
                                    .label("定位绑定")
                                    .accessibility_label(format!("定位热键规则 {}", item + 1))
                                    .on_click(cx.listener(move |settings, _, win, cx| {
                                        settings.jump(
                                            search::Target::Enhancement { tab: 0, item },
                                            win,
                                            cx,
                                        );
                                    })),
                            )
                        }),
                );
            }
            body = body.child(alerts);
        }

        let rules = &self.draft.hotkeys.rules;
        if !rules.is_empty() && self.enhance_item >= rules.len() {
            self.enhance_item = rules.len() - 1;
        }
        let active = cx.theme().primary;
        let hover = cx.theme().accent;
        let mut left = card(cx).flex_1().min_w_0().gap_2().child(
            row()
                .justify_between()
                .child(heading(format!("热键列表（{}）", rules.len())))
                .child(
                    self.diagnosis_button(
                        rules
                            .get(self.enhance_item)
                            .and_then(|rule| SideShortcut::parse(&rule.keys))
                            .map(SideShortcut::button),
                        cx,
                    ),
                )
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
            let trigger =
                SideShortcut::parse(&rule.keys).map_or(rule.keys.as_str(), |key| key.label());
            let summary = rule
                .actions
                .first()
                .map(Self::action_summary)
                .unwrap_or_else(|| "无动作".into());
            left = left.child(
                div()
                    .id(("hk-row", i))
                    .p_2()
                    .rounded(px(7.))
                    .when(sel, |line| line.bg(cx.theme().sidebar_accent))
                    .when(!sel, |line| line.hover(move |style| style.bg(hover)))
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
                                                note(trigger.to_owned(), cx)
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
                            .child(toggle(
                                cx,
                                format!("hk-on-{i}"),
                                format!("启用热键规则 {}", i + 1),
                                rule.valid,
                                move |s, v| {
                                    s.draft.hotkeys.rules[i].valid = v;
                                },
                            ))
                            .child(
                                danger_btn(cx, format!("hk-del-{i}"), "删除", move |s| {
                                    s.draft.hotkeys.rules.remove(i);
                                    if s.enhance_item > i {
                                        s.enhance_item -= 1;
                                    }
                                    s.enhance_action = 0;
                                    s.clear_controls();
                                    Ok(())
                                })
                                .aria_label(format!("删除热键规则 {}", rule.name)),
                            ),
                    ),
            );
        }

        let mut right = card(cx).w(px(360.)).gap_2().child(heading("编辑选中热键"));
        if let Some(rule) = rules.get(self.enhance_item).cloned() {
            let idx = self.enhance_item;
            let side = SideShortcut::parse(&rule.keys);
            let mut labels = vec!["键盘快捷键".to_owned()];
            labels.extend(SideShortcut::ALL.map(|key| key.label().to_owned()));
            let selected = SideShortcut::ALL
                .iter()
                .position(|&key| Some(key) == side)
                .map_or(0, |index| index + 1);
            right = right
                .child(note("名称", cx))
                .child(
                    self.input("热键名称", rule.name.clone(), win, cx, move |s, v| {
                        s.draft.hotkeys.rules[idx].name = v;
                    }),
                )
                .child(self.select(
                    "热键触发方式",
                    labels,
                    selected,
                    win,
                    cx,
                    move |settings, choice| {
                        if choice == selected {
                            return;
                        }
                        let keys = &mut settings.draft.hotkeys.rules[idx].keys;
                        if choice == 0 {
                            *keys = settings.controls.keyboard_chord.take().unwrap_or_default();
                        } else {
                            if selected == 0 {
                                settings.controls.keyboard_chord = Some(keys.clone());
                            }
                            *keys = SideShortcut::ALL[choice - 1].key().to_owned();
                        }
                        settings.recording_hotkey = None;
                        settings.controls.inputs.remove("热键组合");
                        settings.controls.selects.remove("热键触发方式");
                    },
                ));
            if side.is_none() {
                right = right.child(
                    row()
                        .child(div().flex_1().min_w_0().child(self.input(
                            "热键组合",
                            rule.keys.clone(),
                            win,
                            cx,
                            move |s, v| {
                                s.draft.hotkeys.rules[idx].keys = v;
                                s.controls.selects.remove("热键触发方式");
                            },
                        )))
                        .child(self.hotkey_recorder_btn(
                            format!("record-hk-{idx}"),
                            HotkeyTarget::GlobalRule(idx),
                            cx,
                        )),
                );
            }
            if side.is_none()
                && let Err(e) = hotkey_parse::parse(&rule.keys)
            {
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

        body.child(row().items_start().gap_3().child(left).child(right))
    }

    pub(super) fn volume_controls(&self, cx: &Context<Self>) -> Div {
        let volume = &self.draft.wheel_edge.volume;
        let mut steps = segment_group(cx);
        for step in [1, 2, 5] {
            steps = steps.child(segment(
                cx,
                format!("volume-step-{step}"),
                format!("{step}%"),
                volume.step_percent == step,
                move |s| {
                    s.draft.wheel_edge.volume.step_percent = step;
                    Ok(())
                },
            ));
        }
        let mode = volume.effective_osd_mode();
        let mut modes = segment_group(cx);
        for (value, label) in [
            (VolumeOsdMode::Native, "系统原生 · 2%"),
            (VolumeOsdMode::Compact, "紧凑浮层"),
            (VolumeOsdMode::Off, "关闭"),
        ] {
            modes = modes.child(segment(
                cx,
                format!("volume-osd-{value:?}"),
                label,
                mode == value,
                move |s| {
                    if value == VolumeOsdMode::Native {
                        s.draft.wheel_edge.volume.step_percent = 2;
                    }
                    // 同步旧字段，保证回退旧版本时“关闭”语义仍然成立。
                    s.draft.wheel_edge.volume.osd_mode = value;
                    s.draft.wheel_edge.volume.show_osd = value != VolumeOsdMode::Off;
                    Ok(())
                },
            ));
        }
        let mut styles = segment_group(cx).flex_wrap().min_w_0();
        for style in VolumeSoundStyle::ALL {
            let id = format!("volume-sound-{style:?}");
            let selected = volume.sound_style == style;
            if style == VolumeSoundStyle::Custom {
                styles = styles.child(segment_item(id, style.label(), selected, cx).on_click(
                    dialog_click(cx, |settings, dialog| {
                        choose_volume_sound(settings, dialog, true)
                    }),
                ));
            } else {
                styles = styles.child(segment(cx, id, style.label(), selected, move |settings| {
                    settings.draft.wheel_edge.volume.sound_style = style;
                    Ok(())
                }));
            }
        }
        let mut group = settings_group(cx)
            .child(settings_row(cx).flex_wrap().child("每格音量").child(steps))
            .child(
                settings_row(cx)
                    .border_t_1()
                    .flex_wrap()
                    .child("显示方式")
                    .child(modes),
            )
            .child(
                settings_row(cx)
                    .border_t_1()
                    .child("音量提示音")
                    .child(toggle(
                        cx,
                        "vol-sound",
                        "音量提示音",
                        volume.preview_sound,
                        |settings, enabled| {
                            settings.draft.wheel_edge.volume.preview_sound = enabled;
                        },
                    )),
            );
        if volume.preview_sound {
            let preview = button(cx, "volume-preview", "试听", |settings| {
                settings.submit(Job::PreviewVolume(settings.draft.wheel_edge.volume.clone()));
                Ok(())
            })
            .ghost()
            .icon(Icon::empty().data(icon!("M6 4l13 8-13 8z")));
            group = group.child(
                settings_row(cx)
                    .border_t_1()
                    .flex_wrap()
                    .child("提示音")
                    .child(row().flex_wrap().min_w_0().child(preview).child(styles)),
            );
            if volume.sound_style == VolumeSoundStyle::Custom {
                let label = volume
                    .custom_sound_path
                    .as_deref()
                    .map(truncated_file_name)
                    .unwrap_or_else(|| "未选择".into());
                group = group.child(
                    settings_row(cx)
                        .border_t_1()
                        .flex_wrap()
                        .child(note(label, cx).min_w_0().truncate())
                        .child(dialog_button(
                            cx,
                            "volume-wav",
                            "选择 WAV…",
                            |settings, dialog| choose_volume_sound(settings, dialog, false),
                        )),
                );
            }
            group = group.child(settings_row(cx).border_t_1().child("解除静音时提示").child(
                toggle(
                    cx,
                    "vol-mute-sound",
                    "解除静音时提示",
                    volume.mute_sound,
                    |settings, enabled| {
                        settings.draft.wheel_edge.volume.mute_sound = enabled;
                    },
                ),
            ));
            let mut lead = segment_group(cx);
            for (duration, label) in [(0, "关闭"), (80, "80 ms"), (160, "160 ms")] {
                lead = lead.child(segment(
                    cx,
                    format!("volume-lead-{duration}"),
                    label,
                    volume.cold_start_ms == duration,
                    move |settings| {
                        settings.draft.wheel_edge.volume.cold_start_ms = duration;
                        Ok(())
                    },
                ));
            }
            group = group.child(
                settings_row(cx)
                    .border_t_1()
                    .flex_wrap()
                    .child("冷启动前导")
                    .child(lead),
            );
        }
        self.anchor_setting(search::Setting::Volume, section("音量反馈", group), cx)
    }

    fn tab_wheel_edge(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let display = self.enhance_display.clone();
        let we = crate::enhance::wheel_edge::for_display(&self.draft, &display).clone();
        let width = self.slider_with_reset(
            "边缘宽度",
            we.edge_width_dp as f32,
            (2., 48., 1.),
            config::WheelEdgeConfig::default().edge_width_dp as f32,
            cx,
            move |cfg, value| {
                displays::wheel_mut(cfg, &display).edge_width_dp = value.round() as u32
            },
        );
        let head = settings_group(cx).child(
            settings_row(cx)
                .flex_wrap()
                .child(practice_button(cx, practice::Kind::WheelEdge))
                .child(
                    row()
                        .gap_3()
                        .child("边缘宽度")
                        .child(div().w(px(180.)).child(width))
                        .child(div().w(px(68.)).child(self.number_input(
                            "边缘宽度",
                            we.edge_width_dp,
                            2..=48,
                            win,
                            cx,
                            |settings, width| settings.wheel_mut().edge_width_dp = width,
                        )))
                        .child(note("dp", cx)),
                ),
        );

        let head = head
            .child(
                settings_row(cx)
                    .border_t_1()
                    .child("Ctrl + 边缘滚轮调前台应用音量")
                    .child(toggle(
                        cx,
                        "we-app-volume",
                        "Ctrl + 边缘滚轮调前台应用音量",
                        we.app_volume,
                        |settings, enabled| {
                            settings.wheel_mut().app_volume = enabled;
                        },
                    )),
            )
            .child(
                settings_row(cx)
                    .border_t_1()
                    .child("Shift + 边缘滚轮调亮度")
                    .child(toggle(
                        cx,
                        "we-brightness",
                        "Shift + 边缘滚轮调亮度",
                        we.monitor_brightness,
                        |settings, enabled| {
                            settings.wheel_mut().monitor_brightness = enabled;
                        },
                    )),
            )
            .child(
                settings_row(cx)
                    .border_t_1()
                    .child("任务栏滚轮切换窗口")
                    .child(toggle(
                        cx,
                        "we-taskbar",
                        "任务栏滚轮切换窗口",
                        we.taskbar_switch,
                        |settings, enabled| {
                            settings.wheel_mut().taskbar_switch = enabled;
                        },
                    )),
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
        let border = cx.theme().border;
        let hover = cx.theme().accent;

        // 虚拟显示器映射图：左右上下四块感应区直接点击切换绑定，不再堆叠边缘列表。
        let (map_w, map_h) = (300., 184.);
        let (strip, side_w) = (36., 44.);
        let slots = [
            (0., 0., side_w, map_h, "左"),
            (map_w - side_w, 0., side_w, map_h, "右"),
            (side_w, 0., map_w - side_w * 2., strip, "上"),
            (side_w, map_h - strip, map_w - side_w * 2., strip, "下"),
        ];
        let mut left = card(cx).w(px(352.)).gap_2().child(heading("屏幕边缘映射"));
        let mut monitor = div()
            .relative()
            .w(px(map_w))
            .h(px(map_h))
            .rounded(px(14.))
            .overflow_hidden()
            .border_1()
            .border_color(border)
            .bg(cx.theme().muted)
            .child(
                div()
                    .absolute()
                    .left(px(side_w))
                    .top(px(strip))
                    .w(px(map_w - side_w * 2.))
                    .h(px(map_h - strip * 2.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} · {}", edges[idx].0, edges[idx].1.name)),
                    )
                    .child(note(
                        format!(
                            "上 {} / 下 {} / 按 {}",
                            edges[idx].1.up_actions.len(),
                            edges[idx].1.down_actions.len(),
                            edges[idx].1.press_actions.len()
                        ),
                        cx,
                    )),
            );
        for (i, &(x, y, w, h, label)) in slots.iter().enumerate() {
            let selected = idx == i;
            let bound = edges[i].1.valid;
            monitor = monitor.child(
                div()
                    .id(("edge-map", i))
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .cursor_pointer()
                    .bg(if selected {
                        active.opacity(0.22)
                    } else {
                        Hsla::transparent_black()
                    })
                    .hover(move |style| {
                        style.bg(if selected { active.opacity(0.3) } else { hover })
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if selected {
                        active
                    } else {
                        cx.theme().foreground
                    })
                    .child(label)
                    .child(div().size(px(6.)).rounded_full().bg(if bound {
                        active
                    } else {
                        border
                    }))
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
            );
        }
        left = left.child(monitor);

        let current = edges[idx].1.clone();
        let migrate = legacy_volume_triplet(&current);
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
            .child(
                row()
                    .justify_between()
                    .child(heading(format!("编辑 {}", edges[idx].0)))
                    .child(row().child(note("启用", cx)).child(toggle(
                        cx,
                        format!("edge-on-{idx}"),
                        format!("启用{}", edges[idx].0),
                        current.valid,
                        move |settings, enabled| settings.edge_mut(idx).valid = enabled,
                    ))),
            )
            .child(self.input(
                "边缘名称",
                current.name,
                win,
                cx,
                move |settings, name| {
                    settings.edge_mut(idx).name = name;
                },
            ));
        if migrate {
            right = right.child(button(
                cx,
                "volume-switch-edge",
                "切换为系统音量动作",
                move |s| {
                    let edge = s.edge_mut(idx);
                    ensure!(
                        legacy_volume_triplet(edge),
                        "此边缘的动作已变化，请重新检查"
                    );
                    edge.up_actions = vec![Action::SystemVolume { op: VolumeOp::Up }];
                    edge.down_actions = vec![Action::SystemVolume { op: VolumeOp::Down }];
                    edge.press_actions = vec![Action::SystemVolume {
                        op: VolumeOp::ToggleMute,
                    }];
                    s.clear_controls();
                    Ok(())
                },
            ));
        }
        right = right.child(slot_tabs);
        right = self.append_action_list_editor(right, actions, win, cx, move |s| {
            let edge = s.edge_mut(idx);
            match slot {
                0 => &mut edge.up_actions,
                1 => &mut edge.down_actions,
                _ => &mut edge.press_actions,
            }
        });

        col()
            .gap_5()
            .child(self.display_selector(ModuleId::WheelEdge, win, cx))
            .child(head)
            .child(row().items_start().gap_3().child(left).child(right))
            .child(self.volume_controls(cx))
    }

    fn tab_hot_corner(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let hc =
            crate::enhance::hot_corner::for_display(&self.draft, &self.enhance_display).clone();
        let head = settings_group(cx).child(
            settings_row(cx)
                .flex_wrap()
                .child(practice_button(cx, practice::Kind::HotCorner))
                .child(
                    row()
                        .gap_2()
                        .child(note("角落尺寸 dp", cx))
                        .child(div().w(px(62.)).child(self.number_input(
                            "触发角尺寸",
                            hc.corner_size_dp,
                            2..=48,
                            win,
                            cx,
                            |settings, value| settings.corners_mut().corner_size_dp = value,
                        )))
                        .child(note("停留 ms", cx))
                        .child(div().w(px(72.)).child(self.number_input(
                            "停留毫秒",
                            hc.dwell_ms,
                            0..=2000,
                            win,
                            cx,
                            |settings, value| settings.corners_mut().dwell_ms = value,
                        ))),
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
        let border = cx.theme().border;
        let hover = cx.theme().accent;

        // 虚拟显示器映射图：四角热点直接点击切换触发角绑定。
        let (map_w, map_h) = (300., 184.);
        let (hot_w, hot_h) = (122., 54.);
        let slots = [
            (8., 8.),
            (map_w - hot_w - 8., 8.),
            (8., map_h - hot_h - 8.),
            (map_w - hot_w - 8., map_h - hot_h - 8.),
        ];
        let summary = corners[idx]
            .1
            .actions
            .first()
            .map(Self::action_summary)
            .unwrap_or_else(|| "无动作".into());
        let mut map = div()
            .relative()
            .w(px(map_w))
            .h(px(map_h))
            .rounded(px(14.))
            .overflow_hidden()
            .border_1()
            .border_color(border)
            .bg(cx.theme().muted)
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .top(px(68.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(corners[idx].0),
                    )
                    .child(note(summary, cx)),
            );
        for (i, &(x, y)) in slots.iter().enumerate() {
            let (title, binding) = &corners[i];
            let selected = idx == i;
            map = map.child(
                div()
                    .id(("corner-map", i))
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(hot_w))
                    .h(px(hot_h))
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if selected { active } else { border })
                    .bg(if selected {
                        active.opacity(0.18)
                    } else {
                        Hsla::transparent_black()
                    })
                    .hover(move |style| {
                        style.bg(if selected {
                            active.opacity(0.26)
                        } else {
                            hover
                        })
                    })
                    .cursor_pointer()
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if selected {
                                        active
                                    } else {
                                        cx.theme().foreground
                                    })
                                    .child(*title),
                            )
                            .child(div().size(px(6.)).rounded_full().bg(if binding.valid {
                                active
                            } else {
                                border
                            })),
                    )
                    .child(
                        div()
                            .mt_1()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(binding.name.clone()),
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
            );
        }
        let grid = card(cx)
            .w(px(352.))
            .gap_2()
            .child(heading("触发角映射"))
            .child(map);

        let current = corners[idx].1.clone();
        let mut right = card(cx)
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(
                row()
                    .justify_between()
                    .child(heading(format!("编辑 {}", corners[idx].0)))
                    .child(row().child(note("启用", cx)).child(toggle(
                        cx,
                        format!("hc-on-{idx}"),
                        format!("启用{}", corners[idx].0),
                        current.valid,
                        move |settings, enabled| settings.corner_mut(idx).valid = enabled,
                    ))),
            )
            .child(self.input(
                "触发角名称",
                current.name,
                win,
                cx,
                move |settings, name| {
                    settings.corner_mut(idx).name = name;
                },
            ));
        right = self.append_action_list_editor(right, current.actions, win, cx, move |settings| {
            &mut settings.corner_mut(idx).actions
        });

        col()
            .gap_3()
            .child(self.display_selector(ModuleId::HotCorner, win, cx))
            .child(head)
            .child(row().items_start().gap_3().child(grid).child(right))
    }

    fn tab_window_enhance(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        if let Some(editor) = self.layout_panel(win, cx) {
            return editor;
        }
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
            .gap_4()
            .child(row().child(practice_button(cx, practice::Kind::Window)))
            .child(
                settings_group(cx)
                    .child(
                        settings_row(cx)
                            .child("Alt + 左键任意处拖动窗口")
                            .child(toggle(
                                cx,
                                "winenh-drag",
                                "Alt + 左键任意处拖动窗口",
                                we.alt_drag,
                                |settings, enabled| {
                                    settings.draft.window_enhance.alt_drag = enabled
                                },
                            )),
                    )
                    .child(
                        settings_row(cx)
                            .border_t_1()
                            .child("Alt + 右键任意处调整窗口大小")
                            .child(toggle(
                                cx,
                                "winenh-resize",
                                "Alt + 右键任意处调整窗口大小",
                                we.alt_resize,
                                |settings, enabled| {
                                    settings.draft.window_enhance.alt_resize = enabled
                                },
                            )),
                    )
                    .child(
                        settings_row(cx)
                            .border_t_1()
                            .child("非激活窗口滚轮穿透")
                            .child(toggle(
                                cx,
                                "winenh-through",
                                "非激活窗口滚轮穿透",
                                we.wheel_through,
                                |settings, enabled| {
                                    settings.draft.window_enhance.wheel_through = enabled
                                },
                            )),
                    )
                    .child(
                        settings_row(cx)
                            .border_t_1()
                            .child("自然滚动方向（反转滚轮）")
                            .child(toggle(
                                cx,
                                "winenh-nat",
                                "自然滚动方向（反转滚轮）",
                                we.wheel_natural,
                                |settings, enabled| {
                                    settings.draft.window_enhance.wheel_natural = enabled
                                },
                            )),
                    ),
            )
            .child(self.layout_list(cx))
            .child(self.snap_settings(win, cx))
            .child(excl_card)
    }

    fn tab_clipboard(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let running = self.status.online && self.status.running.contains(&ModuleId::ClipboardTools);
        let cb = self.draft.clipboard.clone();
        let (excl_in, excl_val) = self.new_name("隐私排除进程，如 KeePass.exe", win, cx);

        let protected = self.draft.recording_privacy.is_some();
        let head = if protected {
            row().child("录屏保护中")
        } else {
            row()
                .flex_wrap()
                .when(running, |line| line.child(note("监听中", cx)))
                .child(div().flex_1())
                .child(button(cx, "clip-refresh", "刷新历史", |s| {
                    ensure!(s.status.online, "常驻核心未运行");
                    s.submit(Job::FetchClipboard);
                    Ok(())
                }))
                .child(button(cx, "clip-clear", "清空历史", |s| {
                    ensure!(s.status.online, "常驻核心未运行");
                    s.submit(Job::ClearClipboard);
                    Ok(())
                }))
        };
        let mut settings_card = card(cx).gap_2().child(
            row()
                .flex_wrap()
                .gap_3()
                .child(note("最大保留条数", cx))
                .child(div().w(px(76.)).child(self.number_input(
                    "剪贴板条数",
                    cb.max_items,
                    6..=100,
                    win,
                    cx,
                    |settings, value| settings.draft.clipboard.max_items = value,
                )))
                .child(note("单条最大字符数", cx))
                .child(div().w(px(96.)).child(self.number_input(
                    "剪贴板字符上限",
                    cb.max_chars,
                    256..=262144,
                    win,
                    cx,
                    |settings, value| settings.draft.clipboard.max_chars = value,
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

        if protected {
            return col().gap_3().child(head).child(settings_card);
        }
        let mut history_card = card(cx).gap_2().child(heading(format!(
            "当前内存历史（{} 条）",
            self.clipboard_items.len()
        )));
        if self.clipboard_items.is_empty() {
            history_card = history_card.child(note("暂无记录", cx));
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
            bar = bar.child(
                danger_btn(cx, "eact-del", "删除动作", move |s| {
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
                })
                .aria_label(format!("删除动作 {}", cur + 1)),
            );
            container =
                container
                    .child(bar)
                    .child(self.action_editor(actions[cur].clone(), win, cx));
        } else {
            container = container.child(bar).child(note("未配置动作", cx));
        }
        container
    }
}
