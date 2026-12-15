use super::*;

impl Settings {
    pub fn select_extension(&mut self, index: usize) {
        self.extension = index;
        self.enhance_action = 0;
        self.clear_controls();
    }

    pub fn extensions(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let (name_field, name) = self.new_name("扩展名称", win, cx);
        let mut body = col()
            .child(note(
                "将一组动作添加到托盘右键菜单。点击扩展名称时按顺序执行。",
                cx,
            ))
            .child(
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
        let edit = card(cx)
            .flex_1()
            .child(
                row()
                    .justify_between()
                    .child(heading("编辑扩展"))
                    .child(danger_btn(
                        cx,
                        "remove-extension",
                        "卸载扩展",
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
            ));
        let editor = self.append_action_list_editor(edit, current.actions, win, cx, move |s| {
            &mut s.draft.extensions[i].actions
        });
        body = body.child(row().gap_4().items_start().child(list).child(editor));
        body
    }
}
