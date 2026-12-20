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
    ffi::OsString,
    fs::File,
    io::{Read, Write},
    os::windows::ffi::OsStringExt,
    path::Path as FilePath,
};
use windows::{
    Win32::UI::{
        Controls::Dialogs::*,
        Input::KeyboardAndMouse::GetActiveWindow,
        WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW},
    },
    core::{HSTRING, PWSTR, w},
};

type Switches = BTreeMap<ModuleId, bool>;
const SCENARIO: &str = "场景名称";
const SHARE_BYTES: usize = 4 * 1024 * 1024;

const PRESETS: [(&str, &[ModuleId]); 3] = [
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

fn installed_switches(cfg: &Config) -> Switches {
    ModuleId::builtins()
        .filter(|&id| cfg.installed(id))
        .map(|id| (id, cfg.modules[&id]))
        .collect()
}

fn apply_scenario(cfg: &mut Config, switches: &Switches, app: Option<&str>) -> Result<()> {
    let mut next = cfg.clone();
    let available = switches
        .iter()
        .filter(|(id, _)| id.is_builtin() && cfg.installed(**id));
    if let Some(name) = app {
        let policy = next
            .app_profiles
            .get_mut(name)
            .context("请先在应用规则中选择程序")?;
        policy.modules.extend(available.map(|(&id, &on)| (id, on)));
    } else {
        for (&id, &enabled) in available {
            next.set_enabled(id, enabled)?;
        }
    }
    config::validate(&next)?;
    *cfg = next;
    Ok(())
}

fn preset_switches(cfg: &Config, enabled: &[ModuleId]) -> Switches {
    ModuleId::builtins()
        .filter(|&id| cfg.installed(id))
        .map(|id| (id, enabled.contains(&id)))
        .collect()
}

fn save_scenario(cfg: &mut Config, name: &str) -> Result<()> {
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
    ensure!(!switches.is_empty(), "请先添加内置模块");
    cfg.scenarios.insert(name.to_owned(), switches);
    Ok(())
}

impl Settings {
    pub(super) fn scenario_panel(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let (input, name) = self.new_name(SCENARIO, win, cx);
        let mut panel = card(cx).child(heading("切换场景"));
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
        panel.child(row().child(input).child(button(
            cx,
            "scenario-save",
            "保存当前开关为场景",
            move |s| {
                save_scenario(&mut s.draft, &name)?;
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
        let summary = if switches.is_empty() {
            "无可调整的模块".to_owned()
        } else if labels.is_empty() {
            "关闭场景内的全部模块".to_owned()
        } else {
            labels.join("、")
        };
        let active = switches
            .iter()
            .all(|(id, on)| self.draft.modules.get(id) == Some(on));
        let title = name.to_owned();
        let mut line = row().child(
            div()
                .flex_1()
                .min_w_0()
                .child(title.clone())
                .child(note(summary, cx)),
        );
        if !switches.is_empty() {
            if self.draft.app_profiles.contains_key(&self.app) {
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
                    apply_scenario(&mut s.draft, &switches, None)?;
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
                    Ok(())
                },
            ));
        }
        line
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

    fn import(self, cfg: &Config, data: &[u8]) -> Result<(Config, usize)> {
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
        let mut commands = 0;
        match (self, package.content) {
            (Self::Gestures, Shared::Gestures { gesture, packs }) => {
                next.gesture = *gesture;
                next.gesture_packs = packs;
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
            (Self::Radial, Shared::Radial(radial)) => {
                commands = radial_commands(&radial.pages)
                    + radial
                        .profiles
                        .values()
                        .map(|pages| radial_commands(pages))
                        .sum::<usize>();
                next.radial = radial;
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
            (Self::Extensions, Shared::Extensions(mut extensions)) => {
                for ext in &mut extensions {
                    let count = command_count(&ext.actions);
                    commands += count;
                    if count > 0 {
                        ext.enabled = false;
                    }
                }
                next.extensions = extensions;
            }
            _ => bail!("文件类别不符，请选择「{}」分享文件", self.name()),
        }
        config::validate(&next).context("导入内容与当前配置不兼容")?;
        Ok((next, commands))
    }
}

fn command_count(actions: &[Action]) -> usize {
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

fn choose_package(category: Category, save: bool) -> Result<Option<PathBuf>> {
    let mut path = vec![0u16; 32_768];
    if save {
        let name: Vec<_> = format!("MouseInc-X-{}.json", category.name())
            .encode_utf16()
            .collect();
        path[..name.len()].copy_from_slice(&name);
    }
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: unsafe { GetActiveWindow() },
        lpstrFilter: w!("MouseInc-X 功能包 (*.json)\0*.json\0\0"),
        lpstrDefExt: w!("json"),
        lpstrFile: PWSTR(path.as_mut_ptr()),
        nMaxFile: path.len() as u32,
        Flags: OFN_NOCHANGEDIR
            | OFN_DONTADDTORECENT
            | OFN_EXPLORER
            | OFN_PATHMUSTEXIST
            | if save {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            },
        ..Default::default()
    };
    let accepted = unsafe {
        if save {
            GetSaveFileNameW(&mut dialog)
        } else {
            GetOpenFileNameW(&mut dialog)
        }
    };
    if !accepted.as_bool() {
        let error = unsafe { CommDlgExtendedError() };
        ensure!(error.0 == 0, "打开文件选择框失败，错误码 {}", error.0);
        return Ok(None);
    }
    let end = path
        .iter()
        .position(|&unit| unit == 0)
        .context("文件路径过长")?;
    Ok(Some(PathBuf::from(OsString::from_wide(&path[..end]))))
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

fn confirm_commands(category: Category, commands: usize) -> Result<bool> {
    if commands == 0 {
        return Ok(true);
    }
    let notice = if category == Category::Radial {
        "选择相应扇区时将执行这些动作。"
    } else {
        "含这些动作的规则或扩展将默认停用，可在检查后手动启用。"
    };
    let message = HSTRING::from(format!(
        "「{}」包含 {commands} 项外部操作，可能启动程序、打开链接、执行命令或向窗口发送消息。\n\n{notice}\n\n仅导入可信来源的功能包。要替换当前配置中的这部分吗？",
        category.name()
    ));
    let answer = unsafe {
        MessageBoxW(
            Some(GetActiveWindow()),
            &message,
            w!("导入功能包"),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    };
    ensure!(answer.0 != 0, "显示导入确认框失败");
    Ok(answer == IDYES)
}

impl Settings {
    fn export_package(&mut self, category: Category) -> Result<()> {
        self.validation()?;
        let data = category.export(&self.draft)?;
        let Some(path) = choose_package(category, true)? else {
            return Ok(());
        };
        write_package(&path, &self.path, &data)
            .with_context(|| format!("无法写入 {}", path.display()))?;
        self.toast(format!("已导出「{}」", category.name()));
        Ok(())
    }

    fn import_package(&mut self, category: Category) -> Result<()> {
        ensure!(self.numbers.is_empty(), "请先修正草稿中的无效数值");
        let Some(path) = choose_package(category, false)? else {
            return Ok(());
        };
        let data = read_package(&path).with_context(|| format!("无法读取 {}", path.display()))?;
        let (next, commands) = category.import(&self.draft, &data)?;
        if !confirm_commands(category, commands)? {
            return Ok(());
        }
        let before = self.draft.clone();
        self.replace(next);
        self.commit_replaced(before, format!("已导入「{}」", category.name()));
        Ok(())
    }

    pub(super) fn share_panel(&self, cx: &Context<Self>) -> Div {
        let mut panel = card(cx).child(heading("分享功能包"));
        for category in Category::ALL {
            if category
                .module()
                .is_some_and(|module| !self.draft.installed(module))
            {
                continue;
            }
            panel = panel.child(
                row()
                    .child(div().flex_1().child(category.name()))
                    .child(button(
                        cx,
                        format!("export-{category:?}"),
                        "导出",
                        move |s| s.export_package(category),
                    ))
                    .child(button(
                        cx,
                        format!("import-{category:?}"),
                        "导入",
                        move |s| s.import_package(category),
                    )),
            );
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
    let (next, _) =
        Category::Extensions.import(&Config::default(), &serde_json::to_vec(&package)?)?;
    assert!(!next.extensions[0].enabled);
    assert!(next.extensions[0].actions.is_empty());
    assert!(next.extensions[1].enabled);
    assert_eq!(
        serde_json::to_value(&next.extensions[1].actions)?,
        serde_json::json!([{"type": "Sequence", "steps": [{"type": "PasteSnippet", "text": "Keycast"}]}])
    );
    Ok(())
}
