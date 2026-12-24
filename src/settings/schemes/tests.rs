use super::*;
use crate::config::{self, Action, AppPolicy};

const CHROME: &str = "chrome.exe";
const EDGE: &str = "msedge.exe";

fn rule(sign: &str, name: &str) -> GestureRule {
    GestureRule {
        sign: sign.into(),
        name: name.into(),
        valid: true,
        actions: vec![Action::SendKeys {
            keys: "Ctrl+T".into(),
        }],
    }
}

fn group(name: &str, apps: &[&str], rules: Vec<GestureRule>) -> GestureAppGroup {
    GestureAppGroup {
        name: name.into(),
        match_apps: apps.iter().map(|app| (*app).into()).collect(),
        ignore_global: false,
        rules,
    }
}

fn from_chrome() -> Options {
    Options {
        source: Source::App(CHROME.into()),
        ..Options::default()
    }
}

#[test]
fn pack_choice_labels_and_descriptions_identify_all_six_uses() {
    let choices = Pack::ALL.map(|pack| (pack.label(), pack.description()));
    assert_eq!(
        choices,
        [
            ("日常操作", "常用网页与窗口基础操作"),
            ("浏览器", "浏览器导航、刷新与标签页"),
            ("文件资源管理器", "文件夹导航、刷新与新建目录"),
            ("VS Code", "VS Code 编辑位置与命令面板"),
            ("窗口布局", "窗口分屏、居中与布局恢复"),
            ("媒体控制", "音量、静音与媒体播放控制"),
        ]
    );
}

#[test]
fn pack_examples_use_readable_gesture_labels() {
    assert_eq!(gesture_label("DOWN-UP"), "↓↑");
    assert_eq!(gesture_label("\\ UP"), "↖");
    assert_eq!(gesture_label("WheelSwitchDown"), "轮↓");
    let examples = pack_examples(Pack::Browser);
    assert_eq!(examples.len(), 3);
    assert_eq!(examples[0], ("←".into(), "后退".into()));
}

#[test]
fn installed_pack_toggle_state_tracks_rule_availability() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules.clear();
    let options = Options {
        source: Source::Pack(Pack::Browser),
        ..Options::default()
    };
    cfg = preview(&cfg, CHROME, &options)?.draft;
    assert_eq!(installed(&cfg, CHROME), [(Pack::Browser, true)]);
    assert_eq!(
        installed_counts(&cfg, CHROME, Pack::Browser),
        Some((10, 10))
    );

    manage(&mut cfg, CHROME, Pack::Browser, Some(false))?;
    assert_eq!(installed(&cfg, CHROME), [(Pack::Browser, false)]);
    assert_eq!(installed_counts(&cfg, CHROME, Pack::Browser), Some((0, 10)));
    assert!(cfg.gesture.app_groups.iter().any(|group| {
        group
            .match_apps
            .iter()
            .any(|app| app.eq_ignore_ascii_case(CHROME))
            && group.rules.iter().all(|rule| !rule.valid)
    }));

    manage(&mut cfg, CHROME, Pack::Browser, Some(true))?;
    assert_eq!(installed(&cfg, CHROME), [(Pack::Browser, true)]);
    assert!(cfg.gesture.app_groups.iter().any(|group| {
        group
            .match_apps
            .iter()
            .any(|app| app.eq_ignore_ascii_case(CHROME))
            && group.rules.iter().any(|rule| rule.valid)
    }));
    Ok(())
}

#[test]
fn installed_pack_counts_only_its_current_unmodified_bindings() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules.clear();
    cfg = preview(&cfg, CHROME, &Options::default())?.draft;
    assert_eq!(
        installed_counts(&cfg, CHROME, Pack::Browser),
        Some((10, 10))
    );

    cfg.gesture.app_groups[0]
        .rules
        .insert(0, rule("left", "用户优先动作"));
    assert_eq!(installed_counts(&cfg, CHROME, Pack::Browser), Some((9, 10)));
    let rules = installed_rules(&cfg, CHROME, Pack::Browser).unwrap();
    assert_eq!(
        rules
            .iter()
            .find(|row| row.rule.sign == "LEFT")
            .unwrap()
            .status,
        "已修改"
    );

    cfg.gesture.app_groups[0]
        .rules
        .retain(|rule| !rule.sign.eq_ignore_ascii_case("LEFT"));
    cfg.gesture
        .global_rules
        .push(Pack::Browser.rules().remove(0));
    assert_eq!(installed_counts(&cfg, CHROME, Pack::Browser), Some((9, 10)));
    let rules = installed_rules(&cfg, CHROME, Pack::Browser).unwrap();
    assert_eq!(
        rules
            .iter()
            .find(|row| row.rule.sign == "LEFT")
            .unwrap()
            .status,
        "已移除"
    );
    Ok(())
}

#[test]
fn installed_pack_count_uses_the_imported_entries_not_the_catalog_total() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules.clear();
    let existing = Pack::Browser.rules().remove(0);
    cfg.gesture
        .app_groups
        .push(group("原有", &[CHROME], vec![existing]));
    cfg = preview(&cfg, CHROME, &Options::default())?.draft;
    assert_eq!(installed_counts(&cfg, CHROME, Pack::Browser), Some((9, 9)));
    assert_eq!(
        installed_rules(&cfg, CHROME, Pack::Browser).unwrap().len(),
        9
    );
    Ok(())
}

#[test]
fn packs_install_valid_actions_without_claiming_identical_bindings() -> Result<()> {
    for (pack, count) in Pack::ALL.into_iter().zip([9, 10, 5, 5, 4, 6]) {
        let mut cfg = Config::default();
        cfg.gesture.global_rules.clear();
        let preexisting = pack.rules().remove(0);
        cfg.gesture
            .app_groups
            .push(group("原有", &[CHROME], vec![preexisting.clone()]));
        let options = Options {
            source: Source::Pack(pack),
            ..Options::default()
        };
        let result = preview(&cfg, CHROME, &options)?;
        assert_eq!(result.rows.len(), count);
        assert_eq!(result.added, count - 1);
        assert!(result.rows[0].same && !result.rows[0].selected);
        config::validate(&result.draft)?;
        let mut saved: Config = serde_json::from_slice(&serde_json::to_vec(&result.draft)?)?;
        assert_eq!(installed(&saved, CHROME), [(pack, true)]);
        assert!(preview(&saved, CHROME, &options)?.draft == saved);
        assert_eq!(manage(&mut saved, CHROME, pack, None)?, count - 1);
        assert!(saved == cfg);
    }
    Ok(())
}

#[test]
fn independent_copy_splits_target_and_preserves_inheritance_and_policy() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules.clear();
    cfg.gesture.global_rules.push(rule("DOWN", "全局"));
    cfg.gesture.app_groups = vec![
        group(
            "来源",
            &[CHROME],
            vec![rule("LEFT", "上个标签"), rule("UP-RIGHT", "恢复")],
        ),
        group("目标", &[EDGE, "other.exe"], vec![rule("LEFT", "后退")]),
    ];
    cfg.gesture.app_groups[1].ignore_global = true;
    let result = preview(&cfg, "MSEDGE.EXE", &from_chrome())?;
    assert_eq!((result.added, result.replaced), (1, 0));
    assert!(result.notes.iter().any(|s| s.contains("other.exe")));
    assert!(
        result
            .rows
            .iter()
            .any(|r| r.sign == "DOWN" && r.inherited && !r.selected)
    );
    let mut next = result.draft;
    assert!(next.app_profiles == cfg.app_profiles);
    assert!(resolver::resolve(&next, Some(EDGE)).is_empty());
    let effective = resolver::configured(&next, EDGE);
    assert_eq!(effective["LEFT"].rule.name, "后退");
    assert_eq!(effective["UP-RIGHT"].rule.name, "恢复");
    assert!(!effective.contains_key("DOWN"));
    assert_eq!(resolver::configured(&next, "other.exe").len(), 1);
    assert!(preview(&next, EDGE, &from_chrome())?.draft == next);
    let index = dedicated_group(&mut next.gesture, EDGE);
    next.gesture.app_groups[index].rules[1].name = "新的动作".into();
    assert_eq!(
        resolver::configured(&next, CHROME)["UP-RIGHT"].rule.name,
        "恢复"
    );
    Ok(())
}

#[test]
fn copy_between_linked_apps_can_split_even_if_identical() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules.clear();
    cfg.gesture
        .app_groups
        .push(group("共享", &[CHROME, EDGE], vec![rule("UP", "向上")]));
    let result = preview(&cfg, EDGE, &from_chrome())?;
    assert_eq!(result.added, 0);
    assert_eq!(result.draft.gesture.app_groups.len(), 2);
    assert_eq!(result.draft.gesture.app_groups[0].match_apps, [CHROME]);
    assert_eq!(result.draft.gesture.app_groups[1].match_apps, [EDGE]);
    Ok(())
}

#[test]
fn sharing_merges_selected_conflicts_and_keeps_unrelated_apps_independent() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules.clear();
    cfg.gesture.app_groups = vec![
        group(
            "浏览器",
            &[CHROME, "brave.exe"],
            vec![rule("LEFT", "来源左"), rule("DOWN", "来源下")],
        ),
        group(
            "原组",
            &["other.exe", EDGE],
            vec![
                rule("LEFT", "目标左"),
                rule("DOWN", "目标下"),
                rule("UP", "目标上"),
            ],
        ),
    ];
    let mut options = from_chrome();
    options.shared = true;
    options.choices.insert("LEFT".into(), true);
    options.choices.insert("DOWN".into(), false);
    let result = preview(&cfg, EDGE, &options)?;
    assert!(
        result
            .notes
            .iter()
            .any(|n| n.contains("brave.exe") && n.contains(EDGE))
    );
    assert!(
        result
            .notes
            .iter()
            .any(|n| n.contains(CHROME) && n.contains("目标上"))
    );
    let next = result.draft;
    for app in [CHROME, EDGE, "brave.exe"] {
        let rules = resolver::configured(&next, app);
        assert_eq!(rules["LEFT"].rule.name, "来源左");
        assert_eq!(rules["DOWN"].rule.name, "目标下");
        assert_eq!(rules["UP"].rule.name, "目标上");
    }
    assert_eq!(
        resolver::configured(&next, "other.exe")["LEFT"].rule.name,
        "目标左"
    );
    assert!(preview(&next, EDGE, &options)?.draft == next);
    Ok(())
}

#[test]
fn shared_merge_uses_effective_target_rule_and_preserves_disabled_drafts() -> Result<()> {
    let mut cfg = Config::default();
    let mut disabled = rule("LEFT", "停用草稿");
    disabled.valid = false;
    cfg.gesture.global_rules = vec![rule("RIGHT", "全局右")];
    cfg.gesture.app_groups = vec![
        group(
            "来源",
            &[CHROME],
            vec![rule("LEFT", "来源左"), rule("RIGHT", "来源右")],
        ),
        group(
            "目标一",
            &[EDGE],
            vec![disabled.clone(), rule("LEFT", "首条")],
        ),
        group("目标二", &[EDGE], vec![rule("LEFT", "较低优先级")]),
    ];
    let opts = Options {
        shared: true,
        ..from_chrome()
    };
    let next = preview(&cfg, EDGE, &opts)?.draft;
    let rules = resolver::configured(&next, CHROME);
    assert_eq!(rules["LEFT"].rule.name, "首条");
    assert_eq!(rules["RIGHT"].source, "全局");
    assert!(next.gesture.app_groups[0].rules.contains(&disabled));
    assert!(preview(&next, EDGE, &opts)?.draft == next);
    Ok(())
}

#[test]
fn install_selected_templates_only_and_reuse_renamed_shapes() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules.clear();
    cfg.gesture
        .templates
        .retain(|t| !matches!(t.sign.as_str(), "UP-RIGHT" | "DOWN-UP"));
    let up = cfg
        .gesture
        .templates
        .iter_mut()
        .find(|t| t.sign == "UP")
        .unwrap();
    up.points = vec![[0., 0.], [15., 20.], [21., 30.]];
    let mut options = Options::default();
    options.choices.insert("UP".into(), true);
    options.choices.insert("DOWN-UP".into(), false);
    options.renames.insert("UP".into(), "页首".into());
    let result = preview(&cfg, EDGE, &options)?;
    let row = result.rows.iter().find(|r| r.sign == "UP").unwrap();
    assert_eq!(row.rename.as_deref(), Some("页首"));
    let next = result.draft;
    assert_eq!(
        next.gesture.templates.len(),
        cfg.gesture.templates.len() + 2
    );
    assert!(next.gesture.templates.starts_with(&cfg.gesture.templates));
    assert!(resolver::configured(&next, EDGE).contains_key("页首"));
    let again = preview(&next, EDGE, &options)?;
    assert_eq!(again.added, 0);
    assert!(again.draft == next);
    options.renames.insert("UP".into(), "LEFT".into());
    assert!(preview(&cfg, EDGE, &options).is_err());
    Ok(())
}

#[test]
fn manage_restores_previous_rule_and_preserves_edits() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules.clear();
    let before = rule("UP", "用户规则");
    cfg.gesture
        .app_groups
        .push(group("Chrome", &[CHROME], vec![before.clone()]));
    let mut options = Options::default();
    options.choices.insert("UP".into(), true);
    let mut next = preview(&cfg, CHROME, &options)?.draft;
    next.gesture.app_groups[0].rules[1].name = "用户修改".into();
    assert_eq!(manage(&mut next, CHROME, Pack::Browser, Some(false))?, 9);
    assert_eq!(resolver::configured(&next, CHROME).len(), 1);
    assert_eq!(installed(&next, CHROME), [(Pack::Browser, false)]);
    assert_eq!(manage(&mut next, CHROME, Pack::Browser, Some(true))?, 9);
    assert_eq!(manage(&mut next, CHROME, Pack::Browser, None)?, 9);
    assert_eq!(next.gesture.app_groups[0].rules[0], before);
    assert_eq!(next.gesture.app_groups[0].rules[1].name, "用户修改");
    assert!(installed(&next, CHROME).is_empty());
    Ok(())
}

#[test]
fn removing_pack_cleans_only_unmodified_unreferenced_templates_and_empty_groups() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules.clear();
    cfg.gesture.templates.clear();
    let mut next = preview(&cfg, CHROME, &Options::default())?.draft;
    assert_eq!(next.gesture.templates.len(), 8);
    let mut with_references = next.clone();
    manage(&mut next, CHROME, Pack::Browser, None)?;
    assert!(next == cfg);

    with_references
        .gesture
        .global_rules
        .push(rule("UP", "全局上"));
    with_references.gesture.templates[0].points.push([42., 70.]);
    with_references.gesture.app_groups[0].name = "用户改名".into();
    manage(&mut with_references, CHROME, Pack::Browser, None)?;
    assert_eq!(with_references.gesture.templates.len(), 2);
    assert_eq!(with_references.gesture.app_groups[0].name, "用户改名");
    Ok(())
}

#[test]
fn copy_actual_radial_pages_and_share_only_on_request() -> Result<()> {
    let mut cfg = Config::default();
    cfg.app_profiles.insert(
        CHROME.into(),
        AppPolicy {
            profile_id: Some("browser".into()),
            ..AppPolicy::default()
        },
    );
    let mut options = from_chrome();
    options.gestures = false;
    options.radial = true;
    let mut next = preview(&cfg, EDGE, &options)?.draft;
    let id = next.app_profiles[EDGE].profile_id.clone().unwrap();
    assert_ne!(id, "browser");
    assert!(next.radial.profiles[&id] == cfg.radial.profiles["browser"]);
    assert!(next.gesture == cfg.gesture);
    assert!(preview(&next, EDGE, &options)?.draft == next);
    next.radial.profiles.get_mut(&id).unwrap()[0].name = "Edge".into();
    assert_ne!(next.radial.profiles["browser"][0].name, "Edge");
    options.shared = true;
    let linked = preview(&next, EDGE, &options)?.draft;
    assert_eq!(
        linked.app_profiles[EDGE].profile_id,
        linked.app_profiles[CHROME].profile_id
    );
    assert_eq!(linked.radial.profiles[&id][0].name, "Edge");
    assert!(preview(&linked, EDGE, &options)?.draft == linked);
    config::validate(&linked)
}

#[test]
fn global_radial_sharing_is_scoped_to_the_two_apps() -> Result<()> {
    let cfg = Config::default();
    let options = Options {
        gestures: false,
        radial: true,
        shared: true,
        ..from_chrome()
    };
    let mut next = preview(&cfg, EDGE, &options)?.draft;
    let id = next.app_profiles[EDGE].profile_id.clone().unwrap();
    assert_eq!(next.app_profiles[CHROME].profile_id.as_ref(), Some(&id));
    next.radial.profiles.get_mut(&id).unwrap()[0].name = "共享".into();
    assert!(next.radial.pages == cfg.radial.pages);
    assert!(preview(&next, EDGE, &options)?.draft == next);
    Ok(())
}

#[test]
fn global_pack_apply_skips_conflicts_and_can_overwrite() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules = vec![rule("LEFT", "自定义左")];
    let options = Options {
        source: Source::Pack(Pack::Common),
        ..Options::default()
    };
    let plan = preview_global(&cfg, &options)?;
    assert_eq!(plan.rows.len(), 9);
    assert_eq!((plan.added, plan.replaced), (8, 0));
    assert!(
        plan.rows
            .iter()
            .any(|r| r.sign == "LEFT" && r.conflict && !r.selected)
    );
    assert_eq!(plan.draft.gesture.global_rules.len(), 9);
    assert!(
        plan.draft
            .gesture
            .global_rules
            .iter()
            .any(|r| r.name == "自定义左")
    );
    config::validate(&plan.draft)?;

    let mut overwrite = options.clone();
    overwrite.choices.insert("LEFT".into(), true);
    let plan = preview_global(&cfg, &overwrite)?;
    assert_eq!((plan.added, plan.replaced), (8, 1));
    assert_eq!(
        plan.draft
            .gesture
            .global_rules
            .iter()
            .find(|r| r.sign == "LEFT")
            .unwrap()
            .name,
        "后退"
    );
    config::validate(&plan.draft)?;

    let defaults = Config::default();
    let same = preview_global(
        &defaults,
        &Options {
            source: Source::Pack(Pack::Common),
            ..Options::default()
        },
    )?;
    assert!(same.rows.iter().all(|r| r.same));
    assert!(same.draft == defaults);
    Ok(())
}

#[test]
fn global_pack_restores_templates_after_cleanup() -> Result<()> {
    let mut cfg = Config::default();
    cfg.gesture.global_rules.clear();
    cfg.gesture.templates.clear();
    let plan = preview_global(
        &cfg,
        &Options {
            source: Source::Pack(Pack::Common),
            ..Options::default()
        },
    )?;
    assert_eq!((plan.added, plan.replaced), (9, 0));
    assert_eq!(plan.draft.gesture.templates.len(), 7);
    assert!(
        plan.draft
            .gesture
            .global_rules
            .iter()
            .any(|r| r.sign == "WheelSwitchUp")
    );
    config::validate(&plan.draft)
}
