use super::*;
use config::{PointerSensitivityPreset, Style};

impl Settings {
    fn slider(
        &mut self,
        key: &'static str,
        value: f32,
        range: (f32, f32, f32),
        cx: &mut Context<Self>,
        edit: fn(&mut Config, f32),
    ) -> Slider {
        let field = self.controls.sliders.entry(key).or_insert_with(|| {
            let field = cx.new(|_| {
                SliderState::new()
                    .min(range.0)
                    .max(range.1)
                    .step(range.2)
                    .default_value(value)
            });
            cx.subscribe(&field, move |s, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(v) = event {
                    edit(&mut s.draft, v.start());
                    s.changed();
                    cx.notify()
                }
            })
            .detach();
            field
        });
        Slider::new(field).accessibility_label(key)
    }

    pub fn pointer(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = self.draft.pointer.clone();
        let active_preset = if self.numbers.contains_key("快甩判定窗口")
            || self.numbers.contains_key("摇动判定窗口")
        {
            None
        } else {
            PointerSensitivityPreset::detect(&p)
        };
        let primary = cx.theme().primary;
        let enabled = self.draft.modules[&ModuleId::PointerLocator];
        let status = if !enabled && self.draft.needs_listener(ModuleId::PointerLocator) {
            "仅在单独启用的应用中生效"
        } else if !enabled {
            "全局已关闭，仍可预览和校准"
        } else if !p.fast_move_enabled && !p.shake_enabled {
            "请至少开启一种触发方式"
        } else if active_preset.is_none() {
            "正在使用自定义灵敏度"
        } else {
            "按使用习惯选择灵敏度，或自动校准快甩"
        };

        let mut preset_row = row().gap_3();
        for preset in PointerSensitivityPreset::ALL {
            let selected = active_preset == Some(preset);
            preset_row = preset_row.child(
                card(cx)
                    .flex_1()
                    .p(px(12.))
                    .gap_1()
                    .id(SharedString::from(format!("ptr-preset-{preset:?}")))
                    .cursor_pointer()
                    .when(selected, |d| d.border_color(primary))
                    .hover(move |d| d.border_color(primary))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.5))
                                    .when(selected, |d| d.text_color(primary))
                                    .child(preset.label()),
                            )
                            .when(selected, |r| r.child(kbd("当前", cx))),
                    )
                    .child(note(preset.summary(), cx))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.busy || selected {
                            return;
                        }
                        preset.apply(&mut s.draft.pointer);
                        for name in ["快甩判定窗口", "摇动判定窗口"] {
                            s.numbers.remove(name);
                            s.controls.inputs.remove(name);
                        }
                        s.controls.sliders.clear();
                        s.changed();
                        cx.notify();
                    })),
            );
        }

        let mut body = col()
            .child(
                row()
                    .justify_between()
                    .child(
                        col()
                            .gap_1()
                            .flex_1()
                            .child(heading("触发方式与灵敏度"))
                            .child(note(status, cx)),
                    )
                    .child(row().child(note("全局启用", cx)).child(module_switch(
                        cx,
                        ModuleId::PointerLocator,
                        enabled,
                        false,
                    ))),
            )
            .child(preset_row)
            .child(
                card(cx)
                    .gap_3()
                    .child(
                        row()
                            .justify_between()
                            .child(col().gap_0().flex_1().child("快速甩动").child(note(
                                format!(
                                    "{} 毫秒内移动至少 {:.0}% 屏宽",
                                    p.window_ms,
                                    p.fast_move_ratio * 100.
                                ),
                                cx,
                            )))
                            .when(
                                p.fast_move_ratio != self.saved.pointer.fast_move_ratio
                                    || p.window_ms != self.saved.pointer.window_ms
                                    || self.numbers.contains_key("快甩判定窗口")
                                    || p.fast_move_enabled != self.saved.pointer.fast_move_enabled,
                                |r| {
                                    r.child(link_btn(cx, "restore-flick", "还原快甩", |s| {
                                        s.draft.pointer.fast_move_ratio =
                                            s.saved.pointer.fast_move_ratio;
                                        s.draft.pointer.fast_move_enabled =
                                            s.saved.pointer.fast_move_enabled;
                                        s.draft.pointer.window_ms = s.saved.pointer.window_ms;
                                        s.numbers.remove("快甩判定窗口");
                                        s.controls.inputs.remove("快甩判定窗口");
                                        s.controls.sliders.remove("快甩阈值");
                                        Ok(())
                                    }))
                                },
                            )
                            .child(practice_button(cx, practice::Kind::Pointer).primary())
                            .child(toggle(cx, "fast", p.fast_move_enabled, |s, v| {
                                s.draft.pointer.fast_move_enabled = v
                            })),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(col().gap_0().child("来回摇动").child(note(
                                format!(
                                    "{} 毫秒内折返 {} 次，每段至少 {:.0}% 屏宽",
                                    p.shake_window_ms,
                                    p.shake_min_reversals.saturating_sub(1),
                                    p.shake_amplitude_ratio * 100.
                                ),
                                cx,
                            )))
                            .child(toggle(cx, "shake", p.shake_enabled, |s, v| {
                                s.draft.pointer.shake_enabled = v
                            })),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child("全屏游戏或视频自动暂停")
                            .child(toggle(cx, "full", p.pause_in_fullscreen, |s, v| {
                                s.draft.pointer.pause_in_fullscreen = v
                            })),
                    ),
            );

        let mut styles = segment_group(cx);
        for (style, title) in [
            (Style::MagnifyCursor, "放大"),
            (Style::HaloRing, "光环"),
            (Style::MagnifyWithHalo, "放大与光环"),
        ] {
            styles = styles.child(segment(cx, title, title, p.style == style, move |s| {
                s.draft.pointer.style = style;
                Ok(())
            }));
        }
        body = body.child(
            card(cx)
                .child(
                    row()
                        .justify_between()
                        .flex_wrap()
                        .child(heading("定位效果"))
                        .child(row().flex_wrap().child(styles).child(button(
                            cx,
                            "try-pointer",
                            "预览效果",
                            |s| s.demo(Request::TriggerPointerPreview),
                        ))),
                )
                .child(
                    row()
                        .justify_between()
                        .child(if p.style == Style::HaloRing {
                            "光环大小"
                        } else {
                            "最大放大倍率"
                        })
                        .child(kbd(format!("{:.1}×", p.max_scale), cx)),
                )
                .child(self.slider(
                    "最大放大倍率",
                    p.max_scale,
                    (1.5, 5., 0.1),
                    cx,
                    |c, v| c.pointer.max_scale = v,
                )),
        );

        body = body.child(row().child(link_btn(
            cx,
            "advanced",
            if self.advanced {
                "▾ 收起高级自定义参数"
            } else {
                "▸ 高级设置"
            },
            |s| {
                s.advanced = !s.advanced;
                Ok(())
            },
        )));

        if self.advanced {
            let width = w.display(cx).map(|display| {
                f64::from(f32::from(display.bounds().size.width) * w.scale_factor()).round()
            });
            let distance = |ratio: f64| {
                let percent = format!("{:.0}% 屏宽", ratio * 100.);
                match width {
                    Some(px) => format!("{percent} · 本屏约 {:.0} px", px * ratio),
                    None => percent,
                }
            };
            let mut adv = card(cx)
                .gap_3()
                .child(
                    row()
                        .justify_between()
                        .child("快甩触发门槛（越右越不易误触）")
                        .child(kbd(distance(p.fast_move_ratio), cx)),
                )
                .child(self.slider(
                    "快甩阈值",
                    (p.fast_move_ratio * 100.) as f32,
                    (1., 100., 1.),
                    cx,
                    |c, v| c.pointer.fast_move_ratio = v as f64 / 100.,
                ))
                .child(
                    row()
                        .justify_between()
                        .child("摇动折返段数（4 = 连续折返 3 次）")
                        .child(kbd(format!("{} 段", p.shake_min_reversals), cx)),
                )
                .child(self.slider(
                    "摇动折返段数",
                    p.shake_min_reversals as f32,
                    (2., 12., 1.),
                    cx,
                    |c, v| c.pointer.shake_min_reversals = v.round() as usize,
                ))
                .child(
                    row()
                        .justify_between()
                        .child("摇动单段最小幅度")
                        .child(kbd(distance(p.shake_amplitude_ratio), cx)),
                )
                .child(self.slider(
                    "摇动幅度",
                    (p.shake_amplitude_ratio * 100.) as f32,
                    (2., 30., 1.),
                    cx,
                    |c, v| c.pointer.shake_amplitude_ratio = v as f64 / 100.,
                ))
                .child(note("时间窗口与动画时长（毫秒，1 ~ 60000）", cx));

            for (i, (name, ms)) in [
                ("快甩判定窗口", p.window_ms),
                ("摇动判定窗口", p.shake_window_ms),
                ("放大动画时长", p.grow_ms),
                ("最大停留时长", p.hold_ms),
                ("缩回动画时长", p.shrink_ms),
            ]
            .into_iter()
            .enumerate()
            {
                adv = adv.child(row().justify_between().child(name).child(
                    div().w(px(130.)).child(self.input(
                        name,
                        ms.to_string(),
                        w,
                        cx,
                        move |s, text| {
                            let Ok(value) = text.parse() else {
                                s.numbers.insert(name, text);
                                return;
                            };
                            s.numbers.remove(name);
                            let p = &mut s.draft.pointer;
                            match i {
                                0 => p.window_ms = value,
                                1 => p.shake_window_ms = value,
                                2 => p.grow_ms = value,
                                3 => p.hold_ms = value,
                                _ => p.shrink_ms = value,
                            }
                        },
                    )),
                ));
            }

            let (input, name) = self.new_name("排除进程，如 game.exe", w, cx);
            let mut apps = card(cx)
                .child(heading("排除应用"))
                .child(
                    row()
                        .child(input)
                        .child(button(cx, "add-exclusion", "添加", move |s| {
                            ensure!(
                                !name.is_empty()
                                    && !s
                                        .draft
                                        .pointer
                                        .excluded_apps
                                        .iter()
                                        .any(|n| n.eq_ignore_ascii_case(&name)),
                                "请填写未添加的进程名"
                            );
                            s.draft.pointer.excluded_apps.push(name.clone());
                            s.controls.inputs.remove("排除进程，如 game.exe");
                            Ok(())
                        })),
                );
            for (i, name) in p.excluded_apps.into_iter().enumerate() {
                apps = apps.child(row().justify_between().child(name).child(danger_btn(
                    cx,
                    format!("remove-{i}"),
                    "移除",
                    move |s| {
                        s.draft.pointer.excluded_apps.remove(i);
                        Ok(())
                    },
                )))
            }
            body = body.child(adv).child(apps);
        }

        body
    }
}
