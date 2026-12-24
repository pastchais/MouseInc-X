use super::*;
use crate::config::{Action, VolumeOp, WindowOp};

#[derive(Clone, Copy)]
enum CommonTemplate {
    CenterTopMost,
    Mute,
    Screenshot,
    Terminal,
}

impl CommonTemplate {
    const ALL: [Self; 4] = [
        Self::CenterTopMost,
        Self::Mute,
        Self::Screenshot,
        Self::Terminal,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::CenterTopMost => "窗口居中并置顶",
            Self::Mute => "静音切换",
            Self::Screenshot => "系统截图",
            Self::Terminal => "打开终端",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::CenterTopMost => "center-topmost",
            Self::Mute => "toggle-mute",
            Self::Screenshot => "screenshot",
            Self::Terminal => "terminal",
        }
    }

    fn action(self) -> Action {
        match self {
            Self::CenterTopMost => Action::Sequence {
                steps: vec![
                    Action::WindowOp {
                        op: WindowOp::Center,
                    },
                    Action::WindowOp {
                        op: WindowOp::ToggleTopMost,
                    },
                ],
            },
            Self::Mute => Action::SystemVolume {
                op: VolumeOp::ToggleMute,
            },
            Self::Screenshot => Action::SendKeys {
                keys: "Win+Shift+S".into(),
            },
            Self::Terminal => Action::LaunchOrSwitch {
                path: "wt.exe".into(),
                args: String::new(),
                working_dir: String::new(),
                admin: false,
                switch_if_running: true,
                toggle_minimize: true,
                process_name: Some("WindowsTerminal.exe".into()),
            },
        }
    }
}

impl Settings {
    pub fn select_extension(&mut self, index: usize) {
        self.extension_tab = 2;
        self.extension = index;
        self.enhance_action = 0;
        self.clear_controls();
    }

    pub fn extensions(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut tabs = row().gap_5().border_b_1().border_color(cx.theme().border);
        for (tab, label) in ["已安装", "可用扩展", "自定义扩展"].into_iter().enumerate()
        {
            let selected = tab == self.extension_tab;
            let primary = cx.theme().primary;
            tabs = tabs.child(
                div()
                    .id(("extension-tab", tab))
                    .pb_3()
                    .border_b_2()
                    .border_color(Hsla::transparent_black())
                    .text_color(cx.theme().muted_foreground)
                    .when(selected, |item| {
                        item.border_color(primary)
                            .text_color(primary)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .hover(move |style| style.text_color(primary))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |settings, _, _, cx| {
                        if settings.extension_tab != tab {
                            settings.extension_tab = tab;
                            settings.removing = None;
                            settings.clear_controls();
                            cx.notify();
                        }
                    })),
            );
        }
        let body = col().gap_4().child(tabs);
        if self.extension_tab == 2 {
            return body.child(self.custom_extensions(win, cx));
        }
        let installed = self.extension_tab == 0;
        let modules: Vec<_> = search::EXTENSION_NAV
            .into_iter()
            .filter(|&id| self.draft.installed(id) == installed)
            .collect();
        if modules.is_empty() {
            let message = if installed {
                "暂无已安装的扩展"
            } else {
                "所有扩展均已安装"
            };
            return body.child(note(message, cx));
        }
        body.child(self.module_list(&modules, cx))
    }

    fn custom_extensions(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let (name_field, name) = self.new_name("扩展名称", win, cx);
        let mut body = col().gap_4().child(
            row().child(name_field).child(
                button(cx, "add-extension", "添加扩展", move |s| {
                    ensure!(!name.is_empty(), "先填写扩展名称");
                    ensure!(
                        s.draft.extensions.len() < config::MAX_EXTENSIONS,
                        "扩展数量已达上限"
                    );
                    let normalized = name.to_lowercase();
                    ensure!(
                        !s.draft
                            .extensions
                            .iter()
                            .any(|ext| ext.name.trim().to_lowercase() == normalized),
                        "扩展名称重复"
                    );
                    let index = s.draft.extensions.len();
                    s.draft.extensions.push(config::Extension {
                        name: name.clone(),
                        enabled: false,
                        actions: Vec::new(),
                    });
                    s.select_extension(index);
                    Ok(())
                })
                .primary(),
            ),
        );
        if self.draft.extensions.is_empty() {
            return body;
        }
        let index = self.extension.min(self.draft.extensions.len() - 1);
        if index != self.extension {
            self.select_extension(index);
        }
        let current = self.draft.extensions[index].clone();
        let mut list = settings_group(cx)
            .id("custom-extensions-list")
            .max_h(px(184.))
            .overflow_y_scroll();
        for (index, extension) in self.draft.extensions.iter().enumerate() {
            let active = index == self.extension;
            let hover = cx.theme().accent;
            list = list.child(
                settings_row(cx)
                    .flex_shrink_0()
                    .when(index > 0, |line| line.border_t_1())
                    .when(active, |line| line.bg(cx.theme().sidebar_accent))
                    .child(
                        row()
                            .id(("extension", index))
                            .flex_1()
                            .min_w_0()
                            .h(px(36.))
                            .gap_3()
                            .cursor_pointer()
                            .when(!active, |line| line.hover(move |style| style.bg(hover)))
                            .child(
                                Icon::empty()
                                    .data(nav_svg(9))
                                    .size(px(18.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(extension.name.clone()),
                            )
                            .child(note(format!("{} 个动作", extension.actions.len()), cx))
                            .on_click(cx.listener(move |settings, _, _, cx| {
                                settings.select_extension(index);
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new(SharedString::from(format!("toggle-ext-{index}")))
                            .accessibility_label(format!("启用 {}", extension.name))
                            .checked(extension.enabled)
                            .on_change(cx.listener(move |settings, enabled, _, cx| {
                                if settings.busy {
                                    return;
                                }
                                let target = &mut settings.draft.extensions[index];
                                if *enabled && target.actions.is_empty() {
                                    settings.error = "请先添加动作".into();
                                } else {
                                    target.enabled = *enabled;
                                    settings.changed();
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        body = body.child(list);
        let mut templates = row().flex_wrap().gap_1().child(note("常用模板", cx));
        for template in CommonTemplate::ALL {
            templates = templates.child(button(
                cx,
                format!("ext-template-{}", template.id()),
                template.label(),
                move |s| {
                    let actions = &mut s.draft.extensions[index].actions;
                    actions.push(template.action());
                    s.enhance_action = actions.len() - 1;
                    s.clear_controls();
                    Ok(())
                },
            ));
        }
        let mut header = row().child(heading("编辑扩展")).child(div().flex_1());
        if self.controls.confirm_extension_delete {
            header = header
                .child(
                    button(cx, "cancel-extension-delete", "取消", |settings| {
                        settings.controls.confirm_extension_delete = false;
                        Ok(())
                    })
                    .accessibility_label(format!("取消删除扩展 {}", current.name)),
                )
                .child(
                    danger_btn(
                        cx,
                        "confirm-extension-delete",
                        "确认删除扩展",
                        move |settings| {
                            settings.draft.extensions.remove(index);
                            settings.select_extension(
                                index.min(settings.draft.extensions.len().saturating_sub(1)),
                            );
                            Ok(())
                        },
                    )
                    .aria_label(format!("确认删除扩展 {}", current.name)),
                );
        } else {
            header = header.child(
                danger_btn(cx, "remove-extension", "删除扩展", |settings| {
                    settings.controls.confirm_extension_delete = true;
                    Ok(())
                })
                .aria_label(format!("删除扩展 {}", current.name)),
            );
        }
        let edit = card(cx)
            .child(header)
            .child(self.input(
                "修改扩展名称",
                current.name,
                win,
                cx,
                move |settings, value| settings.draft.extensions[index].name = value,
            ))
            .child(templates);
        body.child(self.append_action_list_editor(
            edit,
            current.actions,
            win,
            cx,
            move |settings| &mut settings.draft.extensions[index].actions,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn common_templates_map_to_expected_actions() {
        assert_eq!(
            CommonTemplate::CenterTopMost.action(),
            Action::Sequence {
                steps: vec![
                    Action::WindowOp {
                        op: WindowOp::Center
                    },
                    Action::WindowOp {
                        op: WindowOp::ToggleTopMost
                    }
                ]
            }
        );
        assert_eq!(
            CommonTemplate::Mute.action(),
            Action::SystemVolume {
                op: VolumeOp::ToggleMute
            }
        );
        assert_eq!(
            CommonTemplate::Screenshot.action(),
            Action::SendKeys {
                keys: "Win+Shift+S".into()
            }
        );
        assert!(matches!(
            CommonTemplate::Terminal.action(),
            Action::LaunchOrSwitch { path, .. } if path == "wt.exe"
        ));
    }
}
