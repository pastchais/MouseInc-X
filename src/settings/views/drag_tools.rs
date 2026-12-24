use super::*;
use crate::drag_tools::{DragSummonButton, Edge, Search};

impl Settings {
    pub fn drag_tools(&self, id: ModuleId, cx: &Context<Self>) -> Div {
        let options = self.draft.drag_tools;
        let apps = row().child(link_btn(
            cx,
            "drag-apps",
            "按应用设置 ›",
            |settings| {
                settings.go(3);
                Ok(())
            },
        ));
        let mut group = settings_group(cx);
        if id == ModuleId::SuperDrag {
            let mut edge = segment_group(cx);
            for (title, value) in [("左侧", Edge::Left), ("右侧", Edge::Right)] {
                edge = edge.child(segment(cx, title, title, options.edge == value, move |s| {
                    s.draft.drag_tools.edge = value;
                    Ok(())
                }));
            }
            group = group
                .child(settings_row(cx).child("停靠边缘").child(edge))
                .child(
                    settings_row(cx)
                        .border_t_1()
                        .child("拖拽时点按唤出")
                        .child(toggle(
                            cx,
                            "drag-click-summon",
                            "拖拽时点按唤出",
                            options.click_summon,
                            |settings, enabled| {
                                settings.draft.drag_tools.click_summon = enabled;
                            },
                        )),
                );
            if options.click_summon {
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
                        move |settings| {
                            settings.draft.drag_tools.click_summon_button = value;
                            Ok(())
                        },
                    ));
                }
                group = group.child(
                    settings_row(cx)
                        .border_t_1()
                        .child("唤出按键")
                        .child(buttons),
                );
            }
            group = group
                .child(
                    settings_row(cx)
                        .border_t_1()
                        .child("拖拽时摇动唤出")
                        .child(toggle(
                            cx,
                            "drag-shake",
                            "拖拽时摇动唤出",
                            options.shake_summon,
                            |settings, enabled| settings.draft.drag_tools.shake_summon = enabled,
                        )),
                )
                .child(
                    settings_row(cx)
                        .border_t_1()
                        .child("拖出后自动移出")
                        .child(toggle(
                            cx,
                            "drag-auto-remove",
                            "拖出后自动移出",
                            options.auto_remove_on_drag_out,
                            |settings, enabled| {
                                settings.draft.drag_tools.auto_remove_on_drag_out = enabled
                            },
                        )),
                )
                .child(
                    settings_row(cx)
                        .border_t_1()
                        .child("清空后自动隐藏")
                        .child(toggle(
                            cx,
                            "drag-auto-hide",
                            "清空后自动隐藏",
                            options.auto_hide_when_empty,
                            |settings, enabled| {
                                settings.draft.drag_tools.auto_hide_when_empty = enabled
                            },
                        )),
                );
            return col().child(group).child(apps);
        }
        group = group.child(settings_row(cx).child("只显示复制").child(toggle(
            cx,
            "selection-local-only",
            "只显示复制",
            options.local_only,
            |settings, enabled| settings.draft.drag_tools.local_only = enabled,
        )));
        if options.local_only {
            return col().child(group).child(apps);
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
        group = group.child(
            settings_row(cx)
                .border_t_1()
                .flex_wrap()
                .child("搜索引擎")
                .child(engines),
        );
        col().child(group).child(apps)
    }
}
