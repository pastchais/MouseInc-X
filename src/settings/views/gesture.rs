use super::*;
use crate::config::{Action, GestureAppGroup, GestureRule};
use crate::gesture::trigger::{self, Button as GestureButton, Trigger};
use crate::gesture::{edit, recognizer, resolver};
use crate::settings::gesture_canvas::Trial;
use crate::settings::gif_player::Source;
use crate::settings::schemes;
use component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::base::ScrollBounce;
use std::{
    cell::{Cell, OnceCell},
    collections::BTreeMap,
    rc::Rc,
};

pub(super) fn mouse_button_label(button: GestureButton) -> &'static str {
    match button {
        GestureButton::Right => "鼠标右键",
        GestureButton::Middle => "鼠标中键",
        GestureButton::X1 => "X1",
        GestureButton::X2 => "X2",
    }
}

pub(super) const MOUSE_BUTTONS: [GestureButton; 4] = [
    GestureButton::Right,
    GestureButton::X1,
    GestureButton::X2,
    GestureButton::Middle,
];
pub(super) const MODIFIERS: [(u8, &str); 4] = [
    (trigger::CTRL, "Ctrl"),
    (trigger::SHIFT, "Shift"),
    (trigger::ALT, "Alt"),
    (trigger::WIN, "Win"),
];

pub(super) fn trigger_label(gesture: &config::GestureConfig) -> String {
    let mut enabled = gesture.triggers.iter().filter(|binding| binding.enabled);
    let Some(binding) = enabled.next() else {
        return "未启用触发键".into();
    };
    let count = enabled.count() + 1;
    if count > 1 {
        return format!("{count} 个触发组合");
    }
    let mut keys: Vec<_> = MODIFIERS
        .iter()
        .filter(|(flag, _)| binding.modifiers & *flag != 0)
        .map(|(_, name)| *name)
        .collect();
    keys.push(mouse_button_label(binding.button));
    keys.join(" + ")
}

pub(super) fn thumbnail(points: &[[f32; 2]], cx: &App) -> Div {
    let tile = div().size(px(34.)).flex_shrink_0();
    if points.len() < 2 {
        return tile
            .flex()
            .items_center()
            .justify_center()
            .child(note("—", cx));
    }
    tile.child(gesture_canvas::trace_preview(points, true, cx))
}

fn gesture_mapping(source: Div, action: Option<&Action>, cx: &App) -> Div {
    let result = match action {
        Some(Action::SendKeys { keys }) if !keys.trim().is_empty() => {
            keycaps(keys, cx).flex_wrap().justify_center()
        }
        Some(action) => div()
            .min_w_0()
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .child(Settings::action_label(action)),
        None => note("无动作", cx),
    };
    gesture_canvas::preview_surface(cx)
        .flex()
        .h(px(116.))
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .child(div().h_full().w(relative(0.42)).child(source))
        .child(
            Icon::empty()
                .data(icon!("M3 12h18m-7-7 7 7-7 7"))
                .size(px(20.))
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            row()
                .flex_1()
                .min_w_0()
                .px_2()
                .justify_center()
                .overflow_hidden()
                .child(result),
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GestureRow {
    Rule(usize),
    InheritedHeading(usize),
    Inherited(usize),
    Empty,
    TemplateHeading,
    Template(usize),
}

#[derive(Clone, Copy)]
struct Similarity {
    selected: usize,
    matched: Option<(usize, f32)>,
}

pub(in crate::settings) struct ScopeCache {
    scope: usize,
    effective: Rc<BTreeMap<String, resolver::ResolvedRule>>,
    filter: String,
    rows: Rc<Vec<GestureRow>>,
    packs: OnceCell<Vec<Result<String, String>>>,
    similarity: Cell<Option<Similarity>>,
}

impl ScopeCache {
    fn list<'a>(cache: &'a mut Option<Self>, cfg: &Config, scope: usize, filter: &str) -> &'a Self {
        if cache.as_ref().is_some_and(|entry| entry.scope != scope) {
            *cache = None;
        }
        let entry = cache.get_or_insert_with(|| Self {
            scope,
            effective: Rc::new(resolver::resolve_scope(cfg, scope)),
            filter: String::new(),
            rows: Rc::default(),
            packs: OnceCell::new(),
            similarity: Cell::new(None),
        });
        if entry.filter != filter || entry.rows.is_empty() {
            entry.filter = filter.to_owned();
            entry.rows = Rc::new(gesture_rows(&cfg.gesture, scope, &entry.effective, filter));
        }
        entry
    }

    fn similar(&self, gesture: &config::GestureConfig, index: usize) -> Option<(usize, f32)> {
        if let Some(last) = self.similarity.get().filter(|last| last.selected == index) {
            return last.matched;
        }
        let selected = gesture.templates.get(index)?;
        let scores = recognizer::recognize(&selected.points, &gesture.templates);
        let matched = edit::similar_template(
            &selected.sign,
            &scores,
            recognizer::threshold(gesture.sensitive),
        )
        .and_then(|candidate| {
            let target = gesture
                .templates
                .iter()
                .position(|template| template.sign == candidate.sign)?;
            Some((target, candidate.score))
        });
        self.similarity.set(Some(Similarity {
            selected: index,
            matched,
        }));
        matched
    }
}

fn contains_filter(label: &str, filter: &str) -> bool {
    if label.contains(filter) {
        return true;
    }
    if label.is_ascii() {
        return filter.is_ascii()
            && label
                .as_bytes()
                .windows(filter.len())
                .any(|part| part.eq_ignore_ascii_case(filter.as_bytes()));
    }
    label.chars().any(char::is_uppercase) && label.to_lowercase().contains(filter)
}

fn gesture_rows(
    gesture: &config::GestureConfig,
    scope: usize,
    effective: &BTreeMap<String, resolver::ResolvedRule>,
    filter: &str,
) -> Vec<GestureRow> {
    let matches = |rule: &GestureRule| {
        filter.is_empty()
            || contains_filter(&rule.sign, filter)
            || contains_filter(&rule.name, filter)
    };
    let rules = edit::rules(gesture, scope);
    let mut rows = Vec::with_capacity(rules.len() + gesture.templates.len() + 2);
    for (index, rule) in rules.iter().enumerate() {
        if matches(rule) {
            rows.push(GestureRow::Rule(index));
        }
    }
    if scope > 0 {
        let header = rows.len();
        rows.push(GestureRow::InheritedHeading(0));
        for resolved in effective.values() {
            if resolved.scope == 0 && matches(&resolved.rule) {
                rows.push(GestureRow::Inherited(resolved.index));
            }
        }
        let count = rows.len() - header - 1;
        if count > 0 {
            rows[header] = GestureRow::InheritedHeading(count);
        } else {
            rows.pop();
        }
    }
    if rows.is_empty() {
        rows.push(GestureRow::Empty);
    }
    rows.push(GestureRow::TemplateHeading);
    for (index, template) in gesture.templates.iter().enumerate() {
        if contains_filter(&template.sign, filter) {
            rows.push(GestureRow::Template(index));
        }
    }
    rows
}

impl Settings {
    pub(in crate::settings) fn trigger_editor(&self, scope: usize, cx: &Context<Self>) -> Div {
        let gesture = &self.draft.gesture;
        let target = scope
            .checked_sub(1)
            .map(|i| gesture.app_groups[i].name.clone());
        let mut editor = col().gap_2().child(
            row()
                .flex_wrap()
                .child(heading("手势触发键"))
                .child(div().flex_1())
                .child(button(
                    cx,
                    "gesture-add-trigger",
                    "添加组合",
                    move |s| {
                        let gestures = &mut s.draft.gesture;
                        for mask in 0..=15 {
                            for button in MOUSE_BUTTONS {
                                if !gestures
                                    .triggers
                                    .iter()
                                    .any(|t| t.button == button && t.modifiers == mask)
                                {
                                    gestures.triggers.push(Trigger {
                                        enabled: false,
                                        button,
                                        modifiers: mask,
                                        group: target.clone(),
                                    });
                                    return Ok(());
                                }
                            }
                        }
                        bail!("所有按键组合均已配置")
                    },
                )),
        );
        for (index, binding) in gesture.triggers.iter().enumerate() {
            let mut buttons = segment_group(cx);
            for mouse in MOUSE_BUTTONS {
                buttons = buttons.child(segment(
                    cx,
                    format!("trigger-{index}-{mouse:?}"),
                    mouse_button_label(mouse),
                    binding.button == mouse,
                    move |s| {
                        let gesture = &mut s.draft.gesture;
                        let previous = gesture.triggers[index].button;
                        gesture.triggers[index].button = mouse;
                        if let Err(error) = gesture.validate_triggers() {
                            gesture.triggers[index].button = previous;
                            return Err(error);
                        }
                        Ok(())
                    },
                ));
            }
            let mut entry = row()
                .flex_wrap()
                .child(toggle(
                    cx,
                    format!("trigger-enabled-{index}"),
                    format!("启用触发键 {}", index + 1),
                    binding.enabled,
                    move |s, value| {
                        s.draft.gesture.triggers[index].enabled = value;
                    },
                ))
                .child(buttons);
            for (flag, label) in MODIFIERS {
                entry = entry.child(pill_chip(
                    cx,
                    format!("trigger-{index}-mod-{flag}"),
                    label,
                    binding.modifiers & flag != 0,
                    move |s| {
                        let gesture = &mut s.draft.gesture;
                        gesture.triggers[index].modifiers ^= flag;
                        if let Err(error) = gesture.validate_triggers() {
                            gesture.triggers[index].modifiers ^= flag;
                            return Err(error);
                        }
                        Ok(())
                    },
                ));
            }
            let mut assignment = row().flex_wrap().child(note("使用", cx)).child(pill_chip(
                cx,
                format!("trigger-auto-{index}"),
                "按应用切换",
                binding.group.is_none(),
                move |s| {
                    s.draft.gesture.triggers[index].group = None;
                    Ok(())
                },
            ));
            for (group_index, group) in gesture.app_groups.iter().enumerate() {
                let name = group.name.clone();
                assignment = assignment.child(pill_chip(
                    cx,
                    format!("trigger-{index}-group-{group_index}"),
                    name.clone(),
                    binding.group.as_ref() == Some(&name),
                    move |s| {
                        s.draft.gesture.triggers[index].group = Some(name.clone());
                        Ok(())
                    },
                ));
            }
            editor = editor.child(
                col()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(entry.child(div().flex_1()).child(link_btn(
                        cx,
                        format!("trigger-remove-{index}"),
                        "删除组合",
                        move |s| {
                            s.draft.gesture.triggers.remove(index);
                            Ok(())
                        },
                    )))
                    .child(assignment),
            );
        }
        editor
    }

    fn import_gestures(&mut self, path: &std::path::Path) -> Result<()> {
        let (gesture, report) = config::legacy_import::import(path)?;
        let mut next = self.draft.clone();
        next.gesture = gesture;
        next.gesture_packs.clear();
        self.review_changes(next)?;
        self.toast(format!(
            "待导入 {} 个模板和 {} 条规则，{} 条动作待适配",
            report.templates,
            report.global_rules + report.app_rules,
            report.unsupported.len()
        ));
        Ok(())
    }
    fn choose_scope(&mut self, scope: usize) {
        if self.gesture_scope == Some(scope) {
            return;
        }
        self.pending_global_pack = None;
        if self.gesture_tab == 0 {
            self.controls.repair_template = None;
            // 模板和试画属于所有应用，切组时只替换组内表单，方便用同一笔对比。
            self.gesture_scope = Some(scope);
            self.controls.inputs.remove("新的应用组名称");
            self.controls.selects.remove("gesture-scope");
            self.controls.inputs.remove("匹配进程如 chrome.exe");
            self.recording_preview = self.gesture_points.len() >= 2;
            return;
        }
        self.open_gesture_rule(scope, None);
    }
    pub(in crate::settings) fn open_gesture_rule(&mut self, scope: usize, index: Option<usize>) {
        self.gesture_scope = Some(scope);
        self.pending_global_pack = None;
        self.choose_rule(index);
    }

    fn global_pack_preview(&self, pack: schemes::Pack) -> Result<schemes::Preview> {
        let options = schemes::Options {
            source: schemes::Source::Pack(pack),
            ..schemes::Options::default()
        };
        schemes::preview_global(&self.draft, &options)
    }

    fn global_pack_status(&self, pack: schemes::Pack) -> Result<String> {
        let plan = self.global_pack_preview(pack)?;
        let total = plan.rows.len();
        let configured = plan.rows.iter().filter(|row| row.same).count();
        Ok(format!("已配置 {configured}/{total} 条"))
    }

    fn global_pack_row(&self, item: &schemes::Row, cx: &Context<Self>) -> Div {
        let status = if item.same {
            "已有"
        } else if item.conflict {
            "冲突"
        } else {
            "新增"
        };
        let detail = if item.conflict && !item.same {
            format!("原：{} → 新：{}", item.current, item.proposed)
        } else {
            item.proposed.clone()
        };
        row()
            .items_start()
            .child(kbd(schemes::gesture_label(&item.sign), cx))
            .child(col().gap_0().flex_1().child(note(detail, cx)))
            .child(note(status, cx))
    }

    fn apply_global_pack(&mut self, pack: schemes::Pack, overwrite: bool) -> Result<()> {
        let mut options = schemes::Options {
            source: schemes::Source::Pack(pack),
            ..schemes::Options::default()
        };
        if overwrite {
            let preview = schemes::preview_global(&self.draft, &options)?;
            for row in preview.rows.iter().filter(|row| row.conflict && !row.same) {
                options
                    .choices
                    .insert(row.rename.as_ref().unwrap_or(&row.sign).clone(), true);
            }
        }
        let plan = schemes::preview_global(&self.draft, &options)?;
        ensure!(plan.draft != self.draft, "没有可写入的变更");
        config::validate(&plan.draft)?;
        let skipped = plan
            .rows
            .iter()
            .filter(|row| row.conflict && !row.same && !row.selected)
            .count();
        let label = if skipped > 0 {
            format!("已套用「{}」· 跳过 {} 条冲突", pack.label(), skipped)
        } else {
            format!(
                "已套用「{}」· 更新 {} 条",
                pack.label(),
                plan.added + plan.replaced
            )
        };
        let before = self.draft.clone();
        self.pending_global_pack = None;
        self.draft = plan.draft;
        self.gesture_rule = None;
        self.gesture_template = None;
        self.clear_controls();
        self.commit_replaced(before, label);
        Ok(())
    }
    fn choose_rule(&mut self, rule: Option<usize>) {
        self.gesture_rule = rule;
        self.gesture_template = None;
        self.gesture_tab = 1;
        self.gesture_action = 0;
        if self.trial_app.is_none() {
            self.gesture_points.clear();
        }
        self.gesture_drawing = false;
        self.recording_preview = false;
        self.clear_controls();
    }
    pub(in crate::settings) fn choose_template(&mut self, index: Option<usize>) {
        self.choose_rule(None);
        self.gesture_tab = 0;
        self.gesture_template = index;
    }
    pub(in crate::settings) fn bind_gesture(
        &mut self,
        scope: usize,
        sign: Option<&str>,
    ) -> Result<()> {
        let previous_len = edit::rules(&self.draft.gesture, scope).len();
        let index = edit::new_rule(&mut self.draft.gesture, scope, sign)?;
        self.open_gesture_rule(scope, Some(index));
        if index == previous_len && scope > 0 {
            self.toast("已新建本组规则，启用后生效");
        }
        Ok(())
    }
    pub(in crate::settings) fn gesture_switch(
        &self,
        scope: usize,
        index: usize,
        cx: &Context<Self>,
    ) -> Switch {
        let rule = &edit::rules(&self.draft.gesture, scope)[index];
        let sign = rule.sign.clone();
        Switch::new(SharedString::from(format!("gesture-valid-{scope}-{index}")))
            .checked(rule.valid)
            .accessibility_label(format!("启用手势 {}", rule.name))
            .on_change(cx.listener(move |s, enabled, _, cx| {
                if s.busy {
                    return;
                }
                match edit::update_binding(&mut s.draft.gesture, scope, index, &sign, *enabled) {
                    Ok(()) => s.changed(),
                    Err(error) => s.error = error.to_string(),
                }
                cx.notify();
            }))
    }
    fn open_gif_preview(&mut self, sign: &str, name: &str, cx: &mut Context<Self>) {
        self.gesture_gif = Some(Source {
            sign: sign.to_owned(),
            label: name.to_owned(),
            points: self.template_points(sign).to_vec(),
            theme: self.draft.theme.clone(),
        });
        cx.notify();
    }
    fn gif_thumb(
        &self,
        key: String,
        sign: &str,
        name: &str,
        points: &[[f32; 2]],
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let sign = sign.to_owned();
        let name = name.to_owned();
        div()
            .id(SharedString::from(format!("gif-thumb-{key}")))
            .cursor_pointer()
            .rounded_md()
            .child(thumbnail(points, cx))
            .on_click(cx.listener(move |s, _, _, cx| {
                cx.stop_propagation();
                s.open_gif_preview(&sign, &name, cx);
            }))
    }
    pub(in crate::settings) fn gif_modal(
        &mut self,
        source: Source,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.gif_modal_player.is_none() {
            self.gif_modal_player = Some(cx.new(|_| gif_player::Player::new()));
        }
        let player = self.gif_modal_player.clone().unwrap();
        let title = if source.label.is_empty() {
            source.sign.clone()
        } else {
            format!("{} · {}", source.sign, source.label)
        };
        let panel = self.gif_panel_for(player, source, win, cx);
        let close = Button::new("gif-modal-close")
            .compact()
            .label("关闭")
            .accessibility_label("关闭手势预览")
            .on_click(cx.listener(|s, _, win, cx| s.close_gesture_gif(win, cx)));
        let pal = BrandPalette::for_theme(&self.draft.theme, cx.theme().is_dark());
        let modal = card(cx)
            .w(px(420.))
            .gap_2()
            .rounded(px(overlay_radius(cx)))
            .shadow(overlay_shadow(cx, true))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
            )
            .child(
                row()
                    .justify_between()
                    .child(heading(title).min_w_0().truncate())
                    .child(close),
            )
            .child(panel);
        let modal: AnyElement = if let Some(duration) = overlay_motion(cx, pal.motion_fast_ms) {
            modal
                .with_animation(
                    "gif-modal-in",
                    Animation::new(duration).with_easing(|t| 1. - (1. - t).powi(3)),
                    |el, progress| {
                        el.opacity(0.6 + 0.4 * progress)
                            .mt(px(8. * (1. - progress)))
                    },
                )
                .into_any_element()
        } else {
            modal.into_any_element()
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x090e164d))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _: &MouseDownEvent, win, cx| s.close_gesture_gif(win, cx)),
            )
            .child(modal)
    }
    fn template_points(&self, sign: &str) -> &[[f32; 2]] {
        self.draft
            .gesture
            .templates
            .iter()
            .find(|t| t.sign.eq_ignore_ascii_case(sign))
            .map_or(&[], |t| t.points.as_slice())
    }
    fn preview_source(
        &self,
        effective: &BTreeMap<String, resolver::ResolvedRule>,
        trial: &Trial,
        cx: &App,
    ) -> Option<Source> {
        let theme = self.draft.theme.clone();
        if self.recording_preview {
            let typed = self
                .controls
                .inputs
                .get("模板名称")
                .map(|f| f.read(cx).value().trim().to_owned());
            let sign = typed
                .filter(|v| !v.is_empty())
                .or_else(|| trial.matched().map(|c| c.sign.clone()))
                .unwrap_or_else(|| "CUSTOM".into());
            let label = trial
                .matched()
                .filter(|candidate| candidate.sign.eq_ignore_ascii_case(&sign))
                .and_then(|_| resolver::get_rule(effective, &sign))
                .map(|r| r.rule.name.clone())
                .unwrap_or_default();
            return Some(Source {
                sign,
                label,
                points: self.gesture_points.clone(),
                theme,
            });
        }
        if let Some(tpl) = self
            .gesture_template
            .and_then(|i| self.draft.gesture.templates.get(i))
        {
            return Some(Source {
                sign: tpl.sign.clone(),
                points: tpl.points.clone(),
                label: String::new(),
                theme,
            });
        }
        None
    }

    fn preview_row(&self, sign: &str, name: &str, cx: &Context<Self>) -> impl IntoElement + use<> {
        let hover_bg = cx.theme().accent;
        let click = (sign.to_string(), name.to_string());
        row()
            .id(SharedString::from(format!("preview-{sign}")))
            .p_2()
            .rounded_md()
            .flex_1()
            .min_w_0()
            .cursor_pointer()
            .hover(move |d| d.bg(hover_bg))
            .child(self.gif_thumb(
                format!("preview-{sign}"),
                sign,
                name,
                self.template_points(sign),
                cx,
            ))
            .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.open_gif_preview(&click.0, &click.1, cx);
            }))
    }
    fn gesture_groups(
        &mut self,
        selected_scope: usize,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (group_input, group_name) = self.new_name("新应用组名称", win, cx);
        let mut groups = card(cx)
            .gap_2()
            .child(row().child(group_input).child(button(
                cx,
                "add-gesture-group",
                "新建应用组",
                move |state| {
                    edit::check_group_name(&state.draft.gesture, None, &group_name)?;
                    state.draft.gesture.app_groups.push(GestureAppGroup {
                        name: group_name.clone(),
                        match_apps: vec![],
                        ignore_global: false,
                        rules: vec![],
                    });
                    state.controls.inputs.remove("新应用组名称");
                    state.choose_scope(state.draft.gesture.app_groups.len());
                    Ok(())
                },
            )));

        if selected_scope > 0 {
            let gidx = selected_scope - 1;
            let (app_in, app_val) = self.new_name("匹配进程如 chrome.exe", win, cx);
            let (rename, next_name) = self.new_name("新的应用组名称", win, cx);
            let group = &self.draft.gesture.app_groups[gidx];
            let mut gbox = col()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    row()
                        .flex_wrap()
                        .child(rename)
                        .child(button(cx, "rename-group", "重命名", move |s| {
                            edit::check_group_name(&s.draft.gesture, Some(gidx), &next_name)?;
                            let previous = &s.draft.gesture.app_groups[gidx].name;
                            for trigger in &mut s.draft.gesture.triggers {
                                if trigger.group.as_ref() == Some(previous) {
                                    trigger.group = Some(next_name.clone());
                                }
                            }
                            s.draft.gesture.app_groups[gidx].name = next_name.clone();
                            s.controls.inputs.remove("新的应用组名称");
                            s.controls.selects.remove("gesture-scope");
                            Ok(())
                        }))
                        .child(note("忽略全局规则", cx))
                        .child(toggle(
                            cx,
                            format!("ignore-global-{gidx}"),
                            "忽略全局规则",
                            group.ignore_global,
                            move |s, v| s.draft.gesture.app_groups[gidx].ignore_global = v,
                        )),
                )
                .child(row().child(app_in).child(button(
                    cx,
                    "add-group-app",
                    "添加进程",
                    move |s| {
                        edit::add_process(&mut s.draft.gesture, gidx, &app_val)?;
                        s.controls.inputs.remove("匹配进程如 chrome.exe");
                        Ok(())
                    },
                )));
            let mut apps = row().flex_wrap();

            for (ai, app_name) in group.match_apps.iter().enumerate() {
                let label = match resolver::blocked_reason(&self.draft, app_name) {
                    Some(reason) => format!("{app_name} · {reason} ×"),
                    None => format!("{app_name} ×"),
                };
                apps = apps.child(tag_remove(
                    cx,
                    format!("rm-gapp-{gidx}-{ai}"),
                    label,
                    move |s| {
                        s.draft.gesture.app_groups[gidx].match_apps.remove(ai);
                        Ok(())
                    },
                ));
            }
            gbox = gbox.child(
                apps.child(div().flex_1()).child(
                    danger_btn(
                        cx,
                        "delete-gesture-group",
                        format!("删除组及 {} 条规则", group.rules.len()),
                        move |s| {
                            let name = &s.draft.gesture.app_groups[gidx].name;
                            ensure!(
                                !s.draft
                                    .gesture
                                    .triggers
                                    .iter()
                                    .any(|trigger| trigger.group.as_ref() == Some(name)),
                                "请先在触发键设置中解除「{name}」的绑定"
                            );
                            s.draft.gesture.app_groups.remove(gidx);
                            s.choose_scope(0);
                            Ok(())
                        },
                    )
                    .aria_label(format!(
                        "删除组 {} 及 {} 条规则",
                        group.name,
                        group.rules.len()
                    )),
                ),
            );
            groups = groups.child(gbox.w_full());
        }
        groups
    }

    fn gesture_packs(&self, selected_scope: usize, cx: &Context<Self>) -> Div {
        let mut packs = col().gap_2();
        if selected_scope == 0 {
            packs = packs.child(row().child(disclosure(
                cx,
                "toggle-gesture-packs",
                "手势包",
                self.packs_open,
                |state| {
                    state.packs_open = !state.packs_open;
                    state.pending_global_pack = None;
                    Ok(())
                },
            )));
        }
        if selected_scope == 0 && self.packs_open {
            let statuses = self
                .gesture_cache
                .as_ref()
                .expect("手势列表")
                .packs
                .get_or_init(|| {
                    schemes::Pack::ALL
                        .into_iter()
                        .map(|pack| {
                            self.global_pack_status(pack)
                                .map_err(|error| error.to_string())
                        })
                        .collect()
                });
            let mut pack_list = col().gap_1();
            for (pack, status) in schemes::Pack::ALL.into_iter().zip(statuses) {
                let label = pack.label();
                let title = format!("{} · {} 条", label, schemes::rule_count(pack));
                let status = match status {
                    Ok(status) => note(status.clone(), cx),
                    Err(error) => {
                        note(format!("预览失败：{error:#}"), cx).text_color(cx.theme().danger)
                    }
                };
                let examples = schemes::pack_examples(pack)
                    .into_iter()
                    .map(|(sign, name)| format!("{sign} {name}"))
                    .collect::<Vec<_>>()
                    .join("　");
                pack_list = pack_list.child(
                    row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            link_btn(cx, format!("global-pack-{pack:?}"), title, move |state| {
                                state.pending_global_pack = Some(pack);
                                Ok(())
                            })
                            .aria_label(format!(
                                "查看{}：{}",
                                pack.label(),
                                pack.description()
                            )),
                        )
                        .child(status)
                        .child(note(examples, cx)),
                );
            }
            packs = packs.child(pack_list);
            if let Some(pack) = self.pending_global_pack {
                let mut confirmation = col().gap_2();
                match self.global_pack_preview(pack) {
                    Ok(plan) => {
                        let conflicts = plan.rows.iter().filter(|entry| entry.conflict).count();
                        let existing = plan.rows.iter().filter(|entry| entry.same).count();
                        confirmation = confirmation.child(heading(format!(
                            "{} · 新增 {} · 冲突 {} · 已有 {}",
                            pack.label(),
                            plan.added,
                            conflicts,
                            existing
                        )));
                        let mut details = col().gap_1();
                        for item in &plan.rows {
                            details = details.child(self.global_pack_row(item, cx));
                        }
                        confirmation = confirmation.child(details);
                        let mut actions = row().flex_wrap();
                        if plan.added > 0 {
                            actions = actions.child(button(
                                cx,
                                "global-pack-skip",
                                if conflicts > 0 {
                                    "只添加新手势"
                                } else {
                                    "确认套用"
                                },
                                move |state| state.apply_global_pack(pack, false),
                            ));
                        }
                        if conflicts > 0 {
                            actions = actions.child(button(
                                cx,
                                "global-pack-overwrite",
                                "替换冲突并添加",
                                move |state| state.apply_global_pack(pack, true),
                            ));
                        }
                        confirmation = confirmation.child(actions);
                    }
                    Err(error) => confirmation = confirmation.child(note(error.to_string(), cx)),
                }
                packs = packs.child(card(cx).child(confirmation.child(row().child(link_btn(
                    cx,
                    "global-pack-cancel",
                    "收起",
                    |state| {
                        state.pending_global_pack = None;
                        Ok(())
                    },
                )))));
            }
        }
        let app_pack_target = self.trial_app.clone().or_else(|| {
            let index = selected_scope.checked_sub(1)?;
            self.draft
                .gesture
                .app_groups
                .get(index)?
                .match_apps
                .first()
                .cloned()
        });
        if let Some(app) = app_pack_target {
            packs = packs.child(row().child(button(
                cx,
                "gesture-packs",
                "从手势包添加",
                move |s| s.open_scheme(&app),
            )));
        }
        if let Some(builtin) = self.legacy.as_ref().cloned() {
            packs = packs.child(row().child(button(
                cx,
                "import-local-legacy",
                "导入本机 2.13.4 手势",
                move |state| state.import_gestures(&builtin),
            )));
        }
        packs
    }

    fn similar_template_link(&self, index: usize, cx: &Context<Self>) -> Option<Div> {
        let gesture = &self.draft.gesture;
        let (target, score) = self.gesture_cache.as_ref()?.similar(gesture, index)?;
        Some(
            row().min_w_0().child(
                link_btn(
                    cx,
                    "similar-template",
                    format!(
                        "相似轨迹 · {}（{:.0}%）",
                        gesture.templates[target].sign,
                        score * 100.
                    ),
                    move |settings| {
                        settings.trial_app = None;
                        settings.choose_template(Some(target));
                        Ok(())
                    },
                )
                .max_w(relative(1.))
                .truncate(),
            ),
        )
    }

    fn rule_panel(
        &mut self,
        selected_scope: usize,
        rule_idx: usize,
        rule: GestureRule,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut right = col().gap_2();
        let rule_label = rule.name.clone();
        if selected_scope == 0 && self.trial_app.is_some() {
            right = right.child(note("全局修改将影响所有继承此规则的应用", cx));
        } else if selected_scope > 0 {
            let apps = &self.draft.gesture.app_groups[selected_scope - 1].match_apps;
            if apps.len() > 1 {
                right = right.child(note(format!("共享组修改将影响 {}", apps.join("、")), cx));
            }
        }
        let name = self.input(
            "手势规则名称",
            rule.name.clone(),
            win,
            cx,
            move |s, v| {
                edit::rules_mut(&mut s.draft.gesture, selected_scope)[rule_idx].name = v;
            },
        );
        let sign = self.existing_select("gesture-sign").unwrap_or_else(|| {
            let mut sign_options = edit::signs(&self.draft.gesture);
            let sign_idx = sign_options
                .iter()
                .position(|sign| sign.eq_ignore_ascii_case(&rule.sign))
                .unwrap_or_else(|| {
                    sign_options.push(rule.sign.clone());
                    sign_options.len() - 1
                });
            let opts_clone = sign_options.clone();
            self.select(
                "gesture-sign",
                sign_options,
                sign_idx,
                win,
                cx,
                move |s, i| {
                    let enabled = edit::rules(&s.draft.gesture, selected_scope)[rule_idx].valid;
                    if let Err(error) = edit::update_binding(
                        &mut s.draft.gesture,
                        selected_scope,
                        rule_idx,
                        &opts_clone[i],
                        enabled,
                    ) {
                        s.controls.selects.remove("gesture-sign");
                        s.error = error.to_string();
                    }
                },
            )
        });
        right = right.child(
            row()
                .child(div().flex_1().min_w_0().child(name))
                .child(self.gesture_switch(selected_scope, rule_idx, cx))
                .child(
                    danger_btn(cx, "gesture-delete-rule", "删除规则", move |state| {
                        let rules = edit::rules_mut(&mut state.draft.gesture, selected_scope);
                        rules.remove(rule_idx);
                        let next = (!rules.is_empty()).then(|| rule_idx.min(rules.len() - 1));
                        state.choose_rule(next);
                        Ok(())
                    })
                    .aria_label(format!("删除手势规则 {rule_label}")),
                ),
        );
        let act_len = rule.actions.len();
        self.gesture_action = self.gesture_action.min(act_len.saturating_sub(1));
        let action = rule.actions.get(self.gesture_action);
        let mut binding = row()
            .child(note("手势", cx))
            .child(div().flex_1().min_w_0().child(sign));
        if let Some(index) = self
            .draft
            .gesture
            .templates
            .iter()
            .position(|template| template.sign.eq_ignore_ascii_case(&rule.sign))
        {
            let points = &self.draft.gesture.templates[index].points;
            let sign = rule.sign.clone();
            let label = rule.name.clone();
            right = right.child(gesture_mapping(
                gesture_canvas::trace_preview(points, false, cx),
                action,
                cx,
            ));
            if let Some(similar) = self.similar_template_link(index, cx) {
                right = right.child(similar);
            }
            binding = binding
                .child(button(cx, "gesture-redraw", "重绘", move |state| {
                    state.trial_app = None;
                    state.choose_template(Some(index));
                    Ok(())
                }))
                .child(
                    Button::new("gesture-preview-gif")
                        .compact()
                        .label("预览 GIF")
                        .on_click(cx.listener(move |state, _, _, cx| {
                            state.open_gif_preview(&sign, &label, cx);
                        })),
                );
        } else if let Some(direction) = edit::wheel_index(&rule.sign) {
            let wheel = row()
                .size_full()
                .justify_center()
                .child(
                    Icon::empty()
                        .data(icon!("M5 10a7 7 0 0 1 14 0v4a7 7 0 0 1-14 0zM12 7v4"))
                        .size(px(22.)),
                )
                .child(if direction == 0 { "上滚" } else { "下滚" });
            right = right.child(gesture_mapping(wheel, action, cx));
        } else {
            let missing = rule.sign.clone();
            let impact = edit::reference_scope(&self.draft.gesture, &missing);
            right = right.child(
                col()
                    .gap_1()
                    .child(
                        row()
                            .flex_wrap()
                            .child(
                                heading(format!("缺少模板 · {missing}"))
                                    .text_color(cx.theme().danger),
                            )
                            .child(button(
                                cx,
                                "gesture-repair",
                                "按原标识补画",
                                move |settings| {
                                    settings.trial_app = None;
                                    settings.choose_template(None);
                                    settings.controls.repair_template =
                                        Some((selected_scope, rule_idx, missing.clone()));
                                    Ok(())
                                },
                            )),
                    )
                    .child(note(
                        format!("补画影响：{impact}。改绑仅修改当前规则。"),
                        cx,
                    )),
            );
        }
        right = right.child(binding);
        let gesture = &self.draft.gesture;
        let related = edit::related_bindings(gesture, selected_scope, rule_idx);
        if !related.is_empty() {
            let mut links = row().min_w_0().flex_wrap().gap_1();
            for (scope, index) in related {
                let other = &edit::rules(gesture, scope)[index];
                let label = if scope != selected_scope {
                    if scope == 0 {
                        format!("覆盖全局 · {}", other.name)
                    } else {
                        let group = &gesture.app_groups[scope - 1];
                        format!("被「{}」覆盖 · {}", group.name, other.name)
                    }
                } else if !rule.valid || index < rule_idx {
                    format!("同组已绑定 · {}", other.name)
                } else {
                    format!("重复绑定 · {}", other.name)
                };
                links = links.child(
                    link_btn(
                        cx,
                        format!("related-rule-{scope}-{index}"),
                        label,
                        move |settings| {
                            settings.open_gesture_rule(scope, Some(index));
                            Ok(())
                        },
                    )
                    .max_w(relative(1.))
                    .truncate(),
                );
            }
            right = right.child(links);
        }

        let mut act_bar = row().flex_wrap().gap_1();
        if act_len > 1 {
            right = right.child(Self::action_tabs(
                &rule.actions,
                self.gesture_action,
                |settings, index| settings.gesture_action = index,
                cx,
            ));
        }
        act_bar = act_bar.child(link_btn(cx, "gact-add", "添加动作", move |s| {
            let list = &mut edit::rules_mut(&mut s.draft.gesture, selected_scope)[rule_idx].actions;
            list.push(Action::SendKeys {
                keys: "Ctrl+C".into(),
            });
            s.gesture_action = list.len() - 1;
            s.clear_controls();
            Ok(())
        }));
        if let Some(action) = action {
            let cur_ai = self.gesture_action;
            act_bar = act_bar.child(div().flex_1()).child(
                danger_btn(cx, "gact-del", "删除动作", move |s| {
                    let rule = &mut edit::rules_mut(&mut s.draft.gesture, selected_scope)[rule_idx];
                    rule.actions.remove(cur_ai);
                    if rule.actions.is_empty() {
                        rule.valid = false;
                    }
                    s.gesture_action = cur_ai.saturating_sub(1);
                    s.clear_controls();
                    Ok(())
                })
                .aria_label(format!("删除规则动作 {}", cur_ai + 1)),
            );
            right = right.child(self.action_editor(action.clone(), win, cx));
        }
        right.child(act_bar)
    }

    fn gesture_rule_row(
        &self,
        selected_scope: usize,
        index: usize,
        effective: &BTreeMap<String, resolver::ResolvedRule>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(rule) = edit::rules(&self.draft.gesture, selected_scope).get(index) else {
            return div().into_any_element();
        };
        let selected = self.gesture_rule == Some(index);
        let resolved = resolver::get_rule(effective, &rule.sign);
        let conflict = rule.valid && resolved.is_some_and(|r| !r.same_scope_conflicts.is_empty());
        let overridden_note = if selected_scope > 0 && rule.valid {
            resolved
                .filter(|resolved| resolved.index == index && !resolved.overridden.is_empty())
                .map(|r| format!("覆写 {}", r.overridden.join("、")))
        } else {
            None
        };
        let has_unsupported = rule
            .actions
            .iter()
            .any(|a| matches!(a, Action::LegacyUnsupported { .. }));
        let summary = match rule.actions.as_slice() {
            [Action::SendKeys { keys }] => keys.clone(),
            [action] => Self::action_summary(action),
            [] => "无动作".into(),
            actions => format!("{} 个动作", actions.len()),
        };
        let mut labels = col().gap_0().flex_1().child(
            row()
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(selected, |label| {
                            label
                                .text_color(cx.theme().sidebar_accent_foreground)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .child(if rule.name.is_empty() {
                            rule.sign.clone()
                        } else {
                            rule.name.clone()
                        }),
                )
                .when(summary != rule.name, |line| {
                    let result = if matches!(rule.actions.as_slice(), [Action::SendKeys { .. }]) {
                        compact_key(summary, cx)
                    } else {
                        note(summary, cx)
                    };
                    line.child(result.max_w(relative(0.49)).truncate())
                }),
        );
        let wheel = edit::wheel_index(&rule.sign);
        if wheel.is_none() && self.template_points(&rule.sign).is_empty() {
            labels = labels.child(note("缺少模板", cx).text_color(cx.theme().danger));
        }
        if let Some(overridden) = overridden_note {
            labels = labels.child(note(overridden, cx));
        }
        if conflict {
            labels = labels.child(note("重复绑定，首条生效", cx).text_color(cx.theme().danger));
        }
        if has_unsupported {
            labels = labels.child(note("旧版待适配", cx).text_color(cx.theme().danger));
        }
        let hover_bg = cx.theme().accent;
        let entry = row()
            .id(("grule-row", index))
            .px_2()
            .py_1()
            .min_h(px(42.))
            .min_w_0()
            .rounded_md()
            .flex_shrink_0()
            .cursor_pointer()
            .when(!rule.valid, |entry| {
                entry.text_color(cx.theme().muted_foreground)
            })
            .when(selected, |entry| entry.bg(cx.theme().sidebar_accent))
            .when(!selected, move |entry| {
                entry.hover(move |entry| entry.bg(hover_bg))
            })
            .on_click(cx.listener(move |state, _, _, cx| {
                if state.gesture_tab != 1 || state.gesture_rule != Some(index) {
                    state.choose_rule(Some(index));
                    cx.notify();
                }
            }));
        let entry = if let Some(direction) = wheel {
            let label = if direction == 0 { "轮↑" } else { "轮↓" };
            entry.child(
                row()
                    .w(px(34.))
                    .justify_center()
                    .text_color(cx.theme().primary)
                    .child(label),
            )
        } else {
            entry.child(self.gif_thumb(
                format!("rule-{selected_scope}-{index}"),
                &rule.sign,
                &rule.name,
                self.template_points(&rule.sign),
                cx,
            ))
        };
        entry.child(labels).into_any_element()
    }

    fn gesture_list_row(
        &self,
        selected_scope: usize,
        item: GestureRow,
        effective: &BTreeMap<String, resolver::ResolvedRule>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let scope_rules = edit::rules(&self.draft.gesture, selected_scope);
        match item {
            GestureRow::Rule(index) => self.gesture_rule_row(selected_scope, index, effective, cx),
            GestureRow::Empty => note("暂无规则", cx).into_any_element(),
            GestureRow::InheritedHeading(count) => div()
                .flex_shrink_0()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(note(format!("继承自全局的有效规则（{count} 条）"), cx))
                .into_any_element(),
            GestureRow::Inherited(index) => {
                let Some(rule) = self.draft.gesture.global_rules.get(index) else {
                    return div().into_any_element();
                };
                let sign = &rule.sign;
                let inherited_sign = sign.clone();
                let bound = edit::binding_index(scope_rules, sign).is_some();
                row()
                    .flex_shrink_0()
                    .min_w_0()
                    .justify_between()
                    .child(self.preview_row(sign, &rule.name, cx))
                    .child(button(
                        cx,
                        format!("local-{sign}"),
                        if bound {
                            "编辑本组"
                        } else {
                            "在本组覆盖"
                        },
                        move |s| s.bind_gesture(selected_scope, Some(&inherited_sign)),
                    ))
                    .into_any_element()
            }
            GestureRow::TemplateHeading => row()
                .justify_between()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .flex_shrink_0()
                .child(heading("手势模板"))
                .child(button(cx, "new-gesture-template", "新增模板", |s| {
                    s.trial_app = None;
                    s.choose_template(None);
                    Ok(())
                }))
                .into_any_element(),
            GestureRow::Template(index) => {
                let Some(template) = self.draft.gesture.templates.get(index) else {
                    return div().into_any_element();
                };
                let sign = template.sign.clone();
                let local = scope_rules
                    .iter()
                    .any(|r| r.sign.eq_ignore_ascii_case(&sign));
                let hover_bg = cx.theme().accent;
                row()
                    .flex_shrink_0()
                    .justify_between()
                    .child(
                        row()
                            .id(("gesture-template", index))
                            .flex_1()
                            .min_w_0()
                            .p_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |d| d.bg(hover_bg))
                            .when(self.gesture_template == Some(index), |d| {
                                d.bg(cx.theme().sidebar_accent)
                            })
                            .child(self.gif_thumb(
                                format!("tpl-{index}"),
                                &template.sign,
                                "",
                                &template.points,
                                cx,
                            ))
                            .child(div().min_w_0().truncate().child(template.sign.clone()))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.trial_app = None;
                                s.choose_template(Some(index));
                                cx.notify();
                            })),
                    )
                    .child(link_btn(
                        cx,
                        format!("bind-template-{index}"),
                        if local {
                            "编辑规则"
                        } else {
                            "绑定动作"
                        },
                        move |s| s.bind_gesture(selected_scope, Some(&sign)),
                    ))
                    .into_any_element()
            }
        }
    }

    pub fn gesture(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        if let Some((app, rule)) = &self.gesture_choice {
            return card(cx)
                .child(heading(format!(
                    "{app} · {} · {}",
                    rule.rule.name, rule.rule.sign
                )))
                .child(self.app_rule_actions(app, rule, cx))
                .child(link_btn(cx, "cancel-rule-choice", "返回试画", |state| {
                    state.gesture_choice = None;
                    Ok(())
                }));
        }
        let selected_scope = self
            .gesture_scope
            .unwrap_or(0)
            .min(self.draft.gesture.app_groups.len());
        self.gesture_scope = Some(selected_scope);
        let rule_count = edit::rules(&self.draft.gesture, selected_scope).len();
        self.gesture_template = self
            .gesture_template
            .filter(|index| *index < self.draft.gesture.templates.len());
        if self.gesture_tab == 1 {
            self.gesture_rule = self
                .gesture_rule
                .filter(|index| *index < rule_count)
                .or_else(|| (rule_count > 0).then_some(0));
        }
        let mut header = col().gap_3().child(
            row()
                .flex_wrap()
                .child(note("触发键", cx))
                .child(button(
                    cx,
                    "gesture-trigger-options",
                    trigger_label(&self.draft.gesture),
                    |state| {
                        state.gesture_triggers_open = !state.gesture_triggers_open;
                        Ok(())
                    },
                ))
                .child(self.diagnosis_button(None, cx))
                .child(div().mx(px(8.)).w(px(1.)).h(px(20.)).bg(cx.theme().border))
                .child("显示轨迹")
                .child(toggle(
                    cx,
                    "g-trace",
                    "显示轨迹",
                    self.draft.gesture.draw_trace,
                    |state, enabled| {
                        state.draft.gesture.draw_trace = enabled;
                    },
                ))
                .child(div().flex_1())
                .child(practice_button(cx, practice::Kind::Gesture(selected_scope)))
                .child(
                    button(cx, "add-gesture-rule", "+ 新建手势", move |state| {
                        state.bind_gesture(selected_scope, None)
                    })
                    .primary(),
                ),
        );
        if self.legacy_running && self.draft.needs_listener(ModuleId::MouseGesture) {
            header = header.child(
                div()
                    .text_color(cx.theme().danger)
                    .child("原版 MouseInc 正在运行，请先暂停原版手势，避免右键冲突。"),
            );
        }
        let mut scope_names = vec!["全局规则".to_owned()];
        scope_names.extend(
            self.draft
                .gesture
                .app_groups
                .iter()
                .map(|group| format!("应用组 · {}", group.name)),
        );
        let scope = self.select(
            "gesture-scope",
            scope_names,
            selected_scope,
            win,
            cx,
            |state, index| {
                state.choose_scope(index);
            },
        );
        let scopes = row()
            .child(div().w(px(192.)).child(scope))
            .child(disclosure(
                cx,
                "gesture-groups",
                "管理应用组",
                self.gesture_groups_open,
                |state| {
                    state.gesture_groups_open = !state.gesture_groups_open;
                    Ok(())
                },
            ));

        let tabs = segment_group(cx)
            .child(
                segment(
                    cx,
                    "gtab-pad",
                    "试画与模板",
                    self.gesture_tab == 0,
                    |s| {
                        if s.gesture_tab != 0 {
                            let scope = s.gesture_scope.unwrap_or(0);
                            let template = s
                                .gesture_rule
                                .and_then(|i| edit::rules(&s.draft.gesture, scope).get(i))
                                .and_then(|rule| {
                                    s.draft.gesture.templates.iter().position(|template| {
                                        template.sign.eq_ignore_ascii_case(&rule.sign)
                                    })
                                });
                            s.choose_template(template);
                        }
                        Ok(())
                    },
                )
                .flex_1(),
            )
            .child(
                segment(
                    cx,
                    "gtab-edit",
                    "规则与动作",
                    self.gesture_tab == 1,
                    |s| {
                        if s.gesture_tab != 1 {
                            let scope = s.gesture_scope.unwrap_or(0);
                            let rule = s
                                .gesture_template
                                .and_then(|i| s.draft.gesture.templates.get(i))
                                .and_then(|t| {
                                    edit::binding_index(
                                        edit::rules(&s.draft.gesture, scope),
                                        &t.sign,
                                    )
                                });
                            s.choose_rule(rule);
                        }
                        Ok(())
                    },
                )
                .flex_1(),
            );
        header = header.child(scopes.child(div().flex_1()).child(tabs));
        if let Some(panel) = self.input_diagnosis(win, cx) {
            header = header.child(panel);
        }
        if self.gesture_groups_open {
            header = header.child(self.gesture_groups(selected_scope, win, cx));
        }
        if self.gesture_tab == 0 || self.trial_app.is_some() {
            let (field, name) = self.new_name("试画目标，如 chrome.exe", win, cx);
            let mut target = row().flex_wrap().child(field).child(button(
                cx,
                "trial-switch",
                "按应用试画",
                move |s| s.begin_trial(&name),
            ));
            if let Some(app) = &self.trial_app {
                target = target
                    .child(heading(app.clone()).max_w(px(205.)).truncate())
                    .child(link_btn(cx, "trial-scope", "返回组内试画", |s| {
                        s.choose_template(None);
                        s.trial_app = None;
                        Ok(())
                    }));
            }
            header = header.child(target);
        }
        let (filter_input, filter_raw) = self.new_name("按手势或名称筛选规则…", win, cx);
        let filter = filter_raw.to_lowercase();
        let list = col()
            .w(relative(0.41))
            .min_w(px(240.))
            .p_2()
            .gap_1()
            .child(row().p_1().child(filter_input));

        let scope_rules = edit::rules(&self.draft.gesture, selected_scope);

        let cached = ScopeCache::list(
            &mut self.gesture_cache,
            &self.draft,
            selected_scope,
            &filter,
        );
        let effective = cached.effective.clone();
        let rows = cached.rows.clone();
        let selected = match (self.gesture_template, self.gesture_rule) {
            (Some(index), _) => Some(GestureRow::Template(index)),
            _ if self.gesture_tab == 0 && filter.is_empty() => Some(GestureRow::TemplateHeading),
            (_, Some(index)) => Some(GestureRow::Rule(index)),
            _ => None,
        };
        let selected_row = selected
            .and_then(|selected| rows.iter().position(|row| *row == selected))
            .unwrap_or(0);
        let viewport_width = win.viewport_size().width;
        let scroll = win
            .use_keyed_state(("gesture-list", selected_scope), cx, |_, _| {
                (
                    ListState::new(0, ListAlignment::Top, px(90.)),
                    None,
                    String::new(),
                    px(0.),
                )
            })
            .update(cx, |(scroll, previous, last_filter, last_width), _| {
                let reset = scroll.item_count() != rows.len() || *last_filter != filter;
                if reset {
                    scroll.reset_with_uniform_height(rows.len(), px(46.));
                    *last_filter = filter;
                }
                if *last_width != viewport_width {
                    *last_width = viewport_width;
                    let state = scroll.clone();
                    win.on_next_frame(move |window, _| {
                        state.with_uniform_item_height(px(46.));
                        window.refresh();
                    });
                }
                if previous.replace(selected_row) != Some(selected_row) || reset {
                    if !reset && scroll.bounds_for_item(selected_row).is_some() {
                        scroll.scroll_to_reveal_item(selected_row);
                    } else {
                        scroll.scroll_to(ListOffset {
                            item_ix: selected_row.saturating_sub(1),
                            offset_in_item: px(0.),
                        });
                    }
                }
                scroll.clone()
            });
        let rules = effective.clone();
        let contents = gpui_kit::list(
            scroll.clone(),
            cx.processor(move |settings, index: usize, _, cx| {
                let Some(item) = rows.get(index) else {
                    return div().into_any_element();
                };
                div()
                    .w_full()
                    .pr_2()
                    .pb(px(2.))
                    .child(settings.gesture_list_row(selected_scope, *item, &rules, cx))
                    .into_any_element()
            }),
        )
        .size_full();
        let list = list.child(
            div()
                .relative()
                .flex_1()
                .min_h(px(394.).min(win.viewport_size().height - px(280.)))
                .child(div().absolute().inset_0().child(ScrollBounce::new(
                    "gesture-scroll",
                    &scroll,
                    contents,
                )))
                .child(Scrollbar::vertical(&scroll).mode(ScrollbarMode::Always)),
        );
        let mut right = col()
            .flex_1()
            .min_w(px(344.))
            .p_4()
            .gap_2()
            .border_l_1()
            .border_color(cx.theme().border);

        if self.gesture_tab == 0 {
            let mut trial = if self.gesture_drawing || self.gesture_points.is_empty() {
                Trial::default()
            } else {
                Trial::evaluate(&self.draft.gesture, &self.gesture_points)
            };
            let app_rules = self
                .trial_app
                .as_deref()
                .filter(|_| !self.gesture_drawing && !self.gesture_points.is_empty())
                .map(|app| resolver::resolve(&self.draft, Some(app)));
            let trial_rules = app_rules.as_ref().unwrap_or(&effective);
            let resolved = trial.select_binding(trial_rules);
            let source = self.preview_source(trial_rules, &trial, cx);
            right = right.child(self.gesture_pad(selected_scope, &trial, resolved, win, cx));
            if self.gesture_points.is_empty()
                && let Some(index) = self.gesture_template
                && let Some(similar) = self.similar_template_link(index, cx)
            {
                right = right.child(similar);
            }
            if let Some(source) = source.filter(|source| source.points.len() >= 2) {
                right = right.child(row().child(link_btn(
                    cx,
                    "gesture-trial-gif",
                    "预览与导出 GIF",
                    move |state| {
                        state.gesture_gif = Some(source.clone());
                        Ok(())
                    },
                )));
            }
        } else if let Some(index) = self.gesture_rule {
            let rule = scope_rules[index].clone();
            right = right.child(self.rule_panel(selected_scope, index, rule, win, cx));
        } else {
            right = right.items_center().justify_center().child(note(
                if effective.is_empty() {
                    "尚未添加手势"
                } else {
                    "选择继承的手势，在本组覆盖"
                },
                cx,
            ));
        }
        let editor = settings_group(cx).flex_row().child(list).child(right);
        let mut root = col().gap_3().child(header);
        if self.gesture_triggers_open {
            root = root.child(card(cx).child(self.trigger_editor(selected_scope, cx)));
        }
        root = root.child(editor).child(self.anchor_setting(
            search::Setting::GesturePacks,
            self.gesture_packs(selected_scope, cx),
            cx,
        ));
        root = root.child(row().child(disclosure(
            cx,
            "toggle-gesture-adv",
            "识别与轨迹设置",
            self.gesture_advanced,
            |s| {
                s.gesture_advanced = !s.gesture_advanced;
                if s.gesture_advanced {
                    s.page_scroll.scroll_to_bottom();
                }
                Ok(())
            },
        )));
        if self.gesture_advanced {
            // Bottom settings card: trajectory, recognition params & exclusions
            let (excl_input, excl_name) = self.new_name("排除手势进程如 Photoshop.exe", win, cx);
            let mut params = card(cx)
                .gap_2()
                .child(
                    row()
                        .flex_wrap()
                        .gap_4()
                        .child(
                            row()
                                .child(toggle(
                                    cx,
                                    "g-res",
                                    "显示识别提示",
                                    self.draft.gesture.draw_result,
                                    |s, v| s.draft.gesture.draw_result = v,
                                ))
                                .child("显示识别提示"),
                        )
                        .child(
                            row()
                                .child(toggle(
                                    cx,
                                    "g-arrow",
                                    "轨迹箭头",
                                    self.draft.gesture.trace_arrow,
                                    |s, v| s.draft.gesture.trace_arrow = v,
                                ))
                                .child("轨迹箭头"),
                        )
                        .child(
                            row()
                                .child(toggle(
                                    cx,
                                    "g-rand",
                                    "随机颜色",
                                    self.draft.gesture.random_color,
                                    |s, v| s.draft.gesture.random_color = v,
                                ))
                                .child("随机颜色"),
                        )
                        .child(
                            row()
                                .child(toggle(
                                    cx,
                                    "g-wheel",
                                    "右键滚轮切换",
                                    self.draft.gesture.wheel_switch,
                                    |s, v| s.draft.gesture.wheel_switch = v,
                                ))
                                .child("右键滚轮切换"),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap_3()
                        .child(note("灵敏度", cx))
                        .child(div().w(px(76.)).child(self.number_input(
                            "手势灵敏度",
                            self.draft.gesture.sensitive,
                            0..=100,
                            win,
                            cx,
                            |settings, value| settings.draft.gesture.sensitive = value,
                        )))
                        .child(note("起始距离 dp", cx))
                        .child(div().w(px(76.)).child(self.number_input(
                            "手势起始距离",
                            self.draft.gesture.start_distance,
                            3..=100,
                            win,
                            cx,
                            |settings, value| settings.draft.gesture.start_distance = value,
                        )))
                        .child(note("超时 ms", cx))
                        .child(div().w(px(86.)).child(self.number_input(
                            "手势超时",
                            self.draft.gesture.timeout_ms,
                            100..=10000,
                            win,
                            cx,
                            |settings, value| settings.draft.gesture.timeout_ms = value,
                        )))
                        .child(note("线宽", cx))
                        .child(div().w(px(72.)).child(self.number_input(
                            "手势线宽",
                            self.draft.gesture.trace_width,
                            1.0..=12.0,
                            win,
                            cx,
                            |settings, value| settings.draft.gesture.trace_width = value,
                        )))
                        .child(
                            row()
                                .child(note("轨迹色", cx))
                                .child(div().w(px(96.)).child(self.input(
                                    "手势轨迹色",
                                    self.draft.gesture.trace_color.clone(),
                                    win,
                                    cx,
                                    |s, v| s.draft.gesture.trace_color = v,
                                ))),
                        ),
                )
                .child(row().child(excl_input).child(button(
                    cx,
                    "add-gesture-excl",
                    "添加排除",
                    move |s| {
                        ensure!(
                            !excl_name.is_empty()
                                && !s
                                    .draft
                                    .gesture
                                    .excluded_apps
                                    .iter()
                                    .any(|a| a.eq_ignore_ascii_case(&excl_name)),
                            "请填写未添加的进程名"
                        );
                        s.draft.gesture.excluded_apps.push(excl_name.clone());
                        s.controls.inputs.remove("排除手势进程如 Photoshop.exe");
                        Ok(())
                    },
                )));
            if !self.draft.gesture.excluded_apps.is_empty() {
                let mut tags = row().flex_wrap().gap_2();
                for (ei, name) in self.draft.gesture.excluded_apps.iter().cloned().enumerate() {
                    tags = tags.child(tag_remove(
                        cx,
                        format!("rm-gexcl-{ei}"),
                        format!("{name} ×"),
                        move |s| {
                            s.draft.gesture.excluded_apps.remove(ei);
                            Ok(())
                        },
                    ));
                }
                params = params.child(tags);
            }
            root = root.child(params);
        }
        root
    }
}

#[::core::prelude::v1::test]
fn gesture_filters_keep_unicode_and_ignore_ascii_case() {
    for (label, query) in [
        ("LEFT-UP", "left"),
        ("窗口 04", "窗口 0"),
        ("ÄPFEL", "äp"),
        ("🖱️", ""),
        ("ABC", "abcd"),
        ("文档", "工作"),
    ] {
        assert_eq!(
            contains_filter(label, query),
            label.to_lowercase().contains(query)
        );
    }
}

#[::core::prelude::v1::test]
fn gesture_cache_reuses_rules_only_for_the_active_scope_and_revision() {
    let mut config = Config::default();
    let mut cache = None;
    let first = ScopeCache::list(&mut cache, &config, 0, "");
    let rules = first.effective.clone();
    let all_rows = first.rows.clone();
    let same = ScopeCache::list(&mut cache, &config, 0, "");
    assert!(Rc::ptr_eq(&all_rows, &same.rows));
    let filtered = ScopeCache::list(&mut cache, &config, 0, "left");
    assert!(Rc::ptr_eq(&rules, &filtered.effective));
    assert_eq!(
        *filtered.rows,
        gesture_rows(&config.gesture, 0, &rules, "left")
    );
    config.gesture.app_groups.push(GestureAppGroup {
        name: "单独应用".into(),
        match_apps: vec!["app.exe".into()],
        ignore_global: true,
        rules: Vec::new(),
    });
    assert!(
        ScopeCache::list(&mut cache, &config, 1, "")
            .effective
            .is_empty()
    );
    config.gesture.app_groups[0].ignore_global = false;
    cache = None;
    assert_eq!(
        ScopeCache::list(&mut cache, &config, 1, "").effective,
        rules
    );
}

#[::core::prelude::v1::test]
fn filtered_gestures_keep_original_indices_and_inherited_rules() {
    let mut config = Config::default();
    let inherited = config
        .gesture
        .global_rules
        .iter()
        .position(|rule| rule.sign == "LEFT")
        .unwrap();
    let template = config
        .gesture
        .templates
        .iter()
        .position(|item| item.sign == "LEFT")
        .unwrap();
    config.gesture.app_groups.push(GestureAppGroup {
        name: "示例".into(),
        match_apps: vec!["editor.exe".into()],
        ignore_global: false,
        rules: (0..1000)
            .map(|index| GestureRule {
                sign: format!("CUSTOM-{index}"),
                name: format!("窗口 {index}"),
                valid: false,
                actions: Vec::new(),
            })
            .collect(),
    });
    let effective = resolver::resolve_scope(&config, 1);
    let by_name = gesture_rows(&config.gesture, 1, &effective, "窗口 999");
    assert_eq!(
        by_name,
        [GestureRow::Rule(999), GestureRow::TemplateHeading]
    );
    let by_sign = gesture_rows(&config.gesture, 1, &effective, "left");
    assert!(by_sign.contains(&GestureRow::Inherited(inherited)));
    assert!(by_sign.contains(&GestureRow::Template(template)));
    assert!(matches!(by_sign.first(), Some(GestureRow::InheritedHeading(count)) if *count > 0));
    let all = gesture_rows(&config.gesture, 1, &effective, "");
    assert_eq!(all[999], GestureRow::Rule(999));
    assert_eq!(
        all.len(),
        1002 + effective.len() + config.gesture.templates.len()
    );
}
