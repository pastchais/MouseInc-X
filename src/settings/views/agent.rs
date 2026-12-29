use super::*;

impl Settings {
    fn client_json(&self) -> Result<String> {
        Ok(crate::mcp::mcp_config_snippet(
            &std::env::current_exe()?,
            &self.path,
        ))
    }

    pub fn agent_view(&self, cx: &Context<Self>) -> Div {
        let ag = &self.draft.agent;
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

        let setup_card = settings_group(cx)
            .child(
                settings_row(cx)
                    .flex_wrap()
                    .child(disclosure(
                        cx,
                        "agent-mcp-json",
                        "客户端配置",
                        self.controls.agent_json_open,
                        |settings| {
                            settings.controls.agent_json_open = !settings.controls.agent_json_open;
                            Ok(())
                        },
                    ))
                    .child(
                        row()
                            .child(
                                Button::new("copy-mcp-json")
                                    .compact()
                                    .primary()
                                    .label("复制 MCP JSON")
                                    .on_click(cx.listener(|settings, _, _, cx| {
                                        match settings.client_json() {
                                            Ok(json) => {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    json,
                                                ));
                                                settings.toast("已复制 MCP JSON");
                                            }
                                            Err(error) => {
                                                settings.error =
                                                    format!("读取程序路径失败 · {error}")
                                            }
                                        }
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
            .when(self.controls.agent_json_open, |group| {
                let code = div()
                    .min_w_0()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().sidebar)
                    .p_4()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(12.));
                group.child(match self.client_json() {
                    Ok(json) => code.child(json),
                    Err(error) => code
                        .text_color(cx.theme().danger)
                        .child(format!("读取程序路径失败 · {error}")),
                })
            })
            .child(settings_row(cx).border_t_1().child(disclosure(
                cx,
                "agent-tools",
                "MCP 工具",
                self.controls.agent_tools_open,
                |settings| {
                    settings.controls.agent_tools_open = !settings.controls.agent_tools_open;
                    Ok(())
                },
            )));
        let body = col().gap_5().child(status_card);
        if !self.controls.agent_tools_open {
            return body.child(setup_card);
        }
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
            ("mouseinc_list_hotkeys", "全局热键查询"),
            ("mouseinc_get_clipboard_history / clear", "剪贴板历史读写"),
            (
                "mouseinc_list_windows / window_control_background",
                "后台窗口枚举与控制",
            ),
            ("mouseinc_launch_background", "后台启动程序"),
        ];
        let mut tool_card = setup_card;
        for (name, desc) in tools {
            tool_card = tool_card.child(
                settings_row(cx)
                    .border_t_1()
                    .flex_wrap()
                    .child(desc)
                    .child(note(name, cx).font_family(cx.theme().mono_font_family.clone())),
            );
        }

        body.child(tool_card)
    }
}
