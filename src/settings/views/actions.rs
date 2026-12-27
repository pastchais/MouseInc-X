use super::*;
use component::input::{Textarea, TextareaState};
use config::{Action, Internal, RadialItem, VolumeOp, WindowOp};
use windows::core::w;

const NAMES: [&str; 13] = [
    "启动或切换程序",
    "打开网址",
    "发送组合键",
    "粘贴文本片段",
    "窗口操作",
    "切换模块",
    "运行命令",
    "内部指令",
    "动作序列",
    "等待",
    "发送窗口消息",
    "系统音量",
    "旧版待适配",
];
fn preset(i: usize) -> Action {
    match i {
        0 => Action::LaunchOrSwitch {
            path: String::new(),
            args: String::new(),
            working_dir: String::new(),
            admin: false,
            switch_if_running: true,
            toggle_minimize: true,
            process_name: None,
        },
        1 => Action::OpenUrl {
            url: "https://www.bing.com/search?q=%selection%".into(),
        },
        2 => Action::SendKeys {
            keys: "Ctrl+C".into(),
        },
        3 => Action::PasteSnippet {
            text: String::new(),
        },
        4 => Action::WindowOp {
            op: WindowOp::ToggleTopMost,
        },
        5 => Action::ToggleModule {
            module: ModuleId::PointerLocator,
        },
        6 => Action::RunCommand {
            command: String::new(),
            hidden: false,
        },
        7 => Action::Internal {
            command: Internal::OpenConfigFile,
        },
        8 => Action::Sequence {
            steps: vec![preset(2)],
        },
        9 => Action::Delay { ms: 150 },
        10 => Action::PostMessage {
            msg: 274,
            wparam: 0,
            lparam: 0,
        },
        11 => Action::SystemVolume { op: VolumeOp::Up },
        _ => Action::LegacyUnsupported {
            raw: vec![],
            note: "旧版动作".into(),
        },
    }
}
fn index(a: &Action) -> usize {
    match a {
        Action::LaunchOrSwitch { .. } => 0,
        Action::OpenUrl { .. } => 1,
        Action::SendKeys { .. } => 2,
        Action::PasteSnippet { .. } => 3,
        Action::WindowOp { .. } => 4,
        Action::ToggleModule { .. } => 5,
        Action::RunCommand { .. } => 6,
        Action::Internal { .. } => 7,
        Action::Sequence { .. } => 8,
        Action::Delay { .. } => 9,
        Action::PostMessage { .. } => 10,
        Action::SystemVolume { .. } => 11,
        Action::LegacyUnsupported { .. } => 12,
        Action::Switch { .. } => unreachable!(),
    }
}
#[::core::prelude::v1::test]
fn incomplete_actions_keep_a_visible_label() {
    let mut launch = preset(0);
    assert_eq!(Settings::action_label(&launch), "启动或切换程序");
    if let Action::LaunchOrSwitch { path, .. } = &mut launch {
        *path = "D:\\Apps\\Tools\\ ".into();
    }
    assert_eq!(Settings::action_label(&launch), "Tools");
    let shortcut = Action::SendKeys { keys: "  ".into() };
    assert_eq!(Settings::action_label(&shortcut), "发送组合键");
    assert_eq!(Settings::action_label(&preset(2)), "Ctrl+C");
}

impl Settings {
    pub(super) fn action_tabs(
        actions: &[Action],
        current: usize,
        select: fn(&mut Settings, usize),
        cx: &Context<Self>,
    ) -> Div {
        let mut tabs = row().gap_1().flex_wrap().min_w_0();
        for (index, action) in actions.iter().enumerate() {
            let label = format!("{} · {}", index + 1, Self::action_label(action));
            tabs = tabs.child(
                tab_button(
                    cx,
                    format!("action-tab-{index}"),
                    label.clone(),
                    index == current,
                    move |settings| {
                        select(settings, index);
                        settings.clear_controls();
                        Ok(())
                    },
                )
                .max_w(px(152.))
                .overflow_hidden()
                .accessibility_label(format!("动作 {label}"))
                .tooltip(label),
            );
        }
        tabs
    }

    pub(super) fn action_label(action: &Action) -> String {
        match action {
            Action::SendKeys { keys } if keys.trim().is_empty() => NAMES[2].into(),
            Action::SendKeys { keys } => keys.trim().into(),
            Action::LaunchOrSwitch { path, .. } => path
                .trim()
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(NAMES[0])
                .to_owned(),
            Action::RunCommand { .. } => "运行命令".into(),
            Action::OpenUrl { .. } => "打开网址".into(),
            _ => Self::action_summary(action),
        }
    }

    pub fn action_summary(a: &Action) -> String {
        match a {
            Action::SendKeys { keys } => format!("快捷键 {keys}"),
            Action::SystemVolume { op } => op.label().into(),
            Action::LaunchOrSwitch { path, .. } => format!("启动 {path}"),
            Action::OpenUrl { url } => format!("网址 {url}"),
            Action::PasteSnippet { .. } => "粘贴片段".into(),
            Action::WindowOp { op } => op.label().into(),
            Action::ToggleModule { module } => format!("切换 {}", module.label()),
            Action::RunCommand { command, .. } => format!("命令 {command}"),
            Action::Internal { command } => command.label().into(),
            Action::PostMessage { msg, wparam, .. } => format!("消息 {msg}/{wparam}"),
            Action::LegacyUnsupported { note, .. } => format!("待适配：{note}"),
            Action::Sequence { steps } => format!("序列 ({} 步)", steps.len()),
            Action::Delay { ms } => format!("等待 {ms}ms"),
            Action::Switch { .. } => "切窗".into(),
        }
    }
    pub fn action_mut(&mut self) -> &mut Action {
        let indices = self.step.clone();
        let mut current = if self.view == 4 {
            let scope = self.gesture_scope.unwrap_or(0);
            let rule_idx = self.gesture_rule.unwrap_or(0);
            let act_idx = self.gesture_action;
            if scope == 0 {
                &mut self.draft.gesture.global_rules[rule_idx].actions[act_idx]
            } else {
                &mut self.draft.gesture.app_groups[scope - 1].rules[rule_idx].actions[act_idx]
            }
        } else if self.view == 9 {
            &mut self.draft.extensions[self.extension].actions[self.enhance_action]
        } else if self.view == 5 {
            let act_idx = self.enhance_action;
            match self.enhance_tab {
                Some(0) => &mut self.draft.hotkeys.rules[self.enhance_item].actions[act_idx],
                Some(1) => {
                    let slot = self.enhance_slot;
                    let edge = self.edge_mut(self.enhance_item);
                    match slot {
                        0 => &mut edge.up_actions[act_idx],
                        1 => &mut edge.down_actions[act_idx],
                        _ => &mut edge.press_actions[act_idx],
                    }
                }
                Some(2) => &mut self.corner_mut(self.enhance_item).actions[act_idx],
                _ => unreachable!("当前增强页没有动作编辑器"),
            }
        } else {
            let RadialItem::Action { action, .. } = self.item_mut() else {
                unreachable!()
            };
            action
        };
        for i in indices {
            let Action::Sequence { steps } = current else {
                unreachable!()
            };
            current = &mut steps[i]
        }
        current
    }
    pub fn action_editor(
        &mut self,
        mut action: Action,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = col().gap_2();
        for &i in &self.step {
            if let Action::Sequence { mut steps } = action {
                action = steps.remove(i)
            }
        }
        if !self.step.is_empty() {
            body = body.child(button(cx, "up-step", "← 返回动作序列", |s| {
                s.step.pop();
                s.controls = Controls::default();
                Ok(())
            }))
        }
        let kind = index(&action);
        body = body.child(self.select(
            "action",
            NAMES.map(String::from).to_vec(),
            kind,
            w,
            cx,
            move |s, i| {
                if i != kind {
                    *s.action_mut() = if i == 5 {
                        let Some(module) = ModuleId::builtins().find(|&id| s.draft.installed(id))
                        else {
                            s.error = "请先添加一个模块".into();
                            s.controls = Controls::default();
                            return;
                        };
                        Action::ToggleModule { module }
                    } else {
                        preset(i)
                    };
                    s.controls = Controls::default();
                }
            },
        ));
        match action {
            Action::LaunchOrSwitch {
                path,
                args,
                working_dir,
                admin,
                switch_if_running,
                toggle_minimize,
                process_name,
            } => {
                body = body
                    .child(note("程序、快捷方式或文件夹", cx))
                    .child(
                        row()
                            .child(div().flex_1().min_w_0().child(self.input(
                                "路径",
                                path,
                                w,
                                cx,
                                |s, v| {
                                    if let Action::LaunchOrSwitch {
                                        path, process_name, ..
                                    } = s.action_mut()
                                    {
                                        *path = v;
                                        *process_name = None;
                                        s.controls.inputs.remove("匹配进程名（可选）");
                                    }
                                },
                            )))
                            .child(dialog_button(
                                cx,
                                "browse",
                                "浏览…",
                                |settings, dialog| {
                                    settings.show_dialog(
                                        dialog,
                                        |owner| {
                                            dialogs::choose_file(
                                                owner,
                                                w!(
                                                    "程序和快捷方式\0*.exe;*.lnk\0所有文件\0*.*\0\0"
                                                ),
                                                None,
                                            )
                                        },
                                        |settings, file| {
                                            let Action::LaunchOrSwitch {
                                                path, process_name, ..
                                            } = settings.action_mut()
                                            else {
                                                bail!("动作已变化，请重新选择")
                                            };
                                            *path = file.into_os_string().into_string().map_err(
                                                |_| anyhow::anyhow!("路径包含不支持的字符"),
                                            )?;
                                            *process_name = None;
                                            settings.controls.inputs.remove("路径");
                                            settings.controls.inputs.remove("匹配进程名（可选）");
                                            Ok(())
                                        },
                                    )
                                },
                            )),
                    )
                    .child(row().justify_between().child("已开切窗").child(toggle(
                        cx,
                        "已开切窗",
                        "已开切窗",
                        switch_if_running,
                        |s, on| {
                            if let Action::LaunchOrSwitch {
                                switch_if_running, ..
                            } = s.action_mut()
                            {
                                *switch_if_running = on;
                            }
                        },
                    )))
                    .child(row().child(disclosure(
                        cx,
                        "toggle-launch-adv",
                        "高级启动选项",
                        self.action_advanced,
                        |s| {
                            s.action_advanced = !s.action_advanced;
                            Ok(())
                        },
                    )));
                if self.action_advanced {
                    body = body
                        .child(self.input("启动参数", args, w, cx, |s, v| {
                            if let Action::LaunchOrSwitch { args, .. } = s.action_mut() {
                                *args = v
                            }
                        }))
                        .child(self.input("工作目录", working_dir, w, cx, |s, v| {
                            if let Action::LaunchOrSwitch { working_dir, .. } = s.action_mut() {
                                *working_dir = v
                            }
                        }))
                        .child(self.input(
                            "匹配进程名（可选）",
                            process_name.unwrap_or_default(),
                            w,
                            cx,
                            |s, v| {
                                if let Action::LaunchOrSwitch { process_name, .. } = s.action_mut()
                                {
                                    *process_name = (!v.is_empty()).then_some(v)
                                }
                            },
                        ))
                        .child(row().justify_between().child("再按最小化").child(toggle(
                            cx,
                            "再按最小化",
                            "再按最小化",
                            toggle_minimize,
                            |s, on| {
                                if let Action::LaunchOrSwitch {
                                    toggle_minimize, ..
                                } = s.action_mut()
                                {
                                    *toggle_minimize = on;
                                }
                            },
                        )))
                        .child(row().justify_between().child("管理员运行").child(toggle(
                            cx,
                            "管理员运行",
                            "管理员运行",
                            admin,
                            |s, on| {
                                if let Action::LaunchOrSwitch { admin, .. } = s.action_mut() {
                                    *admin = on;
                                }
                            },
                        )));
                }
            }
            Action::OpenUrl { url } => {
                body = body.child(note("网址模板", cx)).child(self.input(
                    "URL",
                    url,
                    w,
                    cx,
                    |s, v| {
                        if let Action::OpenUrl { url } = s.action_mut() {
                            *url = v
                        }
                    },
                ));
                let mut insert = row();
                for token in ["%selection%", "%clipboard%"] {
                    insert = insert.child(button(cx, token, token, move |s| {
                        if let Action::OpenUrl { url } = s.action_mut() {
                            url.push_str(token);
                            s.controls.inputs.remove("URL");
                        }
                        Ok(())
                    }))
                }
                body = body.child(insert);
            }
            Action::SendKeys { keys } => {
                body = body.child(
                    row()
                        .child(div().flex_1().min_w_0().child(self.input(
                            "如 Ctrl+Shift+C",
                            keys.clone(),
                            w,
                            cx,
                            |s, v| {
                                if let Action::SendKeys { keys } = s.action_mut() {
                                    *keys = v
                                }
                            },
                        )))
                        .child(self.hotkey_recorder_btn(
                            "record-sendkeys",
                            HotkeyTarget::ActionSendKeys,
                            cx,
                        )),
                );
                let mut quick = row().flex_wrap().gap_1();
                for preset_key in ["Ctrl+C", "Ctrl+V", "Ctrl+W", "Alt+Tab", "Win+Shift+S"] {
                    quick = quick.child(pill_chip(
                        cx,
                        format!("qk-{preset_key}"),
                        preset_key,
                        keys.eq_ignore_ascii_case(preset_key),
                        move |s| {
                            if let Action::SendKeys { keys } = s.action_mut() {
                                *keys = preset_key.into();
                                s.controls.inputs.remove("如 Ctrl+Shift+C");
                            }
                            Ok(())
                        },
                    ));
                }
                body = body.child(quick);
                if let Some(op) = VolumeOp::from_legacy_key(&keys) {
                    body = body.child(button(
                        cx,
                        "use-system-volume",
                        "切换此动作",
                        move |s| {
                            *s.action_mut() = Action::SystemVolume { op };
                            s.controls = Controls::default();
                            Ok(())
                        },
                    ));
                }
                if let Err(e) = crate::actions::hotkey_parse::parse(&keys) {
                    body = body.child(div().text_color(cx.theme().danger).child(e.to_string()))
                }
            }
            Action::SystemVolume { op } => {
                let ops = [VolumeOp::Up, VolumeOp::Down, VolumeOp::ToggleMute];
                body = body.child(self.select(
                    "volume-op",
                    ops.map(|v| v.label().to_owned()).to_vec(),
                    ops.iter().position(|&v| v == op).unwrap(),
                    w,
                    cx,
                    move |s, i| *s.action_mut() = Action::SystemVolume { op: ops[i] },
                ));
                if self.view != 5 || self.enhance_tab != Some(1) {
                    body = body.child(self.volume_controls(cx));
                }
            }
            Action::PasteSnippet { text } => {
                let area = self.controls.area.get_or_insert_with(|| {
                    let area = cx.new(|cx| TextareaState::new(w, cx).default_value(text));
                    cx.subscribe(&area, |s, a, e: &InputEvent, cx| {
                        if matches!(e, InputEvent::Change)
                            && let Action::PasteSnippet { text } = s.action_mut()
                        {
                            *text = a.read(cx).value().to_string();
                            s.changed();
                            cx.notify()
                        }
                    })
                    .detach();
                    area
                });
                body = body.child(Textarea::new(area).h(px(140.)));
            }
            Action::RunCommand { command, hidden } => {
                body = body
                    .child(self.input("命令", command, w, cx, |s, v| {
                        if let Action::RunCommand { command, .. } = s.action_mut() {
                            *command = v
                        }
                    }))
                    .child(row().justify_between().child("静默运行").child(toggle(
                        cx,
                        "hidden",
                        "静默运行",
                        hidden,
                        |s, v| {
                            if let Action::RunCommand { hidden, .. } = s.action_mut() {
                                *hidden = v
                            }
                        },
                    )))
            }
            Action::WindowOp { op } => {
                use WindowOp::*;
                let ops = [
                    ToggleTopMost,
                    Minimize,
                    ToggleMaximize,
                    Close,
                    CloseSimilar,
                    MoveToNextMonitor,
                    CycleOpacity,
                    LocateExecutable,
                    LeftHalf,
                    RightHalf,
                    Center,
                    RestoreLayout,
                ];
                body = body.child(
                    self.select(
                        "window",
                        [
                            "切换置顶",
                            "最小化",
                            "切换最大化",
                            "关闭窗口",
                            "关闭同程序其他窗口",
                            "移到下一显示器",
                            "循环透明度",
                            "定位程序",
                            "左半屏",
                            "右半屏",
                            "窗口居中",
                            "恢复上次布局",
                        ]
                        .map(String::from)
                        .to_vec(),
                        ops.iter().position(|&v| v == op).unwrap(),
                        w,
                        cx,
                        move |s, i| *s.action_mut() = Action::WindowOp { op: ops[i] },
                    ),
                );
            }
            Action::ToggleModule { module } => {
                let available: Vec<_> = ModuleId::builtins()
                    .filter(|&id| self.draft.installed(id))
                    .collect();
                let mut labels: Vec<_> = available.iter().map(|m| m.label().to_string()).collect();
                let selected = available
                    .iter()
                    .position(|&id| id == module)
                    .unwrap_or_else(|| {
                        labels.push(if module == ModuleId::BongoCat {
                            "BongoCat 桌宠（在模块总览中启停）".into()
                        } else {
                            format!("{}（未添加）", module.label())
                        });
                        labels.len() - 1
                    });
                body = body.child(self.select("module", labels, selected, w, cx, move |s, i| {
                    if let Some(&module) = available.get(i) {
                        *s.action_mut() = Action::ToggleModule { module };
                        s.controls.selects.remove("module");
                    }
                }))
            }
            Action::Internal { command } => {
                use Internal::*;
                let commands = [
                    OpenConfigFile,
                    ReloadConfig,
                    TogglePointerStyle,
                    OpenSettings,
                    ExcludeCurrentApp,
                    PauseAll,
                    Exit,
                ];
                body = body.child(
                    self.select(
                        "internal",
                        [
                            "打开配置文件",
                            "重新加载配置",
                            "切换指针样式",
                            "打开设置中心",
                            "排除当前应用",
                            "暂停或恢复全部",
                            "退出核心",
                        ]
                        .map(String::from)
                        .to_vec(),
                        commands.iter().position(|&v| v == command).unwrap(),
                        w,
                        cx,
                        move |s, i| {
                            *s.action_mut() = Action::Internal {
                                command: commands[i],
                            }
                        },
                    ),
                );
            }
            Action::Delay { ms } => {
                body = body.child(note("等待时间（毫秒）", cx)).child(self.input(
                    "等待毫秒",
                    ms.to_string(),
                    w,
                    cx,
                    |s, v| {
                        if let Action::Delay { ms } = s.action_mut() {
                            *ms = v.parse().unwrap_or(u64::MAX);
                        }
                    },
                ))
            }
            Action::Sequence { steps } => {
                for (i, a) in steps.iter().enumerate() {
                    let mut line = row().child(button(
                        cx,
                        format!("step-{i}"),
                        format!("{} · {} ›", i + 1, NAMES[index(a)]),
                        move |s| {
                            s.step.push(i);
                            s.controls = Controls::default();
                            Ok(())
                        },
                    ));
                    if steps.len() > 1 {
                        line = line.child(
                            danger_btn(cx, format!("remove-{i}"), "删除", move |s| {
                                if let Action::Sequence { steps } = s.action_mut() {
                                    steps.remove(i);
                                }
                                Ok(())
                            })
                            .aria_label(format!("删除步骤 {}", i + 1)),
                        )
                    }
                    body = body.child(line);
                }
                body = body.child(button(cx, "new-step", "+ 新增步骤", |s| {
                    if let Action::Sequence { steps } = s.action_mut() {
                        steps.push(preset(9))
                    }
                    Ok(())
                }));
            }
            Action::PostMessage {
                msg,
                wparam,
                lparam,
            } => {
                body = body
                    .child(self.input("消息编号", msg.to_string(), w, cx, |s, v| {
                        if let Action::PostMessage { msg, .. } = s.action_mut() {
                            *msg = v.parse().unwrap_or_default()
                        }
                    }))
                    .child(self.input("wParam", wparam.to_string(), w, cx, |s, v| {
                        if let Action::PostMessage { wparam, .. } = s.action_mut() {
                            *wparam = v.parse().unwrap_or_default()
                        }
                    }))
                    .child(self.input("lParam", lparam.to_string(), w, cx, |s, v| {
                        if let Action::PostMessage { lparam, .. } = s.action_mut() {
                            *lparam = v.parse().unwrap_or_default()
                        }
                    }));
            }
            Action::LegacyUnsupported { raw, note: message } => {
                body = body
                    .child(note(message, cx))
                    .child(note(serde_json::to_string(&raw).unwrap_or_default(), cx));
            }
            Action::Switch { .. } => unreachable!(),
        }
        body
    }
}
