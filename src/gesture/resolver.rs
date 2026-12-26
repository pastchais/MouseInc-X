use crate::{
    config::{Config, GestureRule},
    modules::ModuleId,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedRule {
    pub rule: GestureRule,
    pub source: String,
    pub scope: usize,
    pub index: usize,
    pub overridden: Vec<String>,
    pub same_scope_conflicts: Vec<String>,
}

/// 按符号查找已解析规则，兼容历史或手动配置中的大小写差异。
pub fn get_rule<'a>(
    rules: &'a BTreeMap<String, ResolvedRule>,
    sign: &str,
) -> Option<&'a ResolvedRule> {
    rules.get(sign).or_else(|| {
        rules
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(sign))
            .map(|(_, value)| value)
    })
}

pub(crate) fn has_bound_rule(rules: &BTreeMap<String, ResolvedRule>, sign: &str) -> bool {
    get_rule(rules, sign).is_some_and(|resolved| !resolved.rule.actions.is_empty())
}

pub fn remove_rule(rules: &mut BTreeMap<String, ResolvedRule>, sign: &str) -> Option<ResolvedRule> {
    if let Some(removed) = rules.remove(sign) {
        return Some(removed);
    }
    let key = rules
        .keys()
        .find(|key| key.eq_ignore_ascii_case(sign))?
        .clone();
    rules.remove(&key)
}

fn push_scope_rules(
    out: &mut BTreeMap<String, ResolvedRule>,
    scope: usize,
    source: &str,
    rules: &[GestureRule],
) {
    for (index, rule) in rules.iter().enumerate().filter(|(_, rule)| rule.valid) {
        use std::collections::btree_map::Entry;
        match out.entry(rule.sign.to_ascii_uppercase()) {
            Entry::Vacant(slot) => {
                slot.insert(ResolvedRule {
                    rule: rule.clone(),
                    source: source.into(),
                    scope,
                    index,
                    overridden: vec![],
                    same_scope_conflicts: vec![],
                });
            }
            Entry::Occupied(mut slot) => {
                let entry = slot.get_mut();
                if entry.scope == scope {
                    entry.same_scope_conflicts.push(rule.name.clone());
                } else {
                    entry.overridden.push(format!("{source} · {}", rule.name));
                }
            }
        }
    }
}

fn original_signs(rules: BTreeMap<String, ResolvedRule>) -> BTreeMap<String, ResolvedRule> {
    if rules.iter().all(|(key, rule)| key == &rule.rule.sign) {
        return rules;
    }
    rules
        .into_values()
        .map(|rule| (rule.rule.sign.clone(), rule))
        .collect()
}

pub fn blocked_reason(config: &Config, process: &str) -> Option<&'static str> {
    let policy = config.module_policy(ModuleId::MouseGesture, process);
    if policy.effective {
        return None;
    }
    match policy.source {
        crate::config::ModulePolicySource::NotAdded => Some("模块未添加"),
        crate::config::ModulePolicySource::UnknownProcess => Some("无法识别前台应用"),
        crate::config::ModulePolicySource::ExclusionList => Some("已排除"),
        crate::config::ModulePolicySource::RecordingPrivacy => Some("录屏保护中"),
        crate::config::ModulePolicySource::ApplicationRule => Some("应用规则已禁用"),
        crate::config::ModulePolicySource::Scenario => Some("自动场景已关闭手势"),
        crate::config::ModulePolicySource::GlobalDefault => Some("全局开关已关闭"),
        crate::config::ModulePolicySource::ExternalIntegration => Some("非内置模块"),
    }
}

/// Resolve effective gesture rules for a runtime foreground process name.
/// Passing `None` resolves global rules directly.
pub fn resolve(config: &Config, process: Option<&str>) -> BTreeMap<String, ResolvedRule> {
    let Some(name) = process.filter(|s| !s.is_empty()) else {
        return resolve_scope(config, 0);
    };
    if blocked_reason(config, name).is_some() {
        return BTreeMap::new();
    }
    configured(config, name)
}

/// 编辑离线或停用的应用时，也按运行时的优先级展示绑定。
pub fn configured(config: &Config, name: &str) -> BTreeMap<String, ResolvedRule> {
    let mut out = BTreeMap::new();
    let mut include_global = true;
    for (index, group) in config.gesture.app_groups.iter().enumerate() {
        if group
            .match_apps
            .iter()
            .any(|app| app.eq_ignore_ascii_case(name))
        {
            include_global &= !group.ignore_global;
            push_scope_rules(&mut out, index + 1, &group.name, &group.rules);
        }
    }
    if include_global {
        push_scope_rules(&mut out, 0, "全局", &config.gesture.global_rules);
    }
    original_signs(out)
}

/// Resolve effective gesture rules for a UI scope (`0` = global, `1..` = 1-based app_group index).
/// Works even while `modules.MouseGesture` is disabled or the app group has no processes yet.
pub fn resolve_scope(config: &Config, scope: usize) -> BTreeMap<String, ResolvedRule> {
    let mut out = BTreeMap::new();
    if scope == 0 {
        push_scope_rules(&mut out, 0, "全局", &config.gesture.global_rules);
        return original_signs(out);
    }
    let Some(group) = config.gesture.app_groups.get(scope - 1) else {
        return out;
    };
    push_scope_rules(&mut out, scope, &group.name, &group.rules);
    if !group.ignore_global {
        push_scope_rules(&mut out, 0, "全局", &config.gesture.global_rules);
    }
    original_signs(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, GestureAppGroup, GestureRule};
    use crate::modules::ModuleId;

    #[test]
    fn trigger_explanation_respects_per_app_overrides_and_exclusions() {
        let mut cfg = Config::default();
        let id = ModuleId::MouseGesture;
        let app = "editor.exe";
        assert_eq!(blocked_reason(&cfg, app), Some("全局开关已关闭"));
        let policy = cfg.app_profiles.entry(app.into()).or_default();
        policy.modules.insert(id, true);
        assert_eq!(blocked_reason(&cfg, "Editor.exe"), None);
        cfg.gesture.excluded_apps.push("EDITOR.EXE".into());
        assert_eq!(blocked_reason(&cfg, app), Some("已排除"));
        cfg.gesture.excluded_apps.clear();
        cfg.modules.insert(id, true);
        cfg.app_profiles
            .get_mut(app)
            .unwrap()
            .modules
            .insert(id, false);
        assert_eq!(blocked_reason(&cfg, app), Some("应用规则已禁用"));
        let policy = cfg.app_profiles.get_mut(app).unwrap();
        policy.modules.remove(&id);
        policy.scenario = Some("游戏".into());
        assert_eq!(blocked_reason(&cfg, app), Some("自动场景已关闭手势"));
    }

    #[test]
    fn app_override_ignore_global_conflict_and_exclusion() {
        let mut c = Config::default();
        c.gesture.global_rules.clear();
        c.gesture.global_rules.push(GestureRule {
            sign: "UP".into(),
            name: "复制".into(),
            valid: true,
            actions: vec![],
        });
        c.gesture.global_rules.push(GestureRule {
            sign: "DOWN".into(),
            name: "粘贴".into(),
            valid: true,
            actions: vec![],
        });
        c.gesture.global_rules.push(GestureRule {
            sign: "LEFT".into(),
            name: "后退".into(),
            valid: true,
            actions: vec![],
        });
        c.gesture.app_groups.push(GestureAppGroup {
            name: "浏览器".into(),
            match_apps: vec!["chrome.exe".into()],
            ignore_global: false,
            rules: vec![
                GestureRule {
                    sign: "UP".into(),
                    name: "页面顶部".into(),
                    valid: true,
                    actions: vec![],
                },
                GestureRule {
                    sign: "DOWN".into(),
                    name: "页面底部".into(),
                    valid: true,
                    actions: vec![],
                },
                GestureRule {
                    sign: "DOWN".into(),
                    name: "重复的向下".into(),
                    valid: true,
                    actions: vec![],
                },
            ],
        });
        c.modules.insert(ModuleId::MouseGesture, true);

        let r = resolve(&c, Some("CHROME.EXE"));
        assert_eq!(r["UP"].rule.name, "页面顶部");
        assert_eq!(r["UP"].source, "浏览器");
        assert_eq!(r["UP"].overridden, ["全局 · 复制"]);
        assert!(r["UP"].same_scope_conflicts.is_empty());

        assert_eq!(r["DOWN"].rule.name, "页面底部");
        assert_eq!(r["DOWN"].same_scope_conflicts, ["重复的向下"]);
        assert_eq!(r["DOWN"].overridden, ["全局 · 粘贴"]);

        assert_eq!(r["LEFT"].rule.name, "后退");
        assert_eq!(r["LEFT"].source, "全局");
        assert!(r["LEFT"].same_scope_conflicts.is_empty());

        // ignore_global hides inherited global rules
        c.gesture.app_groups[0].ignore_global = true;
        let r_ign = resolve(&c, Some("chrome.exe"));
        assert!(!r_ign.contains_key("LEFT"));
        assert_eq!(r_ign["UP"].rule.name, "页面顶部");

        // excluded app returns empty
        c.gesture.excluded_apps.push("chrome.exe".into());
        assert!(resolve(&c, Some("chrome.exe")).is_empty());

        // None resolves global rules directly
        let global = resolve(&c, None);
        assert_eq!(global["UP"].rule.name, "复制");
        assert!(global["UP"].same_scope_conflicts.is_empty());

        // Scope resolution works even when MouseGesture is disabled globally
        c.modules.insert(ModuleId::MouseGesture, false);
        let scope_browser = resolve_scope(&c, 1);
        assert_eq!(scope_browser["UP"].rule.name, "页面顶部");
        let scope_global = resolve_scope(&c, 0);
        assert_eq!(scope_global["UP"].rule.name, "复制");
        assert_eq!(get_rule(&scope_global, "up").unwrap().rule.name, "复制");
    }

    #[test]
    fn resolver_unifies_sign_case_across_overrides_and_conflicts() {
        let mut c = Config::default();
        c.gesture.global_rules.clear();
        c.modules.insert(ModuleId::MouseGesture, true);
        c.gesture.global_rules.push(GestureRule {
            sign: "up".into(),
            name: "全局向上".into(),
            valid: true,
            actions: vec![],
        });
        c.gesture.app_groups.push(GestureAppGroup {
            name: "浏览器".into(),
            match_apps: vec!["chrome.exe".into()],
            ignore_global: false,
            rules: vec![GestureRule {
                sign: "UP".into(),
                name: "浏览器向上".into(),
                valid: true,
                actions: vec![],
            }],
        });
        assert!(resolve(&c, None).contains_key("up"));
        let resolved = resolve(&c, Some("chrome.exe"));
        assert_eq!(resolved.len(), 1);
        assert_eq!(get_rule(&resolved, "up").unwrap().rule.name, "浏览器向上");
        assert_eq!(
            get_rule(&resolved, "UP").unwrap().overridden,
            ["全局 · 全局向上"]
        );
    }
}
