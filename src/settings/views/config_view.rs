use super::*;
use crate::config::{ThemeAppearance, ThemePreset};
use gpui_kit::component::Disableable;

impl Settings {
    pub fn config_view(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.reviewing {
            let mut actions = row().gap_2();
            actions = actions.child(button(cx, "review-cancel", "放弃更改", |s| {
                s.replace(s.saved.clone());
                s.go(6);
                Ok(())
            }));
            actions = actions.child(
                Button::new("review-apply")
                    .compact()
                    .label("确认应用")
                    .primary()
                    .disabled(
                        self.busy
                            || self.status.compatibility_error.is_some()
                            || self.validation().is_err(),
                    )
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Err(error) = s.save_draft() {
                            s.error = format!("{error:#}");
                        }
                        cx.notify();
                    })),
            );
            return col()
                .child(
                    row()
                        .justify_between()
                        .child(heading("检查变更"))
                        .child(actions),
                )
                .child(self.review_panel(cx))
                .child(self.draft_diff(cx));
        }
        let primary = cx.theme().primary;
        let cur_theme = self.draft.theme.clone();

        // 1. Theme Presets & System Appearance
        let mut preset_cards = row().gap_3();
        for preset in ThemePreset::ALL {
            let preview_pal = BrandPalette::for_preset(preset, cx.theme().is_dark());
            let selected = cur_theme.preset == preset;
            preset_cards = preset_cards.child(
                card(cx)
                    .flex_1()
                    .p(px(12.))
                    .gap_2()
                    .id(SharedString::from(format!("theme-preset-{preset:?}")))
                    .cursor_pointer()
                    .when(selected, |d| d.border_color(primary))
                    .hover(move |d| d.border_color(primary))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                row().gap_2().child(logo_badge(preview_pal, 22.)).child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(13.5))
                                        .when(selected, |d| d.text_color(primary))
                                        .child(preset.label()),
                                ),
                            )
                            .child(
                                row()
                                    .gap_1()
                                    .child(
                                        div()
                                            .size(px(12.))
                                            .rounded(px(3.))
                                            .bg(rgb(preview_pal.bg))
                                            .border_1()
                                            .border_color(rgb(preview_pal.border)),
                                    )
                                    .child(
                                        div()
                                            .size(px(12.))
                                            .rounded(px(3.))
                                            .bg(rgb(preview_pal.accent)),
                                    ),
                            ),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.busy || s.draft.theme.preset == preset {
                            return;
                        }
                        s.draft.theme.preset = preset;
                        s.last_theme = s.draft.theme.clone();
                        apply_theme(&s.last_theme, cx);
                        s.changed();
                        cx.notify();
                    })),
            );
        }

        let mut app_row = segment_group(cx);
        for mode in ThemeAppearance::ALL {
            app_row = app_row.child(
                segment_item(
                    SharedString::from(format!("app-mode-{mode:?}")),
                    mode.label(),
                    cur_theme.appearance == mode,
                    cx,
                )
                .on_click(cx.listener(move |s, _, _, cx| {
                    if s.busy || s.draft.theme.appearance == mode {
                        return;
                    }
                    s.draft.theme.appearance = mode;
                    s.last_theme = s.draft.theme.clone();
                    apply_theme(&s.last_theme, cx);
                    s.changed();
                    cx.notify();
                })),
            );
        }

        let theme_card = card(cx)
            .gap_3()
            .child(
                row()
                    .justify_between()
                    .child(heading("主题"))
                    .child(app_row),
            )
            .child(preset_cards)
            .child(
                row()
                    .justify_between()
                    .child("同步浮层与托盘图标")
                    .child(toggle(
                        cx,
                        "sync-overlays",
                        cur_theme.sync_overlays,
                        |s, on| {
                            s.draft.theme.sync_overlays = on;
                        },
                    )),
            );

        // 2. Config file controls
        let mut body = col()
            .child(theme_card)
            .child(self.scenario_panel(w, cx))
            .child(self.share_panel(cx))
            .child(self.review_panel(cx));
        if self.maintenance.options.installed {
            body = body.child(self.update_panel(w, cx));
        }
        if self.maintenance.logs.installed {
            body = body.child(self.log_panel(cx));
        }
        body = body.child(
            row()
                .flex_wrap()
                .when_some(self.legacy.clone(), |row, path| {
                    row.child(button(
                        cx,
                        "import-old-config",
                        "导入本机 2.13.4 配置",
                        move |s| {
                            let suite = config::legacy_import::import_suite(&path)?;
                            let mut cfg = s.draft.clone();
                            let summary = setup::import_settings(&mut cfg, suite)?;
                            s.replace(cfg);
                            s.open_review();
                            s.toast(summary);
                            Ok(())
                        },
                    ))
                })
                .child(div().flex_1())
                .child(button(cx, "open", "打开配置文件", |s| {
                    crate::actions::launcher::shell(&s.path.to_string_lossy(), "", "", false)
                }))
                .child(button(cx, "reload", "重新加载", |s| {
                    s.submit(Job::Reload);
                    Ok(())
                }))
                .child(button(cx, "defaults", "恢复默认", |s| {
                    s.reset = true;
                    Ok(())
                }))
                .child(button(
                    cx,
                    "json",
                    if self.json {
                        "收起 JSON"
                    } else {
                        "预览 JSON"
                    },
                    |s| {
                        s.json = !s.json;
                        Ok(())
                    },
                )),
        );
        if let Some(issue) = &self.legacy_error {
            body = body.child(note(issue.clone(), cx).text_color(cx.theme().danger));
        }
        if self.reset {
            body = body.child(
                card(cx).child("将当前配置替换为默认配置？").child(
                    row()
                        .child(
                            button(cx, "reset-yes", "确认恢复默认", |s| {
                                s.replace(Config::default());
                                s.open_review();
                                Ok(())
                            })
                            .primary(),
                        )
                        .child(button(cx, "reset-no", "取消", |s| {
                            s.reset = false;
                            Ok(())
                        })),
                ),
            )
        }
        if self.json {
            body = body.child(note(self.path.display().to_string(), cx));
            match serde_json::to_string_pretty(&self.draft) {
                Ok(json) => {
                    body = body.child(
                        div()
                            .id("source")
                            .p_3()
                            .rounded(cx.theme().radius)
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().sidebar)
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(px(12.))
                            .max_h(px(310.))
                            .overflow_y_scroll()
                            .child(json),
                    )
                }
                Err(e) => body = body.child(e.to_string()),
            }
        }
        let mut history = card(cx).child(heading("自动备份"));
        match config::backup::list(&self.path) {
            Ok(entries) => {
                if entries.is_empty() {
                    history = history.child(note("尚无备份", cx))
                }
                for entry in entries {
                    let date = format!(
                        "{} {}",
                        &entry.stamp[..10],
                        entry.stamp[11..19].replace('-', ":")
                    );
                    history = history.child(
                        row()
                            .child(date)
                            .child(note(format!("{:.1} KiB", entry.size as f64 / 1024.), cx))
                            .child(div().flex_1())
                            .child(button(
                                cx,
                                entry.stamp.clone(),
                                "恢复此备份",
                                move |s| {
                                    s.replace(entry.read()?);
                                    s.open_review();
                                    s.toast("已载入备份，请检查差异");
                                    Ok(())
                                },
                            )),
                    );
                }
            }
            Err(e) => {
                history = history.child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(format!("读取备份失败 · {e:#}")),
                )
            }
        }
        let about = card(cx).gap_2().child(heading("关于 MouseInc-X")).child(
            row()
                .flex_wrap()
                .justify_between()
                .child(note(
                    format!("版本 v{} · Windows x64", env!("CARGO_PKG_VERSION")),
                    cx,
                ))
                .child(
                    row()
                        .child(button(cx, "about-project", "项目主页", |_| {
                            crate::actions::launcher::shell(
                                "https://github.com/pastchais/MouseInc-X",
                                "",
                                "",
                                false,
                            )
                        }))
                        .child(button(cx, "about-releases", "发布记录", |_| {
                            crate::actions::launcher::shell(
                                "https://github.com/pastchais/MouseInc-X/releases",
                                "",
                                "",
                                false,
                            )
                        })),
                ),
        );
        body.child(self.draft_diff(cx)).child(history).child(about)
    }

    fn draft_diff(&self, cx: &Context<Self>) -> Div {
        let changes = self.changes();
        let mut diff = card(cx).child(heading(format!("配置差异 · {}", changes.len())));
        if changes.is_empty() {
            return diff.child(note("与已保存配置一致", cx));
        }
        for entry in changes {
            diff = diff.child(
                col()
                    .gap_1()
                    .child(entry.field.clone())
                    .child(note(format!("{} → {}", entry.before, entry.after), cx)),
            );
        }
        diff
    }
}
