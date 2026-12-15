use crate::{
    config::{Config, GestureRule},
    modules::ModuleId,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedRule {
    pub rule: GestureRule,
    pub source: String,
    pub overridden: Vec<String>,
    pub same_scope_conflicts: Vec<String>,
}

fn push_scope_rules(out: &mut BTreeMap<String, ResolvedRule>, scope: &str, rules: &[GestureRule]) {
    for rule in rules.iter().filter(|r| r.valid) {
        match out.get_mut(&rule.sign) {
            None => {
                out.insert(
                    rule.sign.clone(),
                    ResolvedRule {
                        rule: rule.clone(),
                        source: scope.into(),
                        overridden: vec![],
                        same_scope_conflicts: vec![],
                    },
                );
            }
            Some(entry) if entry.source == scope => {
                entry.same_scope_conflicts.push(rule.name.clone());
            }
            Some(entry) => {
                entry.overridden.push(format!("{scope} · {}", rule.name));
            }
        }
    }
}

pub fn blocked_reason(config: &Config, process: &str) -> Option<&'static str> {
    let id = ModuleId::MouseGesture;
    if config
        .gesture
        .excluded_apps
        .iter()
        .any(|a| a.eq_ignore_ascii_case(process))
    {
        return Some("已排除");
    }
    if config.enabled_for(id, process) {
        return None;
    }
    if !config.installed(id) {
        return Some("模块未安装");
    }
    if crate::modules::context::policy(config, process)
        .is_some_and(|p| p.modules.get(&id) == Some(&false))
    {
        return Some("应用规则已禁用");
    }
    Some("全局开关已关闭")
}

/// Resolve effective gesture rules for a runtime foreground process name.
/// Passing `None` resolves global rules directly.
pub fn resolve(config: &Config, process: Option<&str>) -> BTreeMap<String, ResolvedRule> {
    let mut out = BTreeMap::new();
    let Some(name) = process.filter(|s| !s.is_empty()) else {
        push_scope_rules(&mut out, "全局", &config.gesture.global_rules);
        return out;
    };
    if blocked_reason(config, name).is_some() {
        return out;
    }
    let groups: Vec<_> = config
        .gesture
        .app_groups
        .iter()
        .filter(|g| g.match_apps.iter().any(|a| a.eq_ignore_ascii_case(name)))
        .collect();
    for group in &groups {
        push_scope_rules(&mut out, &group.name, &group.rules);
    }
    if !groups.iter().any(|g| g.ignore_global) {
        push_scope_rules(&mut out, "全局", &config.gesture.global_rules);
    }
    out
}

/// Resolve effective gesture rules for a UI scope (`0` = global, `1..` = 1-based app_group index).
/// Works even while `modules.MouseGesture` is disabled or the app group has no processes yet.
#[cfg(any(feature = "settings-ui", test))]
pub fn resolve_scope(config: &Config, scope: usize) -> BTreeMap<String, ResolvedRule> {
    let mut out = BTreeMap::new();
    if scope == 0 {
        push_scope_rules(&mut out, "全局", &config.gesture.global_rules);
        return out;
    }
    let Some(group) = config.gesture.app_groups.get(scope - 1) else {
        return out;
    };
    push_scope_rules(&mut out, &group.name, &group.rules);
    if !group.ignore_global {
        push_scope_rules(&mut out, "全局", &config.gesture.global_rules);
    }
    out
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
    }

    #[test]
    fn app_override_ignore_global_conflict_and_exclusion() {
        let mut c = Config::default();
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
    }
}
