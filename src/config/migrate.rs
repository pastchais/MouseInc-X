use super::{Action, GesturePackEntry, GestureRule, retired_module};
use serde_json::{Map, Value, json};

pub(super) fn upgrade(value: &mut Value) {
    if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return;
    }
    let Some(config) = value.as_object_mut() else {
        return;
    };
    config.remove("keycast");
    config.remove("bongocat_replaces_keycast");
    // 快捷指令面板已并入设置内搜索，旧字段与模块开关静默清理。
    config.remove("panel_hotkey");
    if let Some(drag) = config.get_mut("drag_tools").and_then(Value::as_object_mut) {
        drag.remove("translation");
    }
    // 将 v0.2.1 及更早版本分散在各子模块的 pause_in_fullscreen 平滑收敛到顶层 fullscreen_pause。
    let mut legacy_fullscreen_flags = Vec::new();
    for section in [
        "pointer",
        "gesture",
        "hotkeys",
        "wheel_edge",
        "hot_corner",
        "window_enhance",
        "drag_tools",
    ] {
        if let Some(obj) = config.get_mut(section).and_then(Value::as_object_mut)
            && let Some(flag) = obj.remove("pause_in_fullscreen").and_then(|v| v.as_bool())
        {
            legacy_fullscreen_flags.push(flag);
        }
    }
    if !config.contains_key("fullscreen_pause") && !legacy_fullscreen_flags.is_empty() {
        let enabled = legacy_fullscreen_flags.iter().any(|&flag| flag);
        config.insert(
            "fullscreen_pause".into(),
            json!({
                "enabled": enabled,
                "auto_resume": true,
                "excluded_apps": [],
                "hide_bongocat": true
            }),
        );
    }
    if let Some(modules) = config.get_mut("modules").and_then(Value::as_object_mut) {
        clean_switches(modules);
        if !modules.contains_key("BongoCat") && config.get("bongocat").is_none_or(Value::is_null) {
            let uninstalled = config.entry("uninstalled").or_insert_with(|| json!([]));
            if let Some(uninstalled) = uninstalled.as_array_mut()
                && !uninstalled.iter().any(|id| id == "BongoCat")
            {
                uninstalled.push("BongoCat".into());
            }
        }
    }
    config.remove("bongocat");
    if let Some(uninstalled) = config.get_mut("uninstalled").and_then(Value::as_array_mut) {
        uninstalled.retain(|id| !id.as_str().is_some_and(retired_module));
    }
    if let Some(scenarios) = config.get_mut("scenarios").and_then(Value::as_object_mut) {
        for switches in scenarios.values_mut().filter_map(Value::as_object_mut) {
            clean_switches(switches);
        }
    }
    if let Some(pins) = config.get_mut("tray_pins").and_then(Value::as_array_mut) {
        pins.retain(|pin| !retired_toggle(pin));
        for pin in pins {
            if pin["type"] == "OpenBongoCat" {
                *pin = json!({"type": "ToggleModule", "module": "BongoCat"});
            }
        }
    }
    if let Some(apps) = config
        .get_mut("app_profiles")
        .and_then(Value::as_object_mut)
    {
        for app in apps.values_mut() {
            if let Some(modules) = app.get_mut("modules").and_then(Value::as_object_mut) {
                clean_switches(modules);
            }
        }
    }

    upgrade_gestures(config, "gesture_packs");
    for extension in items(value, "extensions") {
        clean_binding(extension, "enabled");
    }
    if let Some(hotkeys) = value.get_mut("hotkeys") {
        for rule in items(hotkeys, "rules") {
            clean_binding(rule, "valid");
        }
    }
    for side in ["left", "right", "top", "bottom"] {
        if let Some(edge) = value.pointer_mut(&format!("/wheel_edge/{side}")) {
            let keys = ["up_actions", "down_actions", "press_actions"];
            let mut removed = false;
            for key in keys {
                removed |= clean_actions(edge, key);
            }
            if removed && keys.into_iter().all(|key| actions_empty(edge, key)) {
                disable(edge, "valid");
            }
        }
    }
    for corner in ["top_left", "top_right", "bottom_left", "bottom_right"] {
        if let Some(binding) = value.pointer_mut(&format!("/hot_corner/{corner}")) {
            clean_binding(binding, "valid");
        }
    }
    if let Some(radial) = value.get_mut("radial") {
        clean_radial(radial);
    }
}

#[cfg(feature = "settings-ui")]
pub(crate) fn upgrade_share(value: &mut Value) {
    if value["mouseinc_share"] != 1 {
        return;
    }
    let Some(content) = value.get_mut("content") else {
        return;
    };
    match content["kind"].as_str() {
        Some("Gestures") => {
            if let Some(data) = content.get_mut("data").and_then(Value::as_object_mut) {
                upgrade_gestures(data, "packs");
            }
        }
        Some("Radial") => {
            if let Some(radial) = content.get_mut("data") {
                clean_radial(radial);
            }
        }
        Some("Extensions") => {
            for extension in items(content, "data") {
                clean_binding(extension, "enabled");
            }
        }
        _ => {}
    }
}

fn clean_radial(radial: &mut Value) {
    if let Some(pages) = radial.get_mut("pages") {
        clean_pages(pages);
    }
    if let Some(profiles) = radial.get_mut("profiles").and_then(Value::as_object_mut) {
        for pages in profiles.values_mut() {
            clean_pages(pages);
        }
    }
}

fn clean_switches(modules: &mut Map<String, Value>) {
    modules.retain(|name, value| !retired_module(name) || !value.is_boolean());
}

fn clean_binding(binding: &mut Value, enabled: &str) {
    if clean_actions(binding, "actions") && actions_empty(binding, "actions") {
        disable(binding, enabled);
    }
}

fn disable(binding: &mut Value, key: &str) {
    if let Some(state) = binding.get_mut(key).filter(|v| v.is_boolean()) {
        *state = false.into();
    }
}

fn actions_empty(obj: &Value, key: &str) -> bool {
    obj.get(key)
        .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
}

fn items<'a>(obj: &'a mut Value, key: &str) -> &'a mut [Value] {
    obj.get_mut(key)
        .and_then(Value::as_array_mut)
        .map_or(&mut [], Vec::as_mut_slice)
}

fn clean_actions(obj: &mut Value, key: &str) -> bool {
    let Some(actions) = obj.get_mut(key).and_then(Value::as_array_mut) else {
        return false;
    };
    let len = actions.len();
    actions.retain_mut(|action| !remove_action(action));
    len != actions.len()
}

fn is_sequence(action: &Value) -> bool {
    action["type"] == "Sequence" && action.as_object().is_some_and(|obj| obj.len() == 2)
}

fn retired_toggle(action: &Value) -> bool {
    action["type"] == "ToggleModule"
        && action["module"].as_str().is_some_and(retired_module)
        && action.as_object().is_some_and(|obj| obj.len() == 2)
}

fn remove_action(action: &mut Value) -> bool {
    retired_toggle(action)
        || (is_sequence(action) && clean_actions(action, "steps") && actions_empty(action, "steps"))
}

fn clean_pages(pages: &mut Value) {
    let Some(pages) = pages.as_array_mut() else {
        return;
    };
    for page in pages {
        for item in items(page, "items") {
            match item["type"].as_str() {
                Some("Action") => {
                    if let Some(action) = item.get_mut("action")
                        && remove_action(action)
                    {
                        *action = json!({"type": "Delay", "ms": 0});
                    }
                }
                Some("SubMenu") => {
                    if let Some(pages) = item.get_mut("pages") {
                        clean_pages(pages);
                    }
                }
                _ => {}
            }
        }
    }
}

fn upgrade_gestures(config: &mut Map<String, Value>, packs_key: &str) {
    if let Some(mut packs) = config.remove(packs_key) {
        upgrade_packs(config, &mut packs);
        config.insert(packs_key.into(), packs);
    }
    let Some(gesture) = config.get_mut("gesture") else {
        return;
    };
    for rule in items(gesture, "global_rules") {
        clean_binding(rule, "valid");
    }
    for group in items(gesture, "app_groups") {
        for rule in items(group, "rules") {
            clean_binding(rule, "valid");
        }
    }
}

fn upgrade_packs(config: &Map<String, Value>, packs: &mut Value) {
    let groups = config
        .get("gesture")
        .and_then(|g| g["app_groups"].as_array())
        .map_or(&[][..], Vec::as_slice);
    if let Some(installs) = packs.as_array_mut() {
        for install in installs {
            let app = install["app"].as_str().map(str::to_owned);
            if let Some(entries) = install.get_mut("entries").and_then(Value::as_array_mut) {
                entries.retain_mut(|entry| {
                    let original = entry["installed"].clone();
                    for key in ["installed", "previous"] {
                        if let Some(rule) = entry.get_mut(key) {
                            clean_binding(rule, "valid");
                        }
                    }
                    !app.as_deref()
                        .is_some_and(|app| gains_ownership(groups, app, &original, entry))
                });
            }
        }
    }
}

fn gains_ownership(groups: &[Value], app: &str, original: &Value, entry: &Value) -> bool {
    let mut matches = groups
        .iter()
        .filter(|group| {
            group["match_apps"].as_array().is_some_and(|names| {
                names.iter().any(|name| {
                    name.as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(app))
                })
            })
        })
        .flat_map(|group| group["rules"].as_array().into_iter().flatten())
        .filter(|rule| rule["sign"] == original["sign"]);
    let Some(rule) = matches.next() else {
        return false;
    };
    if matches.next().is_some() || rule == original {
        return false;
    }
    let mut migrated = rule.clone();
    clean_binding(&mut migrated, "valid");
    if migrated == *rule && entry["installed"] == *original {
        return false;
    }
    let (Ok(live), Ok(pack)) = (
        serde_json::from_value::<GestureRule>(migrated),
        serde_json::from_value::<GesturePackEntry>(entry.clone()),
    ) else {
        return false;
    };
    live == pack.installed
        && (rule["valid"] != original["valid"]
            || !same_legacy_actions(&rule["actions"], &original["actions"]))
}

fn same_legacy_actions(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    if let (Some(a), Some(b)) = (a.as_array(), b.as_array()) {
        return a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_legacy_actions(a, b));
    }
    if is_sequence(a) && is_sequence(b) {
        return same_legacy_actions(&a["steps"], &b["steps"]);
    }
    matches!(
        (
            serde_json::from_value::<Action>(a.clone()),
            serde_json::from_value::<Action>(b.clone()),
        ),
        (Ok(a), Ok(b)) if a == b
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config, config::*, modules::ModuleId, presentation::Shortcut};
    use anyhow::Result;
    use std::fs;

    fn history_action() -> Value {
        json!({"type": "ToggleModule", "module": RETIRED_HISTORY_MODULE})
    }

    #[test]
    fn bongocat_legacy_binding_migrates_without_launching_an_executable() -> Result<()> {
        let mut old = serde_json::to_value(Config::default())?;
        old["uninstalled"] = json!([]);
        old["modules"]["BongoCat"] = true.into();
        old["bongocat"] = json!(r"C:\Tools\BongoCat\bongocat-app.exe");
        old["tray_pins"] = json!([{"type": "OpenBongoCat"}]);
        upgrade(&mut old);
        let mut config: Config = serde_json::from_value(old)?;
        validate(&config)?;
        let module = ModuleId::BongoCat;
        assert!(config.modules[&module]);
        assert_eq!(config.tray_pins, [TrayPin::ToggleModule { module }]);
        assert!(serde_json::to_value(&config)?.get("bongocat").is_none());
        config.pet.model = PetModel::Keyboard;
        config.set_installed(module, false)?;
        assert!(!config.modules[&module]);
        assert!(config.tray_pins.is_empty());
        config.set_installed(module, true)?;
        assert!(!config.modules[&module]);
        assert_eq!(config.pet.model, PetModel::Keyboard);
        Ok(())
    }

    #[test]
    fn discards_only_the_obsolete_selection_language() -> Result<()> {
        let mut old = serde_json::to_value(Config::default())?;
        old["drag_tools"]["local_only"] = true.into();
        old["drag_tools"]["search"] = "Google".into();
        let expected = old.clone();
        old["drag_tools"]["translation"] = "Japanese".into();
        upgrade(&mut old);
        let loaded: Config = serde_json::from_value(old)?;
        assert_eq!(serde_json::to_value(loaded)?, expected);
        Ok(())
    }

    fn sequence(steps: Vec<Value>) -> Value {
        json!({"type": "Sequence", "steps": steps})
    }

    fn gesture_rule(sign: &str, actions: Vec<Value>) -> Value {
        json!({"sign": sign, "name": RETIRED_HISTORY_MODULE, "valid": true, "actions": actions})
    }

    #[test]
    fn upgrades_bindings_in_main_config_and_restored_backup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(super::super::NAME);
        let mut old = serde_json::to_value(Config::default())?;
        old.as_object_mut().unwrap().remove("live_echo");
        old["modules"].as_object_mut().unwrap().remove("BongoCat");
        old["modules"][RETIRED_HISTORY_MODULE] = false.into();
        old["modules"]["LiveEcho"] = true.into();
        old["modules"]["Keycast"] = true.into();
        old["modules"]["ClipboardTools"] = true.into();
        old["uninstalled"] = json!([RETIRED_HISTORY_MODULE, "Keycast"]);
        old["keycast"]["size"] = 180.into();
        old["bongocat_replaces_keycast"] = true.into();
        old["scenarios"] = json!({"演示": {"Keycast": true, "LiveEcho": false}});
        let pet = json!({"type": "ToggleModule", "module": "Keycast"});
        old["tray_pins"] = json!([pet, {"type": "OpenRadial"}]);
        old["clipboard"]["max_items"] = 32.into();
        old["demo_shortcuts"] = json!(["Copy"]);
        old["app_profiles"][RETIRED_HISTORY_MODULE] = json!({
            "modules": {"ActionHistory": true, "Keycast": false, "LiveEcho": false},
            "profile_id": "browser"
        });

        let paste = json!({"type": "PasteSnippet", "text": RETIRED_HISTORY_MODULE});
        let live_toggle = json!({"type": "ToggleModule", "module": "LiveEcho"});
        let emptied = sequence(vec![sequence(vec![history_action(), pet])]);
        let mixed = sequence(vec![
            paste.clone(),
            emptied.clone(),
            sequence(vec![history_action(), live_toggle.clone()]),
        ]);
        let cleaned = sequence(vec![paste, sequence(vec![live_toggle.clone()])]);
        old["extensions"] = json!([
            {"name": RETIRED_HISTORY_MODULE, "enabled": true, "actions": [mixed]},
            {"name": "仅历史", "enabled": true, "actions": [emptied]}
        ]);
        old["gesture"]["global_rules"] = json!([gesture_rule("UP", vec![history_action()])]);
        old["gesture"]["app_groups"] = json!([{
            "name": "浏览器", "match_apps": ["msedge.exe"], "ignore_global": true,
            "rules": [gesture_rule("LEFT", vec![history_action(), live_toggle.clone()])]
        }]);
        old["hotkeys"]["rules"] = json!([{
            "name": RETIRED_HISTORY_MODULE, "keys": "Ctrl+Alt+K", "valid": true,
            "actions": [history_action()]
        }]);
        for side in ["left", "right", "top", "bottom"] {
            old["wheel_edge"][side] = json!({
                "valid": true,
                "up_actions": [history_action()],
                "down_actions": [history_action()],
                "press_actions": [history_action()]
            });
        }
        old["wheel_edge"]["right"]["press_actions"] = json!([live_toggle.clone()]);
        for corner in ["top_left", "top_right", "bottom_left", "bottom_right"] {
            old["hot_corner"][corner] = json!({"valid": true, "actions": [history_action()]});
        }

        let radial_item =
            |action| json!({"type": "Action", "label": RETIRED_HISTORY_MODULE, "action": action});
        old["radial"]["pages"][0]["items"][0] = radial_item(history_action());
        old["radial"]["profiles"]["browser"][0]["items"][3]["pages"][0]["items"][0] =
            radial_item(emptied);
        let bytes = serde_json::to_vec(&old)?;
        fs::write(&path, &bytes)?;
        let cfg = load(&path)?;
        assert_eq!(fs::read(&path)?, bytes);

        assert_eq!(cfg.uninstalled, [ModuleId::BongoCat].into());
        assert!(cfg.needs_listener(ModuleId::LiveEcho));
        assert!(cfg.needs_listener(ModuleId::ClipboardTools));
        assert_eq!(cfg.demo_shortcuts, [Shortcut::Copy].into());
        assert_eq!(cfg.clipboard.max_items, 32);
        let saved = serde_json::to_value(&cfg)?;
        assert!(!saved.to_string().to_lowercase().contains("keycast"));
        assert_eq!(cfg.pet, PetConfig::default());
        assert_eq!(saved["scenarios"], json!({"演示": {"LiveEcho": false}}));
        assert_eq!(cfg.tray_pins, [TrayPin::OpenRadial]);
        assert!(saved["modules"].get(RETIRED_HISTORY_MODULE).is_none());
        assert_eq!(saved["live_echo"]["scope"], "Custom");
        assert_eq!(
            saved["app_profiles"][RETIRED_HISTORY_MODULE],
            json!({
                "modules": {"LiveEcho": false}, "profile_id": "browser"
            })
        );
        assert_eq!(
            saved["extensions"][0],
            json!({
                "name": RETIRED_HISTORY_MODULE, "enabled": true, "actions": [cleaned]
            })
        );
        assert_eq!(saved["extensions"][1]["enabled"], false);
        assert_eq!(saved["extensions"][1]["actions"], json!([]));
        assert_eq!(saved["gesture"]["global_rules"][0]["valid"], false);
        assert_eq!(
            saved["gesture"]["app_groups"][0]["rules"][0],
            gesture_rule("LEFT", vec![live_toggle.clone()])
        );
        assert_eq!(saved["hotkeys"]["rules"][0]["valid"], false);
        assert_eq!(saved["hotkeys"]["rules"][0]["actions"], json!([]));
        for side in ["left", "right", "top", "bottom"] {
            let edge = &saved["wheel_edge"][side];
            assert_eq!(edge["valid"], side == "right");
            assert_eq!(edge["up_actions"], json!([]));
            assert_eq!(edge["down_actions"], json!([]));
            assert_eq!(
                edge["press_actions"],
                if side == "right" {
                    json!([live_toggle])
                } else {
                    json!([])
                }
            );
        }
        for corner in ["top_left", "top_right", "bottom_left", "bottom_right"] {
            assert_eq!(saved["hot_corner"][corner]["valid"], false);
            assert_eq!(saved["hot_corner"][corner]["actions"], json!([]));
        }
        let slot = radial_item(json!({"type": "Delay", "ms": 0}));
        assert_eq!(saved["radial"]["pages"][0]["items"][0], slot);
        assert_eq!(
            saved["radial"]["profiles"]["browser"][0]["items"][3]["pages"][0]["items"][0],
            slot
        );

        save(&path, &Config::default())?;
        let restored = backup::list(&path)?.remove(0).read()?;
        assert!(restored == cfg);
        save(&path, &restored)?;
        assert!(load(&path)? == cfg);
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path)?)?, saved);
        Ok(())
    }

    #[test]
    fn legacy_command_panel_is_dropped_without_breaking_load() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(super::super::NAME);
        let mut old = serde_json::to_value(Config::default())?;
        old["panel_hotkey"] = "Ctrl+Alt+Space".into();
        old["modules"]["CommandPanel"] = true.into();
        old["uninstalled"] = json!(["CommandPanel"]);
        old["scenarios"] = json!({"办公": {"CommandPanel": true, "MouseGesture": true}});
        old["tray_pins"] = json!([
            {"type": "ToggleModule", "module": "CommandPanel"},
            {"type": "OpenRadial"}
        ]);
        old["app_profiles"]["msedge.exe"]["modules"]["CommandPanel"] = true.into();
        old["extensions"] = json!([{
            "name": "旧指令",
            "enabled": true,
            "actions": [{"type": "ToggleModule", "module": "CommandPanel"}]
        }]);
        old["gesture"]["global_rules"] = json!([gesture_rule(
            "UP",
            vec![json!({"type": "ToggleModule", "module": "CommandPanel"})]
        )]);
        old["hotkeys"]["rules"] = json!([{
            "name": "旧热键",
            "keys": "Ctrl+Alt+H",
            "valid": true,
            "actions": [{"type": "ToggleModule", "module": "CommandPanel"}]
        }]);
        old["radial"]["pages"][0]["items"][0] = json!({
            "type": "Action",
            "label": "旧指令",
            "action": {"type": "ToggleModule", "module": "CommandPanel"}
        });
        fs::write(&path, serde_json::to_vec(&old)?)?;

        let cfg = load(&path)?;
        let saved = serde_json::to_value(&cfg)?;
        assert!(!saved.to_string().contains("CommandPanel"));
        assert!(saved.get("panel_hotkey").is_none());
        assert_eq!(saved["scenarios"], json!({"办公": {"MouseGesture": true}}));
        assert_eq!(cfg.tray_pins, [TrayPin::OpenRadial]);
        assert!(!cfg.extensions[0].enabled);
        assert!(cfg.extensions[0].actions.is_empty());
        assert!(!cfg.gesture.global_rules[0].valid);
        assert!(cfg.gesture.global_rules[0].actions.is_empty());
        assert!(!cfg.hotkeys.rules[0].valid);
        assert_eq!(
            saved["radial"]["pages"][0]["items"][0],
            json!({"type": "Action", "label": "旧指令", "action": {"type": "Delay", "ms": 0}})
        );
        config::validate(&cfg)?;

        // 未经 migrate 的旧 JSON 直接反序列化也不能触发 deny_unknown_fields。
        let mut raw = serde_json::to_value(Config::default())?;
        raw["panel_hotkey"] = "Ctrl+Alt+Space".into();
        raw["modules"]["CommandPanel"] = true.into();
        let direct: Config = serde_json::from_value(raw)?;
        let roundtrip = serde_json::to_value(&direct)?;
        assert!(roundtrip.get("panel_hotkey").is_none());
        assert!(
            !roundtrip["modules"]
                .as_object()
                .unwrap()
                .contains_key("CommandPanel")
        );
        config::validate(&direct)?;
        Ok(())
    }

    #[test]
    fn pack_migration_preserves_ownership_of_unchanged_rules() -> Result<()> {
        let mut old = serde_json::to_value(Config::default())?;
        let owned = gesture_rule("LEFT", vec![history_action()]);
        let normal = json!({"type": "LaunchOrSwitch", "path": "notepad.exe"});
        let mut live_owned = gesture_rule("UP", vec![normal.clone(), history_action()]);
        live_owned["actions"][0]["switch_if_running"] = true.into();
        let unowned = gesture_rule("RIGHT", vec![normal.clone(), history_action()]);
        old["gesture"]["app_groups"] = json!([{
            "name": "浏览器", "match_apps": ["MSEDGE.EXE"], "ignore_global": false,
            "rules": [owned, unowned, live_owned]
        }]);
        old["gesture_packs"] = json!([{
            "app": "msedge.exe", "pack": "Browser", "enabled": true,
            "created_group": "浏览器",
            "entries": [
                {"installed": owned, "previous": gesture_rule("LEFT", vec![normal.clone(), history_action()])},
                {"installed": gesture_rule("RIGHT", vec![normal.clone()]), "previous": null},
                {"installed": gesture_rule("UP", vec![normal, history_action()]), "previous": null}
            ]
        }]);

        upgrade(&mut old);
        let cfg: Config = serde_json::from_value(old)?;
        validate(&cfg)?;
        let rules = &cfg.gesture.app_groups[0].rules;
        let entries = &cfg.gesture_packs[0].entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].installed, rules[0]);
        assert!(!rules[0].valid);
        assert!(rules[0].actions.is_empty());
        assert!(matches!(entries[0].previous.as_ref(), Some(rule)
            if rule.valid && matches!(&rule.actions[..], [Action::LaunchOrSwitch { .. }])));
        assert!(matches!(
            &rules[1].actions[..],
            [Action::LaunchOrSwitch { .. }]
        ));
        assert_eq!(entries[1].installed, rules[2]);
        Ok(())
    }

    #[test]
    fn preserves_empty_filter_and_strict_schema_errors() -> Result<()> {
        let mut old = serde_json::to_value(Config::default())?;
        old.as_object_mut().unwrap().remove("live_echo");
        upgrade(&mut old);
        let cfg: Config = serde_json::from_value(old.clone())?;
        assert!(cfg.demo_shortcuts.is_empty());
        assert_eq!(serde_json::to_value(&cfg)?["live_echo"]["scope"], "Custom");

        old["hotkeys"]["rules"] = json!([{
            "name": "空序列", "keys": "Ctrl+Alt+K", "valid": true,
            "actions": [sequence(vec![])]
        }]);
        upgrade(&mut old);
        assert!(validate(&serde_json::from_value(old.clone())?).is_err());

        old["hotkeys"]["rules"][0]["actions"][0] = history_action();
        old["hotkeys"]["rules"][0]["actions"][0]["extra"] = true.into();
        upgrade(&mut old);
        assert!(serde_json::from_value::<Config>(old).is_err());
        Ok(())
    }

    #[test]
    fn migrates_legacy_per_module_fullscreen_flags_to_global_config() -> Result<()> {
        let mut all_off = serde_json::to_value(Config::default())?;
        all_off.as_object_mut().unwrap().remove("fullscreen_pause");
        for section in [
            "pointer",
            "gesture",
            "hotkeys",
            "wheel_edge",
            "hot_corner",
            "window_enhance",
            "drag_tools",
        ] {
            all_off[section]["pause_in_fullscreen"] = false.into();
        }
        upgrade(&mut all_off);
        let cfg_off: Config = serde_json::from_value(all_off)?;
        assert!(!cfg_off.fullscreen_pause.enabled);
        assert!(cfg_off.fullscreen_pause.auto_resume);
        assert!(cfg_off.fullscreen_pause.hide_bongocat);
        let roundtrip = serde_json::to_value(&cfg_off)?;
        assert!(!roundtrip.to_string().contains("pause_in_fullscreen"));

        let mut mixed = serde_json::to_value(Config::default())?;
        mixed.as_object_mut().unwrap().remove("fullscreen_pause");
        mixed["pointer"]["pause_in_fullscreen"] = false.into();
        mixed["gesture"]["pause_in_fullscreen"] = true.into();
        upgrade(&mut mixed);
        let cfg_mixed: Config = serde_json::from_value(mixed)?;
        assert!(cfg_mixed.fullscreen_pause.enabled);
        Ok(())
    }
}
