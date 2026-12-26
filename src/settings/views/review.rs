use super::*;
use crate::{
    actions::hotkey_parse::parse,
    config::Action,
    gesture::{edit, resolver},
};
use std::collections::{BTreeMap, BTreeSet};

mod paths;
pub(in crate::settings) use paths::PathReport;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Binding {
    Gesture(usize, usize),
    Hotkey(usize),
    Edge(usize, usize),
    Corner(usize),
    Extension(usize),
    RadialKey,
}

impl Binding {
    fn open(self, s: &mut Settings, path: &[usize]) {
        let action = path.first().copied().unwrap_or(0);
        match self {
            Self::Gesture(scope, index) => {
                s.go(4);
                s.open_gesture_rule(scope, Some(index));
                s.gesture_action = action;
            }
            Self::RadialKey => s.go(1),
            Self::Extension(index) => {
                s.go(9);
                s.select_extension(index);
                s.enhance_action = action;
            }
            Self::Hotkey(index) | Self::Edge(index, _) | Self::Corner(index) => {
                s.go(5);
                let (tab, slot) = match self {
                    Self::Edge(_, slot) => (1, slot),
                    Self::Corner(_) => (2, 0),
                    _ => (0, 0),
                };
                s.select_enhancement(tab);
                s.enhance_item = index;
                s.enhance_slot = slot;
                s.enhance_action = action;
            }
        }
        s.step = path.iter().skip(1).copied().collect();
    }

    fn repair(self, cfg: &mut Config, skip: Option<&[usize]>) -> Result<()> {
        let (enabled, actions) = match self {
            Self::Gesture(scope, index) => {
                let rule = &mut edit::rules_mut(&mut cfg.gesture, scope)[index];
                (&mut rule.valid, &mut rule.actions)
            }
            Self::Hotkey(index) => {
                let rule = &mut cfg.hotkeys.rules[index];
                (&mut rule.valid, &mut rule.actions)
            }
            Self::Corner(index) => {
                let c = &mut cfg.hot_corner;
                let corner = match index {
                    0 => &mut c.top_left,
                    1 => &mut c.top_right,
                    2 => &mut c.bottom_left,
                    _ => &mut c.bottom_right,
                };
                (&mut corner.valid, &mut corner.actions)
            }
            Self::Edge(index, slot) => {
                let wheel = &mut cfg.wheel_edge;
                let edge = match index {
                    0 => &mut wheel.left,
                    1 => &mut wheel.right,
                    2 => &mut wheel.top,
                    _ => &mut wheel.bottom,
                };
                if let Some(path) = skip {
                    let actions = match slot {
                        0 => &mut edge.up_actions,
                        1 => &mut edge.down_actions,
                        _ => &mut edge.press_actions,
                    };
                    skip_legacy(actions, path)?;
                    if !edge.up_actions.is_empty()
                        || !edge.down_actions.is_empty()
                        || !edge.press_actions.is_empty()
                    {
                        return Ok(());
                    }
                }
                edge.valid = false;
                return Ok(());
            }
            Self::Extension(index) => {
                let ext = &mut cfg.extensions[index];
                (&mut ext.enabled, &mut ext.actions)
            }
            Self::RadialKey => bail!("请在灵控圆盘中修改热键"),
        };
        if let Some(path) = skip {
            skip_legacy(actions, path)?;
            if !actions.is_empty() {
                return Ok(());
            }
        }
        *enabled = false;
        Ok(())
    }
}

// Removing the last unsupported step must not leave an invalid empty sequence.
fn skip_legacy(actions: &mut Vec<Action>, path: &[usize]) -> Result<()> {
    let Some((&index, nested)) = path.split_first() else {
        bail!("请选择待适配动作")
    };
    match actions.get_mut(index) {
        Some(Action::LegacyUnsupported { .. }) if nested.is_empty() => {}
        Some(Action::Sequence { steps }) if !nested.is_empty() => {
            skip_legacy(steps, nested)?;
            if !steps.is_empty() {
                return Ok(());
            }
        }
        _ => bail!("动作已变更，请重新检查"),
    }
    actions.remove(index);
    Ok(())
}

#[derive(Debug)]
enum Finding {
    Duplicate(Binding, Binding),
    Conflict(Binding, Binding),
    Legacy(Binding, Vec<usize>),
    Override(String),
}

#[derive(Default)]
struct Review {
    issues: Vec<(String, Finding)>,
}

pub(super) fn hotkey_duplicates(cfg: &Config) -> Vec<(String, Option<usize>, usize)> {
    let mut conflicts = Vec::new();
    if !cfg.needs_listener(ModuleId::Hotkeys) {
        return conflicts;
    }
    let mut chords = BTreeMap::new();
    if cfg.needs_listener(ModuleId::RadialMenu)
        && let Ok(chord) = parse(&cfg.radial.hotkey)
    {
        chords.insert((chord.modifiers, chord.key), ("灵控圆盘", None));
    }
    let mut sides = BTreeMap::new();
    for (index, rule) in cfg
        .hotkeys
        .rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule.valid && !rule.actions.is_empty())
    {
        let binding = (rule.name.as_str(), Some(index));
        let (owner, first) = if let Some(side) = crate::hotkeys::SideShortcut::parse(&rule.keys) {
            sides.entry(side).or_insert(binding)
        } else if let Ok(chord) = parse(&rule.keys) {
            chords
                .entry((chord.modifiers, chord.key))
                .or_insert(binding)
        } else {
            continue;
        };
        if *first != Some(index) {
            conflicts.push((
                format!("热键 {} 冲突 · 「{owner}」和「{}」", rule.keys, rule.name),
                *first,
                index,
            ));
        }
    }
    conflicts
}

impl Review {
    fn legacy(&mut self, binding: Binding, label: &str, actions: &[Action], path: &mut Vec<usize>) {
        for (i, action) in actions.iter().enumerate() {
            path.push(i);
            match action {
                Action::LegacyUnsupported { note, .. } => {
                    let number = path
                        .iter()
                        .map(|i| (i + 1).to_string())
                        .collect::<Vec<_>>()
                        .join(".");
                    self.issues.push((
                        format!("{label} · 动作 {number} 待适配 · {note}"),
                        Finding::Legacy(binding, path.clone()),
                    ));
                }
                Action::Sequence { steps } => self.legacy(binding, label, steps, path),
                _ => {}
            }
            path.pop();
        }
    }

    fn check(cfg: &Config) -> Self {
        let mut review = Self::default();
        let mut path = Vec::new();
        if cfg.installed(ModuleId::MouseGesture) {
            let g = &cfg.gesture;
            for scope in 0..=g.app_groups.len() {
                let label = if scope == 0 {
                    "全局"
                } else {
                    &g.app_groups[scope - 1].name
                };
                let mut first = BTreeMap::new();
                let rules = edit::rules(g, scope);
                for (i, rule) in rules.iter().enumerate().filter(|(_, r)| r.valid) {
                    let source = Binding::Gesture(scope, i);
                    let key = rule.sign.to_ascii_uppercase();
                    let winner = *first.entry(key).or_insert(i);
                    if winner != i {
                        review.issues.push((
                            format!(
                                "{label} · {} 重复，首条「{}」优先于「{}」",
                                rule.sign, rules[winner].name, rule.name
                            ),
                            Finding::Duplicate(Binding::Gesture(scope, winner), source),
                        ));
                    }
                    review.legacy(
                        source,
                        &format!("{label} · {}", rule.name),
                        &rule.actions,
                        &mut path,
                    );
                }
            }
        }
        for (message, first, other) in hotkey_duplicates(cfg) {
            review.issues.push((
                message,
                Finding::Conflict(
                    first.map_or(Binding::RadialKey, Binding::Hotkey),
                    Binding::Hotkey(other),
                ),
            ));
        }
        if cfg.installed(ModuleId::Hotkeys) {
            for (i, r) in cfg
                .hotkeys
                .rules
                .iter()
                .enumerate()
                .filter(|(_, r)| r.valid)
            {
                review.legacy(
                    Binding::Hotkey(i),
                    &format!("热键 · {}", r.name),
                    &r.actions,
                    &mut path,
                );
            }
        }
        if cfg.installed(ModuleId::WheelEdge) {
            let wheel = &cfg.wheel_edge;
            for (i, edge) in [&wheel.left, &wheel.right, &wheel.top, &wheel.bottom]
                .into_iter()
                .enumerate()
                .filter(|(_, e)| e.valid)
            {
                for (slot, (name, list)) in [
                    ("上滚", &edge.up_actions),
                    ("下滚", &edge.down_actions),
                    ("中键", &edge.press_actions),
                ]
                .into_iter()
                .enumerate()
                {
                    review.legacy(
                        Binding::Edge(i, slot),
                        &format!("边缘滚轮 · {} · {name}", edge.name),
                        list,
                        &mut path,
                    );
                }
            }
        }
        if cfg.installed(ModuleId::HotCorner) {
            let c = &cfg.hot_corner;
            for (i, corner) in [&c.top_left, &c.top_right, &c.bottom_left, &c.bottom_right]
                .into_iter()
                .enumerate()
                .filter(|(_, c)| c.valid)
            {
                review.legacy(
                    Binding::Corner(i),
                    &format!("触发角 · {}", corner.name),
                    &corner.actions,
                    &mut path,
                );
            }
        }
        for (i, ext) in cfg.extensions.iter().enumerate().filter(|(_, e)| e.enabled) {
            review.legacy(
                Binding::Extension(i),
                &format!("扩展 · {}", ext.name),
                &ext.actions,
                &mut path,
            );
        }
        review
    }

    fn add_overrides(&mut self, cfg: &Config) {
        if !cfg.installed(ModuleId::MouseGesture) {
            return;
        }
        let groups = &cfg.gesture.app_groups;
        let apps: BTreeSet<_> = groups
            .iter()
            .flat_map(|g| &g.match_apps)
            .map(|s| s.to_ascii_lowercase())
            .collect();
        for app in apps {
            let matched: Vec<_> = groups
                .iter()
                .filter(|g| g.match_apps.iter().any(|n| n.eq_ignore_ascii_case(&app)))
                .collect();
            let mut details = Vec::new();
            if matched.len() > 1 {
                let order = matched
                    .iter()
                    .map(|g| g.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" → ");
                details.push(format!("组优先级 {order}"));
            }
            if matched.iter().any(|g| g.ignore_global) {
                details.push("忽略全局规则".into());
            }
            for (sign, rule) in resolver::configured(cfg, &app) {
                if !rule.overridden.is_empty() {
                    details.push(format!(
                        "{sign} 使用「{} · {}」，覆盖 {}",
                        rule.source,
                        rule.rule.name,
                        rule.overridden.join("、")
                    ));
                }
            }
            if details.is_empty() {
                continue;
            }
            if let Some(reason) = resolver::blocked_reason(cfg, &app) {
                details.insert(0, format!("当前{reason}"));
            }
            self.issues.push((
                format!("{app} · {}", details.join("。")),
                Finding::Override(app),
            ));
        }
    }
}

impl Settings {
    pub(in crate::settings) fn needs_review(&self) -> bool {
        !Review::check(&self.draft).issues.is_empty()
    }

    pub(in crate::settings) fn review_panel(&self, cx: &Context<Self>) -> Div {
        let mut review = Review::check(&self.draft);
        let count = review.issues.len();
        let controls = self.anchor_setting(search::Setting::PathCheck, self.path_controls(cx), cx);
        let mut panel = card(cx).gap_2().child(controls);
        if count == 0 && !self.reviewing && self.draft == self.saved {
            return panel;
        }
        review.add_overrides(&self.draft);
        if count > 0 {
            panel = panel.child(heading(format!("保存前检查 · {count} 项待确认")));
        }
        for (i, (text, issue)) in review.issues.into_iter().enumerate() {
            let mut controls = row().flex_wrap().gap_1();
            let open = |id: &str, label: &'static str, target: Binding| {
                link_btn(cx, format!("review-{i}-{id}"), label, move |s| {
                    target.open(s, &[]);
                    Ok(())
                })
            };
            match issue {
                Finding::Duplicate(first, other) => {
                    controls = controls
                        .child(open("first", "查看首条", first))
                        .child(open("other", "修改重复项", other))
                        .child(button(
                            cx,
                            format!("review-disable-{i}"),
                            "停用重复项",
                            move |s| other.repair(&mut s.draft, None),
                        ));
                }
                Finding::Conflict(first, other) => {
                    controls = controls
                        .child(open("first", "修改第一处", first))
                        .child(open("other", "修改第二处", other));
                }
                Finding::Legacy(binding, path) => {
                    let target = path.clone();
                    controls = controls
                        .child(link_btn(
                            cx,
                            format!("review-edit-{i}"),
                            "替换动作",
                            move |s| {
                                binding.open(s, &target);
                                Ok(())
                            },
                        ))
                        .child(button(
                            cx,
                            format!("review-skip-{i}"),
                            "跳过并移除此步",
                            move |s| binding.repair(&mut s.draft, Some(&path)),
                        ))
                        .child(button(
                            cx,
                            format!("review-keep-{i}"),
                            "保留并停用该绑定",
                            move |s| binding.repair(&mut s.draft, None),
                        ));
                }
                Finding::Override(app) => {
                    controls = controls.child(link_btn(
                        cx,
                        format!("review-trial-{i}"),
                        "按应用试画",
                        move |s| s.begin_trial(&app),
                    ));
                }
            }
            panel = panel.child(
                col()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(text)
                    .child(controls),
            );
        }
        let status = &self.status;
        let registration = if !status.online {
            "常驻核心离线".to_owned()
        } else if status.paused {
            "常驻核心已暂停".to_owned()
        } else if status.hotkey_error.is_some() || !status.hotkey_conflicts.is_empty() {
            let errors = status
                .hotkey_error
                .iter()
                .chain(&status.hotkey_conflicts)
                .cloned()
                .collect::<Vec<_>>();
            format!("热键冲突 · {}", errors.join("。"))
        } else if !status
            .running
            .iter()
            .any(|id| matches!(id, ModuleId::Hotkeys | ModuleId::RadialMenu))
        {
            "未启用热键模块".to_owned()
        } else {
            "系统热键已注册".to_owned()
        };
        panel.child(note(registration, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::{GestureAppGroup, GestureRule};

    fn rule(name: &str) -> GestureRule {
        GestureRule {
            sign: "UP".into(),
            name: name.into(),
            valid: true,
            actions: vec![Action::Delay { ms: 42 }],
        }
    }

    #[::core::prelude::v1::test]
    fn first_enabled_wins_and_overrides_are_informational() -> Result<()> {
        let mut cfg = Config::default();
        let mut off = rule("停用项");
        off.valid = false;
        let mut case_variant = rule("重复");
        case_variant.sign = "up".into();
        cfg.gesture.global_rules = vec![off, rule("第一条"), case_variant];
        for name in ["第一组", "第二组"] {
            cfg.gesture.app_groups.push(GestureAppGroup {
                name: name.into(),
                match_apps: vec!["Editor.EXE".into()],
                ignore_global: false,
                rules: vec![rule(name)],
            });
        }
        let review = Review::check(&cfg);
        assert!(matches!(
            review.issues.as_slice(),
            [(
                _,
                Finding::Duplicate(Binding::Gesture(0, 1), Binding::Gesture(0, 2))
            )]
        ));
        Binding::Gesture(0, 2).repair(&mut cfg, None)?;
        let mut review = Review::check(&cfg);
        assert!(review.issues.is_empty());
        review.add_overrides(&cfg);
        assert_eq!(review.issues.len(), 1);
        assert!(review.issues[0].0.contains("第一组 → 第二组"));
        assert!(review.issues[0].0.contains("全局 · 第一条"));
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn equivalent_chords_only_conflict_when_registered_together() -> Result<()> {
        let mut cfg = Config::default();
        cfg.radial.hotkey = "Alt+Control+PgUp".into();
        cfg.hotkeys.rules[0].keys = "ctrl+alt+PAGEUP".into();
        assert!(Review::check(&cfg).issues.is_empty());
        cfg.set_enabled(ModuleId::Hotkeys, true)?;
        assert!(matches!(
            Review::check(&cfg).issues.as_slice(),
            [(_, Finding::Conflict(Binding::RadialKey, Binding::Hotkey(0)))]
        ));
        cfg.hotkeys.rules[0].valid = false;
        assert!(Review::check(&cfg).issues.is_empty());
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn skipping_legacy_step_preserves_siblings_and_disabling_preserves_payload() -> Result<()> {
        let mut cfg = Config::default();
        let legacy = Action::LegacyUnsupported {
            raw: vec![],
            note: "旧动作".into(),
        };
        let edge = &mut cfg.wheel_edge.left;
        edge.press_actions = vec![Action::Sequence {
            steps: vec![legacy.clone()],
        }];
        let review = Review::check(&cfg);
        let Finding::Legacy(target, path) = &review.issues[0].1 else {
            panic!("应定位到旧动作")
        };
        target.repair(&mut cfg, Some(path))?;
        assert!(cfg.wheel_edge.left.valid);
        assert!(cfg.wheel_edge.left.press_actions.is_empty());
        assert!(!cfg.wheel_edge.left.up_actions.is_empty());
        cfg.hotkeys.rules[0].actions = vec![legacy.clone()];
        Binding::Hotkey(0).repair(&mut cfg, None)?;
        assert_eq!(cfg.hotkeys.rules[0].actions, [legacy]);
        assert!(!cfg.hotkeys.rules[0].valid);
        assert!(Review::check(&cfg).issues.is_empty());
        config::validate(&cfg)
    }
}
