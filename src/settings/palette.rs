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
    scope: FocusHandle,
    close: FocusHandle,
    previous_focus: Option<FocusHandle>,
    index: search::Index,
    text: String,
    matches: Vec<usize>,
    selected: usize,
    scroll: UniformListScrollHandle,
}

impl SearchPalette {
    pub(super) fn reindex(&mut self, cfg: &Config) {
        let selected = self
            .matches
            .get(self.selected)
            .map(|&index| self.index.entries[index].target.clone());
        self.index = search::Index::new(cfg);
        self.matches = self.index.matches(cfg, &self.text);
        let position = self
            .matches
            .iter()
            .position(|&index| Some(&self.index.entries[index].target) == selected.as_ref());
        self.select(position.unwrap_or(0));
    }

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
                let height = target.size.height;
                let scroll = scroll.clone();
                let focus = focus.clone();
                window.defer(cx, move |window, _| {
                    if focus.is_focused(window) {
                        let visible = scroll.bounds();
                        if top >= visible.origin.y
                            && top + height <= visible.origin.y + visible.size.height
                        {
                            return;
                        }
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
        let app_match = self
            .query
            .as_ref()
            .and_then(|palette| palette.index.matched_app(&palette.text));
        self.close_search(win, cx);
        if let Target::Command(command) = target {
            self.run_command(command, cx);
            cx.notify();
            return;
        }
        self.go(target.view());
        match target {
            Target::Page(_) => {}
            Target::Setting(field) => {
                match field {
                    Setting::PetInstall => self.extension_tab = 1,
                    Setting::WindowLayouts => self.select_enhancement(3),
                    Setting::Scenarios | Setting::RecordingPrivacy | Setting::Fullscreen => {
                        self.select_preference(PreferenceTab::Scenes);
                    }
                    Setting::Storage | Setting::Backups | Setting::Sharing | Setting::PathCheck => {
                        self.select_preference(PreferenceTab::Data);
                        self.backups_open = field == Setting::Backups;
                    }
                    Setting::GesturePacks => {
                        self.open_gesture_rule(0, None);
                        self.packs_open = true;
                    }
                    Setting::Setup => {
                        if let Err(error) = self.open_setup() {
                            self.error = format!("{error:#}");
                        } else {
                            self.submit(Job::RefreshLegacy);
                        }
                        cx.notify();
                        return;
                    }
                    _ => {}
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
            Target::App(name) => {
                self.app = name;
                win.focus(&self.app_focus, cx);
                cx.notify();
                return;
            }
            Target::AppTrial(name) => {
                if let Err(error) = self.prepare_trial(&name) {
                    self.error = format!("{error:#}");
                }
            }
            Target::InheritedGesture { app, rule } => {
                if let Err(error) = self.offer_app_gesture(&app, 0, rule) {
                    self.error = format!("{error:#}");
                }
            }
            Target::Gesture { scope, rule } => {
                let shared = scope
                    .checked_sub(1)
                    .and_then(|index| self.draft.gesture.app_groups.get(index))
                    .filter(|group| group.match_apps.len() > 1);
                if let (Some(app), Some(index), Some(group)) = (app_match, rule, shared)
                    && group
                        .match_apps
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(&app))
                    && group.rules.get(index).is_some_and(|binding| binding.valid)
                {
                    if let Err(error) = self.offer_app_gesture(&app, scope, index) {
                        self.error = format!("{error:#}");
                    }
                } else {
                    self.trial_app = None;
                    self.gesture_groups_open = rule.is_none() && scope > 0;
                    self.open_gesture_rule(scope, rule);
                }
            }
            Target::Template(index) => {
                self.trial_app = None;
                self.choose_template(index);
            }
            Target::GestureTriggers => self.gesture_triggers_open = true,
            Target::InputDiagnosis => {
                self.open_diagnosis(None);
                self.trial_app = app_match;
            }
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
            Target::Json => {
                self.select_preference(PreferenceTab::Data);
                self.config_advanced = true;
                self.json = true;
                self.page_scroll.scroll_to_bottom();
            }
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
            Command::CoreStart => self.start_core(),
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
                if let Err(error) = self.run_scenario_command(&name) {
                    self.error = format!("{error:#}");
                }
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
            self.search_cache = Some((palette.index, Instant::now()));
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
        self.finish_slider();
        let mut index = self
            .search_cache
            .take()
            .map_or_else(|| search::Index::new(&self.draft), |(index, _)| index);
        self.query = Some(SearchPalette {
            text: String::new(),
            scope: cx.focus_handle(),
            close: cx.focus_handle(),
            field: field.clone(),
            previous_focus: win.focused(cx),
            matches: index.matches(&self.draft, ""),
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
                    p.text = field.read(cx).value().to_string();
                    p.matches = p.index.matches(&s.draft, &p.text);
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

    pub(super) fn palette_key(
        &mut self,
        key: &Keystroke,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &mut self.query else { return };
        match key.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.close_search(win, cx);
                return;
            }
            "enter"
                if !p.close.is_focused(win)
                    && !p.field.read(cx).focus_handle(cx).is_focused(win) =>
            {
                if let Some(&index) = p.matches.get(p.selected) {
                    let hit = &p.index.entries[index];
                    if hit.toggle_module().is_some() {
                        let target = hit.target.clone();
                        cx.stop_propagation();
                        self.jump(target, win, cx);
                    }
                }
                return;
            }
            "up" => p.select(p.selected.saturating_sub(1)),
            "down" => p.select(p.selected + 1),
            "pageup" => p.select(p.selected.saturating_sub(8)),
            "pagedown" => p.select(p.selected + 8),
            "tab" => {
                let reverse = key.modifiers.shift;
                let input = p.field.read(cx).focus_handle(cx);
                if reverse && input.is_focused(win) {
                    win.focus(&p.close, cx);
                } else if !reverse && p.close.is_focused(win) {
                    win.focus(&input, cx);
                } else if reverse {
                    win.focus_prev(cx);
                } else {
                    win.focus_next(cx);
                }
                if !p.scope.contains_focused(win, cx) {
                    win.focus(if reverse { &p.close } else { &input }, cx);
                }
            }
            _ => return,
        }
        if key.key != "tab" && !p.field.read(cx).focus_handle(cx).is_focused(win) {
            p.field.update(cx, |field, cx| field.focus(win, cx));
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
        let selected = p
            .matches
            .get(p.selected)
            .map(|&index| &p.index.entries[index]);
        let selected_target = selected.map(|hit| &hit.target);
        let trial_app = match selected_target {
            Some(Target::AppTrial(name) | Target::InheritedGesture { app: name, .. }) => {
                Some(name.as_str())
            }
            _ => None,
        };
        let scenario = match selected_target {
            Some(Target::Command(search::Command::Scenario(name))) => Some(name.as_str()),
            _ => None,
        };
        let selected_is_command = matches!(selected_target, Some(Target::Command(_)));
        let selected_module = selected.and_then(search::Hit::toggle_module);
        let results = uniform_list(
            "search-results",
            count,
            cx.processor(|s, range: std::ops::Range<usize>, _, cx| {
                let Some(p) = &s.query else { return vec![] };
                let query = &p.text;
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
                        let highlights = highlight_ranges(&hit.title, query, primary);
                        row()
                            .id(("result", i))
                            .w_full()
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
            .tab_group()
            .track_focus(&p.scope)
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
                            .track_focus(&p.close)
                            .tab_index(1)
                            .compact()
                            .label("Esc")
                            .on_click(cx.listener(|s, _, w, c| s.close_search(w, c))),
                    ),
            )
            .when(count > 0, |d| d.child(results))
            .when(count == 0, |dialog| {
                dialog.child(
                    row()
                        .p_3()
                        .child(note("没有匹配的设置", cx).flex_1())
                        .child(
                            Button::new("clear-query")
                                .compact()
                                .label("清空搜索")
                                .on_click(cx.listener(|settings, _, window, cx| {
                                    if let Some(query) = &settings.query {
                                        query.field.update(cx, |field, cx| {
                                            field.set_value("", window, cx);
                                            field.focus(window, cx);
                                        });
                                    }
                                })),
                        ),
                )
            })
            .when_some(scenario, |dialog, name| {
                dialog.child(note(self.scenario_command_preview(name), cx).px_1())
            })
            .when_some(trial_app, |dialog, app| {
                let policy = self.draft.module_policy(ModuleId::MouseGesture, app);
                dialog.child(
                    row()
                        .px_1()
                        .child(note(views::app_rules::rule_status(policy), cx).flex_1())
                        .when_some(self.gesture_fix(app, cx), |line, fix| line.child(fix)),
                )
            })
            .child(
                row()
                    .pt_2()
                    .px_1()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(note(
                        if p.text.trim().is_empty() {
                            "快速前往".to_owned()
                        } else {
                            format!("{count} 个结果")
                        },
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(kbd("↑ ↓", cx))
                    .child(note("选择", cx))
                    .when_some(selected_module, |line, id| {
                        line.child(
                            Switch::new("palette-toggle")
                                .checked(self.draft.modules.get(&id).copied().unwrap_or(false))
                                .label(id.label())
                                .accessibility_label(format!("全局开关：{}", id.label()))
                                .on_change(cx.listener(move |settings, _, _, cx| {
                                    settings.toggle_module_from_search(id, cx)
                                })),
                        )
                    })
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
