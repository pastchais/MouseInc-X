use crate::config::{GestureConfig, GestureRule, GestureTemplate};
use anyhow::{Result, ensure};

pub const WHEEL_SIGNS: [&str; 2] = ["WheelSwitchUp", "WheelSwitchDown"];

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
    let mut options = Vec::new();
    for sign in gesture
        .templates
        .iter()
        .map(|t| t.sign.as_str())
        .chain(WHEEL_SIGNS)
    {
        if !options.iter().any(|s| s == sign) {
            options.push(sign.to_owned());
        }
    }
    options
}

// 导入的配置可能在生效项之前还有同名的停用草稿，编辑时先定位实际命中的规则。
pub fn binding_index(local: &[GestureRule], sign: &str) -> Option<usize> {
    local
        .iter()
        .position(|r| r.valid && r.sign == sign)
        .or_else(|| local.iter().position(|r| r.sign.eq_ignore_ascii_case(sign)))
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
        && let Some(inherited) = gesture
            .global_rules
            .iter()
            .find(|r| r.valid && r.sign == rule.sign)
    {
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
            WHEEL_SIGNS.contains(&sign) || gesture.templates.iter().any(|t| t.sign == sign),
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

pub fn save_template(
    gesture: &mut GestureConfig,
    index: Option<usize>,
    name: &str,
    points: &[[f32; 2]],
) -> Result<usize> {
    let name = name.trim();
    ensure!(!name.is_empty(), "请输入模板名称");
    ensure!(
        !WHEEL_SIGNS.iter().any(|s| s.eq_ignore_ascii_case(name)),
        "此名称已用于右键滚轮"
    );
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
            if rule.sign.eq_ignore_ascii_case(old) && !WHEEL_SIGNS.contains(&rule.sign.as_str()) {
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
    let duplicates = gesture.templates.iter().filter(|t| t.sign == *sign).count();
    if duplicates == 1
        && !WHEEL_SIGNS.contains(&sign.as_str())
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
