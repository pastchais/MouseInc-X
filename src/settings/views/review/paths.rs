use super::*;
use crate::config::{HotCornerConfig, Page, RadialItem, WheelEdgeConfig};
use std::{io::ErrorKind, os::windows::fs::MetadataExt, path::Path};
use windows::{
    Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW},
    core::{HSTRING, w},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Present,
    Missing,
    Uncertain(&'static str),
}

fn classify(path: &str) -> State {
    const DRIVE_FIXED: u32 = 3;
    if path.starts_with(r"\\") || path.starts_with("//") {
        return State::Uncertain("网络或设备路径");
    }
    if path.contains(['%', '$', '*', '?', '"', '\0']) {
        return State::Uncertain("动态路径");
    }
    let bytes = path.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
        || path[3..].contains(':')
        || path[3..]
            .split(['\\', '/'])
            .any(|part| matches!(part, "." | ".."))
    {
        return State::Uncertain("非静态绝对路径");
    }
    let root = format!("{}:\\", bytes[0] as char);
    if unsafe { GetDriveTypeW(&HSTRING::from(&root)) } != DRIVE_FIXED {
        return State::Uncertain("非固定磁盘或已离线");
    }
    let target = Path::new(path);
    let mut current = PathBuf::new();
    for component in target.components() {
        current.push(component);
        if !matches!(component, std::path::Component::Normal(_)) {
            continue;
        }
        match std::fs::symlink_metadata(&current) {
            Ok(info) if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 => {
                return State::Uncertain("重定向路径");
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return if Path::new(&root).is_dir() {
                    State::Missing
                } else {
                    State::Uncertain("磁盘已离线")
                };
            }
            Err(_) => return State::Uncertain("无法访问"),
        }
    }
    State::Present
}

fn key(path: &str) -> String {
    path.replace('/', "\\").to_lowercase()
}

type Visit<'scope> = dyn FnMut(&mut String, &str) + 'scope;

fn visit_action(action: &mut Action, at: &str, visit: &mut Visit<'_>) {
    match action {
        Action::LaunchOrSwitch { path, .. } => visit(path, at),
        Action::Sequence { steps } => visit_actions(steps, at, visit),
        _ => {}
    }
}

fn visit_actions(actions: &mut [Action], at: &str, visit: &mut Visit<'_>) {
    for (index, action) in actions.iter_mut().enumerate() {
        visit_action(action, &format!("{at} · 第 {} 步", index + 1), visit);
    }
}

fn visit_pages(pages: &mut [Page], at: &str, visit: &mut Visit<'_>) {
    for page in pages {
        for (index, item) in page.items.iter_mut().enumerate() {
            let at = format!("{at} › {} › {}. {}", page.name, index + 1, item.label());
            match item {
                RadialItem::Action { action, .. } => visit_action(action, &at, visit),
                RadialItem::SubMenu { pages, .. } => visit_pages(pages, &at, visit),
                _ => {}
            }
        }
    }
}

fn visit_edges(edges: &mut WheelEdgeConfig, display: &str, visit: &mut Visit<'_>) {
    for edge in [
        &mut edges.left,
        &mut edges.right,
        &mut edges.top,
        &mut edges.bottom,
    ] {
        for (label, steps) in [
            ("上滚", &mut edge.up_actions),
            ("下滚", &mut edge.down_actions),
            ("中键", &mut edge.press_actions),
        ] {
            visit_actions(
                steps,
                &format!("边缘滚轮 · {display} · {} · {label}", edge.name),
                visit,
            );
        }
    }
}

fn visit_corners(corners: &mut HotCornerConfig, display: &str, visit: &mut Visit<'_>) {
    for corner in [
        &mut corners.top_left,
        &mut corners.top_right,
        &mut corners.bottom_left,
        &mut corners.bottom_right,
    ] {
        visit_actions(
            &mut corner.actions,
            &format!("触发角 · {display} · {}", corner.name),
            visit,
        );
    }
}

fn visit_targets(cfg: &mut Config, visit: &mut Visit<'_>) {
    visit_pages(&mut cfg.radial.pages, "默认圆盘", visit);
    for (name, pages) in &mut cfg.radial.profiles {
        visit_pages(pages, &format!("圆盘 · {name}"), visit);
    }
    for rule in &mut cfg.gesture.global_rules {
        visit_actions(
            &mut rule.actions,
            &format!("全局手势 · {}", rule.name),
            visit,
        );
    }
    for group in &mut cfg.gesture.app_groups {
        for rule in &mut group.rules {
            visit_actions(
                &mut rule.actions,
                &format!("手势 · {} · {}", group.name, rule.name),
                visit,
            );
        }
    }
    for pack in &mut cfg.gesture_packs {
        for entry in &mut pack.entries {
            let at = format!("手势包 · {} · {}", pack.app, entry.installed.name);
            visit_actions(&mut entry.installed.actions, &at, visit);
            if let Some(previous) = &mut entry.previous {
                visit_actions(&mut previous.actions, &format!("{at} · 还原项"), visit);
            }
        }
    }
    for rule in &mut cfg.hotkeys.rules {
        visit_actions(
            &mut rule.actions,
            &format!("热键 · {} · {}", rule.name, rule.keys),
            visit,
        );
    }
    for extension in &mut cfg.extensions {
        visit_actions(
            &mut extension.actions,
            &format!("扩展 · {}", extension.name),
            visit,
        );
    }
    visit_edges(&mut cfg.wheel_edge, "默认", visit);
    visit_corners(&mut cfg.hot_corner, "默认", visit);
    for (name, options) in &mut cfg.displays {
        if let Some(edges) = options.wheel_edge.as_mut() {
            visit_edges(edges, name, visit);
        }
        if let Some(corners) = options.hot_corner.as_mut() {
            visit_corners(corners, name, visit);
        }
    }
}

struct Target {
    path: String,
    locations: Vec<String>,
    state: State,
}

impl Target {
    fn relocate(&self, cfg: &Config, path: &str) -> Result<Config> {
        ensure!(
            self.state == State::Missing && classify(&self.path) == State::Missing,
            "原路径状态已变化，请重新检查"
        );
        ensure!(
            classify(path) == State::Present && Path::new(path).is_file(),
            "请选择可访问的本地文件"
        );
        let old = key(&self.path);
        let mut next = cfg.clone();
        let mut locations = Vec::new();
        visit_targets(&mut next, &mut |current, location| {
            if key(current) == old {
                locations.push(location.to_owned());
                *current = path.to_owned();
            }
        });
        ensure!(
            !locations.is_empty() && locations == self.locations,
            "引用已变化，请重新检查"
        );
        config::validate(&next)?;
        Ok(next)
    }
}

#[derive(Default)]
pub(in crate::settings) struct PathReport {
    total: usize,
    missing: usize,
    targets: Vec<Target>,
    page: usize,
    expanded: Option<usize>,
    replacement: Option<String>,
}

impl PathReport {
    fn scan(mut cfg: Config) -> Self {
        let mut targets = BTreeMap::new();
        visit_targets(&mut cfg, &mut |path, at| {
            if !path.contains(['\\', '/', ':', '%', '$', '?', '*', '"'])
                && path.to_ascii_lowercase().ends_with(".exe")
            {
                return;
            }
            let entry = targets.entry(key(path)).or_insert_with(|| Target {
                path: path.clone(),
                locations: Vec::new(),
                state: classify(path),
            });
            if entry.state != State::Present {
                entry.locations.push(at.to_owned());
            }
        });
        let total = targets.len();
        let mut targets: Vec<_> = targets
            .into_values()
            .filter(|entry| entry.state != State::Present)
            .collect();
        targets.sort_by_key(|target| target.state != State::Missing);
        let missing = targets
            .iter()
            .filter(|entry| entry.state == State::Missing)
            .count();
        Self {
            total,
            missing,
            targets,
            ..Default::default()
        }
    }
}

impl Settings {
    fn choose_relocation(&mut self, index: usize, dialog: Dialog<'_, '_>) -> Result<()> {
        self.show_dialog(
            dialog,
            |owner| {
                let Some(path) = dialogs::choose_file(
                    owner,
                    w!("程序与快捷方式\0*.exe;*.lnk;*.com;*.bat;*.cmd\0所有文件\0*.*\0\0"),
                    None,
                )?
                else {
                    return Ok(None);
                };
                let path = path
                    .into_os_string()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("路径包含不支持的字符"))?;
                ensure!(
                    classify(&path) == State::Present && Path::new(&path).is_file(),
                    "请选择可访问的本地文件"
                );
                Ok(Some(path))
            },
            move |settings, path| {
                let report = settings
                    .path_report
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("请重新检查路径"))?;
                report.expanded = Some(index);
                report.replacement = Some(path);
                Ok(())
            },
        )
    }

    fn apply_relocation(&mut self, index: usize) -> Result<()> {
        let Some(report) = &self.path_report else {
            bail!("请重新检查路径")
        };
        let Some(target) = report.targets.get(index) else {
            bail!("引用已变化，请重新检查")
        };
        let Some(path) = report.replacement.as_deref() else {
            bail!("请先选择新路径")
        };
        ensure!(report.expanded == Some(index), "请重新预览引用");
        let next = target.relocate(&self.draft, path)?;
        let count = target.locations.len();
        if self.reviewing {
            self.draft = next;
            self.changed();
        } else {
            self.replace_batch(next, format!("已重定位 {count} 处引用"));
        }
        Ok(())
    }

    pub(super) fn path_controls(&self, cx: &Context<Self>) -> Div {
        let mut body = col().gap_2();
        let scanning = self.path_scan.is_some();
        let mut head = row()
            .flex_wrap()
            .child(heading("配置体检"))
            .child(div().flex_1());
        if let Some(report) = &self.path_report {
            let uncertain = report.targets.len() - report.missing;
            head = head
                .child(format!(
                    "已检查 {} · 失效 {} · 待确认 {uncertain}",
                    report.total, report.missing
                ))
                .child(link_btn(cx, "close-path-check", "收起", |settings| {
                    settings.path_report = None;
                    Ok(())
                }));
        }
        body = body.child(
            head.child(
                Button::new("check-paths")
                    .compact()
                    .label(if scanning {
                        "取消检查"
                    } else {
                        "检查路径"
                    })
                    .on_click(cx.listener(|settings, _, _, cx| {
                        if settings.busy {
                            return;
                        }
                        if settings.path_scan.take().is_none() {
                            settings.path_report = None;
                            let draft = settings.draft.clone();
                            settings.path_scan = Some(cx.spawn(async move |this, cx| {
                                let report = cx
                                    .background_spawn(async move { PathReport::scan(draft) })
                                    .await;
                                let _ = this.update(cx, |settings, cx| {
                                    settings.path_report = Some(report);
                                    settings.path_scan = None;
                                    cx.notify();
                                });
                            }));
                        }
                        cx.notify();
                    })),
            ),
        );
        let Some(report) = &self.path_report else {
            return body;
        };
        const PAGE: usize = 6;
        for (index, target) in report
            .targets
            .iter()
            .enumerate()
            .skip(report.page * PAGE)
            .take(PAGE)
        {
            let expanded = report.expanded == Some(index);
            let count = target.locations.len();
            let label = match target.state {
                State::Missing => "失效".to_owned(),
                State::Uncertain(reason) => format!("待确认 · {reason}"),
                State::Present => continue,
            };
            let mut line = row()
                .flex_wrap()
                .child(label)
                .child(div().flex_1())
                .child(link_btn(
                    cx,
                    format!("path-preview-{index}"),
                    if expanded {
                        "收起引用".into()
                    } else {
                        format!("查看 {count} 处引用")
                    },
                    move |settings| {
                        if let Some(report) = &mut settings.path_report {
                            report.expanded = (!expanded).then_some(index);
                            report.replacement = None;
                        }
                        Ok(())
                    },
                ));
            if target.state == State::Missing {
                line = line.child(dialog_button(
                    cx,
                    format!("locate-{index}"),
                    "重新定位",
                    move |settings, dialog| settings.choose_relocation(index, dialog),
                ));
            }
            let mut detail = col()
                .gap_1()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(line)
                .child(target.path.clone());
            if expanded {
                let mut locations = div()
                    .id(("path-references", index))
                    .max_h(px(180.))
                    .overflow_y_scroll();
                for name in &target.locations {
                    locations = locations.child(div().child(name.clone()));
                }
                detail = detail.child(locations);
                if let Some(path) = &report.replacement {
                    detail = detail.child(format!("新路径 · {path}")).child(
                        row().justify_end().child(
                            button(
                                cx,
                                format!("relocate-{index}"),
                                format!("确认替换 {count} 处"),
                                move |settings| settings.apply_relocation(index),
                            )
                            .primary(),
                        ),
                    );
                }
            }
            body = body.child(detail);
        }
        let pages = report.targets.len().div_ceil(PAGE);
        if pages > 1 {
            let mut navigation = row().justify_center();
            for (target, label) in [
                (report.page.saturating_sub(1), "上一页"),
                ((report.page + 1).min(pages - 1), "下一页"),
            ] {
                if target != report.page {
                    navigation = navigation.child(button(
                        cx,
                        format!("paths-{label}"),
                        label,
                        move |settings| {
                            if let Some(report) = &mut settings.path_report {
                                report.page = target;
                                report.expanded = None;
                                report.replacement = None;
                            }
                            Ok(())
                        },
                    ));
                }
            }
            body = body.child(navigation.child(format!("{} / {pages}", report.page + 1)));
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(path: &str) -> Action {
        Action::LaunchOrSwitch {
            path: path.into(),
            args: "--document".into(),
            working_dir: "D:\\work".into(),
            admin: false,
            switch_if_running: true,
            toggle_minimize: false,
            process_name: Some("example.exe".into()),
        }
    }

    #[::core::prelude::v1::test]
    fn dynamic_and_network_targets_are_never_declared_missing() {
        for path in [
            r"\\host\share\tool.exe",
            r"\\?\C:\tools\tool.exe",
            "https://example.org/program",
            r"C:\%PROJECT%\tool.exe",
            r"%ProgramFiles%\tool.exe",
            r"C:tool.exe",
            r"Z:\..\tool.exe",
            r"C:\tools\*.exe",
            "tool.exe",
        ] {
            assert!(matches!(classify(path), State::Uncertain(_)), "{path}");
        }
    }

    #[::core::prelude::v1::test]
    fn bare_program_names_are_not_reported_as_broken_paths() {
        let mut cfg = Config::default();
        visit_targets(&mut cfg, &mut |path, _| *path = "explorer.exe".into());
        cfg.extensions.push(crate::config::Extension {
            name: "目标".into(),
            enabled: false,
            actions: vec![launch("calc.EXE"), launch(r"%TEMP%\tool.exe")],
        });
        let report = PathReport::scan(cfg);
        assert_eq!(report.total, 1);
        assert_eq!(report.missing, 0);
        assert_eq!(report.targets[0].path, r"%TEMP%\tool.exe");
    }

    #[::core::prelude::v1::test]
    fn missing_program_relocation_groups_references_without_running_or_rewriting_commands()
    -> Result<()> {
        let directory = tempfile::tempdir()?;
        let old = directory.path().join("旧程序.exe").display().to_string();
        let new = directory.path().join("新程序.exe").display().to_string();
        std::fs::write(&new, b"not executable")?;
        assert_eq!(classify(&old), State::Missing);
        assert_eq!(classify(&new), State::Present);
        let mut cfg = Config::default();
        let mut child = cfg.radial.pages[0].clone();
        child.items[0] = config::item("启动", launch(&old));
        cfg.radial.pages[0].items[0] = RadialItem::SubMenu {
            label: "子页".into(),
            pages: vec![child],
        };
        cfg.gesture.global_rules[0].actions = vec![Action::Sequence {
            steps: vec![launch(&old.to_uppercase())],
        }];
        cfg.hotkeys.rules[0].actions = vec![launch(&old.replace('\\', "/"))];
        cfg.extensions.push(config::Extension {
            name: "测试".into(),
            enabled: false,
            actions: vec![
                launch(&old),
                Action::RunCommand {
                    command: old.clone(),
                    hidden: false,
                },
            ],
        });
        let report = PathReport::scan(cfg.clone());
        let target = report
            .targets
            .iter()
            .find(|target| key(&target.path) == key(&old))
            .unwrap();
        assert_eq!(target.locations.len(), 4);
        let moved = target.relocate(&cfg, &new)?;
        let mut copy = moved.clone();
        let mut changes = Vec::new();
        visit_targets(&mut copy, &mut |path, at| {
            if *path == new {
                changes.push(at.to_owned());
            }
        });
        assert_eq!(changes, target.locations);
        assert_eq!(moved.extensions.last().unwrap().actions[0], launch(&new));
        assert_eq!(
            moved.extensions.last().unwrap().actions[1],
            cfg.extensions.last().unwrap().actions[1]
        );
        assert!(!moved.extensions.last().unwrap().enabled);
        assert!(config::merge_changes(&moved, &cfg, &moved)? == cfg);
        cfg.hotkeys.rules[0].actions.clear();
        assert!(target.relocate(&cfg, &new).is_err());
        std::fs::write(&old, b"restored")?;
        assert!(target.relocate(&cfg, &new).is_err());
        Ok(())
    }
}
