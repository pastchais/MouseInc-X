use super::*;
use crate::gesture::resolver;
use crate::settings::{
    gesture_canvas::Trial,
    schemes::{self, Options, Pack, Source},
};
use gpui_kit::component::Disableable;
use std::collections::BTreeSet;

fn known_apps(cfg: &Config) -> Vec<String> {
    cfg.app_profiles
        .keys()
        .chain(cfg.gesture.app_groups.iter().flat_map(|g| &g.match_apps))
        .filter_map(|app| app_rules::process_key(app))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn needs_choice(options: &Options, row: &schemes::Row) -> bool {
    options.shared && row.conflict && !options.choices.contains_key(&row.sign)
}

fn installed_pack_summary(pack: Pack, enabled: bool, active: usize, total: usize) -> String {
    format!(
        "{} · {active}/{total} 条已配置 · {}",
        pack.label(),
        installed_pack_state(enabled)
    )
}

fn installed_pack_state(enabled: bool) -> &'static str {
    if enabled { "已启用" } else { "已停用" }
}

fn compare(trial: &mut Trial, cfg: &Config, app: &str) -> String {
    let rules = resolver::configured(cfg, app);
    let binding = trial.select_binding(&rules);
    if let Some(reason) = resolver::blocked_reason(cfg, app)
        && let Some(rule) = binding
    {
        return format!("{} · {}（{reason}）", rule.rule.name, rule.source);
    }
    trial.summary(cfg, app, binding)
}

impl Settings {
    pub(super) fn open_scheme(&mut self, target: &str) -> Result<()> {
        ensure!(!self.reviewing, "请先完成变更检查");
        self.go(3);
        self.gesture_template = None;
        let Some(target) = app_rules::process_key(target) else {
            self.toast("请选择要添加方案的应用");
            return Ok(());
        };
        self.app = self
            .draft
            .app_profiles
            .keys()
            .find(|k| k.eq_ignore_ascii_case(&target))
            .cloned()
            .unwrap_or(target);
        let mut options = Options::default();
        if !self.draft.installed(ModuleId::MouseGesture) {
            let source = known_apps(&self.draft)
                .into_iter()
                .find(|n| !n.eq_ignore_ascii_case(&self.app));
            options.source = Source::App(source.unwrap_or_default());
            options.gestures = false;
            options.radial = true;
        } else if self.app.eq_ignore_ascii_case("code.exe") {
            options.source = Source::Pack(Pack::Code);
        } else if self.app.eq_ignore_ascii_case("explorer.exe") {
            options.source = Source::Pack(Pack::Explorer);
        }
        self.scheme = Some(options);
        Ok(())
    }

    fn apply_batch(&mut self, next: Config, label: impl Into<String>) -> Result<()> {
        ensure!(!self.reviewing, "请先完成变更检查");
        self.validation()?;
        config::validate(&next)?;
        ensure!(next != self.draft, "目标应用已使用相同的方案");
        let target = self.app.clone();
        self.trial_app = Some(target.clone());
        self.replace_batch(next, label);
        self.app = target;
        self.go(3);
        Ok(())
    }

    fn apply_scheme(&mut self) -> Result<()> {
        let Some(options) = &self.scheme else {
            bail!("请重新选择方案")
        };
        let mut plan = schemes::preview(&self.draft, &self.app, options)?;
        ensure!(
            !plan.rows.iter().any(|r| needs_choice(options, r)),
            "请逐条确认共享冲突"
        );
        ensure!(plan.draft != self.draft, "没有可写入的变更");
        plan.draft.app_profiles.entry(self.app.clone()).or_default();
        let label = format!("已应用 {} 的方案", self.app);
        self.apply_batch(plan.draft, label)
    }

    fn toggle_pack(&mut self, pack: Pack, enabled: bool) -> Result<()> {
        let mut next = self.draft.clone();
        let count = schemes::manage(&mut next, &self.app, pack, Some(enabled))?;
        self.apply_batch(next, format!("已更新 {count} 条规则"))
    }

    fn remove_pack(&mut self, pack: Pack, dialog: Dialog<'_, '_>) -> Result<()> {
        let mut next = self.draft.clone();
        let count = schemes::manage(&mut next, &self.app, pack, None)?;
        self.confirm_batch(
            dialog,
            &format!("移除「{}」手势包", pack.label()),
            next,
            "",
            move |settings, next| settings.apply_batch(next, format!("已更新 {count} 条规则")),
        )
    }

    pub(super) fn installed_packs(&self, cx: &Context<Self>) -> Div {
        let installed = schemes::installed(&self.draft, &self.app);
        if installed.is_empty() {
            return div();
        }
        let mut panel = card(cx).child(heading("已添加的手势包"));
        for (i, (pack, on)) in installed.into_iter().enumerate() {
            let (active, total) = schemes::installed_counts(&self.draft, &self.app, pack)
                .expect("listed gesture pack has an installation record");
            let rules = schemes::installed_rules(&self.draft, &self.app, pack)
                .expect("listed gesture pack has an installation record");
            let header = row()
                .child(
                    col()
                        .gap_0()
                        .flex_1()
                        .child(note(installed_pack_summary(pack, on, active, total), cx)),
                )
                .child(div().flex_1())
                .child(button(
                    cx,
                    format!("pack-toggle-{i}"),
                    if on { "停用整包" } else { "启用整包" },
                    move |s| s.toggle_pack(pack, !on),
                ))
                .child(
                    danger_item(cx, format!("pack-remove-{i}"), "移除")
                        .aria_label(format!("移除方案 {}", pack.label()))
                        .on_click(dialog_click(cx, move |settings, dialog| {
                            settings.remove_pack(pack, dialog)
                        })),
                );
            let mut details = col().gap_1();
            for entry in rules {
                details = details.child(
                    row()
                        .child(kbd(schemes::gesture_label(&entry.rule.sign), cx))
                        .child(div().flex_1().child(entry.rule.name.clone()))
                        .child(note(entry.status, cx)),
                );
            }
            panel = panel.child(col().gap_2().child(header).child(details));
        }
        panel
    }

    fn scheme_sources(
        &mut self,
        options: &Options,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut sources = col().gap_1();
        if self.draft.installed(ModuleId::MouseGesture) {
            for pack in Pack::ALL {
                let total = schemes::rule_count(pack);
                let status = schemes::installed_counts(&self.draft, &self.app, pack)
                    .map(|(configured, _)| format!("已配置 {configured}/{total}"))
                    .unwrap_or_else(|| format!("未添加 · {total} 条"));
                let label = format!("{} · {total} 条", pack.label());
                let examples = schemes::pack_examples(pack)
                    .into_iter()
                    .map(|(sign, name)| format!("{sign} {name}"))
                    .collect::<Vec<_>>()
                    .join("　");
                sources = sources.child(
                    row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(segment(
                            cx,
                            format!("pack-{pack:?}"),
                            label,
                            options.source == Source::Pack(pack),
                            move |s| {
                                s.scheme = Some(Options {
                                    source: Source::Pack(pack),
                                    ..Options::default()
                                });
                                s.clear_controls();
                                Ok(())
                            },
                        ))
                        .child(note(status, cx))
                        .child(note(examples, cx)),
                );
            }
        }
        let apps: Vec<_> = known_apps(&self.draft)
            .into_iter()
            .filter(|n| !n.eq_ignore_ascii_case(&self.app))
            .collect();
        let first = apps.first().cloned().unwrap_or_default();
        sources = sources.child(segment(
            cx,
            "copy-from-app",
            "从应用复制",
            matches!(options.source, Source::App(_)),
            move |s| {
                let gestures = s.draft.installed(ModuleId::MouseGesture);
                s.scheme = Some(Options {
                    source: Source::App(first.clone()),
                    gestures,
                    radial: !gestures,
                    ..Options::default()
                });
                s.clear_controls();
                Ok(())
            },
        ));
        let mut panel = card(cx)
            .child(
                row()
                    .child(heading(format!("添加到 {}", self.app)))
                    .child(div().flex_1())
                    .child(button(cx, "cancel-scheme", "取消", |s| {
                        s.go(3);
                        Ok(())
                    })),
            )
            .child(sources);
        let Source::App(app) = &options.source else {
            return panel;
        };
        if apps.is_empty() {
            return panel.child(note("没有可用的来源应用", cx));
        }
        let index = apps.iter().position(|n| n == app).unwrap_or(0);
        let mut line = row()
            .flex_wrap()
            .child(note("来源", cx))
            .child(div().w(px(210.)).child(self.select(
                "scheme-source",
                apps.clone(),
                index,
                win,
                cx,
                move |s, i| {
                    if let Some(o) = &mut s.scheme {
                        o.source = Source::App(apps[i].clone());
                        o.choices.clear();
                        o.renames.clear();
                    }
                },
            )));
        for (id, label, checked) in [
            (ModuleId::MouseGesture, "手势", options.gestures),
            (ModuleId::RadialMenu, "圆盘页面", options.radial),
        ] {
            if self.draft.installed(id) {
                line = line
                    .child(
                        Switch::new(SharedString::from(format!("scope-{id:?}")))
                            .checked(checked)
                            .on_change(cx.listener(move |s, on, _, cx| {
                                if let Some(o) = &mut s.scheme {
                                    if id == ModuleId::MouseGesture {
                                        o.gestures = *on
                                    } else {
                                        o.radial = *on
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(label);
            }
        }
        let mut mode = segment_group(cx);
        for (shared, label) in [(false, "独立副本"), (true, "加入共享组")] {
            mode = mode.child(segment(
                cx,
                format!("shared-{shared}"),
                label,
                options.shared == shared,
                move |s| {
                    if let Some(o) = &mut s.scheme
                        && o.shared != shared
                    {
                        o.shared = shared;
                        o.choices.clear();
                    }
                    Ok(())
                },
            ));
        }
        panel = panel.child(line.child(mode));
        panel
    }

    fn rename_input(
        &mut self,
        sign: &str,
        name: &str,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let field = self
            .controls
            .template_names
            .entry(sign.to_owned())
            .or_insert_with(|| {
                let input = cx.new(|cx| InputState::new(win, cx).default_value(name.to_owned()));
                cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify())
                    .detach();
                input
            });
        let value = field.read(cx).value().trim().to_owned();
        let key = sign.to_owned();
        row()
            .child(note("新模板名", cx))
            .child(div().flex_1().min_w_0().child(Input::new(field)))
            .child(button(
                cx,
                format!("rename-{sign}"),
                "应用名称",
                move |s| {
                    let Some(mut options) = s.scheme.clone() else {
                        bail!("请重新选择方案")
                    };
                    options.renames.insert(key.clone(), value.clone());
                    options.choices.insert(key.clone(), true);
                    schemes::preview(&s.draft, &s.app, &options)?;
                    s.scheme = Some(options);
                    Ok(())
                },
            ))
    }

    fn scheme_row(
        &mut self,
        item: &schemes::Row,
        options: &Options,
        index: usize,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut line = row().pt_2().border_t_1().border_color(cx.theme().border);
        let sign = item.sign.clone();
        let display_sign = schemes::gesture_label(&sign);
        let suggested = item.rename.as_deref().unwrap_or(&sign);
        let defaults = config::GestureConfig::default();
        let path = self
            .draft
            .gesture
            .templates
            .iter()
            .find(|t| t.sign == suggested);
        let reuse = path.is_some();
        if let Some(template) = path.or_else(|| {
            defaults
                .templates
                .iter()
                .find(|template| template.sign == sign)
        }) {
            line = line.child(gesture::thumbnail(&template.points, cx));
        }
        let mut label = col()
            .gap_1()
            .flex_1()
            .child(heading(format!("{display_sign} · {}", item.proposed)))
            .child(note(
                format!("来源 {}　当前 {}", item.origin, item.current),
                cx,
            ));
        if let Some(name) = &item.rename {
            if reuse {
                label = label.child(note(format!("复用同形模板「{name}」"), cx));
            } else {
                label = label
                    .child(note(format!("原模板同名，导入时改为「{name}」"), cx))
                    .child(self.rename_input(&sign, name, win, cx));
            }
        }
        line = line.child(label);
        if item.same {
            return line.child(note("已相同", cx));
        }
        if options.shared && !item.conflict {
            return line.child(note(
                if item.inherited {
                    "继承全局"
                } else {
                    "随组共享"
                },
                cx,
            ));
        }
        let mut choice = segment_group(cx);
        let labels = if item.conflict {
            ["保留原动作", "换成新动作"]
        } else if item.inherited {
            ["继续继承", "单独复制"]
        } else {
            ["跳过", "添加"]
        };
        for (selected, text) in [false, true].into_iter().zip(labels) {
            let key = sign.clone();
            choice = choice.child(segment(
                cx,
                format!("scheme-choice-{index}-{selected}"),
                text,
                !needs_choice(options, item) && selected == item.selected,
                move |s| {
                    if let Some(o) = &mut s.scheme {
                        o.choices.insert(key.clone(), selected);
                    }
                    Ok(())
                },
            ));
        }
        line.child(choice)
    }

    pub(super) fn scheme_view(
        &mut self,
        options: Options,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = col().child(self.scheme_sources(&options, win, cx));
        if matches!(&options.source, Source::App(name) if name.is_empty()) {
            return body;
        }
        if !options.gestures && !options.radial {
            return body.child(note("请选择手势或圆盘页面。", cx));
        }
        let plan = match schemes::preview(&self.draft, &self.app, &options) {
            Ok(plan) => plan,
            Err(err) => {
                return body.child(note(format!("{err:#}"), cx).text_color(cx.theme().danger));
            }
        };
        let mut changes = card(cx).gap_2().child(heading(format!(
            "手势清单 · 新增 {} 条，替换 {} 条",
            plan.added, plan.replaced
        )));
        for msg in plan.notes {
            changes = changes.child(note(msg, cx));
        }
        let blocked =
            options.gestures && resolver::blocked_reason(&self.draft, &self.app).is_some();
        if blocked {
            changes = changes.child(link_btn(
                cx,
                "policy-from-scheme",
                "查看应用开关与排除项",
                |s| {
                    s.go(3);
                    Ok(())
                },
            ));
        }
        for (i, item) in plan.rows.iter().enumerate() {
            changes = changes.child(self.scheme_row(item, &options, i, win, cx));
        }
        body = body.child(changes);
        if options.gestures {
            let points = &self.gesture_points;
            let mut next = Trial::evaluate(&plan.draft.gesture, points);
            let mut results = col().flex_1();
            if !points.is_empty() && !self.gesture_drawing {
                let mut current = Trial::evaluate(&self.draft.gesture, points);
                if let Source::App(source) = &options.source {
                    results = results
                        .child(note(format!("来源 · {source}"), cx))
                        .child(compare(&mut current, &self.draft, source));
                }
                results = results
                    .child(note("目标 · 当前", cx))
                    .child(compare(&mut current, &self.draft, &self.app))
                    .child(note("目标 · 保存后预计", cx))
                    .child(compare(&mut next, &plan.draft, &self.app));
            }
            body = body.child(
                card(cx).child(
                    row()
                        .items_start()
                        .gap_4()
                        .child(self.trial_board(&next, cx))
                        .child(results),
                ),
            );
        }
        let unresolved = plan
            .rows
            .iter()
            .filter(|r| needs_choice(&options, r))
            .count();
        let identical = plan.draft == self.draft;
        let mut footer = row().justify_end();
        if unresolved > 0 {
            footer = footer.child(note(format!("请确认 {unresolved} 条共享冲突"), cx));
        } else if identical {
            footer = footer.child(note("没有待写入的变更", cx));
        }
        body.child(
            footer.child(
                button(cx, "apply-scheme", "应用方案", Self::apply_scheme)
                    .primary()
                    .disabled(identical || unresolved > 0 || self.busy),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn installed_pack_summary_includes_rule_count() {
        let pack = Pack::Browser;
        let summary = installed_pack_summary(pack, true, 8, schemes::rule_count(pack));
        assert!(summary.contains(&format!("8/{} 条已配置", schemes::rule_count(pack))));
    }

    #[::core::prelude::v1::test]
    fn installed_pack_state_identifies_current_state() {
        assert_eq!(installed_pack_state(true), "已启用");
        assert_eq!(installed_pack_state(false), "已停用");
    }
}
