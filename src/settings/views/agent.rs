use super::*;

impl Settings {
    pub fn agent_view(&self, cx: &Context<Self>) -> Div {
        let ag = self.draft.agent.clone();
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("MouseInc-X.exe"));
        let snippet = crate::mcp::mcp_config_snippet(&exe, &self.path);
        let snippet_copy = snippet.clone();

        let status_card = card(cx)
            .gap_3()
            .child(
                row()
                    .items_center()
                    .gap_2()
                    .child(heading("MCP 服务器"))
                    .child(kbd("严格后台保护", cx))
                    .child(div().flex_1())
                    .child(toggle(cx, "agent-mcp", ag.mcp_enabled, |s, on| {
                        s.draft.agent.mcp_enabled = on;
                    })),
            )
            .child(
                row()
                    .justify_between()
                    .child("后台调整窗口位置、大小、置顶与透明度")
                    .child(toggle(cx, "agent-win", ag.allow_window_control, |s, on| {
                        s.draft.agent.allow_window_control = on
                    })),
            )
            .child(
                row()
                    .justify_between()
                    .child("后台静默启动程序与命令")
                    .child(toggle(cx, "agent-launch", ag.allow_app_launch, |s, on| {
                        s.draft.agent.allow_app_launch = on;
                    })),
            );

        let setup_card = card(cx)
            .gap_2()
            .child(
                row()
                    .justify_between()
                    .child(heading("一键接入 MCP 客户端与 Agent Skill"))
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
                            .child(button(
                                cx,
                                "export-skill",
                                "导出 Agent Skill (SKILL.md)",
                                |s| {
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
                                },
                            )),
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
                    .bg(cx.theme().background)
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
        let mut tool_card = card(cx).gap_2().child(heading("MCP 工具"));
        for (name, desc) in tools {
            tool_card = tool_card.child(
                row()
                    .justify_between()
                    .gap_3()
                    .child(kbd(name, cx))
                    .child(note(desc, cx)),
            );
        }

        col()
            .gap_3()
            .child(status_card)
            .child(setup_card)
            .child(tool_card)
    }
}
