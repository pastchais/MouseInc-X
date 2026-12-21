use super::*;
use crate::config::{
    ThemeAppearance, ThemePreset,
    storage::{self, StorageMode, StorageSwitchMode},
};
use anyhow::Context as _;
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

fn choose_folder() -> Result<Option<PathBuf>> {
    use windows::{
        Win32::{
            Foundation::{ERROR_CANCELLED, RPC_E_CHANGED_MODE},
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            UI::{
                Input::KeyboardAndMouse::GetActiveWindow,
                Shell::{
                    FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
                    IFileDialog, SIGDN_FILESYSPATH,
                },
            },
        },
        core::HRESULT,
    };
    struct ComGuard;
    impl Drop for ComGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let _guard = if hr == RPC_E_CHANGED_MODE {
        // 调用线程已有其他 COM 公寓时复用，不释放对方的初始化计数。
        None
    } else {
        hr.ok().context("初始化文件夹选择对话框失败")?;
        Some(ComGuard)
    };
    unsafe {
        let dialog: IFileDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
            .context("创建文件夹选择对话框失败")?;
        let options = dialog.GetOptions().context("读取文件夹选择选项失败")?;
        dialog
            .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
            .context("设置文件夹选择选项失败")?;
        if let Err(error) = dialog.Show(Some(GetActiveWindow())) {
            if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Ok(None);
            }
            return Err(error).context("打开文件夹选择对话框失败");
        }
        let item = dialog.GetResult().context("读取文件夹选择结果失败")?;
        let raw = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .context("读取文件夹路径失败")?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.0.cast()));
        let path = path.context("解析文件夹路径失败")?;
        Ok(Some(PathBuf::from(path)))
    }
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

impl Settings {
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
        card(cx)
            .gap_3()
            .child(heading("运行行为 · 全屏自动暂停"))
            .child(
                row()
                    .justify_between()
                    .child("全屏时自动暂停")
                    .child(toggle(
                        cx,
                        "fullscreen-pause-enabled",
                        fp.enabled,
                        |s, on| s.draft.fullscreen_pause.enabled = on,
                    )),
            )
            .child(
                row().justify_between().child("退出全屏后自动恢复").child(
                    toggle(cx, "fullscreen-auto-resume", fp.auto_resume, |s, on| {
                        s.draft.fullscreen_pause.auto_resume = on;
                    })
                    .disabled(!fp.enabled),
                ),
            )
            .child(
                row().justify_between().child("全屏时隐藏桌宠").child(
                    toggle(cx, "fullscreen-hide-bongocat", fp.hide_bongocat, |s, on| {
                        s.draft.fullscreen_pause.hide_bongocat = on;
                    })
                    .disabled(!fp.enabled),
                ),
            )
            .child(
                col()
                    .gap_2()
                    .child(row().child(excl_in).child(button(
                        cx,
                        "fullscreen-add-excl",
                        "添加",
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
            )
    }

    fn storage_card(&self, cx: &Context<Self>) -> Div {
        let mut storage = card(cx).gap_3().child(heading("数据与存储"));
        let Some(info) = self.storage.clone() else {
            if let Some(error) = &self.storage_error {
                storage = storage.child(note(error.clone(), cx).text_color(cx.theme().danger));
            }
            return storage;
        };
        let blocked = self.busy || self.storage_busy || self.draft != self.saved;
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
                .on_click(cx.listener(|s, _, _, cx| {
                    if s.busy || s.storage_busy || s.draft != s.saved {
                        return;
                    }
                    s.storage_error = None;
                    match choose_folder() {
                        Ok(Some(target)) => {
                            s.storage_target = Some(target);
                            s.storage_reset = false;
                        }
                        Ok(None) => {}
                        Err(error) => s.storage_error = Some(format!("{error:#}")),
                    }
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
                        if s.busy || s.storage_busy || s.draft != s.saved {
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

        let fullscreen_card = self.fullscreen_card(w, cx);
        let storage_card = self.storage_card(cx);

        // 2. Config file controls
        let pending = self.needs_review() || self.reviewing || self.draft != self.saved;
        let mut body = col()
            .child(theme_card)
            .child(fullscreen_card)
            .child(storage_card)
            .child(self.scenario_panel(w, cx))
            .child(self.share_panel(cx));
        if pending {
            body = body.child(self.review_panel(cx));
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
        if let Some(error) = &self.backup_error {
            history = history.child(
                div()
                    .text_color(cx.theme().danger)
                    .child(format!("读取备份失败 · {error}")),
            );
        } else {
            if self.backups.is_empty() {
                history = history.child(note("尚无备份", cx));
            }
            for entry in &self.backups {
                let stamp = entry.stamp.clone();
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
                                s.replace(s.read_backup(&stamp)?);
                                s.open_review();
                                s.toast("已载入备份，请检查差异");
                                Ok(())
                            },
                        )),
                );
            }
        }
        body = body.child(history);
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
