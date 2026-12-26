use super::*;
use crate::{
    actions::window_ops::snapshot::{self, Assignment, Candidate, Screen},
    config::WindowSlot,
};
use anyhow::Context as _;
use gpui_kit::component::Disableable;
use std::collections::BTreeSet;

const NAME: &str = "布局名称";

pub(in crate::settings) enum LayoutEditor {
    Capture {
        windows: Vec<Candidate>,
        selected: BTreeSet<usize>,
    },
    Restore {
        name: String,
        windows: Vec<Candidate>,
        screens: Vec<Screen>,
        choices: Vec<Assignment>,
        picking: Option<usize>,
    },
    Delete(String),
}

impl LayoutEditor {
    fn open(config: &Config, name: Option<&str>) -> Result<Self> {
        let windows = snapshot::candidates()?;
        if let Some(name) = name {
            let slots = config.window_layouts.get(name).context("布局不存在")?;
            let screens = snapshot::screens()?;
            let choices = snapshot::assignments(slots, &windows, &screens);
            Ok(Self::Restore {
                name: name.to_owned(),
                windows,
                screens,
                choices,
                picking: None,
            })
        } else {
            Ok(Self::Capture {
                windows,
                selected: BTreeSet::new(),
            })
        }
    }
}

fn screen_label(id: &str) -> &str {
    id.rsplit('\\').next().unwrap_or(id)
}

fn placement_preview(slot: &WindowSlot, screen: &Screen, cx: &App) -> Div {
    let work = screen.work;
    let target = if slot.maximized {
        work
    } else {
        snapshot::destination(slot, screen)
    };
    let width = (work.right - work.left) as f32;
    let height = (work.bottom - work.top) as f32;
    let scale = (112.0 / width).min(64.0 / height);
    let x = target.left - work.left;
    let y = target.top - work.top;
    let frame_width = target.right - target.left;
    let frame_height = target.bottom - target.top;
    let description = if slot.maximized {
        "最大化".to_owned()
    } else {
        format!("{frame_width} × {frame_height} · {x}, {y}")
    };
    row()
        .gap_3()
        .child(
            div()
                .relative()
                .w(px(width * scale))
                .h(px(height * scale))
                .flex_shrink_0()
                .rounded(px(4.))
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().sidebar)
                .child(
                    div()
                        .absolute()
                        .left(px(x as f32 * scale))
                        .top(px(y as f32 * scale))
                        .w(px((frame_width as f32 * scale).max(2.)))
                        .h(px((frame_height as f32 * scale).max(2.)))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(cx.theme().primary)
                        .bg(cx.theme().primary.opacity(0.24)),
                ),
        )
        .child(
            col()
                .gap_1()
                .child(screen_label(&screen.name).to_owned())
                .child(note(description, cx)),
        )
}

impl Settings {
    fn open_layout(&mut self, name: Option<&str>) -> Result<()> {
        self.draft.require_installed(ModuleId::WindowEnhance)?;
        self.layout_editor = Some(LayoutEditor::open(&self.draft, name)?);
        self.page_scroll.set_offset(Point::default());
        Ok(())
    }

    fn close_layout(&mut self) {
        self.layout_editor = None;
        self.controls.inputs.remove(NAME);
    }

    fn save_layout(&mut self, name: &str) -> Result<()> {
        let Some(LayoutEditor::Capture { windows, selected }) = &self.layout_editor else {
            bail!("请重新选择窗口")
        };
        ensure!(!name.is_empty(), "请填写布局名称");
        ensure!(
            !self
                .draft
                .window_layouts
                .keys()
                .any(|existing| existing.eq_ignore_ascii_case(name)),
            "此布局名称已存在"
        );
        let slots = snapshot::capture(windows, selected)?;
        let mut next = self.draft.clone();
        next.window_layouts.insert(name.to_owned(), slots);
        config::validate(&next)?;
        self.draft = next;
        self.close_layout();
        self.toast(format!("已保存布局「{name}」"));
        Ok(())
    }

    fn apply_layout(&mut self) -> Result<()> {
        let Some(LayoutEditor::Restore {
            name,
            windows,
            screens,
            choices,
            ..
        }) = &self.layout_editor
        else {
            bail!("请重新预览布局")
        };
        let slots = self.draft.window_layouts.get(name).context("布局不存在")?;
        let count = snapshot::restore(slots, windows, screens, choices)?;
        self.close_layout();
        self.toast(format!("已恢复 {count} 个窗口"));
        Ok(())
    }

    fn assign_layout_window(&mut self, slot: usize, target: Option<usize>) -> Result<()> {
        let Some(LayoutEditor::Restore {
            choices, picking, ..
        }) = &mut self.layout_editor
        else {
            bail!("请重新预览布局")
        };
        ensure!(
            target.is_none()
                || !choices
                    .iter()
                    .enumerate()
                    .any(|(index, choice)| { index != slot && choice.window == target }),
            "该窗口已分配，请先取消原分配"
        );
        choices.get_mut(slot).context("位置已变化")?.window = target;
        *picking = None;
        Ok(())
    }

    pub(super) fn layout_list(&self, cx: &Context<Self>) -> Div {
        let mut group =
            settings_group(cx).child(settings_row(cx).child(heading("窗口布局快照")).child(
                button(cx, "capture-layout", "选择窗口", |settings| {
                    settings.open_layout(None)
                }),
            ));
        for (index, (name, slots)) in self.draft.window_layouts.iter().enumerate() {
            let target = name.clone();
            let remove = name.clone();
            let removing =
                matches!(&self.layout_editor, Some(LayoutEditor::Delete(title)) if title == name);
            let mut line = settings_row(cx)
                .border_t_1()
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .child(note(format!("{} 个窗口", slots.len()), cx));
            if removing {
                line = line
                    .child(button(cx, "cancel-delete-layout", "取消", |settings| {
                        settings.close_layout();
                        Ok(())
                    }))
                    .child(button(
                        cx,
                        "confirm-delete-layout",
                        "确认删除布局",
                        move |settings| {
                            settings
                                .draft
                                .window_layouts
                                .remove(&remove)
                                .context("布局已被移除")?;
                            settings.close_layout();
                            Ok(())
                        },
                    ));
            } else {
                line = line
                    .child(button(
                        cx,
                        format!("restore-layout-{index}"),
                        "预览恢复",
                        move |settings| settings.open_layout(Some(&target)),
                    ))
                    .child(
                        button(
                            cx,
                            format!("delete-layout-{index}"),
                            "删除",
                            move |settings| {
                                settings.layout_editor = Some(LayoutEditor::Delete(remove.clone()));
                                Ok(())
                            },
                        )
                        .ghost(),
                    );
            }
            group = group.child(line);
        }
        self.anchor_setting(search::Setting::WindowLayouts, group, cx)
    }

    pub(super) fn layout_panel(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let input = matches!(self.layout_editor, Some(LayoutEditor::Capture { .. }))
            .then(|| self.new_name(NAME, win, cx));
        let private = self.draft.recording_privacy.is_some();
        let mut head =
            row()
                .flex_wrap()
                .gap_2()
                .child(button(cx, "close-layout", "取消", |settings| {
                    settings.close_layout();
                    Ok(())
                }));
        let mut rows = settings_group(cx);
        match self.layout_editor.as_ref()? {
            LayoutEditor::Delete(_) => return None,
            LayoutEditor::Capture { windows, selected } => {
                let (input, name) = input?;
                head = head
                    .child(input)
                    .child(button(cx, "refresh-layout", "刷新", |settings| {
                        settings.open_layout(None)
                    }))
                    .child(
                        button(
                            cx,
                            "save-layout",
                            format!("保存布局 · {}", selected.len()),
                            move |settings| settings.save_layout(&name),
                        )
                        .primary()
                        .disabled(selected.is_empty()),
                    );
                if windows.is_empty() {
                    rows = rows.child(settings_row(cx).child("没有可选的应用窗口"));
                }
                for (index, window) in windows.iter().enumerate() {
                    let chosen = selected.contains(&index);
                    rows = rows.child(
                        settings_row(cx)
                            .when(index > 0, |line| line.border_t_1())
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .child(window.label(private)),
                            )
                            .child(pill_chip(
                                cx,
                                format!("layout-window-{index}"),
                                if chosen { "已选择" } else { "选择" },
                                chosen,
                                move |settings| {
                                    if let Some(LayoutEditor::Capture { selected, .. }) =
                                        &mut settings.layout_editor
                                        && !selected.remove(&index)
                                    {
                                        selected.insert(index);
                                    }
                                    Ok(())
                                },
                            )),
                    );
                }
            }
            LayoutEditor::Restore {
                name,
                windows,
                screens,
                choices,
                picking,
            } => {
                let slots = self.draft.window_layouts.get(name)?;
                let selected = choices
                    .iter()
                    .filter(|choice| choice.window.is_some())
                    .count();
                let name = name.clone();
                head = head
                    .child(
                        heading(format!("预览恢复 · {name}"))
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(button(cx, "refresh-layout", "刷新", move |settings| {
                        settings.open_layout(Some(&name))
                    }))
                    .child(
                        button(
                            cx,
                            "apply-layout",
                            format!("确认恢复 · {selected}"),
                            Self::apply_layout,
                        )
                        .primary()
                        .disabled(selected == 0),
                    );
                for (index, (slot, assignment)) in slots.iter().zip(choices).enumerate() {
                    let program = slot.program.rsplit('\\').next().unwrap_or(&slot.program);
                    let display = &screens[assignment.screen];
                    let available = windows.iter().any(|window| window.matches(slot));
                    let label = assignment
                        .window
                        .and_then(|id| windows.get(id))
                        .map(|window| window.label(private))
                        .unwrap_or_else(|| {
                            format!(
                                "{program} · {}",
                                if available { "未选择" } else { "未打开" }
                            )
                        });
                    let mut details = col().gap_2().min_w_0().flex_1().child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(format!("{}. {label}", index + 1)),
                    );
                    if !screens.iter().any(|monitor| monitor.name == slot.monitor) {
                        details = details.child(note(
                            format!("{} 已断开，已重新排列", screen_label(&slot.monitor)),
                            cx,
                        ));
                    }
                    let mut actions = row().flex_wrap().gap_2();
                    if available {
                        let expanded = *picking == Some(index);
                        actions = actions.child(link_btn(
                            cx,
                            format!("choose-window-{index}"),
                            if expanded { "收起" } else { "选择窗口" },
                            move |settings| {
                                if let Some(LayoutEditor::Restore { picking, .. }) =
                                    &mut settings.layout_editor
                                {
                                    *picking = (!expanded).then_some(index);
                                }
                                Ok(())
                            },
                        ));
                        if assignment.window.is_some() {
                            actions = actions.child(link_btn(
                                cx,
                                format!("skip-window-{index}"),
                                "跳过",
                                move |settings| settings.assign_layout_window(index, None),
                            ));
                        }
                    }
                    if screens.len() > 1 {
                        actions = actions.child(link_btn(
                            cx,
                            format!("switch-screen-{index}"),
                            "切换屏幕",
                            move |settings| {
                                if let Some(LayoutEditor::Restore {
                                    screens, choices, ..
                                }) = &mut settings.layout_editor
                                {
                                    let choice = choices.get_mut(index).context("位置已变化")?;
                                    choice.screen = (choice.screen + 1) % screens.len();
                                }
                                Ok(())
                            },
                        ));
                    }
                    details = details.child(actions);
                    rows = rows.child(
                        settings_row(cx)
                            .when(index > 0, |line| line.border_t_1())
                            .child(details)
                            .child(placement_preview(slot, display, cx)),
                    );
                    if *picking == Some(index) {
                        for (id, window) in windows
                            .iter()
                            .enumerate()
                            .filter(|(_, window)| window.matches(slot))
                        {
                            rows = rows.child(
                                settings_row(cx)
                                    .pl_6()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(window.label(private)),
                                    )
                                    .child(button(
                                        cx,
                                        format!("assign-window-{index}-{id}"),
                                        "选用",
                                        move |settings| {
                                            settings.assign_layout_window(index, Some(id))
                                        },
                                    )),
                            );
                        }
                    }
                }
            }
        }
        Some(col().gap_3().child(head).child(rows))
    }
}
