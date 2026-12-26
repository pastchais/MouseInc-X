use super::recognizer::MatchCandidate;
use crate::config::{GestureConfig, GestureRule, GestureTemplate};
use anyhow::{Result, ensure};

pub const WHEEL_SIGNS: [&str; 2] = ["WheelSwitchUp", "WheelSwitchDown"];

pub fn wheel_index(sign: &str) -> Option<usize> {
    WHEEL_SIGNS
        .iter()
        .position(|name| name.eq_ignore_ascii_case(sign))
}

pub fn similar_template<'a>(
    sign: &str,
    candidates: &'a [MatchCandidate],
    threshold: f32,
) -> Option<&'a MatchCandidate> {
    candidates.iter().find(|candidate| {
        candidate.score >= threshold.max(0.85) && !candidate.sign.eq_ignore_ascii_case(sign)
    })
}

pub fn rules(gesture: &GestureConfig, scope: usize) -> &[GestureRule] {
    if scope == 0 {
        &gesture.global_rules
    } else {
        &gesture.app_groups[scope - 1].rules
    }
}

pub fn rules_mut(gesture: &mut GestureConfig, scope: usize) -> &mut Vec<GestureRule> {
    if scope == 0 {
        &mut gesture.global_rules
    } else {
        &mut gesture.app_groups[scope - 1].rules
    }
}

pub fn check_group_name(gesture: &GestureConfig, index: Option<usize>, name: &str) -> Result<()> {
    ensure!(!name.trim().is_empty(), "请输入应用组名称");
    ensure!(name != "全局", "请换一个应用组名称");
    ensure!(
        !gesture
            .app_groups
            .iter()
            .enumerate()
            .any(|(i, group)| { Some(i) != index && group.name.eq_ignore_ascii_case(name) }),
        "已有应用组「{name}」"
    );
    Ok(())
}

pub fn add_process(gesture: &mut GestureConfig, index: usize, app: &str) -> Result<()> {
    ensure!(
        !app.is_empty() && !app.contains(['/', '\\']),
        "请输入进程名，如 chrome.exe"
    );
    if let Some(owner) = gesture.app_groups.iter().find(|group| {
        group
            .match_apps
            .iter()
            .any(|name| name.eq_ignore_ascii_case(app))
    }) {
        anyhow::bail!("{app} 已在「{}」中", owner.name);
    }
    gesture.app_groups[index].match_apps.push(app.into());
    Ok(())
}

pub fn signs(gesture: &GestureConfig) -> Vec<String> {
    let mut options = Vec::with_capacity(gesture.templates.len() + WHEEL_SIGNS.len());
    let mut seen =
        std::collections::HashSet::with_capacity(gesture.templates.len() + WHEEL_SIGNS.len());
    for sign in gesture
        .templates
        .iter()
        .map(|t| t.sign.as_str())
        .chain(WHEEL_SIGNS)
    {
        if seen.insert(sign.to_ascii_uppercase()) {
            options.push(sign.to_owned());
        }
    }
    options
}

// 导入的配置可能在生效项之前还有同名的停用草稿，编辑时先定位实际命中的规则。
pub fn binding_index(local: &[GestureRule], sign: &str) -> Option<usize> {
    active_binding(local, sign)
        .or_else(|| local.iter().position(|r| r.sign.eq_ignore_ascii_case(sign)))
}

fn active_binding(local: &[GestureRule], sign: &str) -> Option<usize> {
    local
        .iter()
        .position(|rule| rule.valid && rule.sign.eq_ignore_ascii_case(sign))
}

pub fn related_bindings(
    gesture: &GestureConfig,
    scope: usize,
    index: usize,
) -> Vec<(usize, usize)> {
    let local = rules(gesture, scope);
    let selected = &local[index];
    let sign = &selected.sign;
    if let Some(first) = active_binding(local, sign)
        && first != index
    {
        return vec![(scope, first)];
    }
    if !selected.valid {
        return Vec::new();
    }
    let mut related = Vec::new();
    for (other, rule) in local.iter().enumerate().skip(index + 1) {
        if rule.valid && rule.sign.eq_ignore_ascii_case(sign) {
            related.push((scope, other));
        }
    }
    if scope == 0 {
        for (group_index, group) in gesture.app_groups.iter().enumerate() {
            if !group.ignore_global
                && let Some(other) = active_binding(&group.rules, sign)
            {
                related.push((group_index + 1, other));
            }
        }
    } else if !gesture.app_groups[scope - 1].ignore_global
        && let Some(other) = active_binding(&gesture.global_rules, sign)
    {
        related.push((0, other));
    }
    related
}

pub fn new_rule(gesture: &mut GestureConfig, scope: usize, sign: Option<&str>) -> Result<usize> {
    let local = rules(gesture, scope);
    let sign = match sign {
        Some(sign) => sign.to_owned(),
        None => signs(gesture)
            .into_iter()
            .find(|key| !local.iter().any(|r| r.sign.eq_ignore_ascii_case(key)))
            .ok_or_else(|| anyhow::anyhow!("已有手势均已绑定，请先新增模板"))?,
    };
    if let Some(i) = binding_index(local, &sign) {
        return Ok(i);
    }
    let mut rule = GestureRule {
        name: format!("{sign} 手势"),
        sign,
        valid: false,
        actions: vec![],
    };
    if scope > 0
        && !gesture.app_groups[scope - 1].ignore_global
        && let Some(index) = active_binding(&gesture.global_rules, &rule.sign)
    {
        let inherited = &gesture.global_rules[index];
        rule.name.clone_from(&inherited.name);
        rule.actions.clone_from(&inherited.actions);
    }
    let local = rules_mut(gesture, scope);
    local.push(rule);
    Ok(local.len() - 1)
}

pub fn update_binding(
    gesture: &mut GestureConfig,
    scope: usize,
    index: usize,
    sign: &str,
    enabled: bool,
) -> Result<()> {
    let local = rules(gesture, scope);
    if enabled {
        ensure!(!local[index].actions.is_empty(), "请先添加动作");
        ensure!(
            wheel_index(sign).is_some()
                || gesture
                    .templates
                    .iter()
                    .any(|template| template.sign.eq_ignore_ascii_case(sign)),
            "请先选择已有模板"
        );
        if let Some((_, other)) = local
            .iter()
            .enumerate()
            .find(|(i, rule)| *i != index && rule.valid && rule.sign.eq_ignore_ascii_case(sign))
        {
            anyhow::bail!("{sign} 已绑定「{}」，请先停用该规则", other.name);
        }
    }
    let rule = &mut rules_mut(gesture, scope)[index];
    rule.sign = sign.to_owned();
    rule.valid = enabled;
    Ok(())
}

fn references<'a>(
    gesture: &'a GestureConfig,
    sign: &'a str,
) -> impl Iterator<Item = &'a GestureRule> {
    gesture
        .global_rules
        .iter()
        .chain(gesture.app_groups.iter().flat_map(|group| &group.rules))
        .filter(move |rule| rule.sign.eq_ignore_ascii_case(sign))
}

pub fn reference_count(gesture: &GestureConfig, sign: &str) -> usize {
    references(gesture, sign).count()
}

pub fn reference_scope(gesture: &GestureConfig, sign: &str) -> String {
    let uses = |rule: &GestureRule| rule.sign.eq_ignore_ascii_case(sign);
    let mut names = Vec::new();
    if gesture.global_rules.iter().any(uses) {
        names.push("全局及继承应用".to_owned());
    }
    for group in &gesture.app_groups {
        if group.rules.iter().any(uses) {
            names.push(if group.match_apps.is_empty() {
                group.name.clone()
            } else {
                format!("{}（{}）", group.name, group.match_apps.join("、"))
            });
        }
    }
    names.join(" · ")
}

pub fn repair_template(
    gesture: &mut GestureConfig,
    scope: usize,
    index: usize,
    sign: &str,
    points: &[[f32; 2]],
) -> Result<()> {
    ensure!(
        scope <= gesture.app_groups.len()
            && rules(gesture, scope)
                .get(index)
                .is_some_and(|rule| rule.sign == sign),
        "引用规则已变更，请重新选择"
    );
    ensure!(sign == sign.trim(), "标识含首尾空格，请直接改绑已有模板");
    save_template(gesture, None, sign, points)?;
    Ok(())
}

pub fn save_template(
    gesture: &mut GestureConfig,
    index: Option<usize>,
    name: &str,
    points: &[[f32; 2]],
) -> Result<usize> {
    let name = name.trim();
    ensure!(!name.is_empty(), "请输入模板名称");
    ensure!(wheel_index(name).is_none(), "此名称已用于右键滚轮");
    ensure!(
        !gesture
            .templates
            .iter()
            .enumerate()
            .any(|(i, template)| { Some(i) != index && template.sign.eq_ignore_ascii_case(name) }),
        "已有模板「{name}」，请选中它后编辑"
    );
    if !points.is_empty() || index.is_none() {
        ensure!(points.windows(2).any(|p| p[0] != p[1]), "请先画出一条轨迹");
    }
    let Some(index) = index else {
        gesture.templates.push(GestureTemplate {
            sign: name.into(),
            points: points.into(),
        });
        return Ok(gesture.templates.len() - 1);
    };
    let old = &gesture.templates[index].sign;
    if old != name {
        ensure!(
            old.eq_ignore_ascii_case(name) || reference_count(gesture, name) == 0,
            "「{name}」已有绑定，请换一个名称"
        );
        ensure!(
            !gesture
                .templates
                .iter()
                .enumerate()
                .any(|(i, t)| i != index && t.sign.eq_ignore_ascii_case(old)),
            "原配置中存在同名模板，请先处理重复项"
        );
        // 停用的规则也必须跟随改名，随后重新启用时才能命中。
        for rule in gesture.global_rules.iter_mut().chain(
            gesture
                .app_groups
                .iter_mut()
                .flat_map(|group| &mut group.rules),
        ) {
            if rule.sign.eq_ignore_ascii_case(old) && wheel_index(&rule.sign).is_none() {
                rule.sign = name.into();
            }
        }
        gesture.templates[index].sign = name.into();
    }
    if !points.is_empty() {
        gesture.templates[index].points = points.into();
    }
    Ok(index)
}

pub fn delete_template(gesture: &mut GestureConfig, index: usize) -> Result<()> {
    let sign = &gesture.templates[index].sign;
    let duplicates = gesture
        .templates
        .iter()
        .filter(|template| template.sign.eq_ignore_ascii_case(sign))
        .count();
    if duplicates == 1
        && wheel_index(sign).is_none()
        && let Some(rule) = references(gesture, sign).next()
    {
        anyhow::bail!("「{}」仍引用此模板，请先修改绑定或删除规则", rule.name);
    }
    gesture.templates.remove(index);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Action, Config, GestureAppGroup};
    use crate::gesture::resolver::resolve_scope;

    fn configured() -> GestureConfig {
        GestureConfig {
            global_rules: vec![GestureRule {
                sign: "UP".into(),
                name: "复制".into(),
                valid: true,
                actions: vec![Action::SendKeys {
                    keys: "Ctrl+C".into(),
                }],
            }],
            app_groups: vec![GestureAppGroup {
                name: "浏览器".into(),
                match_apps: vec!["chrome.exe".into()],
                ignore_global: false,
                rules: vec![],
            }],
            ..Default::default()
        }
    }

    #[test]
    fn repair_keeps_shared_bindings_and_disabled_rules_intact() -> Result<()> {
        let mut gesture = configured();
        gesture.templates.clear();
        let mut disabled = gesture.global_rules[0].clone();
        disabled.sign = "up".into();
        disabled.valid = false;
        gesture.app_groups[0].rules.push(disabled);
        let original = gesture.clone();
        assert_eq!(reference_count(&gesture, "UP"), 2);
        assert!(reference_scope(&gesture, "UP").contains("chrome.exe"));
        assert!(repair_template(&mut gesture, 0, 0, "UP", &[]).is_err());
        assert!(repair_template(&mut gesture, 0, 0, "OTHER", &[[0., 1.], [0., 0.]]).is_err());
        assert!(gesture == original);
        repair_template(&mut gesture, 0, 0, "UP", &[[0., 1.], [0., 0.]])?;
        assert_eq!(gesture.templates.len(), 1);
        assert_eq!(gesture.templates[0].sign, "UP");
        assert!(gesture.global_rules == original.global_rules);
        assert!(gesture.app_groups == original.app_groups);
        assert!(repair_template(&mut gesture, 0, 0, "UP", &[[0., 1.], [0., 0.]]).is_err());
        Ok(())
    }

    #[test]
    fn related_bindings_follow_scope_order_case_and_global_inheritance() -> Result<()> {
        let mut gesture = configured();
        let mut duplicate = gesture.global_rules[0].clone();
        duplicate.sign = "up".into();
        duplicate.name = "仍生效的另一组".into();
        gesture.app_groups[0].rules.push(duplicate.clone());
        let mut disabled = duplicate.clone();
        disabled.valid = false;
        gesture.global_rules.push(disabled);
        gesture.global_rules.push(duplicate);
        assert_eq!(related_bindings(&gesture, 0, 0), [(0, 2), (1, 0)]);
        assert_eq!(related_bindings(&gesture, 0, 1), [(0, 0)]);
        assert_eq!(related_bindings(&gesture, 0, 2), [(0, 0)]);
        assert_eq!(related_bindings(&gesture, 1, 0), [(0, 0)]);
        gesture.app_groups[0].ignore_global = true;
        assert_eq!(related_bindings(&gesture, 0, 0), [(0, 2)]);
        assert!(related_bindings(&gesture, 1, 0).is_empty());
        update_binding(&mut gesture, 0, 0, "UP", false)?;
        assert_eq!(binding_index(&gesture.global_rules, "UP"), Some(2));
        update_binding(&mut gesture, 0, 2, "up", true)?;
        assert_eq!(wheel_index("wheelswitchup"), Some(0));
        Ok(())
    }

    #[test]
    fn template_diagnostics_ignore_self_and_use_recognition_scores() {
        let mut gesture = configured();
        let points = [[20., 310.], [20., 110.]];
        let scores = crate::gesture::recognizer::recognize(&points, &gesture.templates);
        assert!(similar_template("up", &scores, 0.78).is_none());
        gesture.templates.push(GestureTemplate {
            sign: "向上".into(),
            points: points.to_vec(),
        });
        let scores = crate::gesture::recognizer::recognize(&points, &gesture.templates);
        let similar = similar_template("up", &scores, 0.78).unwrap();
        assert_eq!(similar.sign, "向上");
        assert!(similar.score > 0.99);
    }

    #[test]
    fn rename_updates_active_and_disabled_references_and_protects_deletion() -> Result<()> {
        let mut g = configured();
        new_rule(&mut g, 1, Some("UP"))?;
        let original = g.clone();
        let index = g.templates.iter().position(|t| t.sign == "UP").unwrap();
        assert!(save_template(&mut g, Some(index), "down", &[]).is_err());
        assert!(save_template(&mut g, None, "up", &[[0., 0.], [1., 1.]]).is_err());
        assert!(g == original);
        save_template(&mut g, Some(index), "向上", &[])?;
        assert_eq!(g.templates[index].points, original.templates[index].points);
        assert_eq!(g.global_rules[0].sign, "向上");
        assert_eq!(g.app_groups[0].rules[0].sign, "向上");
        assert_eq!(reference_count(&g, "向上"), 2);
        g.global_rules.clear();
        assert!(delete_template(&mut g, index).is_err());
        g.app_groups[0].rules.clear();
        delete_template(&mut g, index)?;
        assert!(!signs(&g).contains(&"向上".to_owned()));
        Ok(())
    }

    #[test]
    fn redraw_is_explicit_and_reserved_signs_are_preserved() -> Result<()> {
        let mut g = configured();
        let points = [[0., 0.], [6., 6.], [10., 4.]];
        assert!(save_template(&mut g, None, "wheelswitchup", &points).is_err());
        assert!(save_template(&mut g, None, "新画法", &[[1., 1.]; 2]).is_err());
        let i = save_template(&mut g, None, "新画法", &points)?;
        let redraw = [[8., 2.], [1., 8.], [20., 3.]];
        assert_eq!(save_template(&mut g, Some(i), "新画法", &redraw)?, i);
        assert_eq!(g.templates[i].points, redraw);
        assert_eq!(
            signs(&g).iter().filter(|s| *s == "WheelSwitchUp").count(),
            1
        );
        Ok(())
    }

    #[test]
    fn local_override_is_opt_in_and_conflicting_rebind_is_atomic() -> Result<()> {
        let mut cfg = Config {
            gesture: configured(),
            ..Default::default()
        };
        let i = new_rule(&mut cfg.gesture, 1, Some("UP"))?;
        assert_eq!(new_rule(&mut cfg.gesture, 1, Some("UP"))?, i);
        assert!(!rules(&cfg.gesture, 1)[i].valid);
        assert_eq!(resolve_scope(&cfg, 1)["UP"].source, "全局");
        update_binding(&mut cfg.gesture, 1, i, "UP", true)?;
        assert_eq!(resolve_scope(&cfg, 1)["UP"].source, "浏览器");
        let other = new_rule(&mut cfg.gesture, 1, None)?;
        assert!(update_binding(&mut cfg.gesture, 1, other, "DOWN", true).is_err());
        rules_mut(&mut cfg.gesture, 1)[other].actions = cfg.gesture.global_rules[0].actions.clone();
        update_binding(&mut cfg.gesture, 1, other, "DOWN", true)?;
        let before = cfg.gesture.clone();
        assert!(update_binding(&mut cfg.gesture, 1, other, "UP", true).is_err());
        assert!(cfg.gesture == before);
        update_binding(&mut cfg.gesture, 1, i, "UP", false)?;
        assert_eq!(resolve_scope(&cfg, 1)["UP"].source, "全局");
        Ok(())
    }

    #[test]
    fn binding_opens_the_effective_rule_without_replacing_disabled_drafts() -> Result<()> {
        let mut g = configured();
        let mut draft = g.global_rules[0].clone();
        draft.valid = false;
        draft.name = "本组草稿".into();
        g.app_groups[0].rules.push(draft.clone());
        assert_eq!(new_rule(&mut g, 1, Some("UP"))?, 0);
        g.app_groups[0].rules.push(g.global_rules[0].clone());
        assert_eq!(new_rule(&mut g, 1, Some("UP"))?, 1);
        assert_eq!(g.app_groups[0].rules.len(), 2);
        assert_eq!(g.app_groups[0].rules[0], draft);
        assert_eq!(g.global_rules[0].name, "复制");
        Ok(())
    }

    #[test]
    fn group_and_process_conflicts_are_explicit() -> Result<()> {
        let mut g = configured();
        check_group_name(&g, Some(0), "浏览器")?;
        assert!(check_group_name(&g, None, "浏览器").is_err());
        assert!(check_group_name(&g, None, "全局").is_err());
        assert!(add_process(&mut g, 0, "CHROME.EXE").is_err());
        add_process(&mut g, 0, "msedge.exe")?;
        assert_eq!(g.app_groups[0].match_apps, ["chrome.exe", "msedge.exe"]);
        Ok(())
    }
}
