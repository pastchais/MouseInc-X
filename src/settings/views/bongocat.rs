use super::*;
use crate::bongocat;
use gpui_kit::component::Disableable;
use std::os::windows::ffi::OsStringExt;
use windows::{
    Win32::UI::{Controls::Dialogs::*, Input::KeyboardAndMouse::GetActiveWindow},
    core::{PWSTR, w},
};

fn bongocat_status_label(enabled: bool, snapshot: &BongoCatSnapshot) -> String {
    let status = match snapshot.status {
        BongoCatStatus::NotAdded => "集成尚未添加".into(),
        BongoCatStatus::Pending => "待接入 BongoCat".into(),
        BongoCatStatus::Bound => "已绑定 BongoCat".into(),
        BongoCatStatus::Running => "BongoCat 正在运行".into(),
        BongoCatStatus::NeedsRepair => format!(
            "需要修复 · {}",
            snapshot
                .error
                .as_deref()
                .unwrap_or("请重新检测 BongoCat 程序")
        ),
    };
    if enabled || snapshot.status == BongoCatStatus::NotAdded {
        status
    } else {
        format!("集成已停用 · {status}")
    }
}

fn bongocat_can_open(enabled: bool, path_is_valid: bool) -> bool {
    enabled && path_is_valid
}

fn choose_exe() -> Result<Option<PathBuf>> {
    let mut path = vec![0u16; 32_768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: unsafe { GetActiveWindow() },
        lpstrFilter: w!("BongoCat 主程序\0bongocat-app.exe\0\0"),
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

impl Settings {
    fn bind_bongocat(&mut self, path: PathBuf) -> Result<()> {
        self.draft.set_installed(ModuleId::BongoCat, true)?;
        self.draft.bongocat = Some(path);
        self.refresh_bongocat_status();
        self.toast("已绑定本机 BongoCat");
        Ok(())
    }

    pub fn bongocat_view(&self, cx: &Context<Self>) -> Div {
        let enabled = self.draft.modules[&ModuleId::BongoCat];
        let path = self.bongocat.path.as_deref();
        let running = self.bongocat.status == BongoCatStatus::Running;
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
            let display = path.to_string_lossy();
            connection = connection.child(
                note(display.trim_start_matches(r"\\?\").to_owned(), cx)
                    .min_w_0()
                    .truncate(),
            );
        }

        connection = connection.child(
            row()
                .flex_wrap()
                .when(bongocat_can_open(enabled, path.is_some()), |d| {
                    d.child(button(
                        cx,
                        "bongocat-open",
                        if running {
                            "打开 BongoCat 设置"
                        } else {
                            "启动 BongoCat"
                        },
                        |s| {
                            bongocat::open(&s.draft)?;
                            s.refresh_bongocat_status();
                            Ok(())
                        },
                    ))
                })
                .child(button(cx, "bongocat-refresh", "刷新状态", |s| {
                    s.refresh_bongocat_status();
                    Ok(())
                }))
                .child(button(cx, "bongocat-detect", "重新检测", |s| {
                    s.bind_bongocat(bongocat::detect()?)
                }))
                .child(button(
                    cx,
                    "bongocat-bind",
                    "选择已安装程序…",
                    |s| {
                        if let Some(path) = choose_exe()? {
                            s.bind_bongocat(bongocat::bind(&path)?)?;
                        }
                        Ok(())
                    },
                ))
                .child(
                    Button::new("bongocat-download")
                        .compact()
                        .label(if self.bongocat_download.is_some() {
                            "下载中…"
                        } else {
                            "下载并安装"
                        })
                        .disabled(self.bongocat_download.is_some() || self.busy)
                        .on_click(cx.listener(|s, _, _, cx| {
                            if s.busy || s.bongocat_download.is_some() {
                                return;
                            }
                            s.error.clear();
                            let handle = bongocat::ProgressHandle::new();
                            let progress = handle.snapshot();
                            let worker = handle.clone();
                            s.bongocat_download = Some(BongoCatDownload { handle, progress });
                            let proxy = s.maintenance.options.proxy.clone();
                            cx.notify();
                            cx.spawn(async move |this, cx| {
                                let result = cx
                                    .background_spawn(async move {
                                        bongocat::download_and_install(&worker, &proxy)
                                    })
                                    .await;
                                let _ = this.update(cx, |s, cx| {
                                    s.bongocat_download = None;
                                    match result {
                                        Ok(path) => {
                                            let before = s.draft.clone();
                                            match s.bind_bongocat(path) {
                                                Ok(()) => {
                                                    if before != s.draft {
                                                        s.changed();
                                                    }
                                                    s.toast("已安装并接入 BongoCat");
                                                }
                                                Err(e) => s.error = format!("{e:#}"),
                                            }
                                        }
                                        Err(e) => s.error = format!("{e:#}"),
                                    }
                                    cx.notify();
                                });
                            })
                            .detach();
                        })),
                ),
        );
        if let Some(download) = &self.bongocat_download {
            let progress = download.progress;
            let label = match progress.stage {
                bongocat::Stage::Fetching => "正在获取…".to_owned(),
                bongocat::Stage::Downloading => {
                    format!("正在下载 {}%", (progress.fraction() * 100.0).round() as u32)
                }
                bongocat::Stage::Installing => "正在安装…".to_owned(),
            };
            let mut track = div()
                .h(px(4.))
                .w(px(240.))
                .rounded(px(2.))
                .bg(cx.theme().border);
            let fraction = progress.fraction();
            if fraction > 0.0 {
                track = track.child(
                    div()
                        .h(px(4.))
                        .w(px((240.0 * fraction).max(2.0)))
                        .rounded(px(2.))
                        .bg(cx.theme().accent),
                );
            }
            connection = connection.child(row().gap_2().child(note(label, cx)).child(track));
        }

        connection
    }
}

#[cfg(test)]
mod tests {
    use super::{BongoCatSnapshot, BongoCatStatus, bongocat_can_open, bongocat_status_label};
    use std::path::PathBuf;

    #[::core::prelude::v1::test]
    fn disabled_binding_remains_visible_but_cannot_be_opened() {
        let snapshot = BongoCatSnapshot {
            status: BongoCatStatus::Running,
            path: Some(PathBuf::from(r"C:\BongoCat\bongocat-app.exe")),
            error: None,
        };
        assert_eq!(
            bongocat_status_label(false, &snapshot),
            "集成已停用 · BongoCat 正在运行"
        );
        assert!(!bongocat_can_open(false, true));
        assert!(!bongocat_can_open(true, false));
        assert!(bongocat_can_open(true, true));
    }
}
