use super::*;
use crate::{
    config::{
        Action, Extension, GestureConfig, GesturePackInstall, Page, RadialConfig, RadialItem,
    },
    presentation::echo::{EchoConfig, EchoFont, EchoPosition, EchoStyle},
};
use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path as FilePath,
};
use windows::core::w;

mod share_merge;
pub(in crate::settings) use share_merge::ImportPlan;

type Switches = BTreeMap<ModuleId, bool>;
const SCENARIO: &str = "场景名称";
const SHARE_BYTES: usize = 4 * 1024 * 1024;

use crate::config::SCENARIO_PRESETS as PRESETS;

fn installed_switches(cfg: &Config) -> Switches {
    ModuleId::AVAILABLE
        .into_iter()
        .filter(|&id| id.supports_scenario() && cfg.installed(id))
        .map(|id| (id, cfg.modules[&id]))
        .collect()
}

fn scenario_switches_for<'a>(
    cfg: &'a Config,
    switches: &'a Switches,
    app: Option<&str>,
) -> impl Iterator<Item = (ModuleId, bool)> + 'a {
    let scoped = app.is_some();
    switches.iter().filter_map(move |(&id, &on)| {
        (cfg.installed(id)
            && if scoped {
                id.is_builtin()
            } else {
                id.supports_scenario()
            })
        .then_some((id, on))
    })
}

fn scenario_preview(cfg: &Config, name: &str, switches: &Switches, app: Option<&str>) -> String {
    let mut enabled = Vec::new();
    let mut disabled = Vec::new();
    let mut excluded = Vec::new();
    let mut changes = Vec::new();
    for (id, on) in scenario_switches_for(cfg, switches, app) {
        if let Some(process) = app {
            let policy = cfg.module_policy(id, process);
            if on && policy.excluded {
                excluded.push(id.label());
            }
            if policy.application_override == Some(on) {
                continue;
            }
        } else if cfg.modules[&id] == on {
            continue;
        }
        if on {
            enabled.push(id.label());
        } else {
            disabled.push(id.label());
        }
    }
    for (action, labels) in [("开启", enabled), ("关闭", disabled)] {
        if !labels.is_empty() {
            let force = if app.is_some() { "强制" } else { "" };
            changes.push(format!("{force}{action} {}", labels.join("、")));
        }
    }
    if app.is_none()
        && let Some(preset) = cfg.pet_library.scenarios.get(name)
        && cfg.pet_library.presets.get(preset) != Some(&cfg.pet)
    {
        changes.push(format!("切换桌宠预设「{preset}」"));
    }
    if app.is_none() && name == "录屏" && cfg.recording_privacy.is_none() {
        changes.push("开启录屏隐私保护".to_owned());
    }
    if changes.is_empty() {
        changes.push("无变化".to_owned());
    }
    if !excluded.is_empty() {
        changes.push(format!("仍被排除：{}", excluded.join("、")));
    }
    let scope = app.unwrap_or("全局默认");
    format!("{scope} · {}", changes.join("；"))
}

fn prepare_scenario(cfg: &Config, switches: &Switches, app: Option<&str>) -> Result<Config> {
    let mut next = cfg.clone();
    let available = scenario_switches_for(cfg, switches, app);
    if let Some(name) = app {
        let policy = next
            .app_profiles
            .get_mut(name)
            .context("请先在应用规则中选择程序")?;
        policy.modules.extend(available);
    } else {
        for (id, enabled) in available {
            next.set_enabled(id, enabled)?;
        }
    }
    config::validate(&next)?;
    Ok(next)
}

fn apply_scenario(cfg: &mut Config, switches: &Switches, app: Option<&str>) -> Result<()> {
    *cfg = prepare_scenario(cfg, switches, app)?;
    Ok(())
}

fn preset_switches(cfg: &Config, enabled: &[ModuleId]) -> Switches {
    ModuleId::builtins()
        .filter(|&id| cfg.installed(id))
        .map(|id| (id, enabled.contains(&id)))
        .collect()
}

fn save_scenario(cfg: &mut Config, name: &str, preset: Option<&str>) -> Result<()> {
    let name = name.trim();
    ensure!(!name.is_empty(), "请填写场景名称");
    ensure!(
        !name.chars().any(char::is_control),
        "场景名称不能包含控制字符"
    );
    ensure!(
        !PRESETS.iter().any(|(preset, _)| name == *preset),
        "请选择其他名称，{name} 是内置场景"
    );
    ensure!(
        !cfg.scenarios.contains_key(name),
        "已有同名场景，请改名或先删除原场景"
    );
    let switches = installed_switches(cfg);
    ensure!(!switches.is_empty(), "请先添加模块");
    if let Some(selected) = preset {
        ensure!(
            switches.get(&ModuleId::BongoCat) == Some(&true)
                && cfg.pet_library.presets.contains_key(selected),
            "请选择可用的桌宠预设"
        );
        cfg.pet_library
            .scenarios
            .insert(name.to_owned(), selected.to_owned());
    }
    cfg.scenarios.insert(name.to_owned(), switches);
    Ok(())
}

fn end_recording(cfg: &mut Config) {
    if let Some(privacy) = cfg.recording_privacy.take() {
        for (id, enabled) in privacy.restore {
            if cfg.installed(id) {
                cfg.modules.insert(id, enabled);
            }
        }
    }
}

fn apply_global_scenario(cfg: &mut Config, name: &str, switches: &Switches) -> Result<()> {
    let mut base = cfg.clone();
    if name == "录屏"
        || base
            .recording_privacy
            .as_ref()
            .is_some_and(|privacy| !privacy.restore.is_empty())
    {
        end_recording(&mut base);
    }
    let mut next = prepare_scenario(&base, switches, None)?;
    if name == "录屏" {
        let restore = scenario_switches_for(&base, switches, None)
            .filter(|(id, value)| base.modules[id] != *value)
            .map(|(id, _)| (id, base.modules[&id]))
            .collect();
        next.recording_privacy = Some(config::RecordingPrivacy { restore });
    }
    if let Some(preset) = cfg.pet_library.scenarios.get(name) {
        next.select_pet_preset(preset)?;
    }
    *cfg = next;
    Ok(())
}

fn scenario_switches(cfg: &Config, name: &str) -> Result<Switches> {
    if let Some((_, enabled)) = PRESETS.iter().find(|(preset, _)| *preset == name) {
        return Ok(preset_switches(cfg, enabled));
    }
    cfg.scenarios
        .get(name)
        .cloned()
        .with_context(|| format!("场景「{name}」不存在"))
}

impl Settings {
    // 命令面板与场景面板共享全局场景应用逻辑：更新模块开关、关联桌宠预设并校验配置。
    pub(crate) fn apply_named_scenario(cfg: &mut Config, name: &str) -> Result<()> {
        let switches = scenario_switches(cfg, name)?;
        apply_global_scenario(cfg, name, &switches)
    }

    pub(in crate::settings) fn scenario_command_preview(&self, name: &str) -> String {
        match scenario_switches(&self.draft, name) {
            Ok(switches) => scenario_preview(&self.draft, name, &switches, None),
            Err(error) => error.to_string(),
        }
    }

    pub(crate) fn run_scenario_command(&mut self, name: &str) -> Result<()> {
        Self::apply_named_scenario(&mut self.draft, name)?;
        self.clear_controls();
        self.pet_ui.reset();
        self.changed();
        self.toast(format!("已应用「{name}」场景"));
        Ok(())
    }

    pub(super) fn scenario_panel(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let (input, name) = self.new_name(SCENARIO, win, cx);
        let mut panel = card(cx).child(heading("切换场景"));
        let protected = self.draft.recording_privacy.is_some();
        let mut privacy = row()
            .flex_wrap()
            .gap_2()
            .child("录屏隐私保护")
            .child(div().flex_1());
        if protected && self.draft.installed(ModuleId::LiveEcho) {
            privacy = privacy.child(link_btn(
                cx,
                "recording-allowed",
                format!("允许的快捷键 · {}", self.draft.demo_shortcuts.len()),
                |s| {
                    s.go(search::PRESENTATION);
                    s.echo_advanced = true;
                    Ok(())
                },
            ));
        }
        let privacy = privacy.child(toggle(
            cx,
            "recording-privacy",
            "录屏隐私保护",
            protected,
            |s, on| {
                if on {
                    s.draft.recording_privacy = Some(config::RecordingPrivacy::default());
                } else {
                    end_recording(&mut s.draft);
                }
            },
        ));
        panel = panel.child(self.anchor_setting(search::Setting::RecordingPrivacy, privacy, cx));
        let target = if self.draft.app_profiles.contains_key(&self.app) {
            format!("所选程序 · {}", self.app)
        } else {
            "尚未选择程序".to_owned()
        };
        panel = panel.child(
            row()
                .child(note(target, cx).flex_1().min_w_0().truncate())
                .child(button(cx, "scenario-choose-app", "选择程序", |s| {
                    s.go(3);
                    Ok(())
                })),
        );
        for (name, enabled) in PRESETS {
            panel = panel.child(self.scenario_row(
                name,
                preset_switches(&self.draft, enabled),
                false,
                cx,
            ));
        }
        for (name, switches) in &self.draft.scenarios {
            panel = panel.child(self.scenario_row(name, switches.clone(), true, cx));
        }
        const SCENARIO_PET: &str = "场景桌宠预设";
        if self.draft.modules[&ModuleId::BongoCat] && !self.draft.pet_library.presets.is_empty() {
            let library = &self.draft.pet_library;
            if !self.controls.selects.contains_key(SCENARIO_PET) {
                self.controls.scenario_preset = library
                    .selected
                    .clone()
                    .filter(|name| library.presets.get(name) == Some(&self.draft.pet));
            }
            let presets = library.presets.keys().cloned().collect::<Vec<_>>();
            let index = presets
                .iter()
                .position(|name| Some(name) == self.controls.scenario_preset.as_ref())
                .map_or(0, |index| index + 1);
            let mut labels = vec!["仅保存开关".into()];
            labels.extend(presets.iter().map(|name| format!("预设 · {name}")));
            let select = self.select(SCENARIO_PET, labels, index, win, cx, move |state, index| {
                state.controls.scenario_preset =
                    index.checked_sub(1).map(|item| presets[item].clone());
            });
            panel = panel.child(
                settings_row(cx)
                    .child("桌宠预设")
                    .child(div().w(px(210.)).child(select)),
            );
        } else {
            self.controls.scenario_preset = None;
            self.controls.selects.remove(SCENARIO_PET);
        }
        panel.child(row().child(input).child(button(
            cx,
            "scenario-save",
            "保存当前场景",
            move |s| {
                save_scenario(&mut s.draft, &name, s.controls.scenario_preset.as_deref())?;
                s.controls.inputs.remove(SCENARIO);
                s.toast(format!("已添加场景「{name}」"));
                Ok(())
            },
        )))
    }

    fn scenario_row(
        &self,
        name: &str,
        switches: Switches,
        custom: bool,
        cx: &Context<Self>,
    ) -> Div {
        let labels: Vec<_> = switches
            .iter()
            .filter(|(_, enabled)| **enabled)
            .map(|(id, _)| id.label())
            .collect();
        let mut summary = if switches.is_empty() {
            "无可调整的模块".to_owned()
        } else if labels.is_empty() {
            "关闭场景内的全部模块".to_owned()
        } else {
            labels.join("、")
        };
        let preset = self.draft.pet_library.scenarios.get(name);
        if let Some(preset) = preset {
            summary.push_str(&format!(" · 桌宠预设「{preset}」"));
        }
        let active = (name != "录屏" || self.draft.recording_privacy.is_some())
            && preset.is_none_or(|name| {
                self.draft.pet_library.presets.get(name) == Some(&self.draft.pet)
            })
            && switches
                .iter()
                .all(|(id, on)| self.draft.modules.get(id) == Some(on));
        let title = name.to_owned();
        let expanded = self.controls.scenario_preview.as_deref() == Some(name);
        let has_target = self.draft.app_profiles.contains_key(&self.app)
            && switches
                .keys()
                .any(|id| id.is_builtin() && self.draft.installed(*id));
        let mut details = col().gap_1();
        let mut line = row().flex_wrap().child(
            div()
                .flex_1()
                .min_w(px(132.))
                .child(title.clone())
                .child(note(summary, cx)),
        );
        if !switches.is_empty() {
            if expanded {
                details = details.child(div().child(scenario_preview(
                    &self.draft,
                    name,
                    &switches,
                    None,
                )));
                if has_target {
                    details = details.child(div().child(scenario_preview(
                        &self.draft,
                        name,
                        &switches,
                        Some(&self.app),
                    )));
                }
            }
            let preview = title.clone();
            line = line.child(link_btn(
                cx,
                format!("scenario-preview-{custom}-{name}"),
                if expanded { "收起" } else { "预览" },
                move |settings| {
                    settings.controls.scenario_preview = (!expanded).then(|| preview.clone());
                    Ok(())
                },
            ));
            if has_target {
                let target = self.app.clone();
                let values = switches.clone();
                line = line.child(button(
                    cx,
                    format!("scenario-app-{custom}-{name}"),
                    "应用到所选程序",
                    move |s| {
                        apply_scenario(&mut s.draft, &values, Some(&target))?;
                        s.toast(format!("已更新 {target} 的应用规则"));
                        Ok(())
                    },
                ));
            }
            line = line.child(button(
                cx,
                format!("scenario-apply-{custom}-{name}"),
                if active {
                    "全局已应用"
                } else {
                    "全局应用"
                },
                move |s| {
                    apply_global_scenario(&mut s.draft, &title, &switches)?;
                    s.clear_controls();
                    s.pet_ui.reset();
                    s.toast(format!("已应用「{title}」场景"));
                    Ok(())
                },
            ));
        }
        if custom {
            let key = name.to_owned();
            line = line.child(button(
                cx,
                format!("scenario-delete-{name}"),
                "删除",
                move |s| {
                    s.draft.scenarios.remove(&key);
                    s.draft.pet_library.scenarios.remove(&key);
                    for policy in s.draft.app_profiles.values_mut() {
                        if policy.scenario.as_ref() == Some(&key) {
                            policy.scenario = None;
                        }
                    }
                    Ok(())
                },
            ));
        }
        col().gap_1().child(line).when(expanded, |panel| {
            panel.child(
                details
                    .p_3()
                    .text_size(px(13.))
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().sidebar),
            )
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeycapStyle {
    position: EchoPosition,
    style: EchoStyle,
    font: EchoFont,
    accent: String,
    hold_ms: u16,
    size: u16,
    opacity: u8,
    reduce_motion: bool,
}

impl From<&EchoConfig> for KeycapStyle {
    fn from(cfg: &EchoConfig) -> Self {
        Self {
            position: cfg.position,
            style: cfg.style,
            font: cfg.font,
            accent: cfg.accent.clone(),
            hold_ms: cfg.hold_ms,
            size: cfg.size,
            opacity: cfg.opacity,
            reduce_motion: cfg.reduce_motion,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", deny_unknown_fields)]
enum Shared {
    Gestures {
        gesture: Box<GestureConfig>,
        packs: Vec<GesturePackInstall>,
    },
    Radial(RadialConfig),
    Keycaps(KeycapStyle),
    Extensions(Vec<Extension>),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    mouseinc_share: u32,
    content: Shared,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Category {
    Gestures,
    Radial,
    Keycaps,
    Extensions,
}

impl Category {
    const ALL: [Self; 4] = [
        Self::Gestures,
        Self::Radial,
        Self::Keycaps,
        Self::Extensions,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Gestures => "手势与手势包",
            Self::Radial => "灵控圆盘",
            Self::Keycaps => "键帽样式",
            Self::Extensions => "动作扩展",
        }
    }

    fn module(self) -> Option<ModuleId> {
        match self {
            Self::Gestures => Some(ModuleId::MouseGesture),
            Self::Radial => Some(ModuleId::RadialMenu),
            Self::Keycaps => Some(ModuleId::LiveEcho),
            Self::Extensions => None,
        }
    }

    fn export(self, cfg: &Config) -> Result<Vec<u8>> {
        config::validate(cfg)?;
        let content = match self {
            Self::Gestures => Shared::Gestures {
                gesture: Box::new(cfg.gesture.clone()),
                packs: cfg.gesture_packs.clone(),
            },
            Self::Radial => Shared::Radial(cfg.radial.clone()),
            Self::Keycaps => Shared::Keycaps(KeycapStyle::from(&cfg.live_echo)),
            Self::Extensions => Shared::Extensions(cfg.extensions.clone()),
        };
        let data = serde_json::to_vec_pretty(&Package {
            mouseinc_share: 1,
            content,
        })?;
        ensure!(data.len() <= SHARE_BYTES, "分享文件超过 4 MiB");
        Ok(data)
    }

    fn import(self, cfg: &Config, data: &[u8]) -> Result<ImportPlan> {
        ensure!(data.len() <= SHARE_BYTES, "分享文件超过 4 MiB");
        let mut value: serde_json::Value =
            serde_json::from_slice(data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data))
                .context("无法读取 MouseInc-X 分享文件")?;
        config::upgrade_share(&mut value);
        let package: Package =
            serde_json::from_value(value).context("无法读取 MouseInc-X 分享文件")?;
        ensure!(package.mouseinc_share == 1, "该分享文件版本暂不支持");
        if let Some(module) = self.module() {
            cfg.require_installed(module)?;
        }
        let mut next = cfg.clone();
        match (self, package.content) {
            (Self::Gestures, Shared::Gestures { gesture, packs }) => {
                next.gesture = *gesture;
                next.gesture_packs = packs;
            }
            (Self::Radial, Shared::Radial(radial)) => next.radial = radial,
            (Self::Keycaps, Shared::Keycaps(style)) => {
                next.live_echo = EchoConfig {
                    position: style.position,
                    style: style.style,
                    font: style.font,
                    accent: style.accent,
                    hold_ms: style.hold_ms,
                    size: style.size,
                    opacity: style.opacity,
                    reduce_motion: style.reduce_motion,
                    ..next.live_echo
                };
            }
            (Self::Extensions, Shared::Extensions(extensions)) => next.extensions = extensions,
            _ => bail!("文件类别不符，请选择「{}」分享文件", self.name()),
        }
        ImportPlan::new(self, cfg, next)
    }

    fn protect_import(self, cfg: &Config, next: &mut Config) -> Result<usize> {
        let mut commands = 0;
        match self {
            Self::Gestures => {
                for rule in next
                    .gesture
                    .global_rules
                    .iter_mut()
                    .chain(
                        next.gesture
                            .app_groups
                            .iter_mut()
                            .flat_map(|g| &mut g.rules),
                    )
                    .chain(
                        next.gesture_packs
                            .iter_mut()
                            .flat_map(|p| &mut p.entries)
                            .flat_map(|entry| {
                                std::iter::once(&mut entry.installed).chain(entry.previous.as_mut())
                            }),
                    )
                {
                    let count = command_count(&rule.actions);
                    commands += count;
                    if count > 0 {
                        rule.valid = false;
                    }
                }
            }
            Self::Radial => {
                commands = suspend_external_actions(&mut next.radial.pages);
                for pages in next.radial.profiles.values_mut() {
                    commands += suspend_external_actions(pages);
                }
                // 应用绑定属于本机，保留分享文件缺少且仍有引用的页面。
                for profile in cfg
                    .app_profiles
                    .values()
                    .filter_map(|policy| policy.profile_id.as_ref())
                {
                    if let Some(local) = cfg.radial.profiles.get(profile) {
                        next.radial
                            .profiles
                            .entry(profile.clone())
                            .or_insert_with(|| local.clone());
                    }
                }
            }
            Self::Extensions => {
                for ext in &mut next.extensions {
                    let count = command_count(&ext.actions);
                    commands += count;
                    if count > 0 {
                        ext.enabled = false;
                    }
                }
            }
            Self::Keycaps => {}
        }
        config::validate(next).context("导入内容与当前配置不兼容")?;
        Ok(commands)
    }
}

pub(super) fn command_count(actions: &[Action]) -> usize {
    actions
        .iter()
        .map(|action| match action {
            Action::Sequence { steps } => command_count(steps),
            Action::RunCommand { .. }
            | Action::LaunchOrSwitch { .. }
            | Action::OpenUrl { .. }
            | Action::PostMessage { .. } => 1,
            _ => 0,
        })
        .sum()
}

fn suspend_external_actions(pages: &mut [Page]) -> usize {
    let mut commands = 0;
    for item in pages.iter_mut().flat_map(|page| &mut page.items) {
        match item {
            RadialItem::Action {
                action, disabled, ..
            } => {
                let count = command_count(std::slice::from_ref(action));
                *disabled |= count > 0;
                commands += count;
            }
            RadialItem::SubMenu { pages, .. } => commands += suspend_external_actions(pages),
            _ => {}
        }
    }
    commands
}

fn radial_commands(pages: &[Page]) -> usize {
    pages
        .iter()
        .flat_map(|p| &p.items)
        .map(|item| match item {
            RadialItem::Action { action, .. } => command_count(std::slice::from_ref(action)),
            RadialItem::SubMenu { pages, .. } => radial_commands(pages),
            _ => 0,
        })
        .sum()
}

fn choose_package(owner: isize, name: Option<&str>) -> Result<Option<PathBuf>> {
    dialogs::choose_file(owner, w!("MouseInc-X 功能包 (*.json)\0*.json\0\0"), name)
}

fn write_package(path: &FilePath, config_path: &FilePath, data: &[u8]) -> Result<()> {
    ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json")),
        "请将功能包保存为 JSON 文件"
    );
    ensure!(
        !path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("MouseInc-X.json")),
        "功能包不能覆盖 MouseInc-X 配置文件"
    );
    if path.try_exists()? {
        let destination = path.canonicalize()?;
        let current = config_path.canonicalize()?;
        ensure!(
            !destination
                .as_os_str()
                .eq_ignore_ascii_case(current.as_os_str()),
            "功能包不能覆盖当前配置文件"
        );
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("缺少导出目录")?)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn read_package(path: &FilePath) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    File::open(path)?
        .take(SHARE_BYTES as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= SHARE_BYTES, "分享文件超过 4 MiB");
    Ok(data)
}

impl Settings {
    pub(super) fn confirm_batch(
        &mut self,
        dialog: Dialog<'_, '_>,
        title: &str,
        next: Config,
        notice: &str,
        accept: impl FnOnce(&mut Settings, Config) -> Result<()> + 'static,
    ) -> Result<()> {
        let changes = config::diff::compute_diff(&self.draft, &next);
        ensure!(!changes.is_empty(), "配置没有变化");
        let mut summary = format!("{title}将影响 {} 项设置。\n", changes.len());
        for entry in changes.iter().take(6) {
            let line = format!("{}　{} → {}", entry.field, entry.before, entry.after);
            summary.push('\n');
            summary.extend(line.chars().filter(|ch| !ch.is_control()).take(68));
            if line.chars().count() > 68 {
                summary.push('…');
            }
        }
        if changes.len() > 6 {
            summary.push_str(&format!("\n另有 {} 项变更", changes.len() - 6));
        }
        if !notice.is_empty() {
            summary.push_str("\n\n");
            summary.push_str(notice);
        }
        self.show_dialog(
            dialog,
            move |owner| {
                dialogs::confirm(
                    owner,
                    "确认批量变更",
                    &format!("{summary}\n\n确认应用这些变更？"),
                )
            },
            move |settings, ()| accept(settings, next),
        )
    }

    fn export_package(&mut self, category: Category, dialog: Dialog<'_, '_>) -> Result<()> {
        self.validation()?;
        let data = category.export(&self.draft)?;
        let config_path = self.path.clone();
        self.show_dialog(
            dialog,
            move |owner| {
                let name = format!("MouseInc-X-{}.json", category.name());
                let Some(path) = choose_package(owner, Some(&name))? else {
                    return Ok(None);
                };
                write_package(&path, &config_path, &data)
                    .with_context(|| format!("无法写入 {}", path.display()))?;
                Ok(Some(()))
            },
            move |settings, ()| {
                settings.toast(format!("已导出「{}」", category.name()));
                Ok(())
            },
        )
    }

    fn import_package(&mut self, category: Category, dialog: Dialog<'_, '_>) -> Result<()> {
        ensure!(self.numbers.is_empty(), "请先修正草稿中的无效数值");
        let draft = self.draft.clone();
        self.show_dialog(
            dialog,
            move |owner| {
                let Some(path) = choose_package(owner, None)? else {
                    return Ok(None);
                };
                let data =
                    read_package(&path).with_context(|| format!("无法读取 {}", path.display()))?;
                Ok(Some(Box::new(category.import(&draft, &data)?)))
            },
            |settings, plan| {
                settings.import_plan = Some(plan);
                settings.page_scroll.set_offset(Point::default());
                Ok(())
            },
        )
    }

    pub(super) fn share_panel(&self, cx: &Context<Self>) -> Div {
        let mut panel = settings_group(cx).child(
            settings_row(cx)
                .child(heading("分享功能包").flex_1())
                .child(note("导出", cx).w(px(38.)).flex().justify_center())
                .child(note("导入", cx).w(px(38.)).flex().justify_center()),
        );
        for category in Category::ALL {
            if category
                .module()
                .is_some_and(|module| !self.draft.installed(module))
            {
                continue;
            }
            let icon = category
                .module()
                .map(module_icon)
                .unwrap_or_else(|| nav_svg(9));
            let mut line = settings_row(cx)
                .border_t_1()
                .child(
                    Icon::empty()
                        .data(icon)
                        .size(px(18.))
                        .text_color(cx.theme().muted_foreground),
                )
                .child(div().flex_1().child(category.name()));
            for (export, title, arrow) in [
                (true, "导出", icon!("M12 16V3M6 9l6-6 6 6M4 15v6h16v-6")),
                (false, "导入", icon!("M12 3v13M6 10l6 6 6-6M4 15v6h16v-6")),
            ] {
                let label = format!("{title}{}", category.name());
                line = line.child(
                    Button::new(SharedString::from(format!("share-{category:?}-{title}")))
                        .compact()
                        .ghost()
                        .w(px(38.))
                        .icon(Icon::empty().data(arrow))
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .on_click(dialog_click(cx, move |settings, dialog| {
                            if export {
                                settings.export_package(category, dialog)
                            } else {
                                settings.import_package(category, dialog)
                            }
                        })),
                );
            }
            panel = panel.child(line);
        }
        panel
    }
}

#[cfg(test)]
mod tests;

#[::core::prelude::v1::test]
fn share_import_disables_only_emptied_extensions() -> Result<()> {
    let retired = serde_json::json!({"type": "ToggleModule", "module": "Keycast"});
    let package = serde_json::json!({
        "mouseinc_share": 1,
        "content": {"kind": "Extensions", "data": [
            {"name": "旧开关", "enabled": true, "actions": [retired]},
            {"name": "混合", "enabled": true, "actions": [
                {"type": "Sequence", "steps": [retired, {"type": "PasteSnippet", "text": "Keycast"}]}
            ]}
        ]}
    });
    let next = Category::Extensions
        .import(&Config::default(), &serde_json::to_vec(&package)?)?
        .replacement;
    assert!(!next.extensions[0].enabled);
    assert!(next.extensions[0].actions.is_empty());
    assert!(next.extensions[1].enabled);
    assert_eq!(
        serde_json::to_value(&next.extensions[1].actions)?,
        serde_json::json!([{"type": "Sequence", "steps": [{"type": "PasteSnippet", "text": "Keycast"}]}])
    );
    Ok(())
}
