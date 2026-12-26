use super::views::app_rules::process_key;
pub use crate::config::GesturePack as Pack;
use crate::{
    config::{Config, GestureAppGroup, GestureConfig, GestureRule, GestureTemplate},
    gesture::{edit, resolver},
    modules::{ModuleId, context::policy},
};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

mod packs;
pub use packs::{installed, manage};

pub(super) fn rule_count(pack: Pack) -> usize {
    pack.rules().len()
}

pub(super) fn gesture_label(sign: &str) -> String {
    if let Some(label) = crate::presentation::Source::direction_label(sign) {
        return label;
    }
    match edit::wheel_index(sign) {
        Some(0) => "轮↑".into(),
        Some(1) => "轮↓".into(),
        _ => sign.into(),
    }
}

pub(super) fn pack_examples(pack: Pack) -> Vec<(String, String)> {
    pack.rules()
        .into_iter()
        .take(3)
        .map(|rule| (gesture_label(&rule.sign), rule.name))
        .collect()
}

pub(super) struct InstalledRule<'a> {
    pub rule: &'a GestureRule,
    pub status: &'static str,
}

pub(super) fn installed_rules<'a>(
    cfg: &'a Config,
    target: &str,
    pack: Pack,
) -> Option<Vec<InstalledRule<'a>>> {
    let install = cfg
        .gesture_packs
        .iter()
        .find(|entry| entry.app.eq_ignore_ascii_case(target) && entry.pack == pack)?;
    let resolved = resolver::configured(cfg, target);
    let local = groups(&cfg.gesture, target);
    Some(
        install
            .entries
            .iter()
            .map(|entry| {
                let effective = resolver::get_rule(&resolved, &entry.installed.sign)
                    .filter(|rule| rule.scope > 0);
                let status = if effective.is_some_and(|rule| rule.rule == entry.installed) {
                    "已配置"
                } else if !entry.installed.valid
                    && effective.is_none()
                    && local
                        .iter()
                        .flat_map(|group| &group.rules)
                        .any(|rule| rule == &entry.installed)
                {
                    "已停用"
                } else if local
                    .iter()
                    .flat_map(|group| &group.rules)
                    .any(|rule| rule.sign.eq_ignore_ascii_case(&entry.installed.sign))
                {
                    "已修改"
                } else {
                    "已移除"
                };
                InstalledRule {
                    rule: &entry.installed,
                    status,
                }
            })
            .collect(),
    )
}

pub(super) fn installed_counts(cfg: &Config, target: &str, pack: Pack) -> Option<(usize, usize)> {
    let rules = installed_rules(cfg, target, pack)?;
    let configured = rules.iter().filter(|rule| rule.status == "已配置").count();
    Some((configured, rules.len()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Pack(Pack),
    App(String),
}

#[derive(Clone)]
pub struct Options {
    pub source: Source,
    pub gestures: bool,
    pub radial: bool,
    pub shared: bool,
    pub choices: BTreeMap<String, bool>,
    pub renames: BTreeMap<String, String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            source: Source::Pack(Pack::Browser),
            gestures: true,
            radial: false,
            shared: false,
            choices: BTreeMap::new(),
            renames: BTreeMap::new(),
        }
    }
}

pub struct Row {
    pub sign: String,
    pub current: String,
    pub proposed: String,
    pub origin: String,
    pub selected: bool,
    pub conflict: bool,
    pub same: bool,
    pub inherited: bool,
    pub rename: Option<String>,
}

pub struct Preview {
    pub draft: Config,
    pub rows: Vec<Row>,
    pub notes: Vec<String>,
    pub added: usize,
    pub replaced: usize,
}

pub fn preview(cfg: &Config, target: &str, options: &Options) -> Result<Preview> {
    let target = process_key(target).context("请先选择有效的目标应用")?;
    let mut plan = Preview {
        draft: cfg.clone(),
        rows: Vec::new(),
        notes: Vec::new(),
        added: 0,
        replaced: 0,
    };
    let source = match &options.source {
        Source::App(name) => {
            let app = process_key(name).context("请选择来源应用")?;
            ensure!(app != target, "来源和目标应用相同");
            Some(app)
        }
        Source::Pack(_) => None,
    };
    if options.gestures {
        for app in source.iter().chain([&target]) {
            if let Some(reason) = resolver::blocked_reason(cfg, app) {
                plan.notes
                    .push(format!("{app} 手势{reason}，以下按已配置的规则预览"));
            }
        }
        plan.gestures(cfg, &target, source.as_deref(), options)?;
    }
    if options.radial
        && let Some(source) = &source
    {
        plan.radial(cfg, &target, source, options.shared)?;
    }
    Ok(plan)
}

/// 将手势包直接套用到全局规则；不绑定具体应用，也不写入应用手势包归属记录。
pub fn preview_global(cfg: &Config, options: &Options) -> Result<Preview> {
    let Source::Pack(pack) = options.source else {
        anyhow::bail!("仅支持向全局规则套用手势包");
    };
    let mut plan = Preview {
        draft: cfg.clone(),
        rows: Vec::new(),
        notes: Vec::new(),
        added: 0,
        replaced: 0,
    };
    if !options.gestures {
        return Ok(plan);
    }
    let defaults = GestureConfig::default();
    let mut chosen = Vec::new();
    for (mut rule, origin) in pack
        .rules()
        .into_iter()
        .map(|rule| (rule, pack.label().to_owned()))
    {
        let sign = rule.sign.clone();
        let template = defaults.templates.iter().find(|t| t.sign == sign);
        if let Some(template) = template {
            rule.sign = template_name(&plan.draft.gesture, template, options.renames.get(&sign))?;
        } else if !edit::WHEEL_SIGNS.contains(&sign.as_str()) {
            plan.notes
                .push(format!("{sign} 缺少轨迹模板，请先修复手势包"));
            continue;
        }
        let rename = (rule.sign != sign).then(|| rule.sign.clone());
        let existing = plan
            .draft
            .gesture
            .global_rules
            .iter()
            .position(|r| r.sign.eq_ignore_ascii_case(&rule.sign));
        let before = existing.map(|i| plan.draft.gesture.global_rules[i].clone());
        let same = before.as_ref().is_some_and(|r| r == &rule);
        let conflict = !same && (before.is_some() || rename.is_some());
        let selected = !same
            && options
                .choices
                .get(&rule.sign)
                .copied()
                .unwrap_or(!conflict);
        let current = match &before {
            Some(r) if r.valid => format!("{} · 全局", r.name),
            Some(rule) => format!("{} · 已停用", rule.name),
            None => "未绑定".into(),
        };
        plan.rows.push(Row {
            sign,
            current,
            proposed: rule.name.clone(),
            origin,
            selected,
            conflict,
            same,
            inherited: false,
            rename,
        });
        if !selected {
            continue;
        }
        if let Some(template) = template
            && !plan
                .draft
                .gesture
                .templates
                .iter()
                .any(|t| t.sign.eq_ignore_ascii_case(&rule.sign))
        {
            edit::save_template(&mut plan.draft.gesture, None, &rule.sign, &template.points)?;
        }
        if before.is_some() {
            plan.replaced += 1;
        } else {
            plan.added += 1;
        }
        chosen.push((rule, existing));
    }
    for (rule, existing) in chosen {
        match existing {
            Some(index) => plan.draft.gesture.global_rules[index] = rule,
            None => plan.draft.gesture.global_rules.push(rule),
        }
    }
    Ok(plan)
}

fn matches(group: &GestureAppGroup, app: &str) -> bool {
    group
        .match_apps
        .iter()
        .any(|name| name.eq_ignore_ascii_case(app))
}

fn groups<'a>(gesture: &'a GestureConfig, app: &str) -> Vec<&'a GestureAppGroup> {
    gesture
        .app_groups
        .iter()
        .filter(|group| matches(group, app))
        .collect()
}

pub(super) fn unique_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut name = base.to_owned();
    let mut suffix = 2;
    while taken(&name) {
        name = format!("{base} ({suffix})");
        suffix += 1;
    }
    name
}

fn detach(gesture: &mut GestureConfig, app: &str) {
    gesture.app_groups.retain_mut(|group| {
        if !matches(group, app) {
            return true;
        }
        group
            .match_apps
            .retain(|name| !name.eq_ignore_ascii_case(app));
        !group.match_apps.is_empty()
            || gesture
                .triggers
                .iter()
                .any(|t| t.group.as_ref() == Some(&group.name))
    });
}

// 旧配置可能命中多个组。拆分时保留原来的匹配顺序、停用草稿和全局继承策略。
pub(super) fn dedicated_group(gesture: &mut GestureConfig, app: &str) -> usize {
    let existing = groups(gesture, app);
    if existing.len() == 1 && existing[0].match_apps.len() == 1 {
        return gesture
            .app_groups
            .iter()
            .position(|g| matches(g, app))
            .unwrap();
    }
    let rules = existing
        .iter()
        .flat_map(|group| group.rules.iter().cloned())
        .collect();
    let ignore_global = existing.iter().any(|group| group.ignore_global);
    detach(gesture, app);
    let name = unique_name(app, |name| {
        gesture
            .app_groups
            .iter()
            .any(|group| group.name.eq_ignore_ascii_case(name))
    });
    gesture.app_groups.push(GestureAppGroup {
        name,
        match_apps: vec![app.into()],
        ignore_global,
        rules,
    });
    gesture.app_groups.len() - 1
}

pub(super) fn isolate_rule(
    config: &mut Config,
    app: &str,
    expected: &resolver::ResolvedRule,
) -> Result<(usize, usize)> {
    let app = process_key(app).context("请先选择有效的应用进程")?;
    let configured = resolver::configured(config, &app);
    ensure!(
        resolver::get_rule(&configured, &expected.rule.sign) == Some(expected),
        "当前绑定已变化，请重新选择"
    );
    let group = dedicated_group(&mut config.gesture, &app);
    let rules = &mut config.gesture.app_groups[group].rules;
    let index = if expected.scope == 0 {
        rules.push(expected.rule.clone());
        rules.len() - 1
    } else {
        edit::binding_index(rules, &expected.rule.sign).context("未找到原应用规则")?
    };
    Ok((group + 1, index))
}

fn put_rule(group: &mut GestureAppGroup, rule: GestureRule) -> Option<GestureRule> {
    if let Some(i) = edit::binding_index(&group.rules, &rule.sign) {
        return Some(std::mem::replace(&mut group.rules[i], rule));
    }
    group.rules.push(rule);
    None
}

fn template_name(
    gesture: &GestureConfig,
    incoming: &GestureTemplate,
    rename: Option<&String>,
) -> Result<String> {
    let existing = gesture
        .templates
        .iter()
        .find(|template| template.sign == incoming.sign);
    if existing == Some(incoming) {
        return Ok(incoming.sign.clone());
    }
    // 识别器在同分时选择首条。复用同形模板，避免再次导入产生无法命中的副本。
    if let Some(same) = gesture
        .templates
        .iter()
        .find(|template| template.points == incoming.points)
    {
        return Ok(same.sign.clone());
    }
    let taken = |name: &str| {
        gesture
            .templates
            .iter()
            .any(|template| template.sign.eq_ignore_ascii_case(name))
            || edit::WHEEL_SIGNS
                .iter()
                .any(|sign| sign.eq_ignore_ascii_case(name))
    };
    if !taken(&incoming.sign) {
        return Ok(incoming.sign.clone());
    }
    if let Some(name) = rename {
        let name = name.trim();
        ensure!(!name.is_empty() && !taken(name), "请输入可用的新模板名称");
        return Ok(name.into());
    }
    Ok(unique_name(&incoming.sign, taken))
}

impl Preview {
    fn gestures(
        &mut self,
        cfg: &Config,
        target: &str,
        source: Option<&str>,
        options: &Options,
    ) -> Result<()> {
        let target_groups = groups(&cfg.gesture, target);
        let current = resolver::configured(cfg, target);
        let shared = options.shared && source.is_some();
        let rules: Vec<_> = match &options.source {
            Source::Pack(pack) => pack
                .rules()
                .into_iter()
                .map(|r| (r, pack.label().into()))
                .collect(),
            Source::App(_) => resolver::configured(cfg, source.unwrap())
                .into_values()
                .map(|r| (r.rule, r.source))
                .collect(),
        };
        let defaults = GestureConfig::default();
        let mut chosen = Vec::new();
        for (mut rule, origin) in rules {
            let sign = rule.sign.clone();
            let inherited = origin == "全局";
            let template = if source.is_none() {
                defaults.templates.iter().find(|t| t.sign == sign)
            } else {
                cfg.gesture
                    .templates
                    .iter()
                    .find(|t| t.sign == sign)
                    .or_else(|| defaults.templates.iter().find(|t| t.sign == sign))
            };
            if let Some(template) = template {
                rule.sign =
                    template_name(&self.draft.gesture, template, options.renames.get(&sign))?;
            } else if !edit::WHEEL_SIGNS.contains(&sign.as_str()) {
                self.notes
                    .push(format!("{sign} 缺少轨迹模板，请先修复来源规则"));
                continue;
            }
            let rename = (rule.sign != sign).then(|| rule.sign.clone());
            let before = current.get(&rule.sign);
            let disabled = target_groups.iter().find_map(|g| {
                g.rules
                    .iter()
                    .find(|r| !r.valid && r.sign == rule.sign)
                    .map(|r| format!("{} · {}（已停用）", r.name, g.name))
            });
            let same = before.is_some_and(|r| r.rule == rule);
            let conflict = !same && (before.is_some() || disabled.is_some() || rename.is_some());
            let selected = !same
                && if shared && !conflict {
                    !inherited
                } else {
                    options
                        .choices
                        .get(&sign)
                        .copied()
                        .unwrap_or(!inherited && !conflict)
                };
            let label = before
                .map(|r| format!("{} · {}", r.rule.name, r.source))
                .or_else(|| disabled.clone())
                .unwrap_or_else(|| "未绑定".into());
            self.rows.push(Row {
                sign,
                current: label,
                proposed: rule.name.clone(),
                origin,
                selected,
                conflict,
                same,
                inherited,
                rename,
            });
            if !selected {
                continue;
            }
            let mut created_template = None;
            if let Some(template) = template
                && !self
                    .draft
                    .gesture
                    .templates
                    .iter()
                    .any(|t| t.sign == rule.sign)
            {
                let index = edit::save_template(
                    &mut self.draft.gesture,
                    None,
                    &rule.sign,
                    &template.points,
                )?;
                created_template = Some(self.draft.gesture.templates[index].clone());
            }
            if before.is_some() || disabled.is_some() {
                self.replaced += 1;
            } else {
                self.added += 1;
            }
            chosen.push((rule, created_template));
        }
        if let Some(source) = source.filter(|_| shared) {
            self.share_gestures(cfg, source, target);
            return Ok(());
        }
        let linked = source.is_some_and(|name| target_groups.iter().any(|g| matches(g, name)));
        if chosen.is_empty() && !linked {
            return Ok(());
        }
        for group in target_groups
            .iter()
            .filter(|group| group.match_apps.len() > 1)
        {
            self.notes.push(format!(
                "将 {target} 从「{}」拆出，原组成员为 {}",
                group.name,
                group.match_apps.join("、")
            ));
        }
        let index = dedicated_group(&mut self.draft.gesture, target);
        let created_group = target_groups
            .is_empty()
            .then(|| self.draft.gesture.app_groups[index].name.clone());
        for (mut rule, created_template) in chosen {
            if let Source::Pack(pack) = options.source
                && let Some(install) = self
                    .draft
                    .gesture_packs
                    .iter()
                    .find(|p| p.app.eq_ignore_ascii_case(target) && p.pack == pack)
            {
                rule.valid = install.enabled;
            }
            let previous = put_rule(&mut self.draft.gesture.app_groups[index], rule.clone());
            if let Source::Pack(pack) = options.source {
                let entry = crate::config::GesturePackEntry {
                    installed: rule,
                    previous,
                    created_template,
                };
                packs::record(&mut self.draft, target, pack, entry, created_group.clone());
            }
        }
        Ok(())
    }

    fn share_gestures(&mut self, cfg: &Config, source: &str, target: &str) {
        let gesture = &mut self.draft.gesture;
        let from = groups(&cfg.gesture, source);
        let to = groups(&cfg.gesture, target);
        if from.len() == 1 && to.len() == 1 && matches(from[0], target) {
            self.notes.push(format!(
                "已共享手势，修改会影响 {}",
                from[0].match_apps.join("、")
            ));
            return;
        }
        for group in to.iter().filter(|group| group.match_apps.len() > 1) {
            self.notes.push(format!(
                "{target} 将退出「{}」 · {}",
                group.name,
                group.match_apps.join("、")
            ));
        }
        detach(gesture, target);
        let index = if from.len() == 1 {
            gesture
                .app_groups
                .iter()
                .position(|g| matches(g, source))
                .unwrap()
        } else {
            if from.len() > 1 {
                self.notes
                    .push(format!("{source} 命中多个组，将按优先级合并为专属共享组"));
            }
            dedicated_group(gesture, source)
        };
        let group = &mut gesture.app_groups[index];
        group.match_apps.push(target.into());
        self.notes.push(format!(
            "共享手势「{}」后，修改会影响 {}",
            group.name,
            group.match_apps.join("、")
        ));
        if group.ignore_global != to.iter().any(|g| g.ignore_global) {
            let mode = if group.ignore_global {
                "忽略"
            } else {
                "继承"
            };
            self.notes
                .push(format!("{target} 将随共享组{mode}全局手势"));
        }
        let target_rules = resolver::configured(cfg, target);
        let keep_source: BTreeSet<_> = self
            .rows
            .iter()
            .filter(|r| r.selected || r.same)
            .map(|row| row.sign.as_str())
            .collect();
        // 采用目标的全局项时，优先恢复继承。仅忽略全局的组才需要写入专属副本。
        for row in self.rows.iter().filter(|r| r.conflict && !r.selected) {
            group.rules.retain(|r| !r.valid || r.sign != row.sign);
            if group.ignore_global
                && let Some(item) = target_rules.get(&row.sign)
                && item.source == "全局"
            {
                group.rules.push(item.rule.clone());
            }
        }
        // 按常驻核心实际选中的首条规则合并，避免低优先级的同名绑定覆盖它。
        for item in target_rules.values().filter(|item| item.source != "全局") {
            if !keep_source.contains(item.rule.sign.as_str()) && !group.rules.contains(&item.rule) {
                group.rules.push(item.rule.clone());
            }
        }
        for rule in to
            .iter()
            .flat_map(|group| &group.rules)
            .filter(|r| !r.valid)
        {
            if !group.rules.contains(rule) {
                group.rules.push(rule.clone());
            }
        }
        let before = resolver::configured(cfg, source);
        let after = resolver::configured(&self.draft, source);
        let signs: BTreeSet<_> = before.keys().chain(after.keys()).collect();
        for sign in signs {
            let original = before.get(sign).map(|item| &item.rule);
            let merged = after.get(sign).map(|item| &item.rule);
            if original != merged {
                let old = original.map_or("未绑定", |r| r.name.as_str());
                let new = merged.map_or("未绑定", |r| r.name.as_str());
                self.notes.push(format!(
                    "共享后 {source} 的 {sign} 将从「{old}」改为「{new}」"
                ));
            }
        }
    }

    fn radial(&mut self, cfg: &Config, target: &str, source: &str, shared: bool) -> Result<()> {
        if !cfg.installed(ModuleId::RadialMenu) {
            self.notes
                .push("灵控圆盘未添加，需在「管理模块」中添加后使用".into());
        }
        let source_id = policy(cfg, source).and_then(|p| p.profile_id.as_deref());
        let target_id = policy(cfg, target).and_then(|p| p.profile_id.as_deref());
        let pages = match source_id {
            Some(id) => cfg.radial.profiles.get(id).context("来源圆盘配置不存在")?,
            None => &cfg.radial.pages,
        };
        let draft = &mut self.draft;
        let id = if shared && let Some(id) = source_id {
            id.to_owned()
        } else if !shared
            && let Some(id) = target_id
            && source_id != Some(id)
            && cfg.radial.profiles.get(id) == Some(pages)
            && !cfg.app_profiles.iter().any(|(name, p)| {
                !name.eq_ignore_ascii_case(target) && p.profile_id.as_deref() == Some(id)
            })
        {
            id.to_owned()
        } else {
            let base = if shared {
                format!("{source} 共享")
            } else {
                format!("{target} 副本")
            };
            let id = unique_name(&base, |name| draft.radial.profiles.contains_key(name));
            draft.radial.profiles.insert(id.clone(), pages.clone());
            id
        };
        for app in [target, source]
            .into_iter()
            .take(if shared { 2 } else { 1 })
        {
            let key = draft
                .app_profiles
                .keys()
                .find(|name| name.eq_ignore_ascii_case(app))
                .cloned()
                .unwrap_or_else(|| app.into());
            draft.app_profiles.entry(key).or_default().profile_id = Some(id.clone());
        }
        let bound: Vec<_> = draft
            .app_profiles
            .iter()
            .filter(|(_, p)| p.profile_id.as_ref() == Some(&id))
            .map(|(app, _)| app.as_str())
            .collect();
        self.notes.push(format!(
            "圆盘 {} 页 · {} → {id} · 绑定 {}",
            pages.len(),
            target_id.unwrap_or("全局默认"),
            bound.join("、")
        ));
        Ok(())
    }
}

#[cfg(test)]
mod tests;
