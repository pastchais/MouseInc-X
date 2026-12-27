use super::*;
use crate::drag_tools::{DragSummonButton, Edge, Search};

pub(in crate::settings) fn dock_marker(edge: Edge, cx: &App) -> Div {
    screen_miniature(cx).child(
        div()
            .absolute()
            .top(px(2.))
            .bottom(px(2.))
            .when(edge == Edge::Left, |strip| strip.left(px(2.)))
            .when(edge == Edge::Right, |strip| strip.right(px(2.)))
            .w(px(6.))
            .rounded(px(2.))
            .bg(cx.theme().primary),
    )
}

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
            let mut edge = row().gap_1();
            for (title, value) in [("左侧", Edge::Left), ("右侧", Edge::Right)] {
                edge = edge.child(visual_choice(
                    cx,
                    title,
                    title,
                    options.edge == value,
                    dock_marker(value, cx),
                    move |settings| {
                        settings.draft.drag_tools.edge = value;
                        Ok(())
                    },
                ));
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
        let mut toolbars = row();
        for (local, label) in [(true, "只显示复制"), (false, "复制和搜索")] {
            let toolbar = row()
                .gap_1()
                .child(
                    Icon::empty()
                        .size(px(16.))
                        .data(icon!("M9 9h11v11H9zM5 15H4V4h11v1")),
                )
                .child("复制")
                .when(!local, |toolbar| {
                    toolbar
                        .child(div().w(px(1.)).h(px(16.)).mx_1().bg(cx.theme().border))
                        .child(
                            Icon::empty()
                                .size(px(16.))
                                .data(icon!("M17 17l5 5M18 10a8 8 0 1 1-16 0 8 8 0 0 1 16 0")),
                        )
                        .child("搜索")
                });
            toolbars = toolbars.child(visual_choice(
                cx,
                format!("selection-local-{local}"),
                label,
                options.local_only == local,
                toolbar,
                move |settings| {
                    settings.draft.drag_tools.local_only = local;
                    Ok(())
                },
            ));
        }
        group = group.child(settings_row(cx).child("工具栏").child(toolbars));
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
