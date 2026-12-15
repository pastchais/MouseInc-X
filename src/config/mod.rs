pub mod backup;
#[cfg(any(feature = "settings-ui", test))]
pub mod diff;
#[cfg(any(feature = "settings-ui", test))]
pub mod legacy_import;
pub mod schema;
use crate::{actions::hotkey_parse::parse, modules::ModuleId};
use anyhow::{Context, Result, ensure};
pub use schema::*;
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

const NAME: &str = "MouseInc-X.json";
impl Config {
    pub fn installed(&self, id: ModuleId) -> bool {
        ModuleId::AVAILABLE.contains(&id) && !self.uninstalled.contains(&id)
    }
    pub fn require_installed(&self, id: ModuleId) -> Result<()> {
        ensure!(
            self.installed(id),
            "{}未安装，请先在模块管理中安装",
            id.label()
        );
        Ok(())
    }
    pub fn set_enabled(&mut self, id: ModuleId, enabled: bool) -> Result<()> {
        self.require_installed(id)?;
        self.modules.insert(id, enabled);
        Ok(())
    }
    pub fn set_installed(&mut self, id: ModuleId, installed: bool) -> Result<()> {
        ensure!(ModuleId::AVAILABLE.contains(&id), "{}尚不可用", id.label());
        if installed {
            self.uninstalled.remove(&id);
            return Ok(());
        }
        self.modules.insert(id, false);
        self.uninstalled.insert(id);
        // 删除正向例外，避免重装后恢复监听。用户的禁用策略与模块参数保留。
        for policy in self.app_profiles.values_mut() {
            if policy.modules.get(&id) == Some(&true) {
                policy.modules.remove(&id);
            }
        }
        Ok(())
    }
    pub fn needs_listener(&self, id: ModuleId) -> bool {
        self.installed(id)
            && (self.modules[&id]
                || self
                    .app_profiles
                    .values()
                    .any(|p| p.modules.get(&id) == Some(&true)))
    }
    pub fn enabled_for(&self, id: ModuleId, name: &str) -> bool {
        self.installed(id)
            && crate::modules::context::policy(self, name)
                .and_then(|p| p.modules.get(&id))
                .copied()
                .unwrap_or(self.modules[&id])
    }
}
pub fn resolve(path: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = path {
        check_path(&path)?;
        return Ok(std::path::absolute(path)?);
    }
    let portable = env::current_exe()?.with_file_name(NAME);
    let probe = portable.with_extension(format!("probe-{}", std::process::id()));
    if let Ok(file) = fs::File::create_new(&probe) {
        drop(file);
        fs::remove_file(probe)?;
        if !portable.exists() || !portable.metadata()?.permissions().readonly() {
            return Ok(portable);
        }
    }
    Ok(
        PathBuf::from(env::var_os("LOCALAPPDATA").context("缺少 LOCALAPPDATA")?)
            .join("MouseInc-X")
            .join(NAME),
    )
}

fn check_path(path: &Path) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("无效配置路径")?;
    ensure!(name.eq_ignore_ascii_case(NAME), "配置文件名必须为 {NAME}");
    if path.try_exists()? {
        ensure!(
            !path.symlink_metadata()?.is_symlink(),
            "请直接指定配置文件，禁止符号链接"
        );
    }
    Ok(())
}

pub fn load(path: &Path) -> Result<Config> {
    use crate::diagnostics::{Event, record};
    let result = load_config(path);
    record(if result.is_ok() {
        Event::ConfigLoaded
    } else {
        Event::ConfigReadFailed
    });
    result
}
fn load_config(path: &Path) -> Result<Config> {
    check_path(path)?;
    if !path.try_exists()? {
        save(
            path,
            &Config {
                setup_pending: true,
                ..Default::default()
            },
        )?;
    }
    read_validated(path)
}
fn read_validated(path: &Path) -> Result<Config> {
    let data = fs::read_to_string(path).with_context(|| path.display().to_string())?;
    let cfg = serde_json::from_str(data.trim_start_matches('\u{feff}'))?;
    validate(&cfg)?;
    Ok(cfg)
}

pub fn save(path: &Path, cfg: &Config) -> Result<()> {
    use crate::diagnostics::{Event, record};
    let result = save_config(path, cfg);
    record(if result.is_ok() {
        Event::ConfigSaved
    } else {
        Event::ConfigWriteFailed
    });
    result
}
fn save_config(path: &Path, cfg: &Config) -> Result<()> {
    check_path(path)?;
    validate(cfg)?;
    fs::create_dir_all(path.parent().context("无效配置目录")?)?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&tmp)?;
    let result = (|| -> Result<()> {
        serde_json::to_writer_pretty(&mut file, cfg)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        if path.try_exists()? {
            backup::snapshot(path)?;
        }
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub fn validate(cfg: &Config) -> Result<()> {
    ensure!(cfg.schema_version == 1, "schema_version 必须为 1");
    ensure!(
        cfg.extensions.len() <= MAX_EXTENSIONS,
        "最多可添加 {MAX_EXTENSIONS} 个扩展"
    );
    let mut names = std::collections::BTreeSet::new();
    for extension in &cfg.extensions {
        let name = extension.name.trim();
        ensure!(!name.is_empty(), "扩展名称不能为空");
        ensure!(
            !extension.name.chars().any(char::is_control),
            "扩展名称不能含换行或控制字符"
        );
        ensure!(names.insert(name.to_lowercase()), "扩展名称重复：{name}");
        ensure!(
            !extension.enabled || !extension.actions.is_empty(),
            "请先为扩展“{name}”添加动作"
        );
        for action in &extension.actions {
            validate_action(action).with_context(|| format!("扩展“{name}”的动作无效"))?;
        }
    }
    for id in ModuleId::AVAILABLE {
        ensure!(cfg.modules.contains_key(&id), "模块清单缺少{}", id.label());
    }
    for &id in &cfg.uninstalled {
        ensure!(ModuleId::AVAILABLE.contains(&id), "{}尚不可用", id.label());
        ensure!(
            !cfg.modules[&id]
                && !cfg
                    .app_profiles
                    .values()
                    .any(|p| p.modules.get(&id) == Some(&true)),
            "{}已卸载，不能启用",
            id.label()
        );
    }
    ensure!(
        (1.0..=12.0).contains(&cfg.gesture.trace_width),
        "手势线宽越界"
    );
    ensure!(
        (12.0..=48.0).contains(&cfg.gesture.font_size),
        "手势字号越界"
    );
    ensure!(
        (3..=100).contains(&cfg.gesture.start_distance),
        "手势起始距离越界"
    );
    ensure!(
        (100..=10000).contains(&cfg.gesture.timeout_ms),
        "手势超时越界"
    );
    ensure!((0..=100).contains(&cfg.gesture.sensitive), "手势灵敏度越界");
    for rule in cfg
        .gesture
        .global_rules
        .iter()
        .chain(cfg.gesture.app_groups.iter().flat_map(|g| g.rules.iter()))
    {
        ensure!(
            !rule.sign.trim().is_empty() && !rule.name.trim().is_empty(),
            "手势规则的标识或名称为空"
        );
        for action in &rule.actions {
            validate_action(action)?;
        }
    }
    for rule in &cfg.hotkeys.rules {
        ensure!(!rule.name.trim().is_empty(), "全局热键名称为空");
        parse(&rule.keys).with_context(|| rule.name.clone())?;
        for action in &rule.actions {
            validate_action(action)?;
        }
    }
    ensure!(
        (2..=48).contains(&cfg.wheel_edge.edge_width_dp),
        "边缘滚轮触发宽度必须在 2 到 48 dp 内"
    );
    for edge in [
        &cfg.wheel_edge.left,
        &cfg.wheel_edge.right,
        &cfg.wheel_edge.top,
        &cfg.wheel_edge.bottom,
    ] {
        ensure!(!edge.name.trim().is_empty(), "边缘滚轮名称为空");
        for action in edge
            .up_actions
            .iter()
            .chain(&edge.down_actions)
            .chain(&edge.press_actions)
        {
            validate_action(action)?;
        }
    }
    ensure!(
        (2..=48).contains(&cfg.hot_corner.corner_size_dp),
        "触发角尺寸必须在 2 到 48 dp 内"
    );
    ensure!(
        cfg.hot_corner.dwell_ms <= 2000 && cfg.hot_corner.cooldown_ms <= 10000,
        "触发角停留或冷却时间越界"
    );
    for corner in [
        &cfg.hot_corner.top_left,
        &cfg.hot_corner.top_right,
        &cfg.hot_corner.bottom_left,
        &cfg.hot_corner.bottom_right,
    ] {
        ensure!(!corner.name.trim().is_empty(), "触发角名称为空");
        for action in &corner.actions {
            validate_action(action)?;
        }
    }
    ensure!(
        (6..=100).contains(&cfg.clipboard.max_items)
            && (256..=262_144).contains(&cfg.clipboard.max_chars),
        "剪贴板历史上限越界"
    );
    let p = &cfg.pointer;
    ensure!(
        (1.5..=5.).contains(&p.max_scale)
            && (0.01..=1.).contains(&p.fast_move_ratio)
            && (2..=12).contains(&p.shake_min_reversals)
            && (0.02..=0.30).contains(&p.shake_amplitude_ratio),
        "指针倍率或阈值越界"
    );
    ensure!(
        [
            p.window_ms,
            p.shake_window_ms,
            p.grow_ms,
            p.hold_ms,
            p.shrink_ms
        ]
        .into_iter()
        .all(|v| (1..=60000).contains(&v)),
        "时间参数必须在 1 到 60000 ms 内"
    );
    parse(&cfg.radial.hotkey)?;
    validate_pages(&cfg.radial.pages)?;
    for pages in cfg.radial.profiles.values() {
        validate_pages(pages)?;
    }
    for policy in cfg.app_profiles.values() {
        if let Some(id) = &policy.profile_id {
            ensure!(cfg.radial.profiles.contains_key(id), "未知圆盘配置 {id}");
        }
    }
    Ok(())
}
fn validate_pages(pages: &[Page]) -> Result<()> {
    ensure!(!pages.is_empty(), "缺少圆盘页面");
    for page in pages {
        ensure!(
            !page.name.trim().is_empty() && page.items.len() == 6,
            "每页需要名称和 6 个扇区，检查 {}",
            page.name
        );
        for item in &page.items {
            ensure!(!item.label().trim().is_empty(), "扇区名称为空");
            match item {
                RadialItem::Action { action, .. } => {
                    validate_action(action).with_context(|| item.label().to_owned())?
                }
                RadialItem::SubMenu { pages, .. } => validate_pages(pages)?,
                _ => {}
            }
        }
    }
    Ok(())
}
fn validate_action(a: &Action) -> Result<()> {
    match a {
        Action::Delay { ms } => ensure!(
            *ms <= i32::MAX as u64,
            "等待时间必须在 0 到 2147483647 ms 内"
        ),
        Action::SendKeys { keys } => {
            parse(keys)?;
        }
        Action::Sequence { steps } => {
            ensure!(!steps.is_empty(), "空动作序列");
            for step in steps {
                validate_action(step)?;
            }
        }
        Action::LaunchOrSwitch { path, .. }
        | Action::RunCommand { command: path, .. }
        | Action::OpenUrl { url: path } => ensure!(
            !path.trim().is_empty() && !path.contains('\0'),
            "无效动作目标"
        ),
        _ => {}
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_defaults_and_validation() -> Result<()> {
        let mut cfg = Config::default();
        let old = serde_json::to_value(&cfg)?;
        assert!(old.get("extensions").is_none());
        assert!(serde_json::from_value::<Config>(old)?.extensions.is_empty());
        let extension: Extension = serde_json::from_str(r#"{"name":"Tools", "actions":[]}"#)?;
        assert!(!extension.enabled);
        cfg.extensions.push(extension.clone());
        validate(&cfg)?;
        cfg.extensions[0].enabled = true;
        assert!(validate(&cfg).is_err());
        cfg.extensions[0].actions.push(Action::SendKeys {
            keys: "Ctrl+C".into(),
        });
        validate(&cfg)?;
        let copy: Config = serde_json::from_slice(&serde_json::to_vec(&cfg)?)?;
        assert_eq!(copy.extensions, cfg.extensions);
        cfg.extensions.push(extension);
        for invalid in [" tools ", "  ", "x\0y", "x\ny"] {
            cfg.extensions[1].name = invalid.into();
            assert!(validate(&cfg).is_err());
        }
        cfg.extensions[1].name = "other".into();
        cfg.extensions[1]
            .actions
            .push(Action::Sequence { steps: vec![] });
        assert!(validate(&cfg).is_err());
        cfg.extensions = (0..MAX_EXTENSIONS)
            .map(|i| Extension {
                name: format!("item {i}"),
                enabled: false,
                actions: vec![],
            })
            .collect();
        validate(&cfg)?;
        cfg.extensions.push(copy.extensions[0].clone());
        assert!(validate(&cfg).is_err());
        Ok(())
    }

    #[test]
    fn uninstall_clears_positive_overrides_preserves_exclusions_and_parameters() -> Result<()> {
        let mut cfg = Config::default();
        cfg.pointer.max_scale = 3.75;
        for id in ModuleId::AVAILABLE {
            cfg.set_enabled(id, true)?;
            cfg.app_profiles
                .entry("on.exe".into())
                .or_default()
                .modules
                .insert(id, true);
            cfg.app_profiles
                .entry("off.exe".into())
                .or_default()
                .modules
                .insert(id, false);
            cfg.set_installed(id, false)?;
            assert!(!cfg.installed(id));
            assert!(!cfg.needs_listener(id));
            assert!(!cfg.enabled_for(id, "on.exe"));
            assert!(!cfg.app_profiles["on.exe"].modules.contains_key(&id));
            assert!(!cfg.app_profiles["off.exe"].modules[&id]);
            assert!(cfg.set_enabled(id, true).is_err());
        }
        validate(&cfg)?;
        let mut restored: Config = serde_json::from_slice(&serde_json::to_vec(&cfg)?)?;
        for id in ModuleId::AVAILABLE {
            assert!(!restored.installed(id));
            restored.set_installed(id, true)?;
            assert!(!restored.needs_listener(id));
            restored.set_enabled(id, true)?;
            assert!(restored.enabled_for(id, "on.exe"));
            assert!(!restored.enabled_for(id, "off.exe"));
        }
        assert_eq!(restored.pointer.max_scale, 3.75);
        validate(&restored)
    }

    #[test]
    fn conflicting_saved_states_cannot_activate_a_listener() -> Result<()> {
        let mut cfg = Config::default();
        assert!(cfg.set_enabled(ModuleId::Keycast, true).is_err());
        let id = ModuleId::MouseGesture;
        cfg.set_installed(id, false)?;
        cfg.modules.insert(id, true);
        assert!(validate(&cfg).is_err());
        assert!(!cfg.needs_listener(id));
        cfg.modules.insert(id, false);
        cfg.app_profiles
            .get_mut("msedge.exe")
            .unwrap()
            .modules
            .insert(id, true);
        assert!(validate(&cfg).is_err());
        assert!(!cfg.enabled_for(id, "msedge.exe"));
        assert!(!cfg.needs_listener(id));
        Ok(())
    }

    #[test]
    fn app_policy_overrides_global_and_releases_listener() {
        let mut cfg = Config::default();
        for id in [ModuleId::PointerLocator, ModuleId::RadialMenu] {
            cfg.modules.insert(id, false);
            cfg.app_profiles
                .get_mut("msedge.exe")
                .unwrap()
                .modules
                .insert(id, true);
            assert!(cfg.needs_listener(id));
            assert!(cfg.enabled_for(id, "MSEDGE.EXE"));
            assert!(!cfg.enabled_for(id, "other.exe"));
            cfg.app_profiles
                .get_mut("msedge.exe")
                .unwrap()
                .modules
                .insert(id, false);
            assert!(!cfg.needs_listener(id));
            cfg.modules.insert(id, true);
            assert!(!cfg.enabled_for(id, "msedge.exe"));
        }
    }
    #[test]
    fn default_roundtrip() {
        let c = Config::default();
        assert_eq!(c.radial.pages.len(), 2);
        assert!(!c.modules[&ModuleId::MouseGesture]);
        assert!(c.gesture.templates.len() >= 12);
        let bytes = serde_json::to_vec(&c).unwrap();
        let copy: Config = serde_json::from_slice(&bytes).unwrap();
        validate(&copy).unwrap();
        assert_eq!(serde_json::to_vec(&copy).unwrap(), bytes);
    }
    #[test]
    fn v03_config_without_gesture_remains_compatible() {
        let mut value = serde_json::to_value(Config::default()).unwrap();
        let obj = value.as_object_mut().unwrap();
        for key in [
            "gesture",
            "hotkeys",
            "wheel_edge",
            "hot_corner",
            "window_enhance",
            "clipboard",
            "theme",
            "agent",
        ] {
            obj.remove(key);
        }
        if let Some(ptr) = obj.get_mut("pointer").and_then(|v| v.as_object_mut()) {
            ptr.remove("shake_min_reversals");
            ptr.remove("shake_amplitude_ratio");
        }
        let loaded: Config = serde_json::from_value(value).unwrap();
        validate(&loaded).unwrap();
        assert!(!loaded.setup_pending);
        assert!(loaded.uninstalled.is_empty());
        assert!(!loaded.modules[&ModuleId::MouseGesture]);
        assert!(!loaded.modules[&ModuleId::Hotkeys]);
        assert!(!loaded.modules[&ModuleId::ClipboardTools]);
        assert_eq!(loaded.clipboard.max_items, 24);
        assert_eq!(loaded.theme, ThemeConfig::default());
        assert_eq!(loaded.agent, AgentConfig::default());
    }
    #[test]
    fn reject_bad_config() {
        let mut c = Config::default();
        c.radial.pages[0].items[0] = item(
            "bad",
            Action::Sequence {
                steps: vec![Action::SendKeys {
                    keys: "Ctrl++".into(),
                }],
            },
        );
        assert!(validate(&c).is_err());
        assert!(check_path(Path::new("MouseInc.json")).is_err());
    }
    #[test]
    fn creates_and_replaces() {
        let dir = env::temp_dir().join(format!("MouseInc-X-test-{}", std::process::id()));
        let path = dir.join(NAME);
        let mut c = load(&path).unwrap();
        assert!(c.setup_pending);
        assert!(load(&path).unwrap().setup_pending);
        c.setup_pending = false;
        c.pointer.max_scale = 3.;
        save(&path, &c).unwrap();
        assert!(!load(&path).unwrap().setup_pending);
        assert_eq!(load(&path).unwrap().pointer.max_scale, 3.);
        fs::remove_file(path).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
