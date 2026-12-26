use super::Shortcut;
use crate::{
    actions::volume::Change,
    config::{Action, Internal, VolumeOp, WindowOp},
    modules::ModuleId,
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Gesture {
        directions: Option<String>,
        name: String,
    },
    GestureWheel,
    WheelEdge,
    Hotkey,
    HotCorner,
    Radial,
    Extension,
}

impl Source {
    pub fn gesture(sign: &str, name: &str) -> Self {
        Self::Gesture {
            directions: Self::direction_label(sign),
            name: name.trim().chars().take(80).collect(),
        }
    }

    pub fn direction_label(sign: &str) -> Option<String> {
        // 导入的手势标识可能是任意文本，只接受完整的方向组合。
        let mut label = String::new();
        for (i, token) in sign.split('-').enumerate() {
            if i == 4 {
                return None;
            }
            label.push(match token {
                "UP" => '↑',
                "DOWN" => '↓',
                "LEFT" => '←',
                "RIGHT" => '→',
                "\\ UP" => '↖',
                "\\ DOWN" => '↘',
                "/ UP" => '↗',
                "/ DOWN" => '↙',
                _ => return None,
            });
        }
        Some(label)
    }

    pub fn title(&self, operation: Operation) -> String {
        if let Self::Gesture { name, .. } = self
            && !name.is_empty()
        {
            return format!("{} · {name}", self.label());
        }
        format!("{} · {}", self.label(), operation.label())
    }

    fn label(&self) -> String {
        match self {
            Self::Gesture {
                directions: Some(arrows),
                ..
            } => format!("手势 {arrows}"),
            Self::Gesture {
                directions: None, ..
            } => "自定义手势".into(),
            Self::GestureWheel => "右键滚轮".into(),
            Self::WheelEdge => "边缘滚轮".into(),
            Self::Hotkey => "全局热键".into(),
            Self::HotCorner => "触发角".into(),
            Self::Radial => "灵控圆盘".into(),
            Self::Extension => "托盘扩展".into(),
        }
    }
}

// 回显只使用预定义标签，避免显示原始参数和错误消息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Shortcut(Shortcut),
    SendKeys,
    Back,
    Forward,
    PageTop,
    Refresh,
    NewTab,
    RestoreTab,
    CloseTab,
    ParentFolder,
    NewFolder,
    GoToDefinition,
    CommandPalette,
    PreviousTab,
    NextTab,
    Launch,
    OpenUrl,
    PasteSnippet,
    RunCommand,
    PostMessage,
    Switch,
    ToggleModule(ModuleId),
    Window(WindowOp),
    Internal(Internal),
    AdjustVolume,
    Volume { from: u8, to: u8 },
    ToggleMute,
    Mute(bool),
    Unsupported,
}

impl Operation {
    // 仅从 MouseInc-X 自己执行的绑定中识别内置动作，未知组合不输出参数。
    pub(crate) fn binding(keys: &str) -> Self {
        match keys.trim().to_ascii_uppercase().as_str() {
            "ALT+LEFT" | "BROWSERBACK" => Self::Back,
            "ALT+RIGHT" | "BROWSERFORWARD" => Self::Forward,
            "CTRL+HOME" => Self::PageTop,
            "CTRL+R" | "F5" => Self::Refresh,
            "CTRL+T" => Self::NewTab,
            "CTRL+SHIFT+T" => Self::RestoreTab,
            "CTRL+W" => Self::CloseTab,
            "ALT+UP" => Self::ParentFolder,
            "CTRL+SHIFT+N" => Self::NewFolder,
            "F12" => Self::GoToDefinition,
            "CTRL+SHIFT+P" => Self::CommandPalette,
            "CTRL+PGUP" | "CTRL+SHIFT+TAB" => Self::PreviousTab,
            "CTRL+PGDN" | "CTRL+TAB" => Self::NextTab,
            _ => Shortcut::configured(keys)
                .map(Self::Shortcut)
                .unwrap_or(Self::SendKeys),
        }
    }

    pub fn from_action(action: &Action, change: Option<Change>) -> Self {
        match action {
            Action::SendKeys { keys } => Self::binding(keys),
            Action::LaunchOrSwitch { .. } => Self::Launch,
            Action::OpenUrl { .. } => Self::OpenUrl,
            Action::PasteSnippet { .. } => Self::PasteSnippet,
            Action::RunCommand { .. } => Self::RunCommand,
            Action::PostMessage { .. } => Self::PostMessage,
            Action::Switch { .. } => Self::Switch,
            Action::ToggleModule { module } => Self::ToggleModule(*module),
            Action::WindowOp { op } => Self::Window(*op),
            Action::Internal { command } => Self::Internal(*command),
            Action::SystemVolume {
                op: VolumeOp::ToggleMute,
            } => change.map_or(Self::ToggleMute, |c| Self::Mute(c.muted)),
            Action::SystemVolume { .. } => change.map_or(Self::AdjustVolume, |c| Self::Volume {
                from: c.before,
                to: c.after,
            }),
            Action::LegacyUnsupported { .. } => Self::Unsupported,
            Action::Sequence { .. } | Action::Delay { .. } => unreachable!("仅回显实际执行的动作"),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Shortcut(shortcut) => shortcut.label().into(),
            Self::SendKeys => "发送组合键".into(),
            Self::Back => "后退".into(),
            Self::Forward => "前进".into(),
            Self::PageTop => "回到页首".into(),
            Self::Refresh => "刷新".into(),
            Self::NewTab => "新建标签页".into(),
            Self::RestoreTab => "恢复关闭的标签页".into(),
            Self::CloseTab => "关闭标签页".into(),
            Self::ParentFolder => "打开上级目录".into(),
            Self::NewFolder => "新建文件夹".into(),
            Self::GoToDefinition => "跳到定义".into(),
            Self::CommandPalette => "打开命令面板".into(),
            Self::PreviousTab => "上一个标签页".into(),
            Self::NextTab => "下一个标签页".into(),
            Self::Launch => "启动或切换程序".into(),
            Self::OpenUrl => "打开网址".into(),
            Self::PasteSnippet => "粘贴文本片段".into(),
            Self::RunCommand => "运行命令".into(),
            Self::PostMessage => "发送窗口消息".into(),
            Self::Switch => "切换窗口".into(),
            Self::ToggleModule(module) => format!("切换{}", module.label()),
            Self::Window(op) => op.label().into(),
            Self::Internal(command) => command.label().into(),
            Self::AdjustVolume => "调节音量".into(),
            Self::Volume { from, to } => format!("音量 {from}% → {to}%"),
            Self::ToggleMute => "切换静音".into(),
            Self::Mute(true) => "静音".into(),
            Self::Mute(false) => "解除静音".into(),
            Self::Unsupported => "旧版动作".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed,
}

#[cfg(test)]
#[test]
fn echo_labels_exclude_private_parameters_and_custom_signs() {
    let source = Source::gesture("UP-private_marker-RIGHT", "");
    assert_eq!(Operation::binding("Alt+Left").label(), "后退");
    assert_eq!(Operation::binding("Ctrl+Shift+P").label(), "打开命令面板");
    assert_eq!(source.label(), "自定义手势");
    assert_eq!(Source::gesture("UP-RIGHT", "").label(), "手势 ↑→");
    assert_eq!(
        Source::gesture("\\ UP-/ UP-/ DOWN-\\ DOWN", "").label(),
        "手势 ↖↗↙↘"
    );
    assert_eq!(Source::gesture("UP-DOWN-LEFT-RIGHT-UP", ""), source);
    assert_eq!(
        Source::gesture("LEFT", "浏览器后退").title(Operation::Back),
        "手势 ← · 浏览器后退"
    );
    let actions = [
        Action::LaunchOrSwitch {
            path: "private_marker.exe".into(),
            args: "--private_marker".into(),
            working_dir: "private_marker".into(),
            admin: false,
            switch_if_running: true,
            toggle_minimize: false,
            process_name: Some("private_marker.exe".into()),
        },
        Action::RunCommand {
            command: "private_marker".into(),
            hidden: true,
        },
        Action::OpenUrl {
            url: "https://example.invalid/private_marker".into(),
        },
        Action::PasteSnippet {
            text: "private_marker".into(),
        },
        Action::SendKeys {
            keys: "Ctrl+Alt+F23".into(),
        },
        Action::PostMessage {
            msg: 87654321,
            wparam: 87654322,
            lparam: 87654323,
        },
        Action::Switch { hwnd: 87654324 },
        Action::LegacyUnsupported {
            raw: vec![vec!["private_marker".into()]],
            note: "private_marker".into(),
        },
    ];
    for action in &actions {
        let text = Operation::from_action(action, None).label();
        for marker in ["private_marker", "F23", "8765432"] {
            assert!(!text.contains(marker));
        }
    }
}
