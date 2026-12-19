use super::*;
use crate::{
    diagnostics::{self, Bundle, LogOptions},
    update::{self, Check, Options, Package, install},
};

#[derive(Default)]
pub struct Maintenance {
    pub options: Options,
    pub logs: LogOptions,
    pub restart: bool,
    check: Check,
    package: Option<Package>,
    working: bool,
    advanced: bool,
    restore: bool,
    message: String,
    last_install: String,
    bundle: Option<Bundle>,
}

impl Maintenance {
    pub fn new() -> Self {
        let mut state = Self::default();
        if let Err(e) = state.load() {
            state.message = format!("维护设置读取失败 · {e:#}");
        }
        state
    }

    fn load(&mut self) -> Result<()> {
        self.logs = diagnostics::load("logging.json")?;
        self.options = diagnostics::load("updates.json")?;
        self.check = Check::load(&self.options)?;
        self.last_install = diagnostics::load("install.json")?;
        Ok(())
    }

    pub fn refresh(&mut self) -> bool {
        if self.working || !self.options.installed {
            return false;
        }
        match Check::load(&self.options) {
            Ok(check) if check.time != self.check.time => {
                self.package = None;
                self.check = check;
                true
            }
            Err(e) => {
                self.message = format!("{e:#}");
                true
            }
            _ => false,
        }
    }

    fn configure(&mut self, change: impl FnOnce(&mut Options)) -> Result<()> {
        ensure!(!self.working, "请等待更新任务完成");
        let mut next = self.options.clone();
        change(&mut next);
        next.save()?;
        self.options = next;
        self.package = None;
        self.restore = false;
        self.message.clear();
        self.check = Check::load(&self.options)?;
        Ok(())
    }

    fn logging(&mut self, change: impl FnOnce(&mut LogOptions)) -> Result<()> {
        let mut next = self.logs.clone();
        change(&mut next);
        diagnostics::store("logging.json", &next)?;
        self.logs = next;
        self.bundle = None;
        Ok(())
    }
}

impl Settings {
    pub fn log_panel(&self, cx: &Context<Self>) -> Div {
        let opt = &self.maintenance.logs;
        let mut panel = card(cx).gap_2().child(
            row()
                .flex_wrap()
                .child(heading("日志诊断"))
                .child(div().flex_1())
                .child(button(
                    cx,
                    "logging",
                    if opt.enabled {
                        "停止记录"
                    } else {
                        "启用记录"
                    },
                    |s| {
                        s.maintenance.logging(|o| {
                            o.enabled = !o.enabled;
                            o.until = 0;
                        })
                    },
                ))
                .child(button(cx, "logs-open", "打开日志目录", |_| {
                    crate::actions::launcher::shell(
                        &diagnostics::directory()?.to_string_lossy(),
                        "",
                        "",
                        false,
                    )
                }))
                .child(button(cx, "logs-clear", "清理旧日志", |s| {
                    diagnostics::clear_old()?;
                    s.maintenance.bundle = None;
                    s.toast("已清理轮转日志");
                    Ok(())
                })),
        );
        if opt.enabled {
            let mut modes = segment_group(cx);
            for (minutes, label) in [(0, "常规"), (15, "诊断 15 分钟"), (60, "诊断 1 小时")]
            {
                modes = modes.child(segment(
                    cx,
                    format!("logging-{minutes}"),
                    label,
                    minutes == 0 && opt.until <= diagnostics::now(),
                    move |s| {
                        s.maintenance
                            .logging(|o| o.until = diagnostics::now() + minutes * 60)
                    },
                ));
            }
            let left = opt.until.saturating_sub(diagnostics::now()).div_ceil(60);
            panel = panel.child(row().flex_wrap().child(modes).when(left > 0, |r| {
                r.child(note(format!("诊断将在 {left} 分钟内关闭"), cx))
            }));
        }
        if let Some(bundle) = &self.maintenance.bundle {
            panel = panel
                .child(note(bundle.manifest.clone(), cx))
                .child(
                    div()
                        .id("bundle-preview")
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .child(note(bundle.preview.clone(), cx)),
                )
                .child(
                    row()
                        .child(
                            button(cx, "bundle-save", "确认导出到日志目录", |s| {
                                let Some(bundle) = s.maintenance.bundle.as_ref() else {
                                    bail!("请重新预览")
                                };
                                let file = bundle.export()?;
                                s.maintenance.bundle = None;
                                s.toast(format!("已导出至 {}", file.display()));
                                Ok(())
                            })
                            .primary(),
                        )
                        .child(button(cx, "bundle-cancel", "取消", |s| {
                            s.maintenance.bundle = None;
                            Ok(())
                        })),
                );
        } else {
            panel = panel.child(
                row()
                    .flex_wrap()
                    .child(button(cx, "bundle-review", "导出诊断包…", |s| {
                        let m = &mut s.maintenance;
                        let status = if !m.options.installed {
                            "uninstalled"
                        } else if m.options.offline {
                            "offline"
                        } else if m.working {
                            "checking_or_downloading"
                        } else if m.package.is_some() {
                            "verified"
                        } else if m.check.error.is_some() {
                            "failed"
                        } else if let Some(r) = &m.check.release {
                            if r.newer()? { "available" } else { "current" }
                        } else {
                            "unchecked"
                        };
                        m.bundle = Some(Bundle::review(&s.saved, status)?);
                        Ok(())
                    }))
                    .child(note("仅在本机保存，导出前可核对清单和日志样本", cx)),
            );
        }
        panel
    }

    pub fn maintenance_modules(&self, cx: &Context<Self>) -> Div {
        let mut panel = card(cx).child(heading("本机维护工具"));
        for (update, label, on) in [
            (true, "自动更新", self.maintenance.options.installed),
            (false, "日志诊断", self.maintenance.logs.installed),
        ] {
            panel = panel.child(row().justify_between().child(label).child(button(
                cx,
                format!("maintenance-{update}"),
                if on { "卸载" } else { "安装" },
                move |s| {
                    if update {
                        s.maintenance.configure(|opt| {
                            opt.installed = !on;
                            opt.hours = 0;
                            opt.offline = true;
                        })
                    } else {
                        s.maintenance.logging(|opt| {
                            opt.installed = !on;
                            opt.enabled = false;
                            opt.until = 0;
                        })
                    }
                },
            )));
        }
        panel
    }

    fn update_task(&self, download: bool, cx: &Context<Self>) -> Button {
        Button::new(if download { "download" } else { "check" })
            .compact()
            .label(if download {
                "下载并校验"
            } else {
                "检查更新"
            })
            .on_click(cx.listener(move |s, _, _, cx| {
                let state = &mut s.maintenance;
                if state.working || state.options.offline {
                    return;
                }
                let options = state.options.clone();
                let release = state.check.release.clone();
                state.working = true;
                state.package = None;
                state.message = if download {
                    "正在下载并校验…"
                } else {
                    "正在检查版本…"
                }
                .into();
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_spawn(async move {
                            if download {
                                let release =
                                    release.ok_or_else(|| anyhow::anyhow!("请先检查更新"))?;
                                update::download(&options, &release).map(|p| (None, Some(p)))
                            } else {
                                update::check(&options).map(|c| (Some(c), None))
                            }
                        })
                        .await;
                    let _ = this.update(cx, |s, cx| {
                        let state = &mut s.maintenance;
                        state.working = false;
                        state.message.clear();
                        match result {
                            Ok((check, package)) => {
                                if let Some(check) = check {
                                    state.check = check;
                                }
                                state.package = package;
                            }
                            Err(e) => {
                                diagnostics::record(diagnostics::Event::UpdateFailed);
                                state.message = format!("{e:#}");
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }))
    }

    fn confirm_update(&mut self, restore: bool) -> Result<()> {
        ensure!(!self.dirty() && !self.preview, "请先保存或撤销草稿");
        let state = &mut self.maintenance;
        ensure!(!state.working, "请等待后台任务完成");
        let package = if restore {
            None
        } else {
            Some(
                state
                    .package
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("请重新下载"))?,
            )
        };
        install::prepare(&self.path, self.status.online, package)?;
        state.restart = true;
        self.busy = true;
        Ok(())
    }

    pub fn update_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let state = &self.maintenance;
        let opt = &state.options;
        let mut bar = row()
            .flex_wrap()
            .child(heading(format!(
                "软件更新 · v{}",
                env!("CARGO_PKG_VERSION")
            )))
            .child(div().flex_1());
        if !state.working && !opt.offline {
            bar = bar.child(self.update_task(false, cx));
        }
        bar = bar.child(button(
            cx,
            "update-options",
            if state.advanced {
                "收起选项"
            } else {
                "更新选项"
            },
            |s| {
                s.maintenance.advanced = !s.maintenance.advanced;
                Ok(())
            },
        ));
        let mut panel = card(cx).gap_2().child(bar);
        if opt.offline {
            panel = panel.child(note("离线模式，所有更新检查已暂停", cx));
        }
        for text in [&state.last_install, &state.message] {
            if !text.is_empty() {
                panel = panel.child(note(text.clone(), cx));
            }
        }
        if let Some(error) = &state.check.error {
            panel = panel.child(note(error.clone(), cx).text_color(cx.theme().danger));
        }
        if let Some(release) = &state.check.release {
            match release.newer() {
                Ok(newer) => {
                    let label = if newer {
                        "发现新版本"
                    } else {
                        "已是最新版本"
                    };
                    panel = panel.child(format!(
                        "{label} · {} · {}",
                        release.tag_name,
                        release.published_at.as_deref().unwrap_or("日期未知")
                    ));
                    if let Some(notes) = &release.body {
                        panel = panel.child(note(notes.chars().take(3000).collect::<String>(), cx));
                    }
                    if newer && !state.working && !opt.offline && state.package.is_none() {
                        panel = panel.child(row().child(self.update_task(true, cx)));
                    }
                }
                Err(e) => panel = panel.child(note(format!("版本格式错误 · {e}"), cx)),
            }
        }
        if let Some(package) = &state.package {
            panel = panel
                .child(note(
                    if package.signed {
                        "SHA-256 和 Windows 签名已验证"
                    } else {
                        "SHA-256 已验证，发布文件未签名"
                    },
                    cx,
                ))
                .child(
                    row()
                        .child(
                            button(cx, "apply-update", "确认安装并重启", |s| {
                                s.confirm_update(false)
                            })
                            .primary(),
                        )
                        .child(button(cx, "drop-package", "取消", |s| {
                            s.maintenance.package = None;
                            Ok(())
                        })),
                );
        } else if install::backup_available() {
            panel = panel.child(
                row()
                    .child(button(
                        cx,
                        "restore-update",
                        if state.restore {
                            "确认恢复并重启"
                        } else {
                            "恢复上一版本"
                        },
                        |s| {
                            if s.maintenance.restore {
                                return s.confirm_update(true);
                            }
                            s.maintenance.restore = true;
                            Ok(())
                        },
                    ))
                    .when(state.restore, |r| {
                        r.child(button(cx, "cancel-restore", "取消", |s| {
                            s.maintenance.restore = false;
                            Ok(())
                        }))
                    }),
            );
        }
        if !state.advanced {
            return panel;
        }
        let mut frequency = segment_group(cx);
        for (hours, label) in [(0, "仅手动"), (24, "每天"), (168, "每周")] {
            frequency = frequency.child(segment(
                cx,
                format!("frequency-{hours}"),
                label,
                opt.hours == hours,
                move |s| s.maintenance.configure(|o| o.hours = hours),
            ));
        }
        panel = panel.child(
            row()
                .flex_wrap()
                .child("启动时检查")
                .child(frequency)
                .child(button(
                    cx,
                    "channel",
                    if opt.beta {
                        "通道 · 含测试版"
                    } else {
                        "通道 · 稳定版"
                    },
                    |s| s.maintenance.configure(|o| o.beta = !o.beta),
                ))
                .child(button(
                    cx,
                    "offline",
                    if opt.offline {
                        "恢复联网"
                    } else {
                        "切换离线"
                    },
                    |s| s.maintenance.configure(|o| o.offline = !o.offline),
                )),
        );
        panel = panel
            .child(note(
                format!("更新线路 · {} · 官方 GitHub 自动回退", opt.source),
                cx,
            ))
            .child(note(
                format!(
                    "代理 · {}",
                    if opt.proxy.is_empty() {
                        "跟随环境"
                    } else {
                        &opt.proxy
                    }
                ),
                cx,
            ));
        let (source, url) = self.new_name("HTTPS Releases 地址，可用分号分隔线路", w, cx);
        let (proxy, address) = self.new_name("代理地址，留空跟随环境", w, cx);
        panel
            .child(
                row()
                    .child(source)
                    .child(button(cx, "set-source", "更换来源", move |s| {
                        s.maintenance.configure(|o| o.source = url.clone())
                    }))
                    .child(button(cx, "default-source", "恢复默认源", |s| {
                        s.maintenance
                            .configure(|o| o.source = update::SOURCE.into())
                    })),
            )
            .child(
                row()
                    .child(proxy)
                    .child(button(cx, "set-proxy", "应用代理", move |s| {
                        s.maintenance.configure(|o| o.proxy = address.clone())
                    })),
            )
    }
}
