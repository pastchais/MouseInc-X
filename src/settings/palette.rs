use super::*;
use search::{Setting, Target};

pub(crate) struct SettingAnchor {
    field: Setting,
    focus: FocusHandle,
    pending: std::rc::Rc<std::cell::Cell<bool>>,
}

fn highlight_ranges(
    text: &str,
    query: &str,
    color: Hsla,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    for word in query.to_lowercase().split_whitespace() {
        if word.is_empty() {
            continue;
        }
        let mut start = 0;
        while let Some(offset) = lower[start..].find(word) {
            let from = start + offset;
            let to = from + word.len();
            ranges.push((from, to));
            start = to;
        }
    }
    if ranges.is_empty() {
        return Vec::new();
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (from, to) in ranges {
        if let Some(last) = merged.last_mut()
            && from <= last.1
        {
            last.1 = last.1.max(to);
        } else {
            merged.push((from, to));
        }
    }
    merged
        .into_iter()
        .map(|(from, to)| {
            (
                from..to,
                HighlightStyle {
                    color: Some(color),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            )
        })
        .collect()
}

pub struct SearchPalette {
    field: Entity<InputState>,
    previous_focus: Option<FocusHandle>,
    index: search::Index,
    matches: Vec<usize>,
    selected: usize,
    scroll: UniformListScrollHandle,
}

impl SearchPalette {
    fn select(&mut self, index: usize) {
        self.selected = index.min(self.matches.len().saturating_sub(1));
        if !self.matches.is_empty() {
            self.scroll
                .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        }
    }
}

impl Settings {
    pub(super) fn anchor_setting(&self, field: Setting, body: Div, cx: &Context<Self>) -> Div {
        let Some(anchor) = self.jump_to.as_ref().filter(|anchor| anchor.field == field) else {
            return body;
        };
        let color = cx.theme().primary;
        let pending = anchor.pending.clone();
        let focus = anchor.focus.clone();
        let scroll = self.page_scroll.clone();
        div()
            .min_w_0()
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(target) = bounds.first() else {
                    return;
                };
                if !pending.replace(false) {
                    return;
                }
                let top = target.origin.y - window.element_offset().y;
                let scroll = scroll.clone();
                let focus = focus.clone();
                window.defer(cx, move |window, _| {
                    if focus.is_focused(window) {
                        let offset = (scroll.bounds().origin.y + px(12.) - top)
                            .clamp(-scroll.max_offset().y, px(0.));
                        scroll.set_offset(point(px(0.), offset));
                        window.refresh();
                    }
                });
            })
            .child(
                body.id("setting-focus")
                    .track_focus(&anchor.focus)
                    .rounded(px(10.))
                    .focus(move |style| style.border_1().border_color(color)),
            )
    }

    pub(super) fn jump(&mut self, target: Target, win: &mut Window, cx: &mut Context<Self>) {
        if let Target::Command(command) = target {
            if let Some(palette) = self.query.take() {
                win.focus(palette.previous_focus.as_ref().unwrap_or(&self.focus), cx);
            }
            self.run_command(command, cx);
            cx.notify();
            return;
        }
        self.query = None;
        self.go(target.view());
        match target {
            Target::Page(_) => {}
            Target::Setting(field) => {
                if field == Setting::PetInstall {
                    self.extension_tab = 1;
                }
                let focus = cx.focus_handle();
                win.focus(&focus, cx);
                self.jump_to = Some(SettingAnchor {
                    field,
                    focus,
                    pending: std::rc::Rc::new(std::cell::Cell::new(true)),
                });
                cx.notify();
                return;
            }
            Target::Manage => self.managing = true,
            Target::Radial(pos) => self.pos = pos,
            Target::RadialOptions => {
                self.radial_options_open = true;
                self.page_scroll.scroll_to_bottom();
            }
            Target::NewProfile => self.creating = true,
            Target::PointerAdvanced => {
                self.advanced = true;
                self.page_scroll.scroll_to_bottom();
            }
            Target::App(name) => self.app = name,
            Target::Gesture { scope, rule } => {
                self.trial_app = None;
                self.gesture_groups_open = rule.is_none() && scope > 0;
                self.open_gesture_rule(scope, rule);
            }
            Target::Template(index) => {
                self.trial_app = None;
                self.choose_template(index);
            }
            Target::GestureTriggers => self.gesture_triggers_open = true,
            Target::GestureAdvanced => {
                self.gesture_advanced = true;
                self.page_scroll.scroll_to_bottom();
            }
            Target::Enhancement { tab, item } => {
                self.select_enhancement(tab);
                self.enhance_item = item;
            }
            Target::AvailableExtensions => self.extension_tab = 1,
            Target::CustomExtensions => self.select_extension(0),
            Target::Extension(index) => self.select_extension(index),
            Target::Json => self.json = true,
            Target::Command(_) => {}
        }
        win.focus(&self.focus, cx);
        cx.notify();
    }

    fn run_command(&mut self, command: search::Command, cx: &mut Context<Self>) {
        use search::Command;
        if self.busy {
            return;
        }
        match command {
            Command::ToggleModule(id) => self.toggle_module_from_search(id, cx),
            Command::CoreStart => match self.start_core() {
                Ok(()) => self.toast("正在启动常驻核心"),
                Err(error) => self.error = format!("{error:#}"),
            },
            Command::CorePause => self.set_core_paused(true),
            Command::CoreResume => self.set_core_paused(false),
            Command::Appearance(appearance) => {
                if self.draft.theme.appearance == appearance {
                    return;
                }
                self.draft.theme.appearance = appearance;
                self.changed();
                self.sync_theme(cx);
            }
            Command::ThemePreset(preset) => {
                if self.draft.theme.preset == preset {
                    return;
                }
                self.draft.theme.preset = preset;
                self.changed();
                self.sync_theme(cx);
            }
            Command::Scenario(name) => {
                if self.draft.app_profiles.is_empty() {
                    self.error = "请先添加应用规则".into();
                    return;
                }
                if !self.draft.app_profiles.contains_key(&self.app) {
                    self.app = self
                        .draft
                        .app_profiles
                        .keys()
                        .next()
                        .cloned()
                        .unwrap_or_default();
                }
                let Some(policy) = self.draft.app_profiles.get_mut(&self.app) else {
                    return;
                };
                if policy.scenario.as_deref() == Some(name.as_str()) {
                    return;
                }
                policy.scenario = Some(name);
                self.changed();
            }
        }
    }

    fn set_core_paused(&mut self, pause: bool) {
        if !self.status.online {
            self.error = "请先启动常驻核心".into();
            return;
        }
        self.submit(Job::Pause(pause));
        self.toast(if pause {
            "已暂停常驻核心"
        } else {
            "已恢复常驻核心"
        });
    }

    fn close_search(&mut self, win: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = self.query.take() {
            win.focus(palette.previous_focus.as_ref().unwrap_or(&self.focus), cx);
            cx.notify();
        }
    }

    pub(super) fn search(&mut self, win: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = &self.query {
            palette.field.update(cx, |field, cx| field.focus(win, cx));
            return;
        }
        self.recording_hotkey = None;
        let field =
            cx.new(|cx| InputState::new(win, cx).placeholder("搜索设置、手势、快捷键或应用名"));
        let index = search::Index::new(&self.draft);
        self.query = Some(SearchPalette {
            field: field.clone(),
            previous_focus: win.focused(cx),
            matches: index.matches(""),
            selected: 0,
            index,
            scroll: UniformListScrollHandle::new(),
        });
        cx.subscribe_in(&field, win, |s, field, event: &InputEvent, win, cx| {
            let Some(p) = &mut s.query else { return };
            if &p.field != field {
                return;
            }
            match event {
                InputEvent::Change => {
                    p.matches = p.index.matches(&field.read(cx).value());
                    p.select(0);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(&i) = p.matches.get(p.selected) {
                        let target = p.index.entries[i].target.clone();
                        s.jump(target, win, cx);
                    }
                }
                _ => {}
            }
        })
        .detach();
        field.update(cx, |f, cx| f.focus(win, cx));
        cx.notify();
    }

    pub(super) fn palette_key(&mut self, key: &str, win: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.query else { return };
        match key {
            "escape" => {
                self.close_search(win, cx);
                return;
            }
            "up" => p.select(p.selected.saturating_sub(1)),
            "down" => p.select(p.selected + 1),
            "tab" => {
                let Some(&i) = p.matches.get(p.selected) else {
                    return;
                };
                let Some(id) = p.index.entries[i].toggle_module() else {
                    return;
                };
                self.toggle_module_from_search(id, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn toggle_module_from_search(&mut self, id: ModuleId, cx: &mut Context<Self>) {
        if self.busy || !self.draft.installed(id) {
            return;
        }
        let next = !self.draft.modules.get(&id).copied().unwrap_or(false);
        match self.draft.set_enabled(id, next) {
            Ok(()) => {
                self.changed();
                cx.notify();
            }
            Err(error) => self.error = error.to_string(),
        }
    }

    pub(super) fn palette(&self, p: &SearchPalette, cx: &Context<Self>) -> Div {
        const ROW_HEIGHT: f32 = 40.;
        let pal = crate::theme::active_palette()
            .unwrap_or_else(|| BrandPalette::for_theme(&self.draft.theme, cx.theme().is_dark()));
        let count = p.matches.len();
        let selected_is_command = p
            .matches
            .get(p.selected)
            .is_some_and(|&i| matches!(p.index.entries[i].target, Target::Command(_)));
        let results = uniform_list(
            "search-results",
            count,
            cx.processor(|s, range: std::ops::Range<usize>, _, cx| {
                let Some(p) = &s.query else { return vec![] };
                let query = p.field.read(cx).value().to_string();
                let primary = cx.theme().primary;
                range
                    .map(|i| {
                        let hit = &p.index.entries[p.matches[i]];
                        let target = hit.target.clone();
                        let view = target.view();
                        let hover = cx.theme().accent;
                        let selected = i == p.selected;
                        let toggle = hit.toggle_module();
                        let is_command = matches!(hit.target, Target::Command(_));
                        let highlights = highlight_ranges(&hit.title, &query, primary);
                        row()
                            .id(("result", i))
                            .aria_label(hit.title.clone())
                            .h(px(ROW_HEIGHT))
                            .px(px(12.))
                            .gap_3()
                            .rounded(px(7.))
                            .cursor_pointer()
                            .text_size(px(13.5))
                            .text_color(cx.theme().foreground)
                            .when(selected, |d| d.bg(cx.theme().sidebar_accent))
                            .when(!selected, |d| d.hover(move |d| d.bg(hover)))
                            .child(Icon::empty().data(nav_svg(view)).size(px(18.)).text_color(
                                if selected {
                                    primary
                                } else {
                                    cx.theme().muted_foreground
                                },
                            ))
                            .child(div().flex_1().min_w_0().truncate().child(
                                StyledText::new(hit.title.clone()).with_highlights(highlights),
                            ))
                            .when_some(toggle, |d, id| {
                                let on = s.draft.modules.get(&id).copied().unwrap_or(false);
                                d.child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(
                                    if on {
                                        primary
                                    } else {
                                        cx.theme().muted_foreground.opacity(0.35)
                                    },
                                ))
                            })
                            .when(hit.title != PAGES[view] && !is_command, |d| {
                                d.child(note(PAGES[view], cx))
                            })
                            .on_click(cx.listener(move |s, _, w, c| s.jump(target.clone(), w, c)))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&p.scroll)
        .h(px(count.min(8) as f32 * ROW_HEIGHT))
        .w_full();
        let dialog = card(cx)
            .w(px(580.))
            .p_4()
            .gap_3()
            .rounded(px(overlay_radius(cx)))
            .bg(cx.theme().popover)
            .border_color(cx.theme().border)
            .shadow(overlay_shadow(cx, true))
            .on_mouse_down_out(cx.listener(|s, _, w, c| s.close_search(w, c)))
            .child(
                row()
                    .child(div().flex_1().child(Input::new(&p.field)))
                    .child(
                        Button::new("close-search")
                            .compact()
                            .label("Esc")
                            .on_click(cx.listener(|s, _, w, c| s.close_search(w, c))),
                    ),
            )
            .when(count > 0, |d| d.child(results))
            .when(count == 0, |d| d.child(note("没有匹配的设置", cx).p_3()))
            .child(
                row()
                    .pt_2()
                    .px_1()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(note(
                        if p.field.read(cx).value().trim().is_empty() {
                            "快速前往".to_owned()
                        } else {
                            format!("{count} 个结果")
                        },
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(kbd("↑ ↓", cx))
                    .child(note("选择", cx))
                    .child(kbd("Tab", cx))
                    .child(note("开关", cx))
                    .child(kbd("Enter", cx))
                    .child(note(
                        if selected_is_command {
                            "执行"
                        } else {
                            "打开"
                        },
                        cx,
                    )),
            );
        let dialog: AnyElement = if let Some(duration) = overlay_motion(cx, pal.motion_ms) {
            dialog
                .with_animation(
                    "search-palette-in",
                    Animation::new(duration).with_easing(|t| 1. - (1. - t).powi(3)),
                    |el, progress| {
                        el.opacity(0.55 + 0.45 * progress)
                            .mt(px(8. * (1. - progress)))
                    },
                )
                .into_any_element()
        } else {
            dialog.into_any_element()
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x070b1266))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.))
            .child(dialog)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn highlight_ranges_merges_overlaps_and_ignores_unknown_words() {
        let color = rgb(0x123456).into();
        assert!(highlight_ranges("鼠标手势", "键盘", color).is_empty());
        let ranges = highlight_ranges("鼠标手势与手势包", "手势 包", color);
        assert_eq!(ranges.len(), 2);
        assert_eq!(&"鼠标手势与手势包"[ranges[0].0.clone()], "手势");
        assert_eq!(&"鼠标手势与手势包"[ranges[1].0.clone()], "手势包");
        assert_eq!(ranges[0].1.font_weight, Some(FontWeight::SEMIBOLD));
    }
}
