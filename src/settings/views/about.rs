use super::*;

fn restore_card(cx: &Context<Settings>, title: &'static str, id: &'static str) -> Div {
    card(cx)
        .gap_2()
        .child(row().justify_between().child(heading(title)).child(button(
            cx,
            id,
            "在管理模块中恢复",
            |s| {
                s.go(0);
                s.managing = true;
                Ok(())
            },
        )))
}

impl Settings {
    pub fn about(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let pal = BrandPalette::for_preset(self.draft.theme.preset, cx.theme().is_dark());
        let (core_dot, core_text) = if let Some(error) = &self.status.compatibility_error {
            (rgb(pal.muted), error.clone())
        } else if !self.status.online {
            (rgb(pal.muted), "常驻核心未启动".to_owned())
        } else if self.status.paused {
            (
                rgb(0xe8aa42),
                format!(
                    "常驻核心 v{} · {}",
                    self.status.version,
                    self.status.pause_label().unwrap_or("已暂停")
                ),
            )
        } else {
            (
                rgb(pal.ok),
                format!("常驻核心 v{} · 运行中", self.status.version),
            )
        };
        let product = card(cx)
            .gap_2()
            .child(
                row()
                    .gap_3()
                    .items_center()
                    .child(logo_badge(pal, 44.))
                    .child(
                        col()
                            .gap_1()
                            .child(heading("MouseInc-X").text_size(px(20.)))
                            .child(note(
                                format!("当前版本 v{} · Windows x64", env!("CARGO_PKG_VERSION")),
                                cx,
                            )),
                    ),
            )
            .child(
                row()
                    .gap_2()
                    .items_center()
                    .child(div().size(px(7.)).rounded_full().bg(core_dot))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(cx.theme().foreground)
                            .child(core_text),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(button(cx, "about-github", "GitHub", |_| {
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
                    }))
                    .child(button(cx, "about-issues", "问题反馈", |_| {
                        crate::actions::launcher::shell(
                            "https://github.com/pastchais/MouseInc-X/issues",
                            "",
                            "",
                            false,
                        )
                    })),
            );
        let updates = if self.maintenance.options.installed {
            self.update_panel(w, cx)
        } else {
            restore_card(cx, "软件更新", "update-restore")
        };
        let logs = if self.maintenance.logs.installed {
            self.log_panel(cx)
        } else {
            restore_card(cx, "日志诊断", "logs-restore")
        };
        let path = self.path.to_string_lossy().to_string();
        let environment = card(cx)
            .gap_2()
            .child(heading("环境与配置"))
            .child(
                row()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(note(path, cx).truncate()))
                    .child(button(cx, "about-open-directory", "打开目录", |s| {
                        crate::actions::launcher::shell(
                            "explorer.exe",
                            &format!("/select,\"{}\"", s.path.display()),
                            "",
                            false,
                        )
                    })),
            )
            .child(note("未指定开源许可证 · 第三方依赖遵循各自许可条款", cx));
        col()
            .gap_4()
            .child(product)
            .child(updates)
            .child(logs)
            .child(environment)
    }
}
