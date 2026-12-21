use super::*;
use crate::drag_tools::{DragSummonButton, Edge, Search};

impl Settings {
    pub fn drag_tools(&self, id: ModuleId, cx: &Context<Self>) -> Div {
        let options = self.draft.drag_tools;
        let enabled = self.draft.modules[&id];
        let mut body = col().child(
            card(cx).child(
                row()
                    .flex_wrap()
                    .child(heading(id.label()))
                    .when(!enabled && self.draft.needs_listener(id), |d| {
                        d.child(note("仅按应用", cx))
                    })
                    .child(div().flex_1())
                    .child(link_btn(cx, "drag-apps", "按应用设置 ›", |s| {
                        s.go(3);
                        Ok(())
                    }))
                    .child(module_switch(cx, id, enabled)),
            ),
        );
        if id == ModuleId::SuperDrag {
            let mut edge = segment_group(cx);
            for (title, value) in [("左侧", Edge::Left), ("右侧", Edge::Right)] {
                edge = edge.child(segment(cx, title, title, options.edge == value, move |s| {
                    s.draft.drag_tools.edge = value;
                    Ok(())
                }));
            }
            body = body.child(
                card(cx)
                    .child(
                        row()
                            .flex_wrap()
                            .justify_between()
                            .child(heading("停靠边缘"))
                            .child(edge),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(heading("拖拽时点按唤出"))
                            .child(toggle(
                                cx,
                                "drag-click-summon",
                                options.click_summon,
                                |s, on| s.draft.drag_tools.click_summon = on,
                            )),
                    )
                    .when(options.click_summon, |card| {
                        let mut buttons = segment_group(cx);
                        for (title, value) in [
                            ("右键", DragSummonButton::Right),
                            ("中键", DragSummonButton::Middle),
                        ] {
                            buttons = buttons.child(segment(
                                cx,
                                format!("drag-click-summon-{title}"),
                                title,
                                options.click_summon_button == value,
                                move |s| {
                                    s.draft.drag_tools.click_summon_button = value;
                                    Ok(())
                                },
                            ));
                        }
                        card.child(
                            row()
                                .justify_between()
                                .child(heading("唤出按键"))
                                .child(buttons),
                        )
                    })
                    .child(
                        row()
                            .justify_between()
                            .child(heading("开启拖拽摇动唤出"))
                            .child(toggle(cx, "drag-shake", options.shake_summon, |s, on| {
                                s.draft.drag_tools.shake_summon = on
                            })),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(heading("全屏暂停"))
                            .child(toggle(
                                cx,
                                "drag-fullscreen",
                                options.pause_in_fullscreen,
                                |s, on| s.draft.drag_tools.pause_in_fullscreen = on,
                            )),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(heading("拖出后自动移出"))
                            .child(toggle(
                                cx,
                                "drag-auto-remove",
                                options.auto_remove_on_drag_out,
                                |s, on| s.draft.drag_tools.auto_remove_on_drag_out = on,
                            )),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(heading("清空后自动隐藏"))
                            .child(toggle(
                                cx,
                                "drag-auto-hide",
                                options.auto_hide_when_empty,
                                |s, on| s.draft.drag_tools.auto_hide_when_empty = on,
                            )),
                    ),
            );
            return body;
        }
        body = body.child(
            card(cx).child(
                row()
                    .justify_between()
                    .child(heading("只显示复制"))
                    .child(toggle(
                        cx,
                        "selection-local-only",
                        options.local_only,
                        |s, on| s.draft.drag_tools.local_only = on,
                    )),
            ),
        );
        if options.local_only {
            return body;
        }
        let mut engines = segment_group(cx);
        for (title, value) in [
            ("必应", Search::Bing),
            ("百度", Search::Baidu),
            ("Google", Search::Google),
        ] {
            engines = engines.child(segment(
                cx,
                title,
                title,
                options.search == value,
                move |s| {
                    s.draft.drag_tools.search = value;
                    Ok(())
                },
            ));
        }
        body.child(
            card(cx).child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(heading("搜索引擎"))
                    .child(engines),
            ),
        )
    }
}
