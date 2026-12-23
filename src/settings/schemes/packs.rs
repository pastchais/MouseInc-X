use super::{Pack, dedicated_group, groups};
use crate::config::{
    Action, Config, GesturePackEntry, GesturePackInstall, GestureRule, VolumeOp, WindowOp,
    common_gesture_rules,
};
use anyhow::{Context, Result};

impl Pack {
    pub const ALL: [Self; 6] = [
        Self::Common,
        Self::Browser,
        Self::Explorer,
        Self::Code,
        Self::Window,
        Self::Media,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Common => "日常操作",
            Self::Browser => "浏览器",
            Self::Explorer => "文件资源管理器",
            Self::Code => "VS Code",
            Self::Window => "窗口布局",
            Self::Media => "媒体控制",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Common => "常用网页与窗口基础操作",
            Self::Browser => "浏览器导航、刷新与标签页",
            Self::Explorer => "文件夹导航、刷新与新建目录",
            Self::Code => "VS Code 编辑位置与命令面板",
            Self::Window => "窗口分屏、居中与布局恢复",
            Self::Media => "音量、静音与媒体播放控制",
        }
    }

    pub(super) fn rules(self) -> Vec<GestureRule> {
        let rule = |sign: &str, name: &str, action| GestureRule {
            sign: sign.into(),
            name: name.into(),
            valid: true,
            actions: vec![action],
        };
        let keys =
            |sign, name, keys: &str| rule(sign, name, Action::SendKeys { keys: keys.into() });
        let window = |sign, name, op| rule(sign, name, Action::WindowOp { op });
        let volume = |sign, name, op| rule(sign, name, Action::SystemVolume { op });
        match self {
            Self::Common => common_gesture_rules(),
            Self::Browser => vec![
                keys("LEFT", "后退", "Alt+Left"),
                keys("RIGHT", "前进", "Alt+Right"),
                keys("UP", "回到页首", "Ctrl+Home"),
                keys("DOWN-UP", "刷新网页", "Ctrl+R"),
                keys("UP-DOWN", "新建标签页", "Ctrl+T"),
                keys("UP-RIGHT", "恢复刚关闭的标签页", "Ctrl+Shift+T"),
                keys("DOWN-RIGHT", "关闭标签", "Ctrl+W"),
                keys("DOWN", "回到页底", "Ctrl+End"),
                keys("WheelSwitchUp", "上一标签页", "Ctrl+PgUp"),
                keys("WheelSwitchDown", "下一标签页", "Ctrl+PgDn"),
            ],
            Self::Explorer => vec![
                keys("LEFT", "后退", "Alt+Left"),
                keys("RIGHT", "前进", "Alt+Right"),
                keys("UP", "打开上级目录", "Alt+Up"),
                keys("DOWN-UP", "刷新目录", "F5"),
                keys("UP-RIGHT", "新建文件夹", "Ctrl+Shift+N"),
            ],
            Self::Code => vec![
                keys("LEFT", "上一个编辑位置", "Alt+Left"),
                keys("RIGHT", "下一个编辑位置", "Alt+Right"),
                keys("UP", "跳到定义", "F12"),
                keys("DOWN-UP", "打开命令面板", "Ctrl+Shift+P"),
                keys("UP-RIGHT", "恢复刚关闭的编辑器", "Ctrl+Shift+T"),
            ],
            Self::Window => vec![
                window("\\ UP", "左半屏", WindowOp::LeftHalf),
                window("/ UP", "右半屏", WindowOp::RightHalf),
                window("/ DOWN", "居中", WindowOp::Center),
                window("\\ DOWN", "恢复上次布局", WindowOp::RestoreLayout),
            ],
            Self::Media => vec![
                volume("UP", "增大音量", VolumeOp::Up),
                volume("DOWN", "减小音量", VolumeOp::Down),
                keys("LEFT", "上一曲", "MediaPrevTrack"),
                keys("RIGHT", "下一曲", "MediaNextTrack"),
                keys("DOWN-UP", "播放/暂停", "MediaPlayPause"),
                volume("DOWN-LEFT", "静音切换", VolumeOp::ToggleMute),
            ],
        }
    }
}

pub fn installed(cfg: &Config, target: &str) -> Vec<(Pack, bool)> {
    cfg.gesture_packs
        .iter()
        .filter(|p| p.app.eq_ignore_ascii_case(target))
        .map(|p| (p.pack, p.enabled))
        .collect()
}

pub(super) fn record(
    cfg: &mut Config,
    target: &str,
    pack: Pack,
    mut incoming: GesturePackEntry,
    mut created_group: Option<String>,
) {
    // 对同一轨迹只保留一个包的所有权。换包时沿用最初备份，避免移除后复活已删除的包。
    for p in cfg
        .gesture_packs
        .iter_mut()
        .filter(|p| p.app.eq_ignore_ascii_case(target))
    {
        if let Some(index) = p
            .entries
            .iter()
            .position(|entry| entry.installed.sign == incoming.installed.sign)
        {
            let entry = p.entries.remove(index);
            if incoming.previous.as_ref() == Some(&entry.installed) {
                incoming.previous = entry.previous;
                incoming.created_template = incoming.created_template.or(entry.created_template);
            }
        }
        if created_group.is_none() {
            created_group.clone_from(&p.created_group);
        }
    }
    cfg.gesture_packs.retain(|p| {
        !p.entries.is_empty() || (p.app.eq_ignore_ascii_case(target) && p.pack == pack)
    });
    let installs = &mut cfg.gesture_packs;
    let index = installs
        .iter()
        .position(|p| p.app.eq_ignore_ascii_case(target) && p.pack == pack)
        .unwrap_or_else(|| {
            installs.push(GesturePackInstall {
                app: target.into(),
                pack,
                enabled: true,
                created_group,
                entries: Vec::new(),
            });
            installs.len() - 1
        });
    installs[index].entries.push(incoming);
}

pub fn manage(cfg: &mut Config, target: &str, pack: Pack, enabled: Option<bool>) -> Result<usize> {
    let index = cfg
        .gesture_packs
        .iter()
        .position(|p| p.app.eq_ignore_ascii_case(target) && p.pack == pack)
        .context("该应用未添加此手势包")?;
    let install = &mut cfg.gesture_packs[index];
    if enabled == Some(install.enabled) {
        return Ok(0);
    }
    let existing = groups(&cfg.gesture, target);
    let mut touched = 0;
    let mut group_index = None;
    let mut owned = Vec::new();
    for entry in &install.entries {
        let mut same_sign = existing
            .iter()
            .flat_map(|group| &group.rules)
            .filter(|r| r.sign == entry.installed.sign);
        if same_sign.next() == Some(&entry.installed) && same_sign.next().is_none() {
            owned.push(entry.installed.sign.clone());
        }
    }
    for entry in &mut install.entries {
        if !owned.contains(&entry.installed.sign) {
            continue;
        }
        let group = *group_index.get_or_insert_with(|| dedicated_group(&mut cfg.gesture, target));
        let rules = &mut cfg.gesture.app_groups[group].rules;
        let Some(position) = rules.iter().position(|rule| *rule == entry.installed) else {
            continue;
        };
        if let Some(enabled) = enabled {
            let valid = enabled && !entry.installed.actions.is_empty();
            rules[position].valid = valid;
            entry.installed.valid = valid;
        } else if let Some(previous) = &entry.previous {
            rules[position] = previous.clone();
        } else {
            rules.remove(position);
        }
        touched += 1;
    }
    if let Some(enabled) = enabled {
        install.enabled = enabled;
    } else {
        let removed = cfg.gesture_packs.remove(index);
        if let Some(index) = group_index {
            let group = &cfg.gesture.app_groups[index];
            if removed.created_group.as_ref() == Some(&group.name)
                && group.rules.is_empty()
                && !group.ignore_global
                && !cfg
                    .gesture
                    .triggers
                    .iter()
                    .any(|t| t.group.as_ref() == Some(&group.name))
            {
                cfg.gesture.app_groups.remove(index);
            }
        }
        for template in removed
            .entries
            .into_iter()
            .filter_map(|entry| entry.created_template)
        {
            if crate::gesture::edit::reference_count(&cfg.gesture, &template.sign) == 0 {
                cfg.gesture.templates.retain(|t| t != &template);
            }
        }
    }
    Ok(touched)
}
