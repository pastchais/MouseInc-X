use super::*;
use crate::pointer::overlay::{halo_radius, spotlight_radius};
use config::{PointerSensitivityPreset, Style};

fn cursor_icon(size: f32) -> Icon {
    Icon::empty().size(px(size)).data(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M3 2L21 10L13 13L10 21Z"/></svg>"#,
    )
}

fn style_sample(style: Style, cx: &App) -> Div {
    let spotlight = style == Style::Spotlight;
    let magnify = matches!(style, Style::MagnifyCursor | Style::MagnifyWithHalo);
    row()
        .relative()
        .w(px(42.))
        .h(px(30.))
        .justify_center()
        .rounded(px(4.))
        .when(spotlight, |sample| sample.bg(color(0x101828)))
        .when(style != Style::MagnifyCursor, |sample| {
            sample.child(
                div()
                    .absolute()
                    .size(px(26.))
                    .rounded_full()
                    .border_1()
                    .border_color(cx.theme().primary)
                    .bg(cx.theme().background),
            )
        })
        .child(cursor_icon(if magnify { 23. } else { 13. }).text_color(cx.theme().foreground))
}

fn effect_preview(
    pointer: &config::PointerConfig,
    palette: BrandPalette,
    cx: &Context<Settings>,
) -> Stateful<Div> {
    let [red, green, blue, _] = palette.pointer_halo(pointer);
    let accent = color(u32::from_be_bytes([0, red, green, blue]));
    let scale = pointer.max_scale;
    let spotlight_zoom = 0.6;
    let cursor_size = match pointer.style {
        Style::HaloRing => 24.,
        Style::Spotlight => 21. * scale * spotlight_zoom,
        _ => 21. * scale,
    };
    let mut surface = gesture_canvas::preview_surface(cx)
        .id("pointer-preview")
        .aria_label("指针定位实时预览")
        .w_full()
        .h(px(182.))
        .rounded(px(10.))
        .overflow_hidden()
        .border_1()
        .border_color(cx.theme().border)
        .flex()
        .items_center()
        .justify_center();
    if pointer.style == Style::Spotlight {
        let diameter = 2. * spotlight_radius(scale) * spotlight_zoom;
        surface = surface
            .child(div().absolute().inset_0().bg(color(0x070e1c).opacity(0.72)))
            .child(
                div()
                    .absolute()
                    .size(px(diameter))
                    .rounded_full()
                    .bg(cx.theme().sidebar)
                    .border_2()
                    .border_color(accent),
            );
    } else if pointer.style != Style::MagnifyCursor {
        let diameter = 2. * halo_radius(scale);
        for (extra, strength) in [(64., 0.1), (32., 0.35), (0., 1.)] {
            surface = surface.child(
                div()
                    .absolute()
                    .size(px(diameter + extra))
                    .rounded_full()
                    .bg(accent.opacity(0.06))
                    .border_2()
                    .border_color(accent.opacity(strength)),
            );
        }
    }
    surface
        .child(cursor_icon(cursor_size).text_color(cx.theme().foreground))
        .child(
            row()
                .absolute()
                .bottom_3()
                .right_3()
                .flex_wrap()
                .child(button(cx, "try-pointer", "桌面预览", |settings| {
                    settings.demo(Request::TriggerPointerPreview)
                }))
                .child(practice_button(cx, practice::Kind::Pointer)),
        )
}

impl Settings {
    pub(super) fn slider(
        &mut self,
        key: &'static str,
        value: f32,
        range: (f32, f32, f32),
        cx: &mut Context<Self>,
        edit: impl Fn(&mut Config, f32) + 'static,
    ) -> Slider {
        let field = self.controls.sliders.entry(key).or_insert_with(|| {
            let field = cx.new(|_| {
                SliderState::new()
                    .min(range.0)
                    .max(range.1)
                    .step(range.2)
                    .default_value(value)
            });
            cx.subscribe(&field, move |settings, field, event: &SliderEvent, cx| {
                if settings.controls.sliders.get(key) != Some(&field) {
                    return;
                }
                match event {
                    SliderEvent::Change(value) => settings.adjust_slider(key, value.start(), &edit),
                    SliderEvent::Release(_) => settings.finish_slider(),
                }
                cx.notify();
            })
            .detach();
            field
        });
        Slider::new(field).accessibility_label(key)
    }

    pub(super) fn slider_with_reset(
        &mut self,
        key: &'static str,
        value: f32,
        range: (f32, f32, f32),
        default_value: f32,
        cx: &mut Context<Self>,
        edit: impl Fn(&mut Config, f32) + Clone + 'static,
    ) -> Div {
        let reset = edit.clone();
        div()
            .w_full()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |settings, _, _, cx| {
                    settings.adjust_slider(key, default_value, &reset);
                    settings.controls.sliders.remove(key);
                    settings.finish_slider();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(self.slider(key, value, range, cx, edit))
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
        let palette = BrandPalette::for_theme(&self.draft.theme, cx.theme().is_dark());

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

        let triggers = settings_group(cx)
            .child(settings_row(cx).child("快速甩动").child(toggle(
                cx,
                "fast",
                "快速甩动",
                p.fast_move_enabled,
                |settings, enabled| settings.draft.pointer.fast_move_enabled = enabled,
            )))
            .child(
                settings_row(cx)
                    .border_t_1()
                    .child("来回摇动")
                    .child(toggle(
                        cx,
                        "shake",
                        "来回摇动",
                        p.shake_enabled,
                        |settings, enabled| settings.draft.pointer.shake_enabled = enabled,
                    )),
            )
            .child(
                settings_row(cx)
                    .border_t_1()
                    .child("灵敏度")
                    .child(div().w(px(276.)).child(presets)),
            );
        let mut styles = row().gap_1();
        for (style, title) in [
            (Style::MagnifyCursor, "纯指针放大"),
            (Style::HaloRing, "光环"),
            (Style::MagnifyWithHalo, "放大 + 雷达波纹"),
            (Style::Spotlight, "聚光灯暗角"),
        ] {
            styles = styles.child(visual_choice(
                cx,
                title,
                title,
                p.style == style,
                style_sample(style, cx),
                move |settings| {
                    settings.draft.pointer.style = style;
                    Ok(())
                },
            ));
        }
        let mut effects =
            settings_group(cx).child(settings_row(cx).flex_wrap().child("样式").child(styles));
        if p.style != Style::MagnifyCursor {
            effects = effects.child(
                settings_row(cx)
                    .border_t_1()
                    .flex_wrap()
                    .child("光圈颜色")
                    .child(color_choices(
                        cx,
                        "pointer-halo",
                        p.halo_color,
                        |cfg, shade| cfg.pointer.halo_color = shade,
                    )),
            );
        }
        let (label, size_text) = match p.style {
            Style::HaloRing => (
                "光环直径",
                format!("{:.0} dp", 2. * halo_radius(p.max_scale)),
            ),
            Style::Spotlight => (
                "聚光灯直径",
                format!("{:.0} dp", 2. * spotlight_radius(p.max_scale)),
            ),
            _ => ("最大放大倍率", format!("{:.1}×", p.max_scale)),
        };
        let defaults = config::PointerConfig::default();
        let scale = self.slider_with_reset(
            "最大放大倍率",
            p.max_scale,
            (1.5, 5., 0.1),
            defaults.max_scale,
            cx,
            |cfg, value| {
                cfg.pointer.max_scale = value;
            },
        );
        effects = effects.child(
            settings_row(cx).border_t_1().child(label).child(
                row()
                    .gap_4()
                    .child(div().w(px(235.)).child(scale))
                    .child(note(size_text, cx).w(px(64.)).flex().justify_end()),
            ),
        );
        let mut body = col()
            .gap_5()
            .child(
                col()
                    .gap_2()
                    .child(effect_preview(&p, palette, cx))
                    .child(effects),
            )
            .child(section("触发方式", triggers))
            .child(row().child(disclosure(
                cx,
                "advanced",
                "高级设置",
                self.advanced,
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
                        .child(note(distance(p.fast_move_ratio), cx)),
                )
                .child(self.slider_with_reset(
                    "快甩阈值",
                    (p.fast_move_ratio * 100.) as f32,
                    (1., 100., 1.),
                    (defaults.fast_move_ratio * 100.) as f32,
                    cx,
                    |c, v| c.pointer.fast_move_ratio = v as f64 / 100.,
                ))
                .child(
                    row()
                        .justify_between()
                        .child("摇动折返段数")
                        .child(note(format!("{} 段", p.shake_min_reversals), cx)),
                )
                .child(self.slider_with_reset(
                    "摇动折返段数",
                    p.shake_min_reversals as f32,
                    (2., 12., 1.),
                    defaults.shake_min_reversals as f32,
                    cx,
                    |c, v| c.pointer.shake_min_reversals = v.round() as usize,
                ))
                .child(
                    row()
                        .justify_between()
                        .child("摇动单段最小幅度")
                        .child(note(distance(p.shake_amplitude_ratio), cx)),
                )
                .child(self.slider_with_reset(
                    "摇动幅度",
                    (p.shake_amplitude_ratio * 100.) as f32,
                    (2., 30., 1.),
                    (defaults.shake_amplitude_ratio * 100.) as f32,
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
                    div().w(px(130.)).child(self.number_input(
                        name,
                        ms,
                        1..=60000,
                        w,
                        cx,
                        move |s, value| {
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
                let accessible = format!("移除排除应用 {name}");
                apps = apps.child(
                    row().justify_between().child(name).child(
                        danger_btn(cx, format!("remove-exclusion-{i}"), "移除", move |s| {
                            s.draft.pointer.excluded_apps.remove(i);
                            Ok(())
                        })
                        .aria_label(accessible),
                    ),
                )
            }
            body = body.child(adv).child(apps);
        }

        body
    }
}
