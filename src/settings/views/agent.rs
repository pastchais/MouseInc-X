use super::*;

impl Settings {
    pub fn agent_view(&self, cx: &Context<Self>) -> Div {
        let ag = self.draft.agent.clone();
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("MouseInc-X.exe"));
        let snippet = crate::mcp::mcp_config_snippet(&exe, &self.path);
        let snippet_copy = snippet.clone();

        let status_card = settings_group(cx)
            .child(settings_row(cx).child("MCP 服务器").child(toggle(
                cx,
                "agent-mcp",
                "MCP 服务器",
                ag.mcp_enabled,
                |s, on| {
                    s.draft.agent.mcp_enabled = on;
                },
            )))
            .child(
                settings_row(cx)
                    .border_t_1()
                    .child("后台调整窗口位置、大小、置顶与透明度")
                    .child(toggle(
                        cx,
                        "agent-win",
                        "允许窗口控制",
                        ag.allow_window_control,
                        |s, on| s.draft.agent.allow_window_control = on,
                    )),
            )
            .child(
                settings_row(cx)
                    .border_t_1()
                    .child("后台静默启动程序与命令")
                    .child(toggle(
                        cx,
                        "agent-launch",
                        "允许启动应用",
                        ag.allow_app_launch,
                        |s, on| {
                            s.draft.agent.allow_app_launch = on;
                        },
                    )),
            );

        let setup_card = col()
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .child(heading("客户端接入"))
                    .child(
                        row()
                            .child(
                                Button::new("copy-mcp-json")
                                    .compact()
                                    .primary()
                                    .label("复制 MCP JSON")
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            snippet_copy.clone(),
                                        ));
                                        s.toast("已复制 MCP 配置 JSON 到剪贴板");
                                        cx.notify();
                                    })),
                            )
                            .child(button(cx, "export-skill", "导出 Agent Skill", |s| {
                                let out = crate::mcp::export_skill_file(&s.path)?;
                                s.toast(format!("已导出 Agent Skill · {}", out.display()));
                                let arg = format!("/select,\"{}\"", out.display());
                                let _ = crate::actions::launcher::shell(
                                    "explorer.exe",
                                    &arg,
                                    "",
                                    false,
                                );
                                Ok(())
                            })),
                    ),
            )
            .child(
                div()
                    .id("agent-mcp-json")
                    .max_h(px(96.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().sidebar)
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(12.))
                    .child(snippet),
            );

        let tools = [
            ("mouseinc_get_status / set_module", "模块状态与开关"),
            (
                "mouseinc_set_theme / set_pointer_sensitivity",
                "主题与灵敏度",
            ),
            (
                "mouseinc_list_radial / upsert_radial_slot",
                "4/6/8 格圆盘编辑",
            ),
            (
                "mouseinc_list_gestures / upsert_gesture_rule",
                "手势规则查询与编辑",
            ),
            ("mouseinc_delete_gesture_rule", "删除手势规则"),
            ("mouseinc_export_gesture_gif", "手势轨迹导出 GIF"),
            ("mouseinc_get_clipboard_history / clear", "剪贴板历史读写"),
            (
                "mouseinc_list_windows / window_control_background",
                "后台窗口枚举与控制",
            ),
            ("mouseinc_launch_background", "后台启动程序"),
        ];
        let mut tool_card = settings_group(cx);
        for (index, (name, desc)) in tools.into_iter().enumerate() {
            tool_card = tool_card.child(
                settings_row(cx)
                    .when(index > 0, |line| line.border_t_1())
                    .child(desc)
                    .child(note(name, cx).font_family(cx.theme().mono_font_family.clone())),
            );
        }

        col()
            .gap(px(24.))
            .child(status_card)
            .child(setup_card)
            .child(section("MCP 工具", tool_card))
    }
}
