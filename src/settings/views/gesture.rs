use super::*;
use crate::config::{Action, GestureAppGroup, GestureRule};
use crate::gesture::trigger::{self, Button as GestureButton, Trigger};
use crate::gesture::{edit, resolver};
use crate::settings::gesture_canvas::Trial;
use crate::settings::gif_player::Source;
use crate::settings::schemes;
use std::collections::BTreeMap;

pub(super) fn thumbnail(points: &[[f32; 2]], cx: &App) -> Div {
    let mut tile = div()
        .size(px(36.))
        .flex_shrink_0()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background);
    if points.len() < 2 {
        return tile
            .flex()
            .items_center()
            .justify_center()
            .child(note("—", cx));
    }
    let (mut lo, mut hi) = (points[0], points[0]);
    for p in points {
        for i in 0..2 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    let scale = 23. / (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1.);
    let path: Vec<_> = points
        .iter()
        .map(|p| {
            point(
                px(18. + (p[0] - (lo[0] + hi[0]) / 2.) * scale),
                px(18. + (p[1] - (lo[1] + hi[1]) / 2.) * scale),
            )
        })
        .collect();
    let accent = cx.theme().primary;
    tile = tile.child(
        canvas(
            |_, _, _| (),
            move |b, _, w, _| {
                let mut brush = PathBuilder::stroke(px(2.4));
                brush.move_to(b.origin + path[0]);
                for p in &path[1..] {
                    brush.line_to(b.origin + *p);
                }
                if let Ok(trace) = brush.build() {
                    w.paint_path(trace, accent);
                }
                if let Some(anchor) = gesture_canvas::dot_path(b.origin + path[0], 2.8) {
                    w.paint_path(anchor, accent);
                }
            },
        )
        .size_full(),
    );
    tile
}

impl Settings {
    fn trigger_editor(&self, scope: usize, cx: &Context<Self>) -> Div {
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
                            for button in [
                                GestureButton::Right,
                                GestureButton::X1,
                                GestureButton::X2,
                                GestureButton::Middle,
                            ] {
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
            for (mouse, text) in [
                (GestureButton::Right, "右键"),
                (GestureButton::Middle, "中键"),
                (GestureButton::X1, "X1"),
                (GestureButton::X2, "X2"),
            ] {
                buttons = buttons.child(segment(
                    cx,
                    format!("trigger-{index}-{mouse:?}"),
                    text,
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
                    binding.enabled,
                    move |s, value| {
                        s.draft.gesture.triggers[index].enabled = value;
                    },
                ))
                .child(buttons);
            for (flag, label) in [
                (trigger::CTRL, "Ctrl"),
                (trigger::SHIFT, "Shift"),
                (trigger::ALT, "Alt"),
                (trigger::WIN, "Win"),
            ] {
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
            if binding.enabled
                && binding.button == GestureButton::Right
                && binding.modifiers & trigger::ALT != 0
                && self.draft.window_enhance.alt_resize
                && self.draft.needs_listener(ModuleId::WindowEnhance)
            {
                editor = editor.child(note("与窗口增强的 Alt + 右键缩放冲突", cx));
            }
        }
        editor
    }

    fn import_gestures(&mut self, path: &std::path::Path) -> Result<()> {
        let (gesture, report) = config::legacy_import::import(path)?;
        self.draft.gesture = gesture;
        self.draft.gesture_packs.clear();
        self.open_gesture_rule(0, None);
        self.toast(format!(
            "已导入 {} 个模板和 {} 条规则，{} 条动作待适配",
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
            // 模板和试画属于所有应用，切组时只替换组内表单，方便用同一笔对比。
            self.gesture_scope = Some(scope);
            self.controls.inputs.remove("新的应用组名称");
            self.controls.inputs.remove("匹配进程如 chrome.exe");
            self.gesture_preview = None;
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

    fn request_global_pack(&mut self, pack: schemes::Pack) -> Result<()> {
        self.pending_global_pack = None;
        let options = schemes::Options {
            source: schemes::Source::Pack(pack),
            ..schemes::Options::default()
        };
        let plan = schemes::preview_global(&self.draft, &options)?;
        ensure!(plan.draft != self.draft, "已包含该手势包的全部规则");
        if plan.rows.iter().any(|row| row.conflict && !row.same) {
            self.pending_global_pack = Some(pack);
            return Ok(());
        }
        self.apply_global_pack(pack, false)
    }

    fn apply_global_pack(&mut self, pack: schemes::Pack, overwrite: bool) -> Result<()> {
        let mut options = schemes::Options {
            source: schemes::Source::Pack(pack),
            ..schemes::Options::default()
        };
        if overwrite {
            let preview = schemes::preview_global(&self.draft, &options)?;
            for row in preview.rows.iter().filter(|row| row.conflict && !row.same) {
                options.choices.insert(row.sign.clone(), true);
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
        self.gesture_preview = None;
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
        self.gesture_preview = None;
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
    fn preview_rule(&mut self, sign: &str, name: &str) {
        self.gesture_preview = Some((sign.to_owned(), name.to_owned()));
        self.recording_preview = false;
    }
    fn open_gif_preview(&mut self, sign: &str, name: &str, cx: &mut Context<Self>) {
        self.gesture_gif = Some((sign.to_owned(), name.to_owned()));
        self.preview_rule(sign, name);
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
        sign: String,
        name: String,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.gif_modal_player.is_none() {
            self.gif_modal_player = Some(cx.new(|_| gif_player::Player::new()));
        }
        let player = self.gif_modal_player.clone().unwrap();
        let source = Some(Source {
            sign: sign.clone(),
            label: name.clone(),
            points: self.template_points(&sign).to_vec(),
            theme: self.draft.theme.clone(),
        });
        let panel = self.gif_panel_for(player, "gif-modal", source, win, cx);
        let title = if name.is_empty() {
            sign.clone()
        } else {
            format!("{sign} · {name}")
        };
        let close = Button::new("gif-modal-close")
            .compact()
            .label("关闭")
            .on_click(cx.listener(|s, _, win, cx| s.close_gesture_gif(win, cx)));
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
            .child(
                card(cx)
                    .w(px(326.))
                    .gap_2()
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
                    .child(panel),
            )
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
        rules: &[GestureRule],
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
                .filter(|c| c.sign == sign)
                .and_then(|_| effective.get(&sign))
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
        let (sign, label) = self
            .gesture_preview
            .clone()
            .or_else(|| {
                self.gesture_rule
                    .and_then(|i| rules.get(i))
                    .or_else(|| rules.first())
                    .map(|r| (r.sign.clone(), r.name.clone()))
            })
            .or_else(|| {
                self.draft
                    .gesture
                    .templates
                    .first()
                    .map(|t| (t.sign.clone(), String::new()))
            })?;
        Some(Source {
            points: self.template_points(&sign).to_vec(),
            sign,
            label,
            theme,
        })
    }

    fn preview_row(&self, sign: &str, name: &str, cx: &Context<Self>) -> impl IntoElement + use<> {
        let hover_bg = cx.theme().accent;
        let key = (sign.to_string(), name.to_string());
        let click = key.clone();
        row()
            .id(SharedString::from(format!("preview-{sign}")))
            .p_2()
            .rounded_md()
            .flex_shrink_0()
            .cursor_pointer()
            .hover(move |d| d.bg(hover_bg))
            .child(self.gif_thumb(
                format!("preview-{sign}"),
                sign,
                name,
                self.template_points(sign),
                cx,
            ))
            .child(kbd(sign.to_string(), cx))
            .child(name.to_owned())
            .on_hover(cx.listener(move |s, on, _, cx| {
                if *on && !s.gesture_drawing && !s.recording_preview {
                    s.preview_rule(&key.0, &key.1);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.preview_rule(&click.0, &click.1);
                cx.notify();
            }))
    }
    pub fn gesture(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let max_scope = self.draft.gesture.app_groups.len();
        let selected_scope = self.gesture_scope.unwrap_or(0).min(max_scope);
        self.gesture_scope = Some(selected_scope);
        let effective = resolver::resolve_scope(&self.draft, selected_scope);

        let gesture_enabled = self.draft.modules[&ModuleId::MouseGesture];
        let mut header = card(cx).gap_2();
        let mut top_bar = row()
            .flex_wrap()
            .child(module_switch(cx, ModuleId::MouseGesture, gesture_enabled))
            .child(heading("全局启用"))
            .child(div().flex_1())
            .child(button(
                cx,
                "gesture-trigger-options",
                if self.gesture_advanced {
                    "收起手势设置"
                } else {
                    "触发键与设置"
                },
                |s| {
                    s.gesture_advanced = !s.gesture_advanced;
                    Ok(())
                },
            ))
            .child(practice_button(cx, practice::Kind::Gesture(selected_scope)).primary());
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
            top_bar = top_bar.child(button(
                cx,
                "gesture-packs",
                "从手势包添加",
                move |s| s.open_scheme(&app),
            ));
        }
        if let Some(builtin) = self.legacy.as_ref().cloned() {
            top_bar = top_bar.child(button(
                cx,
                "import-local-legacy",
                "导入本机 2.13.4 手势",
                move |state| state.import_gestures(&builtin),
            ));
        }
        header = header.child(top_bar);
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
                    s.trial_app = None;
                    s.gesture_tab = 0;
                    Ok(())
                }));
        }
        header = header.child(target);
        if self.gesture_advanced {
            header = header.child(self.trigger_editor(selected_scope, cx));
        }
        if self.legacy_running && self.draft.needs_listener(ModuleId::MouseGesture) {
            header = header.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(0xe8aa42))
                    .child("原版 MouseInc 正在运行。请先暂停原版手势，避免右键冲突。"),
            );
        }

        let mut scopes = row().flex_wrap().gap_2();
        let active = cx.theme().primary;
        scopes = scopes.child(pill_chip(
            cx,
            "gesture-global",
            format!(
                "全局规则 · {}",
                self.draft
                    .gesture
                    .global_rules
                    .iter()
                    .filter(|r| r.valid)
                    .count()
            ),
            selected_scope == 0,
            |state| {
                state.choose_scope(0);
                Ok(())
            },
        ));
        for (index, group) in self.draft.gesture.app_groups.iter().enumerate() {
            let group_index = index + 1;
            let enabled = group.rules.iter().filter(|rule| rule.valid).count();
            let label = format!(
                "{} · 本组 {}{}",
                group.name,
                enabled,
                if group.ignore_global {
                    " · 独享"
                } else {
                    ""
                }
            );
            scopes = scopes.child(pill_chip(
                cx,
                format!("gesture-group-{group_index}"),
                label,
                selected_scope == group_index,
                move |state| {
                    state.choose_scope(group_index);
                    Ok(())
                },
            ));
        }
        let (group_input, group_name) = self.new_name("新应用组名称", win, cx);
        scopes = scopes.child(row().w(px(205.)).child(group_input).child(button(
            cx,
            "add-gesture-group",
            "+",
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
                            Ok(())
                        }))
                        .child(note("忽略全局规则", cx))
                        .child(toggle(
                            cx,
                            format!("ignore-global-{gidx}"),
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
            gbox = gbox.child(apps.child(div().flex_1()).child(danger_btn(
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
            )));
            scopes = scopes.child(gbox.w_full());
        }

        let mut global_packs = None;
        if selected_scope == 0 {
            let mut pack_row = row().flex_wrap().gap_1().child(note("手势包", cx));
            for pack in schemes::Pack::ALL {
                pack_row = pack_row.child(button(
                    cx,
                    format!("global-pack-{pack:?}"),
                    pack.label(),
                    move |s| s.request_global_pack(pack),
                ));
            }
            let mut bar = card(cx).gap_2().child(pack_row);
            if let Some(pack) = self.pending_global_pack {
                let options = schemes::Options {
                    source: schemes::Source::Pack(pack),
                    ..schemes::Options::default()
                };
                if let Ok(plan) = schemes::preview_global(&self.draft, &options) {
                    let conflicts = plan
                        .rows
                        .iter()
                        .filter(|row| row.conflict && !row.same)
                        .count();
                    if conflicts > 0 {
                        bar = bar.child(
                            row()
                                .flex_wrap()
                                .gap_2()
                                .child(note(
                                    format!("「{}」冲突 {} 条", pack.label(), conflicts),
                                    cx,
                                ))
                                .child(button(
                                    cx,
                                    "global-pack-skip",
                                    "跳过冲突套用",
                                    move |s| s.apply_global_pack(pack, false),
                                ))
                                .child(button(
                                    cx,
                                    "global-pack-overwrite",
                                    "覆盖并套用",
                                    move |s| s.apply_global_pack(pack, true),
                                ))
                                .child(link_btn(cx, "global-pack-cancel", "取消", |s| {
                                    s.pending_global_pack = None;
                                    Ok(())
                                })),
                        );
                    }
                }
            }
            global_packs = Some(bar);
        }

        // Keep the rule list independently scrollable beside the preview.
        let (filter_input, filter_raw) = self.new_name("按手势或名称筛选规则…", win, cx);
        let filter = filter_raw.to_lowercase();
        let scope_title = if selected_scope == 0 {
            "全局手势规则".to_owned()
        } else {
            format!(
                "{} · 规则",
                self.draft.gesture.app_groups[selected_scope - 1].name
            )
        };
        let mut list = card(cx)
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(
                row()
                    .justify_between()
                    .child(heading(scope_title).min_w_0().truncate())
                    .child(button(
                        cx,
                        "add-gesture-rule",
                        "新增规则",
                        move |state| state.bind_gesture(selected_scope, None),
                    )),
            )
            .child(filter_input);

        let scope_rules = edit::rules(&self.draft.gesture, selected_scope);

        let mut rows = col()
            .gap_1()
            .max_h(px(580.))
            .id(("gesture-rows", selected_scope))
            .overflow_y_scroll();
        for (index, rule) in scope_rules.iter().enumerate() {
            if !filter.is_empty()
                && !rule.sign.to_lowercase().contains(&filter)
                && !rule.name.to_lowercase().contains(&filter)
            {
                continue;
            }
            let selected = self.gesture_rule == Some(index);
            let resolved = effective.get(&rule.sign);
            let conflict =
                rule.valid && resolved.is_some_and(|r| !r.same_scope_conflicts.is_empty());
            let overridden_note = if selected_scope > 0 && rule.valid {
                resolved
                    .filter(|r| !r.overridden.is_empty())
                    .map(|r| format!("覆写 {}", r.overridden.join("、")))
            } else {
                None
            };
            let has_unsupported = rule
                .actions
                .iter()
                .any(|a| matches!(a, Action::LegacyUnsupported { .. }));
            let summary = rule
                .actions
                .first()
                .map(Self::action_summary)
                .unwrap_or_else(|| "无动作".into());

            let mut meta = row().flex_wrap().gap_1().child(note(summary, cx));
            let danger = cx.theme().danger;
            let warning = rgb(0xe8aa42).into();
            let primary = cx.theme().primary;
            let badge = |label: String, color: Hsla| {
                div()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(color.opacity(0.32))
                    .bg(color.opacity(0.12))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color)
                    .child(label)
            };
            if !edit::WHEEL_SIGNS.contains(&rule.sign.as_str())
                && self.template_points(&rule.sign).is_empty()
            {
                meta = meta.child(badge("缺少模板".into(), danger));
            }
            if let Some(ov) = overridden_note {
                meta = meta.child(badge(ov, primary));
            }
            if conflict {
                meta = meta.child(badge("重复绑定 · 首条生效".into(), danger));
            }
            if has_unsupported {
                meta = meta.child(badge("旧版待适配".into(), warning));
            }

            let row_border = if selected { active } else { cx.theme().border };
            let sign = rule.sign.clone();
            let name = rule.name.clone();
            let hover_bg = cx.theme().accent;
            rows = rows.child(
                div()
                    .id(("grule-row", index))
                    .px_3()
                    .py_2()
                    .min_h(px(48.))
                    .rounded_md()
                    .border_1()
                    .border_color(row_border)
                    .flex_shrink_0()
                    .when(selected, |d| d.bg(cx.theme().sidebar_accent))
                    .when(!selected, move |d| d.hover(move |d| d.bg(hover_bg)))
                    .on_hover(cx.listener(move |s, on, _, cx| {
                        if *on && !s.gesture_drawing && s.gesture_tab == 1 {
                            s.preview_rule(&sign, &name);
                            cx.notify();
                        }
                    }))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .cursor_pointer()
                                    .child(self.gif_thumb(
                                        format!("rule-{selected_scope}-{index}"),
                                        &rule.sign,
                                        &rule.name,
                                        self.template_points(&rule.sign),
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .cursor_pointer()
                                            .child(
                                                row()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(active)
                                                            .child(rule.sign.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .child(rule.name.clone()),
                                                    ),
                                            )
                                            .child(meta)
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |state, _, _, cx| {
                                                    state.choose_rule(Some(index));
                                                    cx.notify();
                                                }),
                                            ),
                                    ),
                            )
                            .child(self.gesture_switch(selected_scope, index, cx))
                            .child(danger_btn(
                                cx,
                                format!("del-grule-{selected_scope}-{index}"),
                                "删除",
                                move |state| {
                                    edit::rules_mut(&mut state.draft.gesture, selected_scope)
                                        .remove(index);
                                    let next = state.gesture_rule.and_then(|selected| {
                                        if selected == index {
                                            None
                                        } else {
                                            Some(selected - usize::from(selected > index))
                                        }
                                    });
                                    if state.gesture_tab == 1 {
                                        state.choose_rule(next);
                                    }
                                    Ok(())
                                },
                            )),
                    ),
            );
        }

        if selected_scope > 0 {
            let inherited: Vec<_> = effective
                .iter()
                .filter(|(sign, r)| {
                    r.scope == 0
                        && (filter.is_empty()
                            || sign.to_lowercase().contains(&filter)
                            || r.rule.name.to_lowercase().contains(&filter))
                })
                .collect();
            if !inherited.is_empty() {
                rows = rows.child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(note(
                            format!("继承自全局的有效规则（{} 条）", inherited.len()),
                            cx,
                        )),
                );
                for (sign, resolved) in inherited {
                    let inherited_sign = sign.clone();
                    let bound = scope_rules.iter().any(|r| r.sign == *sign);
                    rows = rows.child(
                        row()
                            .justify_between()
                            .child(self.preview_row(sign, &resolved.rule.name, cx))
                            .child(button(
                                cx,
                                format!("local-{sign}"),
                                if bound {
                                    "编辑本组"
                                } else {
                                    "在本组覆盖"
                                },
                                move |s| s.bind_gesture(selected_scope, Some(&inherited_sign)),
                            )),
                    );
                }
            }
        }

        if scope_rules.is_empty() && effective.is_empty() {
            rows = rows.child(note("暂无规则", cx));
        }
        rows = rows.child(
            row()
                .justify_between()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(heading("手势模板"))
                .child(button(cx, "new-gesture-template", "新增模板", |s| {
                    s.choose_template(None);
                    Ok(())
                })),
        );
        for (index, template) in self.draft.gesture.templates.iter().enumerate() {
            if !template.sign.to_lowercase().contains(&filter) {
                continue;
            }
            let sign = template.sign.clone();
            let local = scope_rules
                .iter()
                .any(|r| r.sign.eq_ignore_ascii_case(&sign));
            let hover_bg = cx.theme().accent;
            rows = rows.child(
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
                            .child(template.sign.clone())
                            .on_click(cx.listener(move |s, _, _, cx| {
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
                    )),
            );
        }
        list = list.child(rows);
        let trial = if self.gesture_drawing || self.gesture_points.is_empty() {
            Trial::default()
        } else {
            Trial::evaluate(&self.draft.gesture, &self.gesture_points)
        };
        let app_rules = self
            .trial_app
            .as_deref()
            .map(|app| resolver::resolve(&self.draft, Some(app)));
        let trial_rules = app_rules.as_ref().unwrap_or(&effective);
        let source = self.preview_source(scope_rules, trial_rules, &trial, cx);
        let mut right = card(cx).w(px(354.)).gap_2().child(
            segment_group(cx)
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
                                        s.draft
                                            .gesture
                                            .templates
                                            .iter()
                                            .position(|t| t.sign == rule.sign)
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
                ),
        );

        if self.gesture_tab == 0 {
            let resolved = trial.matched().and_then(|hit| trial_rules.get(&hit.sign));
            right = right.child(self.gesture_pad(selected_scope, &trial, resolved, win, cx));
        } else if let Some(rule_idx) = self.gesture_rule {
            if selected_scope > 0 {
                let apps = &self.draft.gesture.app_groups[selected_scope - 1].match_apps;
                if apps.len() > 1 {
                    right = right.child(note(format!("共享组修改将影响 {}", apps.join("、")), cx));
                }
            }
            if let Some(rule) = scope_rules.get(rule_idx).cloned() {
                let mut sign_options = edit::signs(&self.draft.gesture);
                if !sign_options.iter().any(|s| s == &rule.sign) {
                    sign_options.push(rule.sign.clone());
                }
                let sign_idx = sign_options
                    .iter()
                    .position(|s| s == &rule.sign)
                    .unwrap_or(0);
                let opts_clone = sign_options.clone();
                right = right
                    .child(note("规则名称", cx))
                    .child(self.input(
                        "手势规则名称",
                        rule.name.clone(),
                        win,
                        cx,
                        move |s, v| {
                            s.gesture_preview = None;
                            edit::rules_mut(&mut s.draft.gesture, selected_scope)[rule_idx].name =
                                v;
                        },
                    ))
                    .child(note("绑定手势", cx))
                    .child(self.select(
                        "gesture-sign",
                        sign_options,
                        sign_idx,
                        win,
                        cx,
                        move |s, i| {
                            s.gesture_preview = None;
                            let enabled =
                                edit::rules(&s.draft.gesture, selected_scope)[rule_idx].valid;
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
                    ));

                let act_len = rule.actions.len();
                let mut act_bar = row().flex_wrap().gap_1().child(note("动作", cx));
                for ai in 0..act_len {
                    act_bar = act_bar.child(pill_chip(
                        cx,
                        format!("gact-{ai}"),
                        format!("#{}", ai + 1),
                        self.gesture_action == ai,
                        move |s| {
                            s.gesture_action = ai;
                            s.clear_controls();
                            Ok(())
                        },
                    ));
                }
                act_bar = act_bar.child(button(cx, "gact-add", "添加动作", move |s| {
                    let list = &mut edit::rules_mut(&mut s.draft.gesture, selected_scope)[rule_idx]
                        .actions;
                    list.push(Action::SendKeys {
                        keys: "Ctrl+C".into(),
                    });
                    s.gesture_action = list.len() - 1;
                    s.clear_controls();
                    Ok(())
                }));
                if act_len > 0 {
                    let cur_ai = self.gesture_action.min(act_len - 1);
                    self.gesture_action = cur_ai;
                    act_bar = act_bar.child(danger_btn(cx, "gact-del", "删除动作", move |s| {
                        let rule =
                            &mut edit::rules_mut(&mut s.draft.gesture, selected_scope)[rule_idx];
                        rule.actions.remove(cur_ai);
                        if rule.actions.is_empty() {
                            rule.valid = false;
                        }
                        s.gesture_action = cur_ai.saturating_sub(1);
                        s.clear_controls();
                        Ok(())
                    }));
                    right = right.child(act_bar).child(self.action_editor(
                        rule.actions[cur_ai].clone(),
                        win,
                        cx,
                    ));
                } else {
                    right = right.child(act_bar);
                }
                if !rule.valid && act_len > 0 {
                    right = right.child(
                        button(cx, "gesture-enable-edited", "启用此规则", move |s| {
                            let sign = edit::rules(&s.draft.gesture, selected_scope)[rule_idx]
                                .sign
                                .clone();
                            edit::update_binding(
                                &mut s.draft.gesture,
                                selected_scope,
                                rule_idx,
                                &sign,
                                true,
                            )
                        })
                        .primary(),
                    );
                }
            } else {
                right = right.child(note("选择规则", cx));
            }
        } else {
            right = right.child(note("选择规则", cx));
        }
        right = right.child(
            self.gif_panel(source, win, cx)
                .pt_3()
                .border_t_1()
                .border_color(cx.theme().border),
        );

        let mut root = col().gap_3().child(header).child(scopes);
        if let Some(bar) = global_packs {
            root = root.child(bar);
        }
        root = root.child(row().items_start().gap_3().child(list).child(right));
        root = root.child(row().child(link_btn(
            cx,
            "toggle-gesture-adv",
            if self.gesture_advanced {
                "▾ 识别与外观"
            } else {
                "▸ 识别与外观"
            },
            |s| {
                s.gesture_advanced = !s.gesture_advanced;
                Ok(())
            },
        )));
        if self.gesture_advanced {
            // Bottom settings card: trajectory, recognition params & exclusions
            let g = self.draft.gesture.clone();
            let (excl_input, excl_name) = self.new_name("排除手势进程如 Photoshop.exe", win, cx);
            let mut params = card(cx)
                .gap_2()
                .child(heading("轨迹、识别参数与排除列表"))
                .child(
                    row()
                        .flex_wrap()
                        .gap_4()
                        .child(
                            row()
                                .child(toggle(cx, "g-trace", g.draw_trace, |s, v| {
                                    s.draft.gesture.draw_trace = v
                                }))
                                .child("显示轨迹"),
                        )
                        .child(
                            row()
                                .child(toggle(cx, "g-res", g.draw_result, |s, v| {
                                    s.draft.gesture.draw_result = v
                                }))
                                .child("显示识别提示"),
                        )
                        .child(
                            row()
                                .child(toggle(cx, "g-arrow", g.trace_arrow, |s, v| {
                                    s.draft.gesture.trace_arrow = v
                                }))
                                .child("轨迹箭头"),
                        )
                        .child(
                            row()
                                .child(toggle(cx, "g-rand", g.random_color, |s, v| {
                                    s.draft.gesture.random_color = v
                                }))
                                .child("随机颜色"),
                        )
                        .child(
                            row()
                                .child(toggle(cx, "g-wheel", g.wheel_switch, |s, v| {
                                    s.draft.gesture.wheel_switch = v
                                }))
                                .child("右键滚轮切换"),
                        )
                        .child(
                            row()
                                .child(toggle(cx, "g-full", g.pause_in_fullscreen, |s, v| {
                                    s.draft.gesture.pause_in_fullscreen = v
                                }))
                                .child("全屏暂停"),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap_3()
                        .child(note("灵敏度", cx))
                        .child(div().w(px(76.)).child(self.input(
                            "手势灵敏度",
                            g.sensitive.to_string(),
                            win,
                            cx,
                            |s, v| {
                                if let Ok(n) = v.parse::<u8>() {
                                    s.numbers.remove("手势灵敏度");
                                    s.draft.gesture.sensitive = n.min(100);
                                } else {
                                    s.numbers.insert("手势灵敏度", v);
                                }
                            },
                        )))
                        .child(note("起始距离 dp", cx))
                        .child(div().w(px(76.)).child(self.input(
                            "手势起始距离",
                            g.start_distance.to_string(),
                            win,
                            cx,
                            |s, v| {
                                if let Ok(n) = v.parse::<u32>() {
                                    s.numbers.remove("手势起始距离");
                                    s.draft.gesture.start_distance = n;
                                } else {
                                    s.numbers.insert("手势起始距离", v);
                                }
                            },
                        )))
                        .child(note("超时 ms", cx))
                        .child(div().w(px(86.)).child(self.input(
                            "手势超时",
                            g.timeout_ms.to_string(),
                            win,
                            cx,
                            |s, v| {
                                if let Ok(n) = v.parse::<u64>() {
                                    s.numbers.remove("手势超时");
                                    s.draft.gesture.timeout_ms = n;
                                } else {
                                    s.numbers.insert("手势超时", v);
                                }
                            },
                        )))
                        .child(note("线宽", cx))
                        .child(div().w(px(72.)).child(self.input(
                            "手势线宽",
                            format!("{:.1}", g.trace_width),
                            win,
                            cx,
                            |s, v| {
                                if let Ok(n) = v.parse::<f32>() {
                                    s.numbers.remove("手势线宽");
                                    s.draft.gesture.trace_width = n;
                                } else {
                                    s.numbers.insert("手势线宽", v);
                                }
                            },
                        )))
                        .child(note("轨迹色", cx))
                        .child(div().w(px(96.)).child(self.input(
                            "手势轨迹色",
                            g.trace_color.clone(),
                            win,
                            cx,
                            |s, v| s.draft.gesture.trace_color = v,
                        ))),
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
            if !g.excluded_apps.is_empty() {
                let mut tags = row().flex_wrap().gap_2();
                for (ei, name) in g.excluded_apps.into_iter().enumerate() {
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
