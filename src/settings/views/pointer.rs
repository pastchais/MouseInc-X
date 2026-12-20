use super::*;
use config::{PointerSensitivityPreset, Style};

impl Settings {
    pub(super) fn slider(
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
        let enabled = self.draft.modules[&ModuleId::PointerLocator];

        let mut presets = segment_group(cx).flex_1();
        for preset in [
            PointerSensitivityPreset::Sensitive,
            PointerSensitivityPreset::Balanced,
            PointerSensitivityPreset::Calm,
        ] {
            let selected = active_preset == Some(preset);
            presets = presets.child(
                segment(
                    cx,
                    format!("ptr-preset-{preset:?}"),
                    preset.label(),
                    selected,
                    move |s| {
                        if s.busy || selected {
                            return Ok(());
                        }
                        preset.apply(&mut s.draft.pointer);
                        for name in ["快甩判定窗口", "摇动判定窗口"] {
                            s.numbers.remove(name);
                            s.controls.inputs.remove(name);
                        }
                        s.controls.sliders.clear();
                        Ok(())
                    },
                )
                .flex_1(),
            );
        }

        let mut body = col()
            .child(
                card(cx)
                    .gap_3()
                    .child(
                        row()
                            .justify_between()
                            .child(heading("指针定位"))
                            .child(module_switch(cx, ModuleId::PointerLocator, enabled)),
                    )
                    .child(
                        row()
                            .gap_2()
                            .child(
                                button(cx, "calibrate-pointer", "全屏快甩校准", |s| {
                                    s.start_practice(practice::Kind::Pointer)
                                })
                                .primary(),
                            )
                            .child(button(cx, "try-pointer", "预览效果", |s| {
                                s.demo(Request::TriggerPointerPreview)
                            })),
                    ),
            )
            .child(
                card(cx)
                    .gap_3()
                    .child(row().gap_3().child(heading("灵敏度")).child(presets))
                    .child(row().justify_between().child("快速甩动").child(toggle(
                        cx,
                        "fast",
                        p.fast_move_enabled,
                        |s, v| s.draft.pointer.fast_move_enabled = v,
                    )))
                    .child(row().justify_between().child("来回摇动").child(toggle(
                        cx,
                        "shake",
                        p.shake_enabled,
                        |s, v| s.draft.pointer.shake_enabled = v,
                    )))
                    .child(row().justify_between().child("全屏自动暂停").child(toggle(
                        cx,
                        "full",
                        p.pause_in_fullscreen,
                        |s, v| s.draft.pointer.pause_in_fullscreen = v,
                    ))),
            );

        let mut styles = segment_group(cx);
        for (style, title) in [
            (Style::MagnifyCursor, "纯指针放大"),
            (Style::HaloRing, "光环"),
            (Style::MagnifyWithHalo, "放大 + 雷达波纹"),
            (Style::Spotlight, "聚光灯暗角"),
        ] {
            styles = styles.child(segment(cx, title, title, p.style == style, move |s| {
                s.draft.pointer.style = style;
                Ok(())
            }));
        }
        body = body.child(
            card(cx)
                .gap_3()
                .child(
                    row()
                        .justify_between()
                        .flex_wrap()
                        .child(heading("定位效果"))
                        .child(styles),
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
                "▾ 收起高级设置"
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
                        .child("快甩触发门槛")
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
                        .child("摇动折返段数")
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
                ));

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
