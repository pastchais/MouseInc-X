use super::*;
use crate::config::{
    ThemeAppearance, ThemePreset,
    storage::{self, StorageMode, StorageSwitchMode},
};
use gpui_kit::component::Disableable;

// 路径过长时保留首尾，避免单行卡片被撑开或截掉盘符/末级目录。
fn short_path(path: &std::path::Path, max_chars: usize) -> String {
    let text = path.display().to_string();
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || max_chars < 5 {
        return text;
    }
    let keep = max_chars - 1;
    let head = keep / 2;
    let tail = keep - head;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(chars[chars.len() - tail..].iter());
    out
}

fn mode_badge(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .px_2()
        .h(px(22.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .bg(cx.theme().sidebar_accent)
        .text_color(cx.theme().primary)
        .text_size(px(12.))
        .child(text.into())
}

fn theme_miniature(palette: BrandPalette) -> Div {
    let mut nav = col()
        .gap(px(7.))
        .p(px(6.))
        .w(relative(0.24))
        .h_full()
        .bg(rgb(palette.sidebar))
        .child(div().h(px(9.)).rounded(px(2.)).bg(rgb(palette.input)))
        .child(
            div()
                .h(px(10.))
                .rounded(px(2.))
                .bg(rgb(palette.nav_active_bg))
                .child(div().h_full().w(px(2.)).bg(rgb(palette.accent))),
        );
    for width in [0.9, 0.65, 0.8] {
        nav = nav.child(
            div()
                .w(relative(width))
                .h(px(3.))
                .rounded(px(1.5))
                .bg(color(palette.muted).opacity(0.42)),
        );
    }
    let mut list = col()
        .gap_0()
        .border_1()
        .border_color(rgb(palette.border))
        .rounded(px(5.))
        .bg(rgb(palette.card));
    for (index, width) in [0.48, 0.64, 0.36].into_iter().enumerate() {
        list = list.child(
            row()
                .h(px(16.))
                .px(px(6.))
                .justify_between()
                .when(index > 0, |line| {
                    line.border_t_1().border_color(rgb(palette.border))
                })
                .child(
                    div()
                        .w(relative(width))
                        .h(px(3.))
                        .rounded(px(2.))
                        .bg(color(palette.muted).opacity(0.55)),
                )
                .child(
                    div()
                        .rounded_full()
                        .w(px(13.))
                        .h(px(6.))
                        .bg(rgb(if index == 2 {
                            palette.switch_off
                        } else {
                            palette.accent
                        })),
                ),
        );
    }
    col()
        .gap_0()
        .size_full()
        .bg(rgb(palette.bg))
        .child(div().h(px(12.)).bg(rgb(palette.sidebar)))
        .child(
            row().gap_0().items_start().flex_1().child(nav).child(
                col()
                    .flex_1()
                    .p(px(10.))
                    .gap(px(9.))
                    .child(
                        div()
                            .w(relative(0.4))
                            .h(px(6.))
                            .rounded(px(2.))
                            .bg(color(palette.fg).opacity(0.76)),
                    )
                    .child(list)
                    .child(
                        div()
                            .h(px(14.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(palette.border))
                            .bg(rgb(palette.card)),
                    ),
            ),
        )
}

fn appearance_preview(theme: &ThemeConfig, mode: ThemeAppearance) -> Div {
    let surface = div()
        .relative()
        .h(px(124.))
        .w_full()
        .rounded(px(6.))
        .overflow_hidden();
    if mode != ThemeAppearance::System {
        return surface.child(theme_miniature(BrandPalette::for_theme(
            theme,
            mode == ThemeAppearance::Dark,
        )));
    }
    surface
        .child(theme_miniature(BrandPalette::for_theme(theme, false)))
        .child(
            div()
                .absolute()
                .right_0()
                .top_0()
                .w(relative(0.5))
                .h_full()
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .w(relative(2.))
                        .h_full()
                        .child(theme_miniature(BrandPalette::for_theme(theme, true))),
                ),
        )
}

impl Settings {
    fn theme_settings(&self, cx: &Context<Self>) -> Div {
        let theme = &self.draft.theme;
        let primary = cx.theme().primary;
        let mut modes = row().gap(px(18.));
        for mode in ThemeAppearance::ALL {
            let active = theme.appearance == mode;
            let label = mode.label();
            modes = modes.child(
                col()
                    .id(SharedString::from(format!("app-mode-{mode:?}")))
                    .aria_label(label)
                    .flex_1()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .child(
                        div()
                            .w_full()
                            .border_2()
                            .rounded(px(10.))
                            .p(px(4.))
                            .border_color(if active { primary } else { cx.theme().border })
                            .hover(move |style| style.border_color(primary))
                            .child(appearance_preview(theme, mode)),
                    )
                    .child(
                        row()
                            .gap_2()
                            .when(active, |label| {
                                label.text_color(primary).font_weight(FontWeight::SEMIBOLD)
                            })
                            .child(
                                row()
                                    .size(px(15.))
                                    .rounded_full()
                                    .justify_center()
                                    .border_1()
                                    .border_color(if active {
                                        primary
                                    } else {
                                        cx.theme().muted_foreground
                                    })
                                    .when(active, |dot| {
                                        dot.child(div().size(px(9.)).rounded_full().bg(primary))
                                    }),
                            )
                            .child(label),
                    )
                    .on_click(cx.listener(move |settings, _, _, cx| {
                        if settings.busy || settings.draft.theme.appearance == mode {
                            return;
                        }
                        settings.draft.theme.appearance = mode;
                        settings.changed();
                        settings.sync_theme(cx);
                        cx.notify();
                    })),
            );
        }
        let mut presets = segment_group(cx);
        for preset in ThemePreset::ALL {
            presets = presets.child(segment(
                cx,
                format!("theme-preset-{preset:?}"),
                preset.label(),
                theme.preset == preset,
                move |settings| {
                    settings.draft.theme.preset = preset;
                    Ok(())
                },
            ));
        }
        let colors = color_choices(cx, "accent", theme.accent_color, |cfg, shade| {
            cfg.theme.accent_color = shade
        });
        let settings = settings_group(cx)
            .child(settings_row(cx).child("主题预设").child(presets))
            .child(
                settings_row(cx)
                    .border_t_1()
                    .flex_wrap()
                    .child("强调色")
                    .child(colors),
            )
            .child(
                settings_row(cx)
                    .border_t_1()
                    .child("同步浮层与托盘图标")
                    .child(toggle(
                        cx,
                        "sync-overlays",
                        "同步浮层与托盘图标",
                        theme.sync_overlays,
                        |settings, enabled| settings.draft.theme.sync_overlays = enabled,
                    )),
            );
        col().gap(px(24.)).child(modes).child(settings)
    }

    fn fullscreen_card(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let fp = self.draft.fullscreen_pause.clone();
        let (excl_in, excl_val) = self.new_name("全屏例外应用，如 mpv.exe", win, cx);
        let mut tags = row().flex_wrap().gap_2();
        for (index, app) in fp.excluded_apps.iter().enumerate() {
            tags = tags.child(tag_remove(
                cx,
                format!("fullscreen-rm-{index}"),
                format!("{app} ×"),
                move |s| {
                    s.draft.fullscreen_pause.excluded_apps.remove(index);
                    Ok(())
                },
            ));
        }
        let group = settings_group(cx)
            .child(settings_row(cx).child("全屏时自动暂停").child(toggle(
                cx,
                "fullscreen-pause-enabled",
                "全屏时自动暂停",
                fp.enabled,
                |s, on| s.draft.fullscreen_pause.enabled = on,
            )))
            .child(
                settings_row(cx)
                    .border_t_1()
                    .child("退出全屏后自动恢复")
                    .child(
                        toggle(
                            cx,
                            "fullscreen-auto-resume",
                            "退出全屏后自动恢复",
                            fp.auto_resume,
                            |s, on| {
                                s.draft.fullscreen_pause.auto_resume = on;
                            },
                        )
                        .disabled(!fp.enabled),
                    ),
            )
            .child(
                settings_row(cx).border_t_1().child("全屏时隐藏桌宠").child(
                    toggle(
                        cx,
                        "fullscreen-hide-bongocat",
                        "全屏时隐藏桌宠",
                        fp.hide_bongocat,
                        |s, on| {
                            s.draft.fullscreen_pause.hide_bongocat = on;
                        },
                    )
                    .disabled(!fp.enabled),
                ),
            )
            .child(
                col()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .px(px(18.))
                    .py_3()
                    .gap_2()
                    .child(row().child(excl_in).child(button(
                        cx,
                        "fullscreen-add-excl",
                        "添加全屏例外",
                        move |s| {
                            ensure!(
                                !excl_val.is_empty()
                                    && !excl_val.chars().any(char::is_control)
                                    && !s
                                        .draft
                                        .fullscreen_pause
                                        .excluded_apps
                                        .iter()
                                        .any(|a| a.eq_ignore_ascii_case(&excl_val)),
                                "请填写未添加的进程名"
                            );
                            s.draft
                                .fullscreen_pause
                                .excluded_apps
                                .push(excl_val.clone());
                            s.controls.inputs.remove("全屏例外应用，如 mpv.exe");
                            Ok(())
                        },
                    )))
                    .when(!fp.excluded_apps.is_empty(), |d| d.child(tags)),
            );
        section("运行行为", group)
    }

    fn storage_card(&self, cx: &Context<Self>) -> Div {
        let mut storage = card(cx).gap_3().child(heading("数据与存储"));
        let Some(info) = self.storage.clone() else {
            if let Some(error) = &self.storage_error {
                storage = storage.child(note(error.clone(), cx).text_color(cx.theme().danger));
            }
            return storage;
        };
        let blocked = self.busy || self.storage_busy || self.dirty();
        storage = storage
            .child(
                row()
                    .justify_between()
                    .child(
                        note(short_path(&info.current_root, 64), cx)
                            .min_w_0()
                            .flex_1()
                            .truncate(),
                    )
                    .child(mode_badge(info.mode.label(), cx)),
            )
            .child(
                row()
                    .justify_between()
                    .child("缓存")
                    .child(note(maintenance::format_bytes(info.cache_bytes), cx)),
            );
        let root = info.current_root.clone();
        let mut actions = row().flex_wrap().gap_2().child(button(
            cx,
            "storage-open",
            "打开目录",
            move |_| {
                crate::actions::launcher::shell(
                    "explorer.exe",
                    &format!("\"{}\"", root.display()),
                    "",
                    false,
                )
            },
        ));
        actions = actions.child(
            Button::new("storage-change")
                .compact()
                .label("更改位置…")
                .disabled(blocked)
                .on_click(cx.listener(|s, _, window, cx| {
                    if s.busy || s.storage_busy || s.dirty() {
                        return;
                    }
                    let Some(owner) = window_hwnd(window) else {
                        s.storage_error = Some("无法获取设置窗口".into());
                        cx.notify();
                        return;
                    };
                    let owner = owner.0 as isize;
                    s.storage_error = None;
                    s.storage_busy = true;
                    cx.spawn(async move |this, cx| {
                        let result = cx
                            .background_spawn(async move {
                                dialogs::on_sta(move || dialogs::choose_folder(owner))
                            })
                            .await;
                        let _ = this.update(cx, |s, cx| {
                            s.storage_busy = false;
                            match result {
                                Ok(Some(target)) => {
                                    s.storage_target = Some(target);
                                    s.storage_reset = false;
                                }
                                Ok(None) => {}
                                Err(error) => s.storage_error = Some(format!("{error:#}")),
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                    cx.notify();
                })),
        );
        actions = actions.child(
            button(cx, "storage-clear-cache", "清理缓存", |s| {
                s.submit(Job::ClearCache);
                Ok(())
            })
            .disabled(self.busy || self.storage_busy),
        );
        if info.mode == StorageMode::Custom {
            actions = actions.child(
                Button::new("storage-reset")
                    .compact()
                    .label("恢复默认位置")
                    .disabled(blocked)
                    .on_click(cx.listener(|s, _, _, cx| {
                        if s.busy || s.storage_busy || s.dirty() {
                            return;
                        }
                        s.storage_error = None;
                        s.storage_target = None;
                        s.storage_reset = true;
                        cx.notify();
                    })),
            );
        }
        storage = storage.child(actions);
        if let Some(error) = &self.storage_error {
            storage = storage.child(note(error.clone(), cx).text_color(cx.theme().danger));
        }

        if let Some(target) = self.storage_target.clone() {
            let exists = storage::has_existing_config(&target);
            let migrate_target = target.clone();
            let use_target = target;
            storage = storage.child(
                col()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .child(short_path(&migrate_target, 64)),
                            )
                            .when(exists, |d| {
                                d.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(cx.theme().warning)
                                        .child("目标已有配置"),
                                )
                            }),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("storage-migrate")
                                    .compact()
                                    .label("迁移现有数据")
                                    .primary()
                                    .disabled(blocked)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.submit(Job::MigrateStorage {
                                            target: migrate_target.clone(),
                                            mode: StorageSwitchMode::MigrateExisting,
                                        });
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("storage-use-existing")
                                    .compact()
                                    .label("使用已有数据")
                                    .disabled(blocked || !exists)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.submit(Job::MigrateStorage {
                                            target: use_target.clone(),
                                            mode: StorageSwitchMode::UseExisting,
                                        });
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("storage-cancel")
                                    .compact()
                                    .label("取消")
                                    .disabled(self.storage_busy)
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.storage_target = None;
                                        s.storage_error = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        if self.storage_reset && info.mode == StorageMode::Custom {
            storage = storage.child(
                col()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .child(short_path(&info.reset_target_root, 64)),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("storage-reset-migrate")
                                    .compact()
                                    .label("迁移现有数据")
                                    .primary()
                                    .disabled(blocked)
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.submit(Job::ResetStorage {
                                            mode: StorageSwitchMode::MigrateExisting,
                                        });
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("storage-reset-use")
                                    .compact()
                                    .label("仅切回默认")
                                    .disabled(
                                        blocked
                                            || !storage::has_existing_config(
                                                &info.reset_target_root,
                                            ),
                                    )
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.submit(Job::ResetStorage {
                                            mode: StorageSwitchMode::UseExisting,
                                        });
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("storage-reset-cancel")
                                    .compact()
                                    .label("取消")
                                    .disabled(self.storage_busy)
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.storage_reset = false;
                                        s.storage_error = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }
        storage
    }

    pub(in crate::settings) fn preference_tabs(&self, cx: &Context<Self>) -> Div {
        let mut tabs = segment_group(cx);
        for (tab, label) in [
            (PreferenceTab::Appearance, "外观"),
            (PreferenceTab::Scenes, "场景"),
            (PreferenceTab::Data, "配置"),
        ] {
            let control = button(cx, format!("preferences-{label}"), label, move |settings| {
                settings.select_preference(tab);
                Ok(())
            });
            tabs = tabs.child(if self.preference_tab == tab {
                control.primary()
            } else {
                control.ghost()
            });
        }
        tabs
    }

    pub fn config_view(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.reviewing {
            let mut actions = row().gap_2();
            actions = actions.child(button(cx, "review-cancel", "放弃更改", |s| {
                s.cancel_review();
                s.go(6);
                s.select_preference(PreferenceTab::Data);
                Ok(())
            }));
            actions = actions.child(
                Button::new("review-apply")
                    .compact()
                    .label("确认应用")
                    .primary()
                    .disabled(
                        self.busy
                            || self.conflict.is_some()
                            || !self.dirty()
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
                        .child(heading("检查变更").text_size(px(25.)))
                        .child(actions),
                )
                .child(self.review_panel(cx))
                .child(self.draft_diff(cx));
        }
        if let Some(plan) = self.import_plan.as_deref() {
            return self.import_panel(plan, cx);
        }
        let mut body = col().gap(px(20.));
        match self.preference_tab {
            PreferenceTab::Appearance => return body.child(self.theme_settings(cx)),
            PreferenceTab::Scenes => {
                let scenes = self.scenario_panel(w, cx);
                let fullscreen = self.fullscreen_card(w, cx);
                return body
                    .child(self.anchor_setting(search::Setting::Scenarios, scenes, cx))
                    .child(self.anchor_setting(search::Setting::Fullscreen, fullscreen, cx));
            }
            PreferenceTab::Data => {}
        }
        body = body
            .child(
                settings_group(cx).child(settings_row(cx).child("起始配置").child(button(
                    cx,
                    "open-setup",
                    "重新选择",
                    |settings| {
                        settings.open_setup()?;
                        settings.submit(Job::RefreshLegacy);
                        Ok(())
                    },
                ))),
            )
            .child(self.anchor_setting(search::Setting::Sharing, self.share_panel(cx), cx))
            .child(self.review_panel(cx))
            .child(self.anchor_setting(search::Setting::Storage, self.storage_card(cx), cx));
        if let Some(path) = self.legacy.clone() {
            body = body.child(row().child(button(
                cx,
                "import-old-config",
                "导入本机 2.13.4 配置",
                move |s| {
                    let suite = config::legacy_import::import_suite(&path)?;
                    let mut cfg = s.draft.clone();
                    let summary = setup::import_settings(&mut cfg, suite)?;
                    s.review_changes(cfg)?;
                    s.toast(summary);
                    Ok(())
                },
            )));
        }
        if let Some(issue) = &self.legacy_error {
            body = body.child(note(issue.clone(), cx).text_color(cx.theme().danger));
        }
        let mut history = settings_group(cx);
        if let Some(error) = &self.backup_error {
            history = history.child(
                div()
                    .text_color(cx.theme().danger)
                    .p_4()
                    .child(error.clone()),
            );
        } else {
            if let Some(latest) = self.backups.first() {
                let latest_date = format!(
                    "{} {}",
                    &latest.stamp[..10],
                    latest.stamp[11..16].replace('-', ":")
                );
                history = history.child(
                    settings_row(cx)
                        .child(note(
                            format!("最近 {latest_date} · {} 份", self.backups.len()),
                            cx,
                        ))
                        .child(button(
                            cx,
                            "toggle-backups",
                            if self.backups_open {
                                "收起"
                            } else {
                                "查看备份"
                            },
                            |settings| {
                                settings.backups_open = !settings.backups_open;
                                Ok(())
                            },
                        )),
                );
            } else {
                history = history.child(note("尚无备份", cx).p_4());
            }
            for entry in self.backups.iter().filter(|_| self.backups_open) {
                let stamp = entry.stamp.clone();
                let date = format!(
                    "{} {}",
                    &entry.stamp[..10],
                    entry.stamp[11..19].replace('-', ":")
                );
                history = history.child(
                    settings_row(cx)
                        .border_t_1()
                        .child(date)
                        .child(note(format!("{:.1} KiB", entry.size as f64 / 1024.), cx))
                        .child(div().flex_1())
                        .child(button(
                            cx,
                            entry.stamp.clone(),
                            "恢复此备份",
                            move |s| {
                                s.review_changes(s.read_backup(&stamp)?)?;
                                s.toast("已载入备份，请检查差异");
                                Ok(())
                            },
                        )),
                );
            }
        }
        body = body.child(self.anchor_setting(
            search::Setting::Backups,
            section("自动备份", history),
            cx,
        ));
        let mut advanced =
            settings_group(cx).child(settings_row(cx).child("高级").child(link_btn(
                cx,
                "config-advanced",
                if self.config_advanced {
                    "收起"
                } else {
                    "展开"
                },
                |settings| {
                    settings.config_advanced = !settings.config_advanced;
                    settings.json = false;
                    settings.json_cache = None;
                    Ok(())
                },
            )));
        if self.config_advanced {
            advanced = advanced.child(
                settings_row(cx)
                    .border_t_1()
                    .flex_wrap()
                    .child(note(short_path(&self.path, 40), cx).flex_1())
                    .child(button(cx, "open", "打开配置文件", |s| {
                        crate::actions::launcher::shell(&s.path.to_string_lossy(), "", "", false)
                    }))
                    .child(button(cx, "reload", "重新加载", |s| {
                        s.submit(Job::Reload);
                        Ok(())
                    }))
                    .child(button(
                        cx,
                        "json",
                        if self.json {
                            "收起 JSON"
                        } else {
                            "预览草稿 JSON"
                        },
                        |s| {
                            s.json = !s.json;
                            s.json_cache = None;
                            Ok(())
                        },
                    )),
            );
            if self.json {
                let json = self.json_cache.get_or_insert_with(|| {
                    serde_json::to_string_pretty(&self.draft)
                        .unwrap_or_else(|error| format!("草稿预览失败：{error}"))
                        .into()
                });
                advanced = advanced.child(
                    div()
                        .id("source")
                        .p_3()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().sidebar)
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(px(12.))
                        .max_h(px(310.))
                        .overflow_y_scroll()
                        .child(json.clone()),
                );
            }
        }
        body = body.child(advanced);
        let reset = if self.reset {
            settings_row(cx)
                .flex_wrap()
                .child("将当前配置替换为默认配置？")
                .child(div().flex_1())
                .child(button(cx, "reset-no", "取消", |s| {
                    s.reset = false;
                    Ok(())
                }))
                .child(
                    button(cx, "reset-yes", "确认恢复默认", |s| {
                        s.review_changes(Config::default())
                    })
                    .primary(),
                )
        } else {
            settings_row(cx)
                .child("重置配置")
                .child(button(cx, "defaults", "恢复默认", |s| {
                    s.reset = true;
                    Ok(())
                }))
        };
        body = body.child(settings_group(cx).child(reset));
        if self.draft != self.saved {
            body = body.child(self.draft_diff(cx));
        }
        body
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
