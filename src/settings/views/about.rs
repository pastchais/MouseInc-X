use super::*;
use crate::settings::maintenance::MaintenanceSection;

const CURRENT_NOTES: &str = include_str!(concat!(
    "../../../docs/releases/v",
    env!("CARGO_PKG_VERSION"),
    ".md"
));

fn publication_date(timestamp: &str) -> Option<String> {
    let date = timestamp.split('T').next()?;
    let mut parts = date.split('-');
    let year = parts.next()?.parse::<u16>().ok()?;
    let month = parts.next()?.parse::<u8>().ok()?;
    let day = parts.next()?.parse::<u8>().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(format!("{year} 年 {month} 月 {day} 日"))
}

fn last_checked(checked: u64, now: u64) -> Option<String> {
    if checked == 0 || checked > now {
        return None;
    }
    let elapsed = now - checked;
    Some(match elapsed {
        0..60 => "刚刚检查".into(),
        60..3600 => format!("{} 分钟前检查", elapsed / 60),
        3600..86400 => format!("{} 小时前检查", elapsed / 3600),
        _ => format!("{} 天前检查", elapsed / 86400),
    })
}

fn release_highlights(notes: &str) -> Vec<String> {
    let mut highlights = Vec::new();
    for line in notes.lines().map(str::trim) {
        let Some(item) = line.strip_prefix(['-', '*', '·', '•']) else {
            continue;
        };
        if !item.starts_with(char::is_whitespace) {
            continue;
        }
        let text = item.trim();
        let title = text
            .strip_prefix("**")
            .and_then(|rest| rest.split_once("**"));
        let summary = title.map_or_else(
            || text.split(['：', '　']).next().unwrap_or(text),
            |(title, _)| title,
        );
        if !summary.trim().is_empty() {
            highlights.push(summary.replace(['*', '`'], ""));
        }
        if highlights.len() == 3 {
            break;
        }
    }
    if highlights.is_empty()
        && let Some(line) = notes.lines().map(str::trim).find(|line| !line.is_empty())
    {
        highlights.push(line.trim_start_matches('#').trim().replace(['*', '`'], ""));
    }
    highlights
}

fn external_link(
    cx: &Context<Settings>,
    id: &'static str,
    label: &'static str,
    url: &'static str,
) -> Stateful<Div> {
    link_btn(cx, id, label, move |_| {
        crate::actions::launcher::shell(url, "", "", false)
    })
    .gap_1()
    .child(
        Icon::empty()
            .data(icon!("M5 19L19 5M7 5H19V17"))
            .size(px(13.)),
    )
}

fn restore_module(cx: &Context<Settings>, id: &'static str, label: &'static str) -> Stateful<Div> {
    link_btn(cx, id, label, |settings| {
        settings.go(0);
        settings.managing = true;
        Ok(())
    })
}

impl Settings {
    pub fn about(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let palette = BrandPalette::for_theme(&self.draft.theme, cx.theme().is_dark());
        let state = &self.maintenance;
        let release = state
            .check
            .release
            .as_ref()
            .filter(|_| state.options.installed);
        let comparison = release.map(|release| release.newer()).transpose();
        let newer = matches!(comparison, Ok(Some(true)));
        let mut actions = row().flex_wrap().gap_3();
        if !state.options.installed {
            actions = actions.child(restore_module(cx, "update-restore", "恢复软件更新"));
        } else {
            if state.options.offline {
                actions = actions.child(note("离线模式", cx));
            } else if !state.working && state.update_error().is_none() {
                if matches!(comparison, Ok(Some(false))) {
                    actions = actions.child(
                        row()
                            .gap_1()
                            .text_color(rgb(palette.ok))
                            .child(
                                Icon::empty()
                                    .data(icon!(
                                        "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M8 12l3 3 5-6"
                                    ))
                                    .size(px(17.)),
                            )
                            .child("已是最新版本"),
                    );
                }
                if let Some(age) = last_checked(state.check.time, crate::diagnostics::now()) {
                    actions = actions.child(note(age, cx));
                }
            }
            actions = actions.child(self.update_task(false, cx));
        }
        let identity = row().gap_4().child(logo_badge(palette, 62.)).child(
            col()
                .gap_1()
                .child(heading("MouseInc-X").text_size(px(26.)))
                .child(
                    note(format!("v{} · Windows x64", env!("CARGO_PKG_VERSION")), cx)
                        .text_size(px(14.)),
                ),
        );
        let mut page = col().gap(px(26.)).child(
            row()
                .flex_wrap()
                .gap_4()
                .justify_between()
                .pb(px(26.))
                .border_b_1()
                .border_color(cx.theme().border)
                .child(identity)
                .child(actions),
        );
        if let Err(error) = comparison {
            page = page.child(
                div()
                    .text_color(cx.theme().danger)
                    .child(format!("版本格式错误 · {error}")),
            );
        }
        let release = release
            .filter(|release| newer || release.tag_name == concat!("v", env!("CARGO_PKG_VERSION")));
        let title = match release {
            Some(release) if newer => format!("可更新至 {}", release.tag_name),
            _ => "本次更新".to_owned(),
        };
        let date = release
            .and_then(|release| release.published_at.as_deref())
            .and_then(publication_date);
        let notes = release
            .and_then(|release| release.body.as_deref())
            .filter(|body| !body.trim().is_empty())
            .unwrap_or(if newer { "" } else { CURRENT_NOTES });
        let mut changes = col().gap(px(10.)).child(
            row()
                .flex_wrap()
                .justify_between()
                .child(
                    row()
                        .flex_wrap()
                        .gap_3()
                        .child(heading(title))
                        .when_some(date, |line, date| line.child(note(date, cx))),
                )
                .child(external_link(
                    cx,
                    "about-releases",
                    "全部发布记录",
                    "https://github.com/pastchais/MouseInc-X/releases",
                )),
        );
        for item in release_highlights(notes) {
            changes = changes.child(
                row()
                    .gap_3()
                    .child(
                        div()
                            .size(px(5.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(cx.theme().muted_foreground),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(item)),
            );
        }
        if state.options.installed {
            changes = self.update_activity(changes, newer, cx);
        }
        page.child(changes)
            .child(section("设置与维护", self.maintenance_list(window, cx)))
            .child(
                row()
                    .gap_3()
                    .child(external_link(
                        cx,
                        "about-github",
                        "GitHub",
                        "https://github.com/pastchais/MouseInc-X",
                    ))
                    .child(div().h(px(14.)).w(px(1.)).bg(cx.theme().border))
                    .child(external_link(
                        cx,
                        "about-issues",
                        "问题反馈",
                        "https://github.com/pastchais/MouseInc-X/issues",
                    )),
            )
    }

    fn startup_row(&self, cx: &Context<Self>) -> Div {
        use startup::Status;
        let status = &self.maintenance.startup;
        let mut line = settings_row(cx)
            .flex_wrap()
            .child(
                Icon::empty()
                    .data(icon!("M12 3v9M6 6a9 9 0 1 0 12 0"))
                    .size(px(18.))
                    .text_color(cx.theme().muted_foreground),
            )
            .child(div().flex_1().child("开机自启"))
            .child(external_link(
                cx,
                "windows-startup",
                "系统启动项",
                "ms-settings:startupapps",
            ));
        if let Status::Failed(error) = status {
            line = line
                .child(note(error.clone(), cx).text_color(cx.theme().danger))
                .child(button(cx, "startup-retry", "重新检测", |settings| {
                    settings.maintenance.startup = startup::inspect(&settings.path);
                    Ok(())
                }));
        } else {
            if let Status::Different(_) = status {
                line = line
                    .child(note("启动目标已变化", cx).text_color(cx.theme().warning))
                    .child(button(
                        cx,
                        "startup-rebind",
                        "改用当前程序",
                        |settings| settings.change_startup(true),
                    ));
            }
            line = line.child(
                Switch::new("startup-switch")
                    .accessibility_label("开机自启")
                    .checked(*status != Status::Off)
                    .on_change(cx.listener(|settings, enabled, _, cx| {
                        settings.run_control(|settings| settings.change_startup(*enabled), cx);
                    })),
            );
        }
        self.anchor_setting(search::Setting::Startup, line, cx)
    }

    fn maintenance_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        use MaintenanceSection::{Diagnostics, Rollback, Updates};
        let mut list = settings_group(cx)
            .overflow_hidden()
            .child(self.startup_row(cx));
        for (entry, label, icon) in [
            (
                Updates,
                "更新选项",
                icon!(
                    "M3 7h4m6 0h8M3 17h9m6 0h3M13 7a3 3 0 1 1-6 0 3 3 0 1 1 6 0M18 17a3 3 0 1 1-6 0 3 3 0 1 1 6 0"
                ),
            ),
            (Diagnostics, "日志与诊断", icon!("M2 12h5l3-8 4 16 3-8h5")),
            (
                Rollback,
                "版本回退",
                icon!("M3 10a9 9 0 1 1 1 7M3 4v6h6M12 7v5l4 3"),
            ),
        ] {
            let state = &self.maintenance;
            if (entry == Updates && !state.options.installed)
                || (entry == Rollback && !state.can_restore())
            {
                continue;
            }
            let expanded = state.section == Some(entry);
            let hover = cx.theme().accent;
            let muted = cx.theme().muted_foreground;
            let trigger = settings_row(cx)
                .border_t_1()
                .id(label)
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(Icon::empty().data(icon).size(px(18.)).text_color(muted))
                .child(div().flex_1().child(label))
                .when(
                    entry == Diagnostics && state.logs.installed && state.logs.enabled,
                    |line| line.child(note("记录中", cx)),
                )
                .child(
                    Icon::empty()
                        .data(if expanded {
                            icon!("M6 9l6 6 6-6")
                        } else {
                            icon!("M9 6l6 6-6 6")
                        })
                        .size(px(16.))
                        .text_color(muted),
                )
                .on_click(cx.listener(move |settings, _, _, cx| {
                    settings.maintenance.section = (!expanded).then_some(entry);
                    if !expanded && entry == Rollback {
                        settings.page_scroll.scroll_to_bottom();
                    }
                    cx.notify();
                }));
            list = list.child(trigger);
            if expanded {
                let panel = match entry {
                    Updates => self.update_options(window, cx),
                    Diagnostics => self.diagnostics_panel(cx),
                    Rollback => self.rollback_panel(cx),
                };
                list = list.child(panel.px(px(18.)).pb_4());
            }
        }
        list
    }

    fn rollback_panel(&self, cx: &Context<Self>) -> Div {
        let (prompt, action) = if self.draft.has_custom_colors() {
            (
                "旧版可能不支持自定义颜色。先将强调色和光圈颜色恢复为跟随主题？",
                button(
                    cx,
                    "reset-restore-colors",
                    "恢复主题颜色",
                    |settings| {
                        settings.draft.theme.accent_color = None;
                        settings.draft.pointer.halo_color = None;
                        Ok(())
                    },
                ),
            )
        } else {
            (
                "从备份恢复上一版本并重启？",
                button(cx, "restore-update", "确认恢复并重启", |settings| {
                    settings.confirm_update(true)
                }),
            )
        };
        row()
            .flex_wrap()
            .child(div().flex_1().child(prompt))
            .child(button(cx, "cancel-restore", "取消", |settings| {
                settings.maintenance.section = None;
                Ok(())
            }))
            .child(action.primary())
    }

    fn diagnostics_panel(&self, cx: &Context<Self>) -> Div {
        let status = &self.status;
        let core = if let Some(error) = &status.compatibility_error {
            error.clone()
        } else if !status.online {
            "常驻核心未启动".to_owned()
        } else {
            format!(
                "常驻核心 v{} · {}",
                status.version,
                status.pause_label().unwrap_or("运行中")
            )
        };
        let mut panel = col().child(core);
        if self.maintenance.logs.installed {
            panel = panel.child(self.log_panel(cx));
        } else {
            panel = panel.child(row().child(restore_module(cx, "logs-restore", "恢复日志诊断")));
        }
        panel
            .child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(note(self.path.display().to_string(), cx).truncate()),
                    )
                    .child(button(
                        cx,
                        "about-open-directory",
                        "打开配置目录",
                        |settings| {
                            crate::actions::launcher::shell(
                                "explorer.exe",
                                &format!("/select,\"{}\"", settings.path.display()),
                                "",
                                false,
                            )
                        },
                    )),
            )
            .child(note("未指定开源许可证 · 第三方依赖遵循各自许可条款", cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{publication_date, release_highlights};

    #[test]
    fn highlights_prefer_release_items_over_intro_and_metadata() {
        let notes = "更新说明\n\n- **音量提示音**：添加新预设\n- **全屏暂停**　细节\n* 自定义存储位置\n- 其他改动";
        assert_eq!(
            release_highlights(notes),
            ["音量提示音", "全屏暂停", "自定义存储位置"]
        );
        assert_eq!(release_highlights("修复兼容性问题"), ["修复兼容性问题"]);
        assert_eq!(
            release_highlights("· 音量提示音：新增两款预设\n· 全屏暂停：支持例外"),
            ["音量提示音", "全屏暂停"]
        );
        assert!(release_highlights("  ").is_empty());
    }

    #[test]
    fn last_check_label_skips_missing_or_future_values() {
        let now = 1_800_000_000;
        assert_eq!(super::last_checked(0, now), None);
        assert_eq!(super::last_checked(now + 1, now), None);
        assert_eq!(super::last_checked(now, now).as_deref(), Some("刚刚检查"));
        assert_eq!(
            super::last_checked(now - 60, now).as_deref(),
            Some("1 分钟前检查")
        );
        assert_eq!(
            super::last_checked(now - 3600, now).as_deref(),
            Some("1 小时前检查")
        );
        assert_eq!(
            super::last_checked(now - 86400, now).as_deref(),
            Some("1 天前检查")
        );
    }

    #[test]
    fn release_dates_hide_timestamp_and_invalid_metadata() {
        assert_eq!(
            publication_date("2026-12-01T08:28:58Z").as_deref(),
            Some("2026 年 12 月 1 日")
        );
        assert_eq!(publication_date("2026-13-02"), None);
        assert_eq!(publication_date("unknown"), None);
    }
}
