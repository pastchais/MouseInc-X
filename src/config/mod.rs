pub mod backup;
#[cfg(any(feature = "settings-ui", test))]
pub mod diff;
#[cfg(any(feature = "settings-ui", test))]
pub mod legacy_import;
mod merge;
mod migrate;
mod pet_library;
pub use merge::merge_changes;
#[cfg(feature = "settings-ui")]
pub(crate) use merge::normalized_snapshot;
#[cfg(any(feature = "settings-ui", test))]
pub use merge::resolve_changes;
#[cfg(feature = "settings-ui")]
pub(crate) use migrate::upgrade_share;
pub use pet_library::PetLibrary;
pub mod schema;
pub mod storage;
use crate::{actions::hotkey_parse::parse, modules::ModuleId};
use anyhow::{Context, Result, ensure};
pub use schema::*;
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const NAME: &str = "MouseInc-X.json";
pub(crate) const RETIRED_HISTORY_MODULE: &str = "ActionHistory";
pub(crate) fn retired_module(id: &str) -> bool {
    matches!(id, RETIRED_HISTORY_MODULE | "Keycast" | "CommandPanel")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModulePolicySource {
    NotAdded,
    ExternalIntegration,
    UnknownProcess,
    ExclusionList,
    RecordingPrivacy,
    ApplicationRule,
    Scenario,
    GlobalDefault,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModulePolicy {
    pub installed: bool,
    pub builtin: bool,
    pub global_enabled: bool,
    pub application_override: Option<bool>,
    pub scenario_override: Option<bool>,
    pub excluded: bool,
    pub effective: bool,
    pub source: ModulePolicySource,
}

#[derive(Default)]
pub(crate) struct ListenerPolicy {
    global: bool,
    exceptions: HashSet<String>,
}

impl ListenerPolicy {
    pub fn allowed(&self, process: &str) -> bool {
        if self.exceptions.is_empty() {
            return self.global;
        }
        let lower;
        let key = if process.bytes().any(|byte| byte.is_ascii_uppercase()) {
            lower = process.to_ascii_lowercase();
            &lower
        } else {
            process
        };
        self.global != self.exceptions.contains(key)
    }
}

fn excluded_apps(cfg: &Config, id: ModuleId) -> &[String] {
    match id {
        ModuleId::PointerLocator => &cfg.pointer.excluded_apps,
        ModuleId::MouseGesture => &cfg.gesture.excluded_apps,
        ModuleId::Hotkeys => &cfg.hotkeys.excluded_apps,
        ModuleId::WheelEdge => &cfg.wheel_edge.excluded_apps,
        ModuleId::HotCorner => &cfg.hot_corner.excluded_apps,
        ModuleId::WindowEnhance => &cfg.window_enhance.excluded_apps,
        ModuleId::ClipboardTools => &cfg.clipboard.excluded_apps,
        ModuleId::LiveEcho if cfg.recording_privacy.is_some() => &cfg.clipboard.excluded_apps,
        ModuleId::RadialMenu
        | ModuleId::LiveEcho
        | ModuleId::BongoCat
        | ModuleId::SuperDrag
        | ModuleId::SelectionBar => &[],
    }
}

pub const SCENARIO_PRESETS: [(&str, &[ModuleId]); 3] = [
    (
        "工作",
        &[
            ModuleId::PointerLocator,
            ModuleId::RadialMenu,
            ModuleId::MouseGesture,
            ModuleId::Hotkeys,
            ModuleId::WindowEnhance,
        ],
    ),
    ("游戏", &[]),
    ("录屏", &[ModuleId::PointerLocator, ModuleId::LiveEcho]),
];

impl Config {
    #[cfg(feature = "settings-ui")]
    pub fn scenario_names(&self) -> Vec<String> {
        SCENARIO_PRESETS
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .chain(self.scenarios.keys().cloned())
            .collect()
    }

    fn scenario_switch(&self, policy: &AppPolicy, id: ModuleId) -> Option<bool> {
        let name = policy.scenario.as_deref()?;
        if let Some((_, enabled)) = SCENARIO_PRESETS.iter().find(|(preset, _)| *preset == name) {
            return Some(enabled.contains(&id));
        }
        self.scenarios.get(name)?.get(&id).copied()
    }

    #[cfg(feature = "settings-ui")]
    pub fn has_custom_colors(&self) -> bool {
        self.theme.accent_color.is_some() || self.pointer.halo_color.is_some()
    }

    pub fn installed(&self, id: ModuleId) -> bool {
        ModuleId::AVAILABLE.contains(&id) && !self.uninstalled.contains(&id)
    }
    pub fn require_installed(&self, id: ModuleId) -> Result<()> {
        ensure!(
            self.installed(id),
            "{}未添加，请先在「管理模块」中添加",
            id.label()
        );
        Ok(())
    }
    pub fn set_enabled(&mut self, id: ModuleId, enabled: bool) -> Result<()> {
        self.require_installed(id)?;
        if let Some(privacy) = &mut self.recording_privacy
            && self.modules[&id] != enabled
        {
            privacy.restore.remove(&id);
        }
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
        if let Some(privacy) = &mut self.recording_privacy {
            privacy.restore.remove(&id);
        }
        self.tray_pins.retain(|pin| pin.module() != id);
        if id == ModuleId::BongoCat {
            self.pet_library.scenarios.clear();
        }
        for scenario in self.scenarios.values_mut() {
            scenario.remove(&id);
        }
        for policy in self.app_profiles.values_mut() {
            if policy.modules.get(&id) == Some(&true) {
                policy.modules.remove(&id);
            }
        }
        Ok(())
    }
    fn hidden_during_recording(&self, id: ModuleId) -> bool {
        self.recording_privacy.is_some()
            && matches!(
                id,
                ModuleId::ClipboardTools | ModuleId::SuperDrag | ModuleId::SelectionBar
            )
    }

    pub(crate) fn listener_blocked_by_recording(&self, id: ModuleId) -> bool {
        self.hidden_during_recording(id)
            || (id == ModuleId::LiveEcho
                && self.recording_privacy.is_some()
                && (!self.live_echo.keyboard || self.demo_shortcuts.is_empty()))
    }

    pub(crate) fn configured(&self, id: ModuleId) -> bool {
        self.installed(id)
            && (self.modules[&id]
                || self.app_profiles.values().any(|policy| {
                    policy
                        .modules
                        .get(&id)
                        .copied()
                        .or_else(|| self.scenario_switch(policy, id))
                        == Some(true)
                }))
    }
    pub fn needs_listener(&self, id: ModuleId) -> bool {
        id.is_builtin() && !self.listener_blocked_by_recording(id) && self.configured(id)
    }
    pub fn enabled_for(&self, id: ModuleId, name: &str) -> bool {
        self.module_policy(id, name).effective
    }

    pub fn has_scoped_shortcuts(&self) -> bool {
        [ModuleId::Hotkeys, ModuleId::RadialMenu]
            .into_iter()
            .any(|id| {
                self.needs_listener(id)
                    && self.module_policy(id, "").source == ModulePolicySource::UnknownProcess
            })
    }

    pub fn module_policy(&self, id: ModuleId, name: &str) -> ModulePolicy {
        let builtin = id.is_builtin();
        let policy = crate::modules::context::policy(self, name).filter(|_| builtin);
        let unknown_process = name.is_empty()
            && builtin
            && (!excluded_apps(self, id).is_empty()
                || self.app_profiles.values().any(|policy| {
                    policy.modules.contains_key(&id) || self.scenario_switch(policy, id).is_some()
                }));
        let excluded = builtin
            && excluded_apps(self, id)
                .iter()
                .any(|app| app.eq_ignore_ascii_case(name));
        self.resolve_policy(id, policy, unknown_process, excluded)
    }

    fn resolve_policy(
        &self,
        id: ModuleId,
        policy: Option<&AppPolicy>,
        unknown_process: bool,
        excluded: bool,
    ) -> ModulePolicy {
        let installed = self.installed(id);
        let builtin = id.is_builtin();
        let global_enabled = self.modules[&id];
        let application_override = policy.and_then(|policy| policy.modules.get(&id).copied());
        let scenario = policy.and_then(|policy| self.scenario_switch(policy, id));
        let source = if !installed {
            ModulePolicySource::NotAdded
        } else if !builtin {
            ModulePolicySource::ExternalIntegration
        } else if self.hidden_during_recording(id) {
            ModulePolicySource::RecordingPrivacy
        } else if unknown_process {
            ModulePolicySource::UnknownProcess
        } else if excluded {
            ModulePolicySource::ExclusionList
        } else if application_override.is_some() {
            ModulePolicySource::ApplicationRule
        } else if scenario.is_some() {
            ModulePolicySource::Scenario
        } else {
            ModulePolicySource::GlobalDefault
        };
        let effective = installed
            && builtin
            && !self.hidden_during_recording(id)
            && !unknown_process
            && !excluded
            && application_override.or(scenario).unwrap_or(global_enabled);
        ModulePolicy {
            installed,
            builtin,
            global_enabled,
            application_override,
            scenario_override: scenario,
            excluded,
            effective,
            source,
        }
    }

    pub fn application_policies(&self, id: ModuleId) -> Vec<(String, bool)> {
        let excluded = excluded_apps(self, id);
        let exclusions: HashSet<_> = excluded
            .iter()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        let mut seen = HashSet::with_capacity(self.app_profiles.len() + excluded.len());
        let mut results = Vec::with_capacity(self.app_profiles.len() + excluded.len() + 1);
        if self.module_policy(id, "").source == ModulePolicySource::UnknownProcess {
            seen.insert(String::new());
            results.push((String::new(), false));
        }
        for (name, policy) in &self.app_profiles {
            let key = name.to_ascii_lowercase();
            let excluded = exclusions.contains(&key);
            if seen.insert(key) {
                let enabled = self
                    .resolve_policy(id, Some(policy), false, excluded)
                    .effective;
                results.push((name.clone(), enabled));
            }
        }
        for name in excluded {
            if seen.insert(name.to_ascii_lowercase()) {
                results.push((name.clone(), false));
            }
        }
        results
    }

    pub(crate) fn listener_policy(&self, id: ModuleId) -> ListenerPolicy {
        let global = self.modules[&id] && !self.hidden_during_recording(id);
        let exceptions = self
            .application_policies(id)
            .into_iter()
            .filter(|(_, enabled)| *enabled != global)
            .map(|(mut name, _)| {
                name.make_ascii_lowercase();
                name
            })
            .collect();
        ListenerPolicy { global, exceptions }
    }

    pub fn tray_pin_available(&self, pin: TrayPin) -> bool {
        self.installed(pin.module())
    }
}
pub fn resolve(path: Option<PathBuf>) -> Result<PathBuf> {
    storage::resolve_config_path(path)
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
        let _guard = write_lock(path)?;
        if path.try_exists()? {
            return read_validated(path);
        }
        write_config(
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
    let mut value: serde_json::Value = serde_json::from_str(data.trim_start_matches('\u{feff}'))?;
    migrate::upgrade(&mut value);
    let cfg: Config = serde_json::from_value(value)?;
    validate(&cfg)?;
    Ok(cfg)
}

#[cfg(test)]
pub fn save(path: &Path, cfg: &Config) -> Result<()> {
    let _guard = write_lock(path)?;
    write_config(path, cfg)
}

fn write_lock(path: &Path) -> Result<fs::File> {
    check_path(path)?;
    storage::reject_redirect(path)?;
    #[cfg(test)]
    if let Some(hook) = WRITE_LOCK_PRECHECK_HOOK.with(|hook| hook.borrow_mut().take()) {
        hook();
    }
    write_lock_unchecked(path)
}

#[cfg(test)]
thread_local! {
    static WRITE_LOCK_PRECHECK_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_write_lock_precheck_hook(hook: impl FnOnce() + 'static) {
    WRITE_LOCK_PRECHECK_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

pub(crate) fn write_lock_unchecked(path: &Path) -> Result<fs::File> {
    let lock = acquire_write_lock(path)?;
    storage::reject_redirect(path)?;
    Ok(lock)
}

#[cfg(any(feature = "settings-ui", test))]
pub(crate) fn write_lock_for_migration(path: &Path) -> Result<fs::File> {
    acquire_write_lock(path)
}

fn acquire_write_lock(path: &Path) -> Result<fs::File> {
    check_path(path)?;
    let directory = path.parent().context("无效配置目录")?.join(".backups");
    fs::create_dir_all(&directory)?;
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".settings.lock"))?;
    lock.lock()?;
    Ok(lock)
}

pub fn save_changes(path: &Path, base: &Config, edited: &Config) -> Result<Config> {
    let _guard = write_lock(path)?;
    let current = read_validated(path)?;
    let next = merge_changes(base, edited, &current)?;
    if next != current {
        write_config(path, &next)?;
    }
    Ok(next)
}

pub fn save_checked(path: &Path, expected: &Config, edited: &Config) -> Result<()> {
    let _guard = write_lock(path)?;
    ensure!(
        read_validated(path)? == *expected,
        "磁盘配置已更改，请重新加载后再保存"
    );
    write_config(path, edited)
}

fn write_config(path: &Path, cfg: &Config) -> Result<()> {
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
    cfg.live_echo.validate()?;
    cfg.pet_library.validate(cfg)?;
    if let Some(privacy) = &cfg.recording_privacy {
        ensure!(
            privacy
                .restore
                .keys()
                .all(|id| id.is_builtin() && cfg.installed(*id)),
            "录屏恢复配置含不可用模块"
        );
    }
    cfg.gesture.validate_triggers()?;
    cfg.window_enhance.snap.validate()?;
    ensure!(cfg.window_layouts.len() <= 32, "最多可保存 32 个窗口布局");
    let mut combinations = std::collections::BTreeSet::new();
    for (name, displays) in &cfg.layout_displays {
        ensure!(
            cfg.window_layouts.contains_key(name),
            "关联的布局「{name}」不存在"
        );
        ensure!(
            (1..=64).contains(&displays.len())
                && displays
                    .iter()
                    .all(
                        |(screen, device)| [screen, device].into_iter().all(|value| !value
                            .trim()
                            .is_empty()
                            && value.len() <= 1024
                            && !value.chars().any(char::is_control))
                    ),
            "布局「{name}」的显示器信息无效"
        );
        let ids = displays
            .values()
            .map(|id| id.to_ascii_lowercase())
            .collect::<std::collections::BTreeSet<_>>();
        ensure!(
            ids.len() == displays.len() && combinations.insert(ids),
            "布局「{name}」的显示器组合重复"
        );
    }
    for (name, slots) in &cfg.window_layouts {
        ensure!(
            !name.trim().is_empty()
                && name.trim() == name
                && name.chars().count() <= 64
                && !name.chars().any(char::is_control),
            "窗口布局名称无效"
        );
        ensure!(
            (1..=64).contains(&slots.len()),
            "布局「{name}」需包含 1 至 64 个窗口"
        );
        for slot in slots {
            ensure!(
                [&slot.program, &slot.class_name, &slot.monitor]
                    .into_iter()
                    .all(|value| !value.trim().is_empty() && !value.chars().any(char::is_control))
                    && slot
                        .work
                        .iter()
                        .chain(&slot.size)
                        .all(|size| (1..=1_000_000).contains(size))
                    && slot
                        .offset
                        .iter()
                        .all(|offset| (-1_000_000..=1_000_000).contains(offset)),
                "布局「{name}」的窗口信息无效"
            );
        }
    }
    validate_wheel(&cfg.wheel_edge)?;
    validate_corners(&cfg.hot_corner)?;
    for (name, options) in &cfg.displays {
        ensure!(
            !name.trim().is_empty() && !name.chars().any(char::is_control),
            "显示器名称无效"
        );
        if let Some(snap) = &options.snap {
            snap.validate()
                .with_context(|| format!("{name} 窗口吸附"))?;
        }
        if let Some(edge) = &options.wheel_edge {
            validate_wheel(edge).with_context(|| format!("{name} 边缘滚轮"))?;
        }
        if let Some(corners) = &options.hot_corner {
            validate_corners(corners).with_context(|| format!("{name} 触发角"))?;
        }
    }
    for (name, switches) in &cfg.scenarios {
        ensure!(
            !name.is_empty() && name.trim() == name && !name.chars().any(char::is_control),
            "场景名称为空或含无效字符"
        );
        ensure!(
            !SCENARIO_PRESETS.iter().any(|(preset, _)| *preset == name),
            "「{name}」是内置场景名"
        );
        ensure!(
            switches
                .keys()
                .all(|id| id.supports_scenario() && cfg.installed(*id)),
            "场景「{name}」含不可用模块"
        );
    }
    ensure!(
        matches!(cfg.wheel_edge.volume.step_percent, 1 | 2 | 5),
        "音量步长应为 1、2 或 5 个百分点"
    );
    ensure!(
        matches!(cfg.wheel_edge.volume.cold_start_ms, 0 | 80 | 160),
        "提示音前导时长应为 0、80 或 160 毫秒"
    );
    if let Some(sound_path) = &cfg.wheel_edge.volume.custom_sound_path {
        let text = sound_path.to_string_lossy();
        ensure!(
            !text.trim().is_empty() && !text.contains('\0'),
            "自定义提示音路径无效"
        );
    }
    for app in &cfg.fullscreen_pause.excluded_apps {
        ensure!(
            !app.trim().is_empty() && !app.chars().any(char::is_control),
            "全屏例外进程名无效"
        );
    }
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
    ensure!(
        cfg.tray_pins.len() <= MAX_TRAY_PINS,
        "托盘最多置顶 {MAX_TRAY_PINS} 个动作"
    );
    let mut pins = std::collections::BTreeSet::new();
    for &pin in &cfg.tray_pins {
        ensure!(
            cfg.installed(pin.module()),
            "请先添加{}",
            pin.module().label()
        );
        ensure!(pins.insert(pin), "托盘置顶动作重复");
    }
    ensure!(
        !cfg.app_profiles
            .values()
            .any(|p| p.modules.contains_key(&ModuleId::BongoCat)),
        "BongoCat 桌宠仅使用全局开关"
    );
    for &id in &cfg.uninstalled {
        ensure!(ModuleId::AVAILABLE.contains(&id), "{}尚不可用", id.label());
        ensure!(
            !cfg.modules[&id]
                && !cfg
                    .app_profiles
                    .values()
                    .any(|p| p.modules.get(&id) == Some(&true)),
            "{}已移除，不能启用",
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
        .chain(
            cfg.gesture_packs
                .iter()
                .flat_map(|p| p.entries.iter())
                .flat_map(|entry| std::iter::once(&entry.installed).chain(entry.previous.iter())),
        )
    {
        ensure!(
            !rule.sign.trim().is_empty() && !rule.name.trim().is_empty(),
            "手势规则的标识或名称为空"
        );
        for action in &rule.actions {
            validate_action(action)?;
        }
    }
    let mut side_keys = std::collections::BTreeSet::new();
    for rule in &cfg.hotkeys.rules {
        ensure!(!rule.name.trim().is_empty(), "全局热键名称为空");
        if let Some(side) = crate::hotkeys::SideShortcut::parse(&rule.keys) {
            if rule.valid && !rule.actions.is_empty() {
                ensure!(side_keys.insert(side), "{}已有绑定", side.label());
                ensure!(
                    !side.conflicts_with_gesture(cfg),
                    "{}与手势触发键冲突，请停用其中一个绑定",
                    side.label()
                );
            }
        } else {
            parse(&rule.keys).with_context(|| rule.name.clone())?;
        }
        for action in &rule.actions {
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
        if let Some(name) = &policy.scenario {
            ensure!(
                cfg.scenarios.contains_key(name)
                    || SCENARIO_PRESETS.iter().any(|(preset, _)| *preset == name),
                "未知自动场景 {name}"
            );
        }
        if let Some(id) = &policy.profile_id {
            ensure!(cfg.radial.profiles.contains_key(id), "未知圆盘配置 {id}");
        }
    }
    Ok(())
}
fn validate_wheel(wheel: &WheelEdgeConfig) -> Result<()> {
    ensure!(
        (2..=48).contains(&wheel.edge_width_dp),
        "边缘滚轮触发宽度必须在 2 到 48 dp 内"
    );
    for edge in [&wheel.left, &wheel.right, &wheel.top, &wheel.bottom] {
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
    Ok(())
}

fn validate_corners(corners: &HotCornerConfig) -> Result<()> {
    ensure!(
        (2..=48).contains(&corners.corner_size_dp),
        "触发角尺寸必须在 2 到 48 dp 内"
    );
    ensure!(
        corners.dwell_ms <= 2000 && corners.cooldown_ms <= 10000,
        "触发角停留或冷却时间越界"
    );
    for corner in [
        &corners.top_left,
        &corners.top_right,
        &corners.bottom_left,
        &corners.bottom_right,
    ] {
        ensure!(!corner.name.trim().is_empty(), "触发角名称为空");
        for action in &corner.actions {
            validate_action(action)?;
        }
    }
    Ok(())
}

fn validate_pages(pages: &[Page]) -> Result<()> {
    ensure!(!pages.is_empty(), "缺少圆盘页面");
    for page in pages {
        ensure!(
            !page.name.trim().is_empty() && matches!(page.sectors, 4 | 6 | 8),
            "每页需要名称和 4 / 6 / 8 个扇区，检查 {}",
            page.name
        );
        ensure!(
            page.items.len() == usize::from(page.sectors),
            "扇区数量与配置不符，检查 {}",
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
        Action::ToggleModule { module } => {
            ensure!(
                module.is_builtin(),
                "请在「管理模块」中启停{}",
                module.label()
            )
        }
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
        assert!(
            validate_action(&Action::Sequence {
                steps: vec![Action::ToggleModule {
                    module: ModuleId::BongoCat
                }],
            })
            .is_err()
        );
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
    fn automatic_scenes_follow_the_application_without_overwriting_global_switches() -> Result<()> {
        let mut cfg = Config::default();
        let original = cfg.modules.clone();
        let app = "editor.exe";
        let id = ModuleId::MouseGesture;
        cfg.app_profiles.entry(app.into()).or_default().scenario = Some("工作".into());
        assert!(cfg.needs_listener(id));
        assert!(cfg.enabled_for(id, "EDITOR.EXE"));
        assert!(!cfg.enabled_for(id, "other.exe"));
        assert_eq!(
            cfg.module_policy(id, app).source,
            ModulePolicySource::Scenario
        );
        cfg.app_profiles
            .get_mut(app)
            .unwrap()
            .modules
            .insert(id, false);
        assert!(!cfg.enabled_for(id, app));
        assert!(!cfg.needs_listener(id));
        cfg.app_profiles.get_mut(app).unwrap().modules.clear();
        cfg.scenarios.insert("编辑".into(), [(id, true)].into());
        cfg.app_profiles.get_mut(app).unwrap().scenario = Some("编辑".into());
        assert!(cfg.enabled_for(id, app));
        cfg.gesture.excluded_apps.push(app.into());
        assert!(!cfg.enabled_for(id, app));
        assert_eq!(cfg.modules, original);
        validate(&cfg)?;
        let restored: Config = serde_json::from_slice(&serde_json::to_vec(&cfg)?)?;
        assert!(restored == cfg);
        cfg.scenarios.clear();
        assert!(validate(&cfg).is_err());
        Ok(())
    }

    #[test]
    fn uninstall_clears_positive_overrides_preserves_exclusions_and_parameters() -> Result<()> {
        let mut cfg = Config::default();
        cfg.pointer.max_scale = 3.75;
        for id in ModuleId::builtins() {
            cfg.set_enabled(id, true)?;
            cfg.tray_pins.push(TrayPin::ToggleModule { module: id });
            cfg.scenarios.insert("办公".into(), [(id, true)].into());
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
            assert!(cfg.tray_pins.is_empty());
            assert!(cfg.scenarios["办公"].is_empty());
            assert!(!cfg.installed(id));
            assert!(!cfg.needs_listener(id));
            assert!(!cfg.enabled_for(id, "on.exe"));
            assert!(!cfg.app_profiles["on.exe"].modules.contains_key(&id));
            assert!(!cfg.app_profiles["off.exe"].modules[&id]);
            assert!(cfg.set_enabled(id, true).is_err());
        }
        validate(&cfg)?;
        let mut restored: Config = serde_json::from_slice(&serde_json::to_vec(&cfg)?)?;
        for id in ModuleId::builtins() {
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
    fn large_rules_policy_batch_matches_individual_resolution() {
        let mut cfg = Config::default();
        let id = ModuleId::MouseGesture;
        cfg.app_profiles.clear();
        cfg.gesture.excluded_apps = vec!["Case.exe".into(), "alone.exe".into(), "ALONE.EXE".into()];
        for index in 0..1000 {
            let entry = cfg
                .app_profiles
                .entry(format!("editor-{index:04}.exe"))
                .or_default();
            entry.scenario = Some("工作".into());
            if index % 3 == 0 {
                entry.modules.insert(id, false);
            }
        }
        for (name, on) in [
            ("Case.exe", true),
            ("case.EXE", false),
            ("Foo.exe", true),
            ("foo.EXE", false),
        ] {
            cfg.app_profiles
                .entry(name.into())
                .or_default()
                .modules
                .insert(id, on);
        }
        let start = std::time::Instant::now();
        let results = cfg.application_policies(id);
        eprintln!("policies: 1000 apps {:?}", start.elapsed());
        assert_eq!(results.len(), 1004);
        assert_eq!(results[0], (String::new(), false));
        assert_eq!(results[1], ("Case.exe".into(), false));
        assert_eq!(results[2], ("Foo.exe".into(), true));
        assert_eq!(results.last().unwrap(), &("alone.exe".into(), false));
        let policy = cfg.listener_policy(id);
        assert!(!policy.allowed(""));
        assert!(!policy.allowed("CASE.exe"));
        assert!(policy.allowed("FOO.Exe"));
        for (name, enabled) in results.iter().step_by(41) {
            assert_eq!(*enabled, policy.allowed(name), "{name}");
            assert_eq!(*enabled, cfg.enabled_for(id, name), "{name}");
        }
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
    fn module_policy_explains_application_exclusion_and_integration_precedence() -> Result<()> {
        let mut cfg = Config::default();
        let id = ModuleId::ClipboardTools;
        cfg.set_enabled(id, true)?;
        cfg.app_profiles
            .entry("Editor.EXE".into())
            .or_default()
            .modules
            .insert(id, false);

        let application = cfg.module_policy(id, "editor.exe");
        assert!(application.installed && application.builtin);
        assert!(application.global_enabled);
        assert_eq!(application.application_override, Some(false));
        assert!(!application.excluded && !application.effective);
        assert_eq!(application.source, ModulePolicySource::ApplicationRule);
        assert_eq!(cfg.enabled_for(id, "editor.exe"), application.effective);
        assert_eq!(
            cfg.application_policies(id)
                .into_iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("editor.exe")),
            Some(("Editor.EXE".into(), false))
        );

        cfg.app_profiles
            .get_mut("Editor.EXE")
            .unwrap()
            .modules
            .insert(id, true);
        let forced_on = cfg.module_policy(id, "editor.exe");
        assert!(forced_on.effective);
        assert_eq!(forced_on.source, ModulePolicySource::ApplicationRule);
        cfg.set_enabled(id, false)?;
        let unknown = cfg.module_policy(id, "");
        assert!(!unknown.effective);
        assert_eq!(unknown.source, ModulePolicySource::UnknownProcess);
        cfg.set_enabled(id, true)?;

        cfg.clipboard.excluded_apps.push("EDITOR.EXE".into());
        let excluded = cfg.module_policy(id, "editor.exe");
        assert!(excluded.excluded);
        assert!(!excluded.effective);
        assert_eq!(excluded.source, ModulePolicySource::ExclusionList);
        assert_eq!(cfg.enabled_for(id, "editor.exe"), excluded.effective);

        let unknown = cfg.module_policy(id, "");
        assert!(!unknown.effective);
        assert_eq!(unknown.source, ModulePolicySource::UnknownProcess);
        assert_eq!(
            cfg.application_policies(id)
                .into_iter()
                .find(|(name, _)| name.is_empty()),
            Some((String::new(), false))
        );

        cfg.set_installed(id, false)?;
        let removed = cfg.module_policy(id, "editor.exe");
        assert!(!removed.installed && !removed.effective);
        assert_eq!(removed.source, ModulePolicySource::NotAdded);

        cfg.set_installed(ModuleId::BongoCat, true)?;
        cfg.set_enabled(ModuleId::BongoCat, true)?;
        let integration = cfg.module_policy(ModuleId::BongoCat, "editor.exe");
        assert!(integration.installed && !integration.builtin);
        assert!(!integration.effective);
        assert_eq!(integration.source, ModulePolicySource::ExternalIntegration);
        Ok(())
    }

    #[test]
    fn unknown_process_keeps_global_behavior_only_without_app_constraints() -> Result<()> {
        let mut cfg = Config::default();
        cfg.app_profiles.clear();
        cfg.clipboard.excluded_apps.clear();
        let id = ModuleId::ClipboardTools;
        cfg.set_enabled(id, true)?;
        assert!(cfg.module_policy(id, "").effective);

        cfg.clipboard.excluded_apps.push("private.exe".into());
        let unknown = cfg.module_policy(id, "");
        assert!(!unknown.effective);
        assert_eq!(unknown.source, ModulePolicySource::UnknownProcess);
        Ok(())
    }

    #[test]
    fn v09_upgrades_with_independent_opt_in_and_no_demo_commands() -> Result<()> {
        let mut value = serde_json::to_value(Config::default())?;
        value.as_object_mut().unwrap().remove("demo_shortcuts");
        let modules = value["modules"].as_object_mut().unwrap();
        modules.remove("LiveEcho");
        modules.insert("Keycast".to_owned(), true.into());
        migrate::upgrade(&mut value);
        let mut upgraded: Config = serde_json::from_value(value.clone())?;
        validate(&upgraded)?;
        assert!(!upgraded.installed(ModuleId::BongoCat));
        assert!(!upgraded.needs_listener(ModuleId::LiveEcho));
        assert!(upgraded.demo_shortcuts.is_empty());
        upgraded.set_enabled(ModuleId::LiveEcho, true)?;
        assert!(upgraded.needs_listener(ModuleId::LiveEcho));
        value["demo_shortcuts"] = serde_json::json!(["任意文本"]);
        assert!(serde_json::from_value::<Config>(value).is_err());
        Ok(())
    }
    #[test]
    fn legacy_keycast_flag_cannot_enable_keyboard_activity() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(NAME);
        let mut value = serde_json::to_value(Config::default())?;
        value["modules"]["Keycast"] = true.into();
        value["app_profiles"]["msedge.exe"]["modules"]["Keycast"] = true.into();
        fs::write(&path, serde_json::to_vec(&value)?)?;
        let mut cfg = load(&path)?;
        assert!(!cfg.needs_listener(ModuleId::LiveEcho));
        assert!(!cfg.installed(ModuleId::BongoCat));
        save(&path, &cfg)?;
        assert!(!fs::read_to_string(&path)?.contains("Keycast"));
        assert!(load(&path)? == Config::default());
        cfg.wheel_edge.volume.step_percent = 0;
        assert!(validate(&cfg).is_err());
        Ok(())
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
    fn v03_config_without_gesture_remains_compatible() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(NAME);
        let mut value = serde_json::to_value(Config::default())?;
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
            "uninstalled",
        ] {
            obj.remove(key);
        }
        obj.get_mut("modules")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("BongoCat");
        if let Some(ptr) = obj.get_mut("pointer").and_then(|v| v.as_object_mut()) {
            ptr.remove("shake_min_reversals");
            ptr.remove("shake_amplitude_ratio");
        }
        fs::write(&path, serde_json::to_vec(&value)?)?;
        let loaded = load(&path)?;
        assert!(!loaded.setup_pending);
        assert_eq!(loaded.uninstalled, [ModuleId::BongoCat].into());
        assert!(!loaded.modules[&ModuleId::MouseGesture]);
        assert!(!loaded.modules[&ModuleId::Hotkeys]);
        assert!(!loaded.modules[&ModuleId::ClipboardTools]);
        assert_eq!(loaded.clipboard.max_items, 24);
        assert_eq!(loaded.theme, ThemeConfig::default());
        assert_eq!(loaded.agent, AgentConfig::default());
        Ok(())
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
        let dir = std::env::temp_dir().join(format!("MouseInc-X-test-{}", std::process::id()));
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
