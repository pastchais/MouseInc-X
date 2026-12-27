use super::*;
use crate::{
    actions::window_ops::snapshot::{self, Assignment, Candidate, Screen},
    config::WindowSlot,
};
use anyhow::Context as _;
use gpui_kit::component::{Disableable, checkbox::Checkbox};
use std::collections::BTreeSet;
use windows::Win32::Foundation::RECT;

const NAME: &str = "布局名称";

pub(in crate::settings) enum LayoutEditor {
    Capture {
        windows: Vec<Candidate>,
        selected: BTreeSet<usize>,
        associate: bool,
    },
    Restore {
        name: String,
        windows: Vec<Candidate>,
        screens: Vec<Screen>,
        choices: Vec<Assignment>,
        picking: Option<usize>,
        highlighted: Option<usize>,
    },
    Delete(String),
}

impl LayoutEditor {
    fn preview(config: &Config, name: &str, screens: Vec<Screen>) -> Result<Self> {
        let slots = config.window_layouts.get(name).context("布局不存在")?;
        let windows = snapshot::candidates()?;
        let mut choices = snapshot::assignments(slots, &windows, &screens);
        if let Some(linked) = config.layout_displays.get(name) {
            snapshot::map_screens(slots, linked, &screens, &mut choices);
        }
        Ok(Self::Restore {
            name: name.to_owned(),
            windows,
            screens,
            choices,
            picking: None,
            highlighted: None,
        })
    }
}

fn associate_screens(cfg: &mut Config, name: &str) -> Result<()> {
    let screens = snapshot::screens()?;
    if let Some(previous) = snapshot::recommended(cfg, &screens) {
        bail!("此组合已关联「{previous}」，请先取消原关联");
    }
    let linked =
        snapshot::combination(&screens).context("当前显示器无法唯一识别，请手动选择布局")?;
    cfg.layout_displays.insert(name.to_owned(), linked);
    Ok(())
}

fn screen_label(id: &str) -> &str {
    id.rsplit('\\').next().unwrap_or(id)
}

fn desktop_bounds(areas: impl Iterator<Item = RECT>) -> Option<RECT> {
    areas.reduce(|desktop, area| RECT {
        left: desktop.left.min(area.left),
        top: desktop.top.min(area.top),
        right: desktop.right.max(area.right),
        bottom: desktop.bottom.max(area.bottom),
    })
}

fn desktop_preview(
    slots: &[WindowSlot],
    choices: &[Assignment],
    screens: &[Screen],
    available: &[bool],
    highlighted: Option<usize>,
    cx: &Context<Settings>,
) -> Div {
    let Some(desktop) = desktop_bounds(screens.iter().map(|screen| screen.work)) else {
        return note("未检测到可用显示器", cx);
    };
    let width = (desktop.right - desktop.left) as f32;
    let height = (desktop.bottom - desktop.top) as f32;
    let scale = (608. / width).min(198. / height);
    let place = |area: RECT| {
        div()
            .absolute()
            .left(px((area.left - desktop.left) as f32 * scale))
            .top(px((area.top - desktop.top) as f32 * scale))
            .w(px(((area.right - area.left) as f32 * scale).max(1.)))
            .h(px(((area.bottom - area.top) as f32 * scale).max(1.)))
            .overflow_hidden()
    };
    let mut map = div().relative().w(px(width * scale)).h(px(height * scale));
    for screen in screens {
        map = map.child(
            place(screen.work)
                .border_2()
                .rounded(px(5.))
                .border_color(cx.theme().muted_foreground)
                .bg(cx.theme().sidebar),
        );
    }
    let mut frames = Vec::new();
    for (index, (slot, choice)) in slots.iter().zip(choices).enumerate() {
        let screen = &screens[choice.screen];
        let target = if slot.maximized {
            screen.work
        } else {
            snapshot::destination(slot, screen)
        };
        let area = i64::from(target.right - target.left) * i64::from(target.bottom - target.top);
        frames.push((index, target, area, choice.window.is_some()));
    }
    frames.sort_by_key(|&(index, _, area, assigned)| (Some(index) == highlighted, assigned, -area));
    for (index, target, _, assigned) in frames {
        let active = Some(index) == highlighted;
        let accent = if assigned {
            cx.theme().primary
        } else {
            cx.theme().muted_foreground
        };
        let mut frame = place(target)
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .rounded(px(4.))
            .border_color(accent)
            .bg(accent.opacity(if assigned { 0.12 } else { 0.03 }))
            .when(active, |tile| tile.border_2().bg(accent.opacity(0.32)));
        if (target.right - target.left) as f32 * scale >= 24.
            && (target.bottom - target.top) as f32 * scale >= 22.
        {
            frame = frame.child(
                row()
                    .justify_center()
                    .min_w(px(22.))
                    .h(px(22.))
                    .rounded(px(6.))
                    .bg(cx.theme().background)
                    .text_color(accent)
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(active && assigned, |tag| {
                        tag.bg(accent).text_color(cx.theme().primary_foreground)
                    })
                    .child((index + 1).to_string()),
            );
        }
        map = map.child(
            frame
                .id(("layout-frame", index))
                .occlude()
                .aria_label(format!("窗口位置 {}", index + 1))
                .on_hover(cx.listener(move |settings, inside: &bool, _, cx| {
                    settings.highlight_layout_slot(index, *inside, cx);
                }))
                .when(available[index], |frame| {
                    frame
                        .cursor_pointer()
                        .on_click(cx.listener(move |settings, _, _, cx| {
                            settings.run_control(|state| state.toggle_layout_picker(index), cx);
                        }))
                }),
        );
    }
    row().justify_center().py_2().child(map)
}

impl Settings {
    fn open_layout(&mut self, name: Option<&str>) -> Result<()> {
        self.draft.require_installed(ModuleId::WindowEnhance)?;
        self.layout_editor = Some(if let Some(name) = name {
            LayoutEditor::preview(&self.draft, name, snapshot::screens()?)?
        } else {
            LayoutEditor::Capture {
                windows: snapshot::candidates()?,
                selected: BTreeSet::new(),
                associate: false,
            }
        });
        self.page_scroll.set_offset(Point::default());
        Ok(())
    }

    fn recommended_layout(&mut self) -> Result<()> {
        self.draft.require_installed(ModuleId::WindowEnhance)?;
        let screens = snapshot::screens()?;
        let Some(name) = snapshot::recommended(&self.draft, &screens) else {
            self.close_layout();
            self.toast("当前屏幕组合未关联布局，请从列表选择");
            return Ok(());
        };
        self.layout_editor = Some(LayoutEditor::preview(&self.draft, name, screens)?);
        self.page_scroll.set_offset(Point::default());
        Ok(())
    }

    fn close_layout(&mut self) {
        self.layout_editor = None;
        self.controls.inputs.remove(NAME);
    }

    fn save_layout(&mut self, name: &str) -> Result<()> {
        let Some(LayoutEditor::Capture {
            windows,
            selected,
            associate,
        }) = &self.layout_editor
        else {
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
        if *associate {
            associate_screens(&mut next, name)?;
        }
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

    fn highlight_layout_slot(&mut self, index: usize, inside: bool, cx: &mut Context<Self>) {
        if let Some(LayoutEditor::Restore { highlighted, .. }) = &mut self.layout_editor
            && (inside || *highlighted == Some(index))
        {
            *highlighted = inside.then_some(index);
            cx.notify();
        }
    }

    fn toggle_layout_picker(&mut self, index: usize) -> Result<()> {
        let Some(LayoutEditor::Restore { picking, .. }) = &mut self.layout_editor else {
            bail!("请重新预览布局")
        };
        *picking = (*picking != Some(index)).then_some(index);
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
        let mut group = settings_group(cx).child(
            settings_row(cx)
                .flex_wrap()
                .child(heading("窗口布局快照").flex_1())
                .when(!self.draft.window_layouts.is_empty(), |line| {
                    line.child(
                        button(cx, "match-layout", "恢复布局", Self::recommended_layout).primary(),
                    )
                })
                .child(button(cx, "capture-layout", "选择窗口", |settings| {
                    settings.open_layout(None)
                })),
        );
        for (index, (name, slots)) in self.draft.window_layouts.iter().enumerate() {
            let target = name.clone();
            let link = name.clone();
            let displays = self.draft.layout_displays.get(name);
            let remove = name.clone();
            let removing =
                matches!(&self.layout_editor, Some(LayoutEditor::Delete(title)) if title == name);
            let mut line = settings_row(cx)
                .flex_wrap()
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
                            settings.draft.layout_displays.remove(&remove);
                            settings.close_layout();
                            Ok(())
                        },
                    ));
            } else {
                line = line
                    .child(button(
                        cx,
                        format!("link-layout-{index}"),
                        displays.map_or_else(
                            || "关联当前屏幕".to_owned(),
                            |ids| format!("取消关联 · {} 屏", ids.len()),
                        ),
                        move |settings| {
                            if settings.draft.layout_displays.remove(&link).is_none() {
                                associate_screens(&mut settings.draft, &link)?;
                            }
                            Ok(())
                        },
                    ))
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
        let mut preview = None;
        match self.layout_editor.as_ref()? {
            LayoutEditor::Delete(_) => return None,
            LayoutEditor::Capture {
                windows,
                selected,
                associate,
            } => {
                let (input, name) = input?;
                head = head
                    .child(input)
                    .child(pill_chip(
                        cx,
                        "link-new-layout",
                        "关联当前屏幕",
                        *associate,
                        |settings| {
                            if let Some(LayoutEditor::Capture { associate, .. }) =
                                &mut settings.layout_editor
                            {
                                *associate = !*associate;
                            }
                            Ok(())
                        },
                    ))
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
                            .child(
                                Checkbox::new(SharedString::from(format!("layout-window-{index}")))
                                    .checked(chosen)
                                    .accessibility_label(format!("选择窗口 {}", index + 1))
                                    .disabled(self.busy)
                                    .on_change(cx.listener(
                                        move |settings, checked: &bool, _, cx| {
                                            if let Some(LayoutEditor::Capture {
                                                selected, ..
                                            }) = &mut settings.layout_editor
                                            {
                                                if *checked {
                                                    selected.insert(index);
                                                } else {
                                                    selected.remove(&index);
                                                }
                                                cx.notify();
                                            }
                                        },
                                    )),
                            ),
                    );
                }
            }
            LayoutEditor::Restore {
                name,
                windows,
                screens,
                choices,
                picking,
                highlighted,
            } => {
                let slots = self.draft.window_layouts.get(name)?;
                let focus = highlighted.or(*picking);
                let available: Vec<_> = slots
                    .iter()
                    .map(|slot| windows.iter().any(|window| window.matches(slot)))
                    .collect();
                preview = Some(desktop_preview(
                    slots, choices, screens, &available, focus, cx,
                ));
                let selected = choices
                    .iter()
                    .filter(|choice| choice.window.is_some())
                    .count();
                let name = name.clone();
                let recommended =
                    snapshot::recommended(&self.draft, screens) == Some(name.as_str());
                let label = if recommended {
                    "当前组合推荐"
                } else {
                    "预览恢复"
                };
                head = head
                    .child(
                        heading(format!("{label} · {name}"))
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
                    let available = available[index];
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
                    if display.name != slot.monitor {
                        details = details.child(note(
                            format!("原屏幕 {} · 已重新排列", screen_label(&slot.monitor)),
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
                            move |settings| settings.toggle_layout_picker(index),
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
                    if available || screens.len() > 1 {
                        details = details.child(actions);
                    }
                    let mut position = col().items_end().gap_1();
                    if screens.len() > 1 {
                        position = position.child(note(screen_label(&display.name).to_owned(), cx));
                    }
                    if focus == Some(index) {
                        let target = snapshot::destination(slot, display);
                        let dimensions = if slot.maximized {
                            "最大化".to_owned()
                        } else {
                            format!(
                                "{} × {} · {}, {}",
                                target.right - target.left,
                                target.bottom - target.top,
                                target.left - display.work.left,
                                target.top - display.work.top
                            )
                        };
                        position = position.child(note(dimensions, cx));
                    }
                    rows = rows.child(
                        settings_row(cx)
                            .id(("layout-slot", index))
                            .when(index > 0, |line| line.border_t_1())
                            .when(focus == Some(index), |line| {
                                line.bg(cx.theme().sidebar_accent)
                            })
                            .child(details)
                            .child(position)
                            .on_hover(cx.listener(move |settings, inside: &bool, _, cx| {
                                settings.highlight_layout_slot(index, *inside, cx);
                            })),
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
        Some(col().gap_3().child(head).children(preview).child(rows))
    }
}

#[::core::prelude::v1::test]
fn desktop_includes_monitors_above_and_left_of_primary() {
    let primary = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    let other = RECT {
        left: -1080,
        top: -480,
        right: 0,
        bottom: 1440,
    };
    let combined = RECT {
        left: -1080,
        top: -480,
        right: 1920,
        bottom: 1440,
    };
    assert_eq!(desktop_bounds([primary, other].into_iter()), Some(combined));
    assert_eq!(desktop_bounds([other, primary].into_iter()), Some(combined));
    assert_eq!(desktop_bounds([primary].into_iter()), Some(primary));
}
