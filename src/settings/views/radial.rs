use super::*;
use crate::actions::hotkey_parse;
use config::{Action, DynamicMenuKind, Mode, Page, RadialItem};
fn new_page(name: String) -> Page {
    Page {
        name,
        sectors: 6,
        items: (1..=6)
            .map(|i| {
                config::item(
                    &format!("动作 {i}"),
                    Action::SendKeys {
                        keys: "Ctrl+C".into(),
                    },
                )
            })
            .collect(),
    }
}
impl Settings {
    pub fn pages_mut(&mut self) -> &mut Vec<Page> {
        let radial = &mut self.draft.radial;
        let mut pages = match &self.pos.profile {
            Some(name) => radial.profiles.get_mut(name).unwrap(),
            None => &mut radial.pages,
        };
        for &(page, slot) in &self.pos.parents {
            let RadialItem::SubMenu { pages: nested, .. } = &mut pages[page].items[slot] else {
                unreachable!()
            };
            pages = nested;
        }
        pages
    }
    pub fn item_mut(&mut self) -> &mut RadialItem {
        let (page, slot) = (self.pos.page, self.pos.slot);
        &mut self.pages_mut()[page].items[slot]
    }
    pub fn enter(&mut self) {
        if matches!(self.item_mut(), RadialItem::SubMenu { .. }) {
            self.pos.parents.push((self.pos.page, self.pos.slot));
            self.pos.page = 0;
            self.pos.slot = 0;
            self.clear_controls();
        }
    }
    pub(in crate::settings) fn leave_radial_page(&mut self) {
        if let Some((page, slot)) = self.pos.parents.pop() {
            self.pos.page = page;
            self.pos.slot = slot;
            self.clear_controls();
        }
    }
    fn profiles(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut names = vec!["全局默认".to_owned()];
        names.extend(self.draft.radial.profiles.keys().cloned());
        let selected = names
            .iter()
            .position(|n| Some(n) == self.pos.profile.as_ref())
            .unwrap_or(0);
        let profile = self.select("profile", names.clone(), selected, w, cx, move |s, i| {
            s.pos = Position {
                profile: (i != 0).then(|| names[i].clone()),
                ..Default::default()
            };
            s.clear_controls();
        });
        let mut bar = row()
            .flex_wrap()
            .child(div().w(px(146.)).child(profile))
            .child(link_btn(cx, "new-profile", "+ 新建应用盘", |s| {
                s.creating = !s.creating;
                Ok(())
            }));
        if self.pos.profile.is_some() {
            let profile_label = self.pos.profile.clone().unwrap_or_default();
            bar = bar.child(
                danger_btn(cx, "delete-profile", "删除应用盘", |s| {
                    let name = s.pos.profile.take().unwrap();
                    s.draft.radial.profiles.remove(&name);
                    for rule in s.draft.app_profiles.values_mut() {
                        if rule.profile_id.as_ref() == Some(&name) {
                            rule.profile_id = None
                        }
                    }
                    s.pos = Default::default();
                    s.clear_controls();
                    Ok(())
                })
                .aria_label(format!("删除应用盘 {profile_label}")),
            )
        }
        bar = bar
            .child(div().flex_1())
            .child(note("呼出键", cx))
            .child(div().w(px(126.)).child(self.input(
                "呼出快捷键",
                self.draft.radial.hotkey.clone(),
                w,
                cx,
                |s, v| s.draft.radial.hotkey = v,
            )))
            .child(self.hotkey_recorder_btn("record-radial-hk", HotkeyTarget::Radial, cx))
            .child(practice_button(cx, practice::Kind::Radial));
        let mut top = col().gap_3().child(bar);
        if let Err(e) = hotkey_parse::parse(&self.draft.radial.hotkey) {
            top = top.child(div().text_color(cx.theme().danger).child(e.to_string()))
        }
        if self.creating {
            let (field, name) = self.new_name("新应用盘名称", w, cx);
            top = top.child(row().child(field).child(button(
                cx,
                "add-profile",
                "创建",
                move |s| {
                    ensure!(
                        !name.is_empty()
                            && name != "全局默认"
                            && !s.draft.radial.profiles.contains_key(&name),
                        "请填写唯一的应用盘名称"
                    );
                    s.draft
                        .radial
                        .profiles
                        .insert(name.clone(), s.draft.radial.pages.clone());
                    s.creating = false;
                    s.pos = Position {
                        profile: Some(name.clone()),
                        ..Default::default()
                    };
                    s.clear_controls();
                    Ok(())
                },
            )))
        }
        top
    }

    fn radial_options(
        &mut self,
        page: &Page,
        multiple: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let name = page.name.clone();
        let sectors = crate::radial::layout::page_sectors(page);
        let mut density = segment_group(cx);
        for n in [4u8, 6, 8] {
            density = density.child(segment(
                cx,
                format!("sectors-{n}"),
                format!("{n} 扇区"),
                sectors == usize::from(n),
                move |s| {
                    let i = s.pos.page;
                    let pages = s.pages_mut();
                    let p = &mut pages[i];
                    p.sectors = n;
                    let n = usize::from(n);
                    p.items.truncate(n);
                    while p.items.len() < n {
                        let label = format!("动作 {}", p.items.len() + 1);
                        p.items.push(config::item(
                            &label,
                            Action::SendKeys {
                                keys: "Ctrl+C".into(),
                            },
                        ));
                    }
                    if s.pos.slot >= n {
                        s.pos.slot = n - 1;
                    }
                    s.clear_controls();
                    Ok(())
                },
            ));
        }
        let mut rename = row()
            .child(note("页名", cx))
            .child(
                div()
                    .flex_1()
                    .child(self.input("页名", name.clone(), w, cx, |s, v| {
                        let i = s.pos.page;
                        s.pages_mut()[i].name = v
                    })),
            );
        if multiple {
            rename = rename.child(
                danger_btn(cx, "delete-page", "删除页", |s| {
                    let i = s.pos.page;
                    s.pages_mut().remove(i);
                    s.pos.page = i.saturating_sub(1);
                    s.pos.slot = 0;
                    s.clear_controls();
                    Ok(())
                })
                .aria_label(format!("删除页 {name}")),
            )
        }
        let mut modes = segment_group(cx);
        for (title, mode) in [
            ("智能选择", Mode::Auto),
            ("按住划选", Mode::HoldAndFlick),
            ("点击选择", Mode::TapAndClick),
        ] {
            modes = modes.child(segment(
                cx,
                title,
                title,
                self.draft.radial.mode == mode,
                move |s| {
                    s.draft.radial.mode = mode;
                    Ok(())
                },
            ));
        }
        let mut options = row().flex_wrap().child(modes).child(div().flex_1());
        if self.draft.theme.sync_overlays {
            options = options.child(link_btn(
                cx,
                "wheel-theme-sync",
                "圆盘跟随主题 ›",
                |s| {
                    s.go(6);
                    Ok(())
                },
            ));
        } else {
            let mut colors = segment_group(cx);
            for (light, label) in [(false, "深色"), (true, "浅色")] {
                colors = colors.child(segment(
                    cx,
                    format!("wheel-{light}"),
                    label,
                    self.draft.radial.light_theme == light,
                    move |s| {
                        s.draft.radial.light_theme = light;
                        Ok(())
                    },
                ));
            }
            options = options.child(note("圆盘配色", cx)).child(colors);
        }
        settings_group(cx)
            .child(
                settings_row(cx)
                    .flex_wrap()
                    .child(rename.flex_1())
                    .child(density),
            )
            .child(
                settings_row(cx)
                    .border_t_1()
                    .flex_wrap()
                    .child("选择方式")
                    .child(options),
            )
    }

    fn neighbor_slot(slot: usize, sectors: usize, forward: bool) -> usize {
        let sectors = sectors.max(1);
        if forward {
            (slot + 1) % sectors
        } else {
            (slot + sectors - 1) % sectors
        }
    }

    pub fn radial(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        if let Some(name) = self.pos.profile.as_ref()
            && !self.draft.radial.profiles.contains_key(name)
        {
            self.pos = Position::default();
        }
        let mut top = self.profiles(w, cx);
        let mut pages = match &self.pos.profile {
            Some(id) => &self.draft.radial.profiles[id],
            None => &self.draft.radial.pages,
        };
        let mut trail = vec![];
        for &(page, slot) in &self.pos.parents {
            let Some(RadialItem::SubMenu { pages: next, .. }) =
                pages.get(page).and_then(|parent| parent.items.get(slot))
            else {
                break;
            };
            trail.push(pages[page].name.clone());
            pages = next;
        }
        self.pos.parents.truncate(trail.len());
        self.pos.page = self.pos.page.min(pages.len() - 1);
        let page_index = self.pos.page;
        let page = pages[page_index].clone();
        let page_count = pages.len();
        let nested = !self.pos.parents.is_empty();
        self.pos.slot = self.pos.slot.min(page.items.len() - 1);
        let item = page.items[self.pos.slot].clone();
        if !trail.is_empty() {
            trail.push(page.name.clone());
            top = top.child(
                row()
                    .child(
                        button(cx, "back", "返回上级", |s| {
                            s.leave_radial_page();
                            Ok(())
                        })
                        .ghost()
                        .icon(Icon::empty().data(icon!("M15 5l-7 7 7 7"))),
                    )
                    .child(note(trail.join(" › "), cx).min_w_0().truncate()),
            );
        }
        let mut tabs = row().gap_2().flex_wrap();
        for (i, p) in pages.iter().enumerate() {
            tabs = tabs.child(pill_chip(
                cx,
                format!("page-{i}"),
                p.name.clone(),
                i == self.pos.page,
                move |s| {
                    s.pos.page = i;
                    s.pos.slot = 0;
                    s.clear_controls();
                    Ok(())
                },
            ))
        }
        tabs = tabs.child(link_btn(cx, "add-page", "+ 新增页", |s| {
            let pages = s.pages_mut();
            pages.push(new_page(format!("新页 {}", pages.len() + 1)));
            s.pos.page = pages.len() - 1;
            s.radial_options_open = true;
            s.pos.slot = 0;
            s.clear_controls();
            Ok(())
        }));
        let wheel = self.wheel(&page, nested, page_count, page_index, cx);
        let mut order = row().justify_center().gap_2();
        for (title, forward, icon) in [
            ("与上一格互换", false, icon!("M3 10a9 9 0 1 1 1 7M3 4v6h6")),
            (
                "与下一格互换",
                true,
                icon!("M21 10a9 9 0 1 0-1 7M21 4v6h-6"),
            ),
        ] {
            order = order.child(
                Button::new(title)
                    .ghost()
                    .compact()
                    .icon(Icon::empty().data(icon))
                    .accessibility_label(title)
                    .tooltip(title)
                    .on_click(cx.listener(move |settings, _, _, cx| {
                        settings.run_control(
                            |state| {
                                let (page, slot) = (state.pos.page, state.pos.slot);
                                let sectors =
                                    crate::radial::layout::page_sectors(&state.pages_mut()[page]);
                                state
                                    .swap_sectors(slot, Self::neighbor_slot(slot, sectors, forward))
                            },
                            cx,
                        );
                    })),
            );
        }
        let wheel_panel = gesture_canvas::preview_surface(cx)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .min_w(px(340.))
            .w(relative(0.51))
            .flex_shrink_0()
            .child(wheel)
            .child(order.pb_3());
        let right = self.inspector(item, w, cx);
        let editor = settings_group(cx)
            .flex_row()
            .child(wheel_panel.rounded(px(9.)))
            .child(right);
        let mut body = top.child(tabs).child(editor).child(row().child(disclosure(
            cx,
            "wheel-options",
            "圆盘与页面设置",
            self.radial_options_open,
            |state| {
                state.radial_options_open = !state.radial_options_open;
                if state.radial_options_open {
                    state.page_scroll.scroll_to_bottom();
                }
                Ok(())
            },
        )));
        if self.radial_options_open || page.name.trim().is_empty() {
            body = body.child(self.radial_options(&page, page_count > 1, w, cx));
        }
        body
    }

    fn inspector(&mut self, item: RadialItem, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut panel = col()
            .flex_1()
            .p_4()
            .border_l_1()
            .border_color(cx.theme().border)
            .gap_2()
            .child(
                self.input("扇区名称", item.label(), w, cx, |s, v| {
                    match s.item_mut() {
                        RadialItem::Action { label, .. }
                        | RadialItem::SubMenu { label, .. }
                        | RadialItem::DynamicSubMenu { label, .. } => *label = v,
                        _ => (),
                    }
                }),
            );
        let kind = match item {
            RadialItem::Action { .. } => 0,
            RadialItem::SubMenu { .. } => 1,
            _ => 2,
        };
        let mut types = segment_group(cx);
        for (j, title) in ["执行动作", "子圆盘", "动态子盘"].into_iter().enumerate() {
            types = types.child(
                segment(cx, title, title, j == kind, move |s| {
                    if j != kind {
                        let label = s.item_mut().label().to_string();
                        *s.item_mut() = match j {
                            0 => config::item(
                                &label,
                                Action::SendKeys {
                                    keys: "Ctrl+C".into(),
                                },
                            ),
                            1 => RadialItem::SubMenu {
                                pages: vec![new_page(label.clone())],
                                label,
                            },
                            _ => RadialItem::DynamicSubMenu {
                                label,
                                kind: DynamicMenuKind::ActiveWindows,
                            },
                        };
                        s.clear_controls();
                    }
                    Ok(())
                })
                .flex_1(),
            );
        }
        panel = panel.child(types);
        match item {
            RadialItem::Action {
                action, disabled, ..
            } => {
                if disabled {
                    panel = panel.child(row().justify_between()
                        .child(note("动作已停用", cx).text_color(cx.theme().danger))
                        .child(dialog_button(cx, "enable-sector", "启用动作", |settings, dialog| {
                            settings.show_dialog(dialog, |owner| {
                                dialogs::confirm(owner, "确认启用动作", "此扇区可能执行外部操作。请先核对动作内容，确认启用？")
                            }, |settings, ()| {
                                let RadialItem::Action { disabled, .. } = settings.item_mut() else {
                                    bail!("扇区已变化，请重新选择")
                                };
                                *disabled = false;
                                Ok(())
                            })
                        })));
                } else if profiles::command_count(std::slice::from_ref(&action)) > 0 {
                    panel = panel.child(row().justify_end().child(link_btn(
                        cx,
                        "disable-sector",
                        "停用动作",
                        |settings| {
                            if let RadialItem::Action { disabled, .. } = settings.item_mut() {
                                *disabled = true;
                            }
                            Ok(())
                        },
                    )));
                }
                panel.child(self.action_editor(action, w, cx))
            }
            RadialItem::SubMenu { .. } => panel.child(
                button(cx, "enter", "进入编辑子盘 ›", |s| {
                    s.enter();
                    Ok(())
                })
                .primary(),
            ),
            RadialItem::DynamicSubMenu { kind, .. } => {
                let dyn_idx = match kind {
                    DynamicMenuKind::ActiveWindows => 0,
                    DynamicMenuKind::ModuleToggles => 1,
                    DynamicMenuKind::ClipboardHistory => 2,
                };
                panel.child(self.select(
                    "dynamic",
                    vec![
                        "活跃窗口速切".into(),
                        "模块开关".into(),
                        "剪贴板历史".into(),
                    ],
                    dyn_idx,
                    w,
                    cx,
                    |s, i| {
                        if let RadialItem::DynamicSubMenu { kind, .. } = s.item_mut() {
                            *kind = match i {
                                0 => DynamicMenuKind::ActiveWindows,
                                1 => DynamicMenuKind::ModuleToggles,
                                _ => DynamicMenuKind::ClipboardHistory,
                            }
                        }
                    },
                ))
            }
            _ => panel,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Settings;

    #[::core::prelude::v1::test]
    fn neighbor_slot_swaps_adjacent_sectors_for_four_six_and_eight() {
        for sectors in [4usize, 6, 8] {
            for slot in 0..sectors {
                let previous = Settings::neighbor_slot(slot, sectors, false);
                let next = Settings::neighbor_slot(slot, sectors, true);
                assert_eq!(previous, (slot + sectors - 1) % sectors);
                assert_eq!(next, (slot + 1) % sectors);
                assert_eq!(Settings::neighbor_slot(previous, sectors, true), slot);
                assert_eq!(Settings::neighbor_slot(next, sectors, false), slot);
            }
        }
        assert_eq!(Settings::neighbor_slot(0, 4, false), 3);
        assert_eq!(Settings::neighbor_slot(3, 4, true), 0);
        assert_eq!(Settings::neighbor_slot(0, 6, false), 5);
        assert_eq!(Settings::neighbor_slot(5, 6, true), 0);
        assert_eq!(Settings::neighbor_slot(0, 8, false), 7);
        assert_eq!(Settings::neighbor_slot(7, 8, true), 0);
    }
}
