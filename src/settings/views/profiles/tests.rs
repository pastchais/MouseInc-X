use super::*;
use crate::config::{AppPolicy, GesturePack, GesturePackEntry, GestureRule};

fn command() -> Action {
    Action::Sequence {
        steps: vec![Action::RunCommand {
            command: "example.exe".into(),
            hidden: false,
        }],
    }
}

#[::core::prelude::v1::test]
fn recording_privacy_roundtrips_and_overrides_application_exceptions() -> Result<()> {
    let mut cfg = Config::default();
    for id in [
        ModuleId::ClipboardTools,
        ModuleId::SelectionBar,
        ModuleId::SuperDrag,
        ModuleId::LiveEcho,
    ] {
        cfg.set_installed(id, true)?;
        cfg.set_enabled(id, true)?;
        cfg.app_profiles
            .entry("KeePass.exe".into())
            .or_default()
            .modules
            .insert(id, true);
    }
    cfg.live_echo.scope = crate::presentation::echo::KeyboardScope::Demo;
    let original = cfg.clone();
    Settings::apply_named_scenario(&mut cfg, "录屏")?;
    Settings::apply_named_scenario(&mut cfg, "录屏")?;
    for id in [
        ModuleId::ClipboardTools,
        ModuleId::SelectionBar,
        ModuleId::SuperDrag,
    ] {
        assert!(!cfg.needs_listener(id));
        assert!(!cfg.enabled_for(id, "KeePass.exe"));
        assert!(!cfg.listener_policy(id).allowed("other.exe"));
    }
    assert!(!cfg.enabled_for(ModuleId::LiveEcho, "KEEPASS.EXE"));
    assert!(cfg.enabled_for(ModuleId::LiveEcho, "editor.exe"));
    assert!(cfg.live_echo == original.live_echo);
    let mut restored: Config = serde_json::from_slice(&serde_json::to_vec(&cfg)?)?;
    end_recording(&mut restored);
    assert!(restored == original);
    cfg.set_installed(ModuleId::SelectionBar, false)?;
    end_recording(&mut cfg);
    assert!(!cfg.installed(ModuleId::SelectionBar));
    assert!(!cfg.modules[&ModuleId::SelectionBar]);
    config::validate(&cfg)
}

#[::core::prelude::v1::test]
fn pet_scenario_restores_preset_only_for_global_switches() -> Result<()> {
    let mut cfg = Config::default();
    cfg.set_installed(ModuleId::BongoCat, true)?;
    cfg.set_enabled(ModuleId::BongoCat, true)?;
    cfg.pet.scale_percent = 85;
    cfg.save_pet_preset("小窗", false)?;
    save_scenario(&mut cfg, "桌面", Some("小窗"))?;
    cfg.pet.scale_percent = 125;
    save_scenario(&mut cfg, "只记开关", None)?;
    assert!(!cfg.pet_library.scenarios.contains_key("只记开关"));
    assert!(save_scenario(&mut cfg, "无效场景", Some("未添加")).is_err());
    assert!(!cfg.scenarios.contains_key("无效场景"));
    cfg.set_enabled(ModuleId::BongoCat, false)?;
    cfg.pet.scale_percent = 150;
    let switches = cfg.scenarios["桌面"].clone();
    cfg.app_profiles
        .insert("editor.exe".into(), AppPolicy::default());
    let global = scenario_preview(&cfg, "桌面", &switches, None);
    assert!(global.contains("切换桌宠预设「小窗」"));
    assert!(global.contains("BongoCat"));
    let app = scenario_preview(&cfg, "桌面", &switches, Some("editor.exe"));
    assert!(!app.contains("桌宠"));
    assert!(app.contains("editor.exe"));
    apply_scenario(&mut cfg, &switches, Some("editor.exe"))?;
    assert!(
        !cfg.app_profiles["editor.exe"]
            .modules
            .contains_key(&ModuleId::BongoCat)
    );
    assert_eq!(cfg.pet.scale_percent, 150);
    apply_global_scenario(&mut cfg, "桌面", &switches)?;
    assert!(cfg.modules[&ModuleId::BongoCat]);
    assert_eq!(cfg.pet.scale_percent, 85);
    config::validate(&cfg)
}

#[::core::prelude::v1::test]
fn preview_distinguishes_forced_switches_from_exclusions_and_does_not_edit() -> Result<()> {
    let mut cfg = Config::default();
    cfg.app_profiles
        .entry("editor.exe".into())
        .or_default()
        .scenario = Some("游戏".into());
    cfg.gesture.excluded_apps.push("editor.exe".into());
    let switches = scenario_switches(&cfg, "录屏")?;
    let before = cfg.clone();
    let global = scenario_preview(&cfg, "录屏", &switches, None);
    assert!(global.contains("键鼠回显"));
    let switches = scenario_switches(&cfg, "工作")?;
    let scoped = scenario_preview(&cfg, "工作", &switches, Some("editor.exe"));
    assert!(scoped.contains("强制开启"));
    assert!(scoped.contains("仍被排除：鼠标手势"));
    assert!(cfg == before);
    apply_scenario(&mut cfg, &switches, Some("editor.exe"))?;
    assert!(!cfg.enabled_for(ModuleId::MouseGesture, "editor.exe"));
    assert_eq!(cfg.modules, before.modules);
    assert_eq!(
        scenario_preview(&cfg, "工作", &switches, Some("editor.exe")),
        "editor.exe · 无变化；仍被排除：鼠标手势"
    );
    Ok(())
}

#[::core::prelude::v1::test]
fn scenarios_apply_globally_or_to_one_policy_and_respect_uninstall() -> Result<()> {
    let mut cfg = Config::default();
    cfg.app_profiles
        .insert("editor.exe".into(), AppPolicy::default());
    save_scenario(&mut cfg, "  轻办公  ", None)?;
    assert!(save_scenario(&mut cfg, "轻办公", None).is_err());
    assert!(save_scenario(&mut cfg, "游戏", None).is_err());
    assert!(save_scenario(&mut cfg, " ", None).is_err());
    let original = cfg.modules.clone();
    let game = preset_switches(&cfg, &[]);
    apply_scenario(&mut cfg, &game, Some("editor.exe"))?;
    assert_eq!(cfg.modules, original);
    assert_eq!(cfg.app_profiles["editor.exe"].modules, game);
    assert!(apply_scenario(&mut cfg, &game, Some("missing.exe")).is_err());
    cfg.set_installed(ModuleId::PointerLocator, false)?;
    let custom = cfg.scenarios["轻办公"].clone();
    assert!(!custom.contains_key(&ModuleId::PointerLocator));
    assert!(!custom.contains_key(&ModuleId::BongoCat));
    apply_scenario(&mut cfg, &game, None)?;
    assert!(!cfg.modules[&ModuleId::RadialMenu]);
    apply_scenario(&mut cfg, &custom, None)?;
    assert!(cfg.modules[&ModuleId::RadialMenu]);
    assert!(!cfg.enabled_for(ModuleId::RadialMenu, "editor.exe"));
    Ok(())
}

#[::core::prelude::v1::test]
fn commands_are_disabled_in_gestures_extensions_and_restorable_snapshots() -> Result<()> {
    let mut source = Config::default();
    let rule = GestureRule {
        sign: "U".into(),
        name: "命令手势".into(),
        valid: true,
        actions: vec![command()],
    };
    source.gesture.global_rules.push(rule.clone());
    source.gesture_packs.push(GesturePackInstall {
        app: "editor.exe".into(),
        pack: GesturePack::Code,
        enabled: true,
        created_group: None,
        entries: vec![GesturePackEntry {
            installed: rule.clone(),
            previous: Some(rule),
            created_template: None,
        }],
    });
    source.extensions.push(Extension {
        name: "命令扩展".into(),
        enabled: true,
        actions: vec![command()],
    });
    let local = Config::default();
    let ImportPlan {
        replacement: gestures,
        commands,
        ..
    } = Category::Gestures.import(&local, &Category::Gestures.export(&source)?)?;
    assert_eq!(commands, 3);
    let command_index = gestures
        .gesture
        .global_rules
        .iter()
        .position(|rule| rule.name == "命令手势")
        .unwrap();
    assert!(!gestures.gesture.global_rules[command_index].valid);
    assert!(
        gestures
            .gesture
            .global_rules
            .iter()
            .enumerate()
            .all(|(i, rule)| i == command_index || rule.valid)
    );
    let entry = &gestures.gesture_packs[0].entries[0];
    assert!(!entry.installed.valid && !entry.previous.as_ref().unwrap().valid);
    assert!(gestures.extensions.is_empty());
    let ImportPlan {
        replacement: ext,
        commands,
        ..
    } = Category::Extensions.import(&local, &Category::Extensions.export(&source)?)?;
    assert_eq!(commands, 1);
    assert!(!ext.extensions[0].enabled);
    assert!(ext.gesture == local.gesture);
    Ok(())
}

#[::core::prelude::v1::test]
fn keycap_packages_preserve_local_input_scope_and_reject_invalid_imports() -> Result<()> {
    let mut source = Config::default();
    source.live_echo.mouse = true;
    source.live_echo.position = EchoPosition::Free { x: 25, y: 50 };
    source.live_echo.style = EchoStyle::Contrast;
    let data = Category::Keycaps.export(&source)?;
    let mut local = Config::default();
    let next = Category::Keycaps.import(&local, &data)?.replacement;
    assert_eq!(next.live_echo.style, EchoStyle::Contrast);
    assert_eq!(next.live_echo.position, source.live_echo.position);
    assert!(!next.live_echo.mouse);
    assert!(Category::Extensions.import(&local, &data).is_err());
    let mut bad: serde_json::Value = serde_json::from_slice(&data)?;
    bad["content"]["data"]["unexpected"] = true.into();
    assert!(
        Category::Keycaps
            .import(&local, &serde_json::to_vec(&bad)?)
            .is_err()
    );
    local.set_installed(ModuleId::LiveEcho, false)?;
    assert!(Category::Keycaps.import(&local, &data).is_err());
    Ok(())
}

#[::core::prelude::v1::test]
fn nested_radial_commands_are_counted_and_local_policy_pages_survive() -> Result<()> {
    let mut local = Config::default();
    local
        .radial
        .profiles
        .insert("local".into(), local.radial.pages.clone());
    local.app_profiles.insert(
        "editor.exe".into(),
        AppPolicy {
            profile_id: Some("local".into()),
            ..Default::default()
        },
    );
    let mut source = Config::default();
    let mut child = source.radial.pages[0].clone();
    child.items[0] = config::item("命令", command());
    assert!(
        serde_json::to_value(&child.items[0])?
            .get("disabled")
            .is_none()
    );
    source.radial.pages[0].items[0] = RadialItem::SubMenu {
        label: "子菜单".into(),
        pages: vec![child],
    };
    let ImportPlan {
        replacement: merged,
        commands: count,
        ..
    } = Category::Radial.import(&local, &Category::Radial.export(&source)?)?;
    assert!(count > 0);
    assert!(merged.radial.profiles["local"] == local.radial.profiles["local"]);
    let imported = serde_json::to_value(&merged.radial.pages)?;
    let nested = &imported[0]["items"][0]["pages"][0]["items"][0];
    assert_eq!(nested["disabled"], true);
    assert_eq!(nested["action"], serde_json::to_value(command())?);
    assert!(serde_json::from_value::<Vec<Page>>(imported)? == merged.radial.pages);
    Ok(())
}

#[::core::prelude::v1::test]
fn package_io_limits_size_and_prevents_overwriting_runtime_config() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("键帽.json");
    let config = dir.path().join("Current.json");
    std::fs::write(&config, b"config")?;
    write_package(&path, &config, b"old")?;
    write_package(&path, &config, b"new")?;
    assert_eq!(read_package(&path)?, b"new");
    assert!(write_package(&dir.path().join("mouseinc-x.json"), &config, b"x").is_err());
    assert!(write_package(&dir.path().join("./CURRENT.json"), &config, b"x").is_err());
    assert_eq!(std::fs::read(&config)?, b"config");
    File::create(&path)?.set_len(SHARE_BYTES as u64 + 1)?;
    assert!(read_package(&path).is_err());
    Ok(())
}
