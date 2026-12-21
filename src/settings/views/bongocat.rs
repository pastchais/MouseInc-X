use super::*;
use crate::bongocat;
use gpui_kit::component::Disableable;
use std::os::windows::ffi::OsStringExt;
use windows::{
    Win32::UI::{Controls::Dialogs::*, Input::KeyboardAndMouse::GetActiveWindow},
    core::{PCWSTR, PWSTR, w},
};

fn bongocat_status_label(enabled: bool, snapshot: &BongoCatSnapshot) -> String {
    let status = match snapshot.status {
        BongoCatStatus::NotAdded => "未安装".into(),
        BongoCatStatus::Pending => "待绑定".into(),
        BongoCatStatus::Bound => "已绑定".into(),
        BongoCatStatus::Running => "运行中".into(),
        BongoCatStatus::NeedsRepair => "需要修复".into(),
    };
    if enabled || snapshot.status == BongoCatStatus::NotAdded {
        status
    } else {
        format!("已停用 · {status}")
    }
}

fn bongocat_can_open(enabled: bool, path_is_valid: bool) -> bool {
    enabled && path_is_valid
}

fn bongocat_progress_label(progress: &bongocat::Progress) -> String {
    match progress.stage {
        bongocat::Stage::Fetching => match progress.route_label.as_str() {
            "" => "获取版本…".to_owned(),
            route => format!("获取版本 · {route}"),
        },
        bongocat::Stage::Downloading => {
            let percent = (progress.fraction() * 100.0).round() as u32;
            let route = if progress.route_label.is_empty() {
                String::new()
            } else {
                format!(" · {}", progress.route_label)
            };
            if progress.total > 0 {
                format!(
                    "下载中 {percent}% · {} / {} · {}{route}",
                    bongocat::format_size(progress.received),
                    bongocat::format_size(progress.total),
                    bongocat::format_speed(progress.speed_bps)
                )
            } else {
                format!(
                    "下载中 {} · {}{route}",
                    bongocat::format_size(progress.received),
                    bongocat::format_speed(progress.speed_bps)
                )
            }
        }
        bongocat::Stage::Verifying => "校验安装包…".to_owned(),
        bongocat::Stage::Installing => "安装中…".to_owned(),
        bongocat::Stage::Detecting => "检测与绑定…".to_owned(),
    }
}

pub(super) fn choose_file(filter: PCWSTR) -> Result<Option<PathBuf>> {
    let mut path = vec![0u16; 32_768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: unsafe { GetActiveWindow() },
        lpstrFilter: filter,
        lpstrFile: PWSTR(path.as_mut_ptr()),
        nMaxFile: path.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_DONTADDTORECENT | OFN_EXPLORER,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
        let end = path
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(path.len());
        return Ok(Some(PathBuf::from(std::ffi::OsString::from_wide(
            &path[..end],
        ))));
    }
    let error = unsafe { CommDlgExtendedError() };
    ensure!(error.0 == 0, "打开文件选择框失败，错误码 {}", error.0);
    Ok(None)
}

fn choose_exe() -> Result<Option<PathBuf>> {
    choose_file(w!("BongoCat 主程序\0bongocat-app.exe\0\0"))
}

fn choose_installer() -> Result<Option<PathBuf>> {
    choose_file(w!("BongoCat 安装包\0*.exe\0\0"))
}

impl Settings {
    fn bind_bongocat(&mut self, path: PathBuf, enable: bool) -> Result<()> {
        self.draft.set_installed(ModuleId::BongoCat, true)?;
        if enable {
            self.draft.set_enabled(ModuleId::BongoCat, true)?;
        }
        self.draft.bongocat = Some(path);
        self.refresh_bongocat_status();
        Ok(())
    }

    fn bongocat_busy(&self) -> bool {
        self.busy || self.bongocat_busy || self.bongocat_download.is_some()
    }

    fn finish_bongocat_install(&mut self, path: PathBuf) {
        let before = self.draft.clone();
        match self.bind_bongocat(path, true) {
            Ok(()) => {
                self.bongocat_failure = None;
                self.bongocat_details = false;
                if before != self.draft {
                    self.changed();
                }
                self.toast("已安装并接入 BongoCat");
            }
            Err(error) => {
                let wrapped = anyhow::anyhow!("{error:#}");
                self.bongocat_failure = Some(bongocat::failure_from(&wrapped));
            }
        }
    }

    fn begin_bongocat_install(&mut self, cx: &mut Context<Self>, local: Option<PathBuf>) {
        if self.bongocat_busy() {
            return;
        }
        self.error.clear();
        self.bongocat_failure = None;
        self.bongocat_details = false;
        self.bongocat_confirm_uninstall = false;
        let handle = bongocat::ProgressHandle::new();
        let progress = handle.snapshot();
        let worker = handle.clone();
        self.bongocat_download = Some(BongoCatDownload { handle, progress });
        let options = self.maintenance.options.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    match local {
                        Some(path) => bongocat::install_local(&options, &path, &worker),
                        None => bongocat::download_and_install(&options, &worker),
                    }
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.bongocat_download = None;
                match result {
                    Ok(path) => s.finish_bongocat_install(path),
                    Err(error) => {
                        let failure = bongocat::failure_from(&error);
                        if failure.code != "cancelled" {
                            s.bongocat_failure = Some(failure);
                            s.bongocat_details = false;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_bongocat_uninstall(&mut self, cx: &mut Context<Self>) {
        if self.bongocat_busy() {
            return;
        }
        self.error.clear();
        self.bongocat_failure = None;
        self.bongocat_details = false;
        self.bongocat_confirm_uninstall = false;
        self.bongocat_busy = true;
        let cfg = self.draft.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { bongocat::uninstall(&cfg) })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.bongocat_busy = false;
                match result {
                    Ok(()) => {
                        let before = s.draft.clone();
                        if let Err(error) = s.draft.set_installed(ModuleId::BongoCat, false) {
                            s.error = format!("{error:#}");
                        }
                        if before != s.draft {
                            s.changed();
                        }
                        s.refresh_bongocat_status();
                        s.toast("已卸载 BongoCat");
                    }
                    Err(error) => {
                        let failure = bongocat::failure_from(&error);
                        s.bongocat_failure = Some(failure);
                        s.bongocat_details = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_local_bongocat_install(&mut self, cx: &mut Context<Self>) {
        match choose_installer() {
            Ok(Some(path)) => self.begin_bongocat_install(cx, Some(path)),
            Ok(None) => {}
            Err(error) => {
                self.error = format!("{error:#}");
                cx.notify();
            }
        }
    }

    fn bongocat_failure_card(&self, cx: &Context<Self>) -> Div {
        let Some(failure) = &self.bongocat_failure else {
            return div();
        };
        let danger = cx.theme().danger;
        let busy = self.bongocat_busy();
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(danger.opacity(0.4))
            .bg(danger.opacity(0.08))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(14.))
                    .text_color(danger)
                    .child(failure.title()),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(cx.theme().foreground)
                    .child(failure.message.clone()),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(
                        Button::new("bongocat-failure-retry")
                            .compact()
                            .label("重新下载")
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.begin_bongocat_install(cx, None);
                            })),
                    )
                    .child(
                        Button::new("bongocat-failure-local")
                            .compact()
                            .label("本地安装")
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.begin_local_bongocat_install(cx);
                            })),
                    )
                    .child(button(
                        cx,
                        "bongocat-failure-toggle",
                        {
                            if self.bongocat_details {
                                "收起详情"
                            } else {
                                "查看详情"
                            }
                        },
                        |s| {
                            s.bongocat_details = !s.bongocat_details;
                            Ok(())
                        },
                    )),
            );
        if self.bongocat_details {
            let mut lines = vec![
                format!("阶段：{}", failure.stage.label()),
                format!("错误码：{}", failure.code),
            ];
            if let Some(target) = &failure.target {
                lines.push(format!("目标：{}", target.display()));
            }
            if !failure.log.is_empty() {
                lines.push("日志：".to_owned());
                lines.extend(failure.log.lines().map(str::to_owned));
            }
            let mut details = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(px(6.))
                .bg(cx.theme().background)
                .border_1()
                .border_color(cx.theme().border)
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(12.))
                .text_color(cx.theme().muted_foreground);
            for line in lines {
                details = details.child(line);
            }
            body = body.child(details);
        }
        body
    }

    pub fn bongocat_view(&self, cx: &Context<Self>) -> Div {
        let enabled = self.draft.modules[&ModuleId::BongoCat];
        let path = self.bongocat.path.as_deref();
        let running = self.bongocat.status == BongoCatStatus::Running;
        let installed = self.bongocat.status != BongoCatStatus::NotAdded || path.is_some();
        let busy = self.bongocat_busy();
        let status = bongocat_status_label(enabled, &self.bongocat);

        let mut connection = card(cx)
            .child(
                row()
                    .justify_between()
                    .child(heading("BongoCat 官方桌面版"))
                    .child(module_switch(cx, ModuleId::BongoCat, enabled)),
            )
            .child(note(status, cx));
        if let Some(path) = path {
            connection = connection.child(
                note(
                    path.to_string_lossy()
                        .trim_start_matches(r"\\?\")
                        .to_owned(),
                    cx,
                )
                .min_w_0()
                .truncate(),
            );
        }

        connection = connection.child(
            row()
                .flex_wrap()
                .when(bongocat_can_open(enabled, path.is_some()), |d| {
                    d.child(
                        Button::new("bongocat-open")
                            .compact()
                            .label(if running {
                                "打开 BongoCat 设置"
                            } else {
                                "启动 BongoCat"
                            })
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, _, cx| {
                                if s.bongocat_busy() {
                                    return;
                                }
                                s.error.clear();
                                if let Err(error) = bongocat::open(&s.draft) {
                                    s.error = format!("{error:#}");
                                } else {
                                    s.refresh_bongocat_status();
                                }
                                cx.notify();
                            })),
                    )
                    .when(running, |d| {
                        d.child(button(cx, "bongocat-close", "关闭 BongoCat", |s| {
                            let closed = bongocat::close(&s.draft)?;
                            s.refresh_bongocat_status();
                            if closed {
                                s.toast("已关闭 BongoCat");
                            }
                            Ok(())
                        }))
                    })
                })
                .child(button(cx, "bongocat-refresh", "刷新状态", |s| {
                    s.refresh_bongocat_status();
                    Ok(())
                }))
                .child(button(cx, "bongocat-detect", "重新检测", |s| {
                    let path = bongocat::detect()?;
                    s.bind_bongocat(path, true)?;
                    s.bongocat_failure = None;
                    s.bongocat_details = false;
                    s.toast("已连接本机 BongoCat");
                    Ok(())
                }))
                .child(button(
                    cx,
                    "bongocat-bind",
                    "选择已安装程序…",
                    |s| {
                        if let Some(path) = choose_exe()? {
                            s.bind_bongocat(bongocat::bind(&path)?, true)?;
                            s.bongocat_failure = None;
                            s.bongocat_details = false;
                            s.toast("已绑定本机 BongoCat");
                        }
                        Ok(())
                    },
                ))
                .child(
                    Button::new("bongocat-download")
                        .compact()
                        .label(if self.bongocat_download.is_some() {
                            "安装中…"
                        } else if installed {
                            "修复安装"
                        } else {
                            "下载并安装"
                        })
                        .disabled(busy)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.begin_bongocat_install(cx, None);
                        })),
                )
                .child(
                    Button::new("bongocat-local")
                        .compact()
                        .label("本地安装…")
                        .disabled(busy)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.begin_local_bongocat_install(cx);
                        })),
                )
                .when(installed, |d| {
                    d.child(button(cx, "bongocat-open-dir", "打开安装目录", |s| {
                        bongocat::open_install_dir(&s.draft)
                    }))
                    .when(!self.bongocat_confirm_uninstall, |d| {
                        d.child(danger_btn(cx, "bongocat-uninstall", "卸载", |s| {
                            s.bongocat_confirm_uninstall = true;
                            Ok(())
                        }))
                    })
                }),
        );

        if self.bongocat_confirm_uninstall {
            connection = connection.child(
                row()
                    .flex_wrap()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(cx.theme().foreground)
                            .child("卸载 BongoCat 及其本机安装？"),
                    )
                    .child(
                        Button::new("bongocat-uninstall-confirm")
                            .compact()
                            .label("确认卸载")
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.begin_bongocat_uninstall(cx);
                            })),
                    )
                    .child(button(cx, "bongocat-uninstall-cancel", "取消", |s| {
                        s.bongocat_confirm_uninstall = false;
                        Ok(())
                    })),
            );
        }

        if let Some(download) = &self.bongocat_download {
            let progress = &download.progress;
            let label = bongocat_progress_label(progress);
            let mut track = div()
                .h(px(6.))
                .w(px(280.))
                .rounded(px(3.))
                .bg(cx.theme().border);
            let fraction = progress.fraction();
            if fraction > 0.0 {
                track = track.child(
                    div()
                        .h(px(6.))
                        .w(px((280.0 * fraction).max(2.0)))
                        .rounded(px(3.))
                        .bg(cx.theme().primary),
                );
            }
            connection = connection.child(
                row().flex_wrap().child(note(label, cx)).child(track).child(
                    Button::new("bongocat-cancel")
                        .compact()
                        .label("取消")
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(download) = &s.bongocat_download {
                                download.handle.cancel();
                            }
                            cx.notify();
                        })),
                ),
            );
        } else if self.bongocat_busy {
            connection = connection.child(note("正在卸载…", cx));
        }

        if self.bongocat_failure.is_some() {
            connection = connection.child(self.bongocat_failure_card(cx));
        }
        connection
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BongoCatSnapshot, BongoCatStatus, bongocat_can_open, bongocat_progress_label,
        bongocat_status_label,
    };
    use crate::bongocat::{Progress, Stage};
    use std::path::PathBuf;

    #[::core::prelude::v1::test]
    fn disabled_binding_remains_visible_but_cannot_be_opened() {
        let snapshot = BongoCatSnapshot {
            status: BongoCatStatus::Running,
            path: Some(PathBuf::from(r"C:\BongoCat\bongocat-app.exe")),
            error: None,
        };
        assert_eq!(bongocat_status_label(false, &snapshot), "已停用 · 运行中");
        assert!(!bongocat_can_open(false, true));
        assert!(!bongocat_can_open(true, false));
        assert!(bongocat_can_open(true, true));
    }

    #[::core::prelude::v1::test]
    fn status_and_progress_labels_show_real_state() {
        let mut snapshot = BongoCatSnapshot::default();
        assert_eq!(bongocat_status_label(true, &snapshot), "未安装");
        snapshot.status = BongoCatStatus::Bound;
        assert_eq!(bongocat_status_label(true, &snapshot), "已绑定");
        snapshot.status = BongoCatStatus::NeedsRepair;
        snapshot.error = Some("旧错误".into());
        assert_eq!(bongocat_status_label(true, &snapshot), "需要修复");
        let downloading = Progress {
            stage: Stage::Downloading,
            received: 5 * 1024 * 1024,
            total: 10 * 1024 * 1024,
            speed_bps: 2 * 1024 * 1024,
            route_label: "GH-Proxy 主线".into(),
        };
        let label = bongocat_progress_label(&downloading);
        assert!(label.contains("50%"), "{label}");
        assert!(label.contains("5.0 MB / 10.0 MB"), "{label}");
        assert!(label.contains("2.0 MB/s"), "{label}");
        assert!(label.contains("GH-Proxy 主线"), "{label}");
        let verifying = Progress {
            stage: Stage::Verifying,
            ..Progress::default()
        };
        assert_eq!(bongocat_progress_label(&verifying), "校验安装包…");
    }
}
