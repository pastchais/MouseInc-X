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
        self.extension = index;
        self.enhance_action = 0;
        self.clear_controls();
    }

    pub fn extensions(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let (name_field, name) = self.new_name("扩展名称", win, cx);
        let mut body = col().child(
            row().child(div().w(px(240.)).child(name_field)).child(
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
        let Some(current) = self.draft.extensions.get(self.extension).cloned() else {
            return body;
        };
        let mut list = col().w(px(248.)).flex_shrink_0().gap_1();
        for (index, ext) in self.draft.extensions.iter().enumerate() {
            list = list.child(
                row()
                    .px_2()
                    .py_2()
                    .rounded(px(6.))
                    .when(index == self.extension, |d| d.bg(cx.theme().sidebar_accent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .id(("extension", index))
                            .child(div().truncate().child(ext.name.clone()))
                            .child(note(format!("{} 个动作", ext.actions.len()), cx))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.select_extension(index);
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new(SharedString::from(format!("toggle-ext-{index}")))
                            .checked(ext.enabled)
                            .on_change(cx.listener(move |s, enabled, _, cx| {
                                if s.busy {
                                    return;
                                }
                                if *enabled && s.draft.extensions[index].actions.is_empty() {
                                    s.error = "请先添加动作".into();
                                } else {
                                    s.draft.extensions[index].enabled = *enabled;
                                    s.changed();
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        let i = self.extension;
        let mut templates = row().flex_wrap().gap_1().child(note("常用模板", cx));
        for template in CommonTemplate::ALL {
            templates = templates.child(button(
                cx,
                format!("ext-template-{}", template.id()),
                template.label(),
                move |s| {
                    let actions = &mut s.draft.extensions[i].actions;
                    actions.push(template.action());
                    s.enhance_action = actions.len() - 1;
                    s.clear_controls();
                    Ok(())
                },
            ));
        }
        let edit = card(cx)
            .flex_1()
            .child(
                row()
                    .justify_between()
                    .child(heading("编辑扩展"))
                    .child(danger_btn(
                        cx,
                        "remove-extension",
                        "删除扩展",
                        move |s| {
                            s.draft.extensions.remove(i);
                            s.select_extension(i.min(s.draft.extensions.len().saturating_sub(1)));
                            Ok(())
                        },
                    )),
            )
            .child(self.input(
                "修改扩展名称",
                current.name,
                win,
                cx,
                move |s, value| s.draft.extensions[i].name = value,
            ))
            .child(templates);
        let editor = self.append_action_list_editor(edit, current.actions, win, cx, move |s| {
            &mut s.draft.extensions[i].actions
        });
        body = body.child(row().gap_4().items_start().child(list).child(editor));
        body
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
