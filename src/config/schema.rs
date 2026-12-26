use crate::modules::ModuleId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub setup_pending: bool,
    #[serde(deserialize_with = "read_modules")]
    pub modules: BTreeMap<ModuleId, bool>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub uninstalled: BTreeSet<ModuleId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<Extension>,
    pub pointer: PointerConfig,
    pub radial: RadialConfig,
    #[serde(default)]
    pub gesture: GestureConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gesture_packs: Vec<GesturePackInstall>,
    #[serde(default)]
    pub hotkeys: HotkeysConfig,
    #[serde(default)]
    pub wheel_edge: WheelEdgeConfig,
    #[serde(default)]
    pub hot_corner: HotCornerConfig,
    #[serde(default)]
    pub window_enhance: WindowEnhanceConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub window_layouts: BTreeMap<String, Vec<WindowSlot>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub layout_displays: BTreeMap<String, DisplayCombination>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub displays: BTreeMap<String, DisplayOverrides>,
    #[serde(default)]
    pub clipboard: ClipboardConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_privacy: Option<RecordingPrivacy>,
    #[serde(default)]
    pub demo_shortcuts: BTreeSet<crate::presentation::Shortcut>,
    #[serde(default)]
    pub live_echo: crate::presentation::echo::EchoConfig,
    #[serde(default)]
    pub drag_tools: crate::drag_tools::DragConfig,
    // 旧版快捷指令面板已移除；保留字段只用于兼容旧配置反序列化，保存时不再写出。
    #[serde(default, skip_serializing)]
    pub panel_hotkey: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scenarios: BTreeMap<String, BTreeMap<ModuleId, bool>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tray_pins: Vec<TrayPin>,
    #[serde(default, skip_serializing_if = "PetConfig::is_default")]
    pub pet: PetConfig,
    #[serde(default, skip_serializing_if = "super::PetLibrary::is_default")]
    pub pet_library: super::PetLibrary,
    #[serde(default)]
    pub theme: ThemeConfig,
    #[serde(default)]
    pub fullscreen_pause: FullscreenPauseConfig,
    #[serde(default)]
    pub agent: AgentConfig,
    #[serde(default)]
    pub app_profiles: BTreeMap<String, AppPolicy>,
}

// 配置文件、备份和设置中心的旧快照共用同一条升级路径。
fn read_modules<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<ModuleId, bool>, D::Error> {
    use serde::de::value::StringDeserializer;
    let mut modules = BTreeMap::<String, bool>::deserialize(deserializer)?
        .into_iter()
        .filter(|(name, _)| !super::retired_module(name))
        .map(|(name, on)| {
            ModuleId::deserialize(StringDeserializer::<D::Error>::new(name)).map(|id| (id, on))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    modules.entry(ModuleId::LiveEcho).or_insert(false);
    modules.entry(ModuleId::BongoCat).or_insert(false);
    modules.entry(ModuleId::SuperDrag).or_insert(false);
    modules.entry(ModuleId::SelectionBar).or_insert(false);
    Ok(modules)
}

pub const MAX_EXTENSIONS: usize = 256;
pub const MAX_TRAY_PINS: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PetModel {
    #[default]
    Standard,
    Keyboard,
    Gamepad,
    Custom,
}

impl PetModel {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Keyboard => "keyboard",
            Self::Gamepad => "gamepad",
            Self::Custom => "custom",
        }
    }

    #[cfg(any(feature = "settings-ui", test))]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Standard => "键鼠",
            Self::Keyboard => "键盘",
            Self::Gamepad => "手柄",
            Self::Custom => "本地模型",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PetPosition {
    TopLeft,
    TopRight,
    Center,
    BottomLeft,
    #[default]
    BottomRight,
    Free,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PetInteractionKey {
    #[default]
    None,
    LeftShift,
    RightShift,
    LeftCtrl,
    RightCtrl,
    LeftAlt,
    RightAlt,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PetRandomBehavior {
    #[default]
    Off,
    Expressions,
    Motions,
    Both,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PetConfig {
    pub model: PetModel,
    pub custom_model: String,
    pub position: PetPosition,
    pub monitor: String,
    pub x_percent: u8,
    pub y_percent: u8,
    pub scale_percent: u16,
    pub opacity_percent: u8,
    pub maximum_fps: u16,
    pub always_on_top: bool,
    pub click_through: bool,
    pub interaction_key: PetInteractionKey,
    pub hide_on_pointer_hover: bool,
    pub hover_delay_seconds: u32,
    pub hide_on_idle: bool,
    pub hide_on_idle_delay_seconds: u32,
    pub mirror: bool,
    pub mirror_pointer_x: bool,
    pub mirror_pointer_y: bool,
    pub keyboard: bool,
    pub gamepad: bool,
    pub pointer: bool,
    pub show_all_pressed_keys: bool,
    pub random_behavior: PetRandomBehavior,
    pub random_interval_seconds: u32,
    pub motion_sound: bool,
}

impl PetConfig {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (self.custom_model.is_empty() && self.model != PetModel::Custom)
                || (self.model == PetModel::Custom
                    && std::path::Path::new(&self.custom_model).is_absolute()
                    && !self.custom_model.contains('\0')),
            "请选择桌宠模型目录"
        );
        anyhow::ensure!(
            self.x_percent <= 100 && self.y_percent <= 100,
            "桌宠位置应为 0% 到 100%"
        );
        anyhow::ensure!(self.hover_delay_seconds <= 60, "桌宠悬停时间不能超过 60 秒");
        anyhow::ensure!(
            (bongocat_runtime::MINIMUM_RANDOM_BEHAVIOR_INTERVAL_SECONDS
                ..=bongocat_runtime::MAXIMUM_RANDOM_BEHAVIOR_INTERVAL_SECONDS)
                .contains(&self.random_interval_seconds),
            "桌宠随机间隔应为 1 到 3600 秒"
        );
        anyhow::ensure!(
            (25..=400).contains(&self.scale_percent),
            "桌宠大小应为 25% 到 400%"
        );
        anyhow::ensure!(
            (1..=100).contains(&self.opacity_percent),
            "桌宠不透明度应为 1% 到 100%"
        );
        anyhow::ensure!(
            bongocat_runtime::maximum_fps_is_valid(self.maximum_fps),
            "桌宠帧率应为 15 到 240"
        );
        anyhow::ensure!(
            self.hide_on_idle_delay_seconds <= 600,
            "桌宠空闲时间不能超过 600 秒"
        );
        Ok(())
    }
}

impl Default for PetConfig {
    fn default() -> Self {
        Self {
            model: PetModel::Standard,
            custom_model: String::new(),
            position: PetPosition::BottomRight,
            monitor: String::new(),
            x_percent: 50,
            y_percent: 50,
            scale_percent: 100,
            opacity_percent: 100,
            maximum_fps: 60,
            always_on_top: true,
            click_through: false,
            interaction_key: PetInteractionKey::None,
            hide_on_pointer_hover: false,
            hover_delay_seconds: 0,
            hide_on_idle: false,
            hide_on_idle_delay_seconds: 10,
            mirror: false,
            mirror_pointer_x: false,
            mirror_pointer_y: false,
            keyboard: true,
            gamepad: true,
            pointer: true,
            show_all_pressed_keys: false,
            random_behavior: PetRandomBehavior::Off,
            random_interval_seconds: bongocat_runtime::DEFAULT_RANDOM_BEHAVIOR_INTERVAL_SECONDS,
            motion_sound: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum TrayPin {
    ToggleModule { module: ModuleId },
    OpenRadial,
}

impl TrayPin {
    pub fn module(self) -> ModuleId {
        match self {
            Self::ToggleModule { module } => module,
            Self::OpenRadial => ModuleId::RadialMenu,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ToggleModule { module } => module.label(),
            Self::OpenRadial => "呼出灵控圆盘",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extension {
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    pub actions: Vec<Action>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemePreset {
    Graphite,
    Tactile,
    #[default]
    Fluent,
}

impl ThemePreset {
    #[cfg(any(feature = "settings-ui", test))]
    pub const ALL: [Self; 3] = [Self::Graphite, Self::Tactile, Self::Fluent];

    #[cfg(any(feature = "settings-ui", test))]
    pub fn label(self) -> &'static str {
        match self {
            Self::Graphite => "曜石青",
            Self::Tactile => "素陶暖",
            Self::Fluent => "霜雾银",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeAppearance {
    #[default]
    System,
    Dark,
    Light,
}

#[cfg(feature = "settings-ui")]
impl ThemeAppearance {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Dark => "深色",
            Self::Light => "浅色",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccentColor {
    Blue,
    Violet,
    Purple,
    Rose,
    Orange,
    Green,
    Cyan,
    Slate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeConfig {
    pub preset: ThemePreset,
    pub appearance: ThemeAppearance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<AccentColor>,
    pub sync_overlays: bool,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            preset: ThemePreset::default(),
            appearance: ThemeAppearance::System,
            accent_color: None,
            sync_overlays: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FullscreenPauseConfig {
    pub enabled: bool,
    pub auto_resume: bool,
    pub excluded_apps: Vec<String>,
    pub hide_bongocat: bool,
}

impl Default for FullscreenPauseConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_resume: true,
            excluded_apps: Vec::new(),
            hide_bongocat: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    pub mcp_enabled: bool,
    pub strict_background_only: bool,
    pub allow_window_control: bool,
    pub allow_app_launch: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            mcp_enabled: true,
            strict_background_only: true,
            allow_window_control: true,
            allow_app_launch: true,
        }
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hot_corner: Option<HotCornerConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wheel_edge: Option<WheelEdgeConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap: Option<crate::enhance::window_enhance::SnapConfig>,
}

#[derive(Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppPolicy {
    pub modules: BTreeMap<ModuleId, bool>,
    pub profile_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum Style {
    MagnifyCursor,
    HaloRing,
    MagnifyWithHalo,
    Spotlight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerSensitivityPreset {
    Calm,
    Balanced,
    Sensitive,
}

impl PointerSensitivityPreset {
    pub const ALL: [Self; 3] = [Self::Sensitive, Self::Balanced, Self::Calm];

    pub fn label(self) -> &'static str {
        match self {
            Self::Calm => "沉稳",
            Self::Balanced => "均衡",
            Self::Sensitive => "轻柔",
        }
    }

    pub fn apply(self, p: &mut PointerConfig) {
        match self {
            Self::Calm => {
                p.fast_move_ratio = 0.48;
                p.window_ms = 95;
                p.shake_window_ms = 340;
                p.shake_min_reversals = 4;
                p.shake_amplitude_ratio = 0.06;
            }
            Self::Balanced => {
                p.fast_move_ratio = 0.36;
                p.window_ms = 110;
                p.shake_window_ms = 350;
                p.shake_min_reversals = 3;
                p.shake_amplitude_ratio = 0.05;
            }
            Self::Sensitive => {
                p.fast_move_ratio = 0.24;
                p.window_ms = 120;
                p.shake_window_ms = 360;
                p.shake_min_reversals = 3;
                p.shake_amplitude_ratio = 0.04;
            }
        }
    }

    pub fn detect(p: &PointerConfig) -> Option<Self> {
        let mut probe = PointerConfig::default();
        Self::ALL.into_iter().find(|&preset| {
            preset.apply(&mut probe);
            (probe.fast_move_ratio - p.fast_move_ratio).abs() <= f64::EPSILON
                && probe.window_ms == p.window_ms
                && probe.shake_window_ms == p.shake_window_ms
                && probe.shake_min_reversals == p.shake_min_reversals
                && (probe.shake_amplitude_ratio - p.shake_amplitude_ratio).abs() <= f64::EPSILON
        })
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PointerConfig {
    pub fast_move_enabled: bool,
    pub shake_enabled: bool,
    pub window_ms: u64,
    pub fast_move_ratio: f64,
    pub shake_window_ms: u64,
    pub shake_min_reversals: usize,
    pub shake_amplitude_ratio: f64,
    pub grow_ms: u64,
    pub hold_ms: u64,
    pub shrink_ms: u64,
    pub max_scale: f32,
    pub style: Style,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub halo_color: Option<AccentColor>,
    // 旧版模块级全屏暂停已收敛至顶层 fullscreen_pause；保留字段仅用于兼容直接反序列化，保存时不再写出。
    #[serde(default, skip_serializing)]
    pub pause_in_fullscreen: Option<bool>,
    pub excluded_apps: Vec<String>,
}

impl Default for PointerConfig {
    fn default() -> Self {
        Self {
            fast_move_enabled: true,
            shake_enabled: true,
            window_ms: 95,
            fast_move_ratio: 0.48,
            shake_window_ms: 340,
            shake_min_reversals: 4,
            shake_amplitude_ratio: 0.06,
            grow_ms: 80,
            hold_ms: 350,
            shrink_ms: 160,
            max_scale: 2.5,
            style: Style::MagnifyCursor,
            halo_color: None,
            pause_in_fullscreen: None,
            excluded_apps: vec![],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Mode {
    Auto,
    HoldAndFlick,
    TapAndClick,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RadialConfig {
    pub hotkey: String,
    pub mode: Mode,
    #[serde(default)]
    pub light_theme: bool,
    pub pages: Vec<Page>,
    #[serde(default)]
    pub profiles: BTreeMap<String, Vec<Page>>,
}

pub fn default_sectors() -> u8 {
    6
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub name: String,
    #[serde(default = "default_sectors")]
    pub sectors: u8,
    pub items: Vec<RadialItem>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum RadialItem {
    Action {
        label: String,
        action: Action,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        disabled: bool,
    },
    SubMenu {
        label: String,
        pages: Vec<Page>,
    },
    DynamicSubMenu {
        label: String,
        kind: DynamicMenuKind,
    },
    #[serde(skip)]
    Clipboard {
        label: String,
        index: usize,
    },
    #[serde(skip)]
    Window {
        label: String,
        hwnd: isize,
        path: String,
    },
}

impl RadialItem {
    pub fn label(&self) -> &str {
        match self {
            Self::Action { label, .. }
            | Self::SubMenu { label, .. }
            | Self::DynamicSubMenu { label, .. }
            | Self::Clipboard { label, .. }
            | Self::Window { label, .. } => label,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Copy, Serialize, Deserialize)]
pub enum DynamicMenuKind {
    ActiveWindows,
    ModuleToggles,
    ClipboardHistory,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VolumeOp {
    Up,
    Down,
    ToggleMute,
    #[serde(skip)]
    WheelSteps(i16),
}

impl VolumeOp {
    pub fn label(self) -> &'static str {
        match self {
            Self::Up => "增大音量",
            Self::Down => "减小音量",
            Self::ToggleMute => "切换静音",
            Self::WheelSteps(_) => "滚轮调节音量",
        }
    }
}

#[cfg(feature = "settings-ui")]
impl VolumeOp {
    pub fn from_legacy_key(keys: &str) -> Option<Self> {
        match keys.trim().to_ascii_lowercase().as_str() {
            "volumeup" => Some(Self::Up),
            "volumedown" => Some(Self::Down),
            "volumemute" => Some(Self::ToggleMute),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Copy, Serialize, Deserialize)]
pub enum WindowOp {
    ToggleTopMost,
    Minimize,
    ToggleMaximize,
    Close,
    CloseSimilar,
    MoveToNextMonitor,
    LeftHalf,
    RightHalf,
    Center,
    RestoreLayout,
    CycleOpacity,
    LocateExecutable,
}
impl WindowOp {
    pub fn label(self) -> &'static str {
        match self {
            Self::ToggleTopMost => "窗口置顶",
            Self::Minimize => "窗口最小化",
            Self::ToggleMaximize => "最大化/还原",
            Self::Close => "关闭窗口",
            Self::CloseSimilar => "关闭同类窗口",
            Self::MoveToNextMonitor => "跨屏移动",
            Self::CycleOpacity => "窗口半透明",
            Self::LocateExecutable => "定位程序位置",
            Self::LeftHalf => "左半屏",
            Self::RightHalf => "右半屏",
            Self::Center => "窗口居中",
            Self::RestoreLayout => "恢复上次布局",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Copy, Serialize, Deserialize)]
pub enum Internal {
    ReloadConfig,
    OpenConfigFile,
    PauseAll,
    TogglePointerStyle,
    OpenSettings,
    ExcludeCurrentApp,
    Exit,
}

impl Internal {
    pub fn label(self) -> &'static str {
        match self {
            Self::ReloadConfig => "重新加载配置",
            Self::OpenConfigFile => "打开配置文件",
            Self::PauseAll => "暂停/恢复全部",
            Self::TogglePointerStyle => "切换指针样式",
            Self::OpenSettings => "打开设置中心",
            Self::ExcludeCurrentApp => "排除当前程序",
            Self::Exit => "退出 MouseInc-X",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum Action {
    LaunchOrSwitch {
        path: String,
        #[serde(default)]
        args: String,
        #[serde(default)]
        working_dir: String,
        #[serde(default)]
        admin: bool,
        #[serde(default = "yes")]
        switch_if_running: bool,
        #[serde(default)]
        toggle_minimize: bool,
        #[serde(default)]
        process_name: Option<String>,
    },
    OpenUrl {
        url: String,
    },
    SendKeys {
        keys: String,
    },
    SystemVolume {
        op: VolumeOp,
    },
    PasteSnippet {
        text: String,
    },
    WindowOp {
        op: WindowOp,
    },
    ToggleModule {
        module: ModuleId,
    },
    RunCommand {
        command: String,
        #[serde(default)]
        hidden: bool,
    },
    PostMessage {
        msg: u32,
        wparam: usize,
        lparam: isize,
    },
    LegacyUnsupported {
        raw: Vec<Vec<String>>,
        note: String,
    },
    Sequence {
        steps: Vec<Action>,
    },
    Delay {
        ms: u64,
    },
    Internal {
        command: Internal,
    },
    #[serde(skip)]
    Switch {
        hwnd: isize,
    },
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GestureConfig {
    pub triggers: Vec<crate::gesture::trigger::Trigger>,
    pub draw_trace: bool,
    pub draw_result: bool,
    pub trace_arrow: bool,
    pub trace_width: f32,
    pub trace_color: String,
    pub fail_color: String,
    pub random_color: bool,
    pub font_size: f32,
    pub sensitive: u8,
    pub start_distance: u32,
    pub timeout_ms: u64,
    pub wheel_switch: bool,
    #[serde(default, skip_serializing)]
    pub pause_in_fullscreen: Option<bool>,
    pub excluded_apps: Vec<String>,
    pub templates: Vec<GestureTemplate>,
    pub global_rules: Vec<GestureRule>,
    pub app_groups: Vec<GestureAppGroup>,
}
impl Default for GestureConfig {
    fn default() -> Self {
        Self {
            triggers: vec![Default::default()],
            draw_trace: true,
            draw_result: true,
            trace_arrow: true,
            trace_width: 3.,
            trace_color: "#10B981".into(),
            fail_color: "#94A3B8".into(),
            random_color: false,
            font_size: 22.,
            sensitive: 50,
            start_distance: 15,
            timeout_ms: 1000,
            wheel_switch: true,
            pause_in_fullscreen: None,
            excluded_apps: vec![],
            templates: default_gesture_templates(),
            global_rules: common_gesture_rules(),
            app_groups: vec![],
        }
    }
}

/// 默认「通用简易手势」，同时作为「通用简易」手势包与重置时的单一数据源。
pub fn common_gesture_rules() -> Vec<GestureRule> {
    let rule = |sign: &str, name: &str, action| GestureRule {
        sign: sign.into(),
        name: name.into(),
        valid: true,
        actions: vec![action],
    };
    let keys = |sign, name, keys: &str| rule(sign, name, Action::SendKeys { keys: keys.into() });
    let window = |sign, name, op| rule(sign, name, Action::WindowOp { op });
    vec![
        keys("LEFT", "后退", "Alt+Left"),
        keys("RIGHT", "前进", "Alt+Right"),
        window("UP", "最大化/还原", WindowOp::ToggleMaximize),
        window("DOWN", "最小化", WindowOp::Minimize),
        keys("DOWN-RIGHT", "关闭标签/窗口", "Ctrl+W"),
        keys("UP-RIGHT", "恢复关闭标签", "Ctrl+Shift+T"),
        keys("DOWN-UP", "刷新", "Ctrl+R"),
        keys("WheelSwitchUp", "上一标签页", "Ctrl+PgUp"),
        keys("WheelSwitchDown", "下一标签页", "Ctrl+PgDn"),
    ]
}

fn default_gesture_templates() -> Vec<GestureTemplate> {
    let presets: &[(&str, &[[f32; 2]])] = &[
        ("UP", &[[0., 100.], [0., 0.]]),
        ("DOWN", &[[0., 0.], [0., 100.]]),
        ("LEFT", &[[100., 0.], [0., 0.]]),
        ("RIGHT", &[[0., 0.], [100., 0.]]),
        ("\\ UP", &[[100., 100.], [0., 0.]]),
        ("\\ DOWN", &[[0., 0.], [100., 100.]]),
        ("/ UP", &[[0., 100.], [100., 0.]]),
        ("/ DOWN", &[[100., 0.], [0., 100.]]),
        ("UP-DOWN", &[[40., 100.], [50., 0.], [60., 100.]]),
        ("DOWN-UP", &[[40., 0.], [50., 100.], [60., 0.]]),
        ("LEFT-RIGHT", &[[100., 40.], [0., 50.], [100., 60.]]),
        ("RIGHT-LEFT", &[[0., 40.], [100., 50.], [0., 60.]]),
        ("DOWN-RIGHT", &[[0., 0.], [0., 100.], [100., 100.]]),
        ("DOWN-LEFT", &[[100., 0.], [100., 100.], [0., 100.]]),
        ("UP-RIGHT", &[[0., 100.], [0., 0.], [100., 0.]]),
        ("UP-LEFT", &[[100., 100.], [100., 0.], [0., 0.]]),
        ("LEFT-UP", &[[100., 100.], [0., 100.], [0., 0.]]),
        ("LEFT-DOWN", &[[100., 0.], [0., 0.], [0., 100.]]),
        ("RIGHT-UP", &[[0., 100.], [100., 100.], [100., 0.]]),
        ("RIGHT-DOWN", &[[0., 0.], [100., 0.], [100., 100.]]),
        (
            "C",
            &[
                [50., 0.],
                [30., 4.],
                [16., 13.],
                [6., 25.],
                [2., 34.],
                [0., 50.],
                [2., 66.],
                [6., 75.],
                [16., 87.],
                [30., 96.],
                [55., 100.],
            ],
        ),
        ("Z", &[[0., 0.], [70., 0.], [0., 100.], [75., 100.]]),
    ];
    presets
        .iter()
        .map(|(sign, points)| GestureTemplate {
            sign: (*sign).into(),
            points: points.to_vec(),
        })
        .collect()
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GestureTemplate {
    pub sign: String,
    pub points: Vec<[f32; 2]>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GestureRule {
    pub sign: String,
    pub name: String,
    pub valid: bool,
    pub actions: Vec<Action>,
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GestureAppGroup {
    pub name: String,
    pub match_apps: Vec<String>,
    pub ignore_global: bool,
    pub rules: Vec<GestureRule>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GesturePack {
    Common,
    Browser,
    Explorer,
    Code,
    Window,
    Media,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GesturePackInstall {
    pub app: String,
    pub pack: GesturePack,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_group: Option<String>,
    pub entries: Vec<GesturePackEntry>,
}

// 只有仍与快照相同的绑定归手势包管理。移除时可恢复用户确认覆盖的本地规则。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GesturePackEntry {
    pub installed: GestureRule,
    pub previous: Option<GestureRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_template: Option<GestureTemplate>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HotkeyRule {
    pub name: String,
    pub keys: String,
    pub valid: bool,
    pub actions: Vec<Action>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HotkeysConfig {
    pub rules: Vec<HotkeyRule>,
    #[serde(default, skip_serializing)]
    pub pause_in_fullscreen: Option<bool>,
    pub excluded_apps: Vec<String>,
}

impl Default for HotkeysConfig {
    fn default() -> Self {
        Self {
            rules: vec![
                HotkeyRule {
                    name: "定位当前程序".into(),
                    keys: "Ctrl+Alt+E".into(),
                    valid: true,
                    actions: vec![Action::WindowOp {
                        op: WindowOp::LocateExecutable,
                    }],
                },
                HotkeyRule {
                    name: "切换窗口置顶".into(),
                    keys: "Ctrl+Alt+T".into(),
                    valid: true,
                    actions: vec![Action::WindowOp {
                        op: WindowOp::ToggleTopMost,
                    }],
                },
                HotkeyRule {
                    name: "暂停恢复 MouseInc-X".into(),
                    keys: "Ctrl+Alt+M".into(),
                    valid: true,
                    actions: vec![Action::Internal {
                        command: Internal::PauseAll,
                    }],
                },
            ],
            pause_in_fullscreen: None,
            excluded_apps: vec![],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EdgeBinding {
    pub name: String,
    pub valid: bool,
    pub up_actions: Vec<Action>,
    pub down_actions: Vec<Action>,
    pub press_actions: Vec<Action>,
}

impl Default for EdgeBinding {
    fn default() -> Self {
        Self {
            name: "未命名边缘".into(),
            valid: false,
            up_actions: vec![],
            down_actions: vec![],
            press_actions: vec![],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum VolumeOsdMode {
    #[default]
    Native,
    Compact,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VolumeSoundStyle {
    #[default]
    Bubble,
    Crisp,
    System,
    Custom,
}

impl VolumeSoundStyle {
    #[cfg(any(feature = "settings-ui", test))]
    pub const ALL: [Self; 4] = [Self::Bubble, Self::Crisp, Self::System, Self::Custom];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bubble => "泡泡",
            Self::Crisp => "清脆",
            Self::System => "系统默认",
            Self::Custom => "自定义",
        }
    }
}

/// 音量调节配置。保留 `show_osd` 兼容既有 JSON 与设置页；
/// 实际生效模式由 `effective_osd_mode()` 解析。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VolumeConfig {
    pub step_percent: u8,
    pub preview_sound: bool,
    #[serde(default)]
    pub sound_style: VolumeSoundStyle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_sound_path: Option<std::path::PathBuf>,
    #[serde(default)]
    pub mute_sound: bool,
    #[serde(default, skip_serializing_if = "no_audio_lead")]
    pub cold_start_ms: u8,
    pub show_osd: bool,
    #[serde(default)]
    pub osd_mode: VolumeOsdMode,
}

fn no_audio_lead(delay: &u8) -> bool {
    *delay == 0
}

impl Default for VolumeConfig {
    fn default() -> Self {
        Self {
            step_percent: 2,
            preview_sound: true,
            sound_style: VolumeSoundStyle::Bubble,
            custom_sound_path: None,
            mute_sound: false,
            cold_start_ms: 0,
            show_osd: true,
            osd_mode: VolumeOsdMode::Native,
        }
    }
}

impl VolumeConfig {
    pub fn effective_osd_mode(&self) -> VolumeOsdMode {
        match self.osd_mode {
            VolumeOsdMode::Off => VolumeOsdMode::Off,
            VolumeOsdMode::Native if !self.show_osd => VolumeOsdMode::Off,
            VolumeOsdMode::Native if self.step_percent != 2 => VolumeOsdMode::Compact,
            mode => mode,
        }
    }
}

impl<'de> Deserialize<'de> for VolumeConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(default, deny_unknown_fields)]
        struct RawVolumeConfig {
            step_percent: u8,
            preview_sound: bool,
            sound_style: VolumeSoundStyle,
            custom_sound_path: Option<std::path::PathBuf>,
            mute_sound: bool,
            cold_start_ms: u8,
            show_osd: bool,
            osd_mode: Option<VolumeOsdMode>,
        }
        impl Default for RawVolumeConfig {
            fn default() -> Self {
                Self {
                    step_percent: 2,
                    preview_sound: true,
                    sound_style: VolumeSoundStyle::Bubble,
                    custom_sound_path: None,
                    mute_sound: false,
                    cold_start_ms: 0,
                    show_osd: true,
                    osd_mode: None,
                }
            }
        }
        let raw = RawVolumeConfig::deserialize(deserializer)?;
        let osd_mode = match raw.osd_mode {
            Some(mode) => mode,
            None if !raw.show_osd => VolumeOsdMode::Off,
            None => VolumeOsdMode::Native,
        };
        Ok(Self {
            step_percent: raw.step_percent,
            preview_sound: raw.preview_sound,
            sound_style: raw.sound_style,
            custom_sound_path: raw.custom_sound_path,
            mute_sound: raw.mute_sound,
            cold_start_ms: raw.cold_start_ms,
            show_osd: raw.show_osd,
            osd_mode,
        })
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WheelEdgeConfig {
    pub volume: VolumeConfig,
    pub app_volume: bool,
    pub monitor_brightness: bool,
    pub taskbar_switch: bool,
    pub left: EdgeBinding,
    pub right: EdgeBinding,
    pub top: EdgeBinding,
    pub bottom: EdgeBinding,
    pub edge_width_dp: u32,
    #[serde(default, skip_serializing)]
    pub pause_in_fullscreen: Option<bool>,
    pub excluded_apps: Vec<String>,
}

impl Default for WheelEdgeConfig {
    fn default() -> Self {
        let keys = |k: &str| vec![Action::SendKeys { keys: k.into() }];
        Self {
            volume: VolumeConfig::default(),
            app_volume: false,
            monitor_brightness: false,
            taskbar_switch: false,
            left: EdgeBinding {
                name: "音量调节".into(),
                valid: true,
                up_actions: vec![Action::SystemVolume { op: VolumeOp::Up }],
                down_actions: vec![Action::SystemVolume { op: VolumeOp::Down }],
                press_actions: vec![Action::SystemVolume {
                    op: VolumeOp::ToggleMute,
                }],
            },
            top: EdgeBinding {
                name: "标签页切换".into(),
                valid: true,
                up_actions: keys("Ctrl+PgUp"),
                down_actions: keys("Ctrl+PgDn"),
                press_actions: vec![],
            },
            right: EdgeBinding {
                name: "快速翻页".into(),
                valid: false,
                up_actions: keys("PgUp"),
                down_actions: keys("PgDn"),
                press_actions: vec![],
            },
            bottom: EdgeBinding {
                name: "程序切换".into(),
                valid: false,
                up_actions: keys("Ctrl+Alt+Shift+Tab"),
                down_actions: keys("Ctrl+Alt+Tab"),
                press_actions: keys("Space"),
            },
            edge_width_dp: 8,
            pause_in_fullscreen: None,
            excluded_apps: vec![],
        }
    }
}

#[test]
fn old_wheel_config_keeps_explicit_volume_keys_until_migrated() {
    let old: WheelEdgeConfig = serde_json::from_str(
        r#"{
        "left": {
            "valid": true,
            "up_actions": [{"type":"SendKeys","keys":"VolumeUp"}],
            "down_actions": [{"type":"SendKeys","keys":"VolumeDown"}],
            "press_actions": [{"type":"SendKeys","keys":"VolumeMute"}]
        }
    }"#,
    )
    .unwrap();
    assert_eq!(old.volume, VolumeConfig::default());
    assert!(!old.app_volume && !old.monitor_brightness && !old.taskbar_switch);
    assert!(
        matches!(old.left.up_actions.as_slice(), [Action::SendKeys { keys }] if keys == "VolumeUp")
    );
    assert!(
        matches!(old.left.down_actions.as_slice(), [Action::SendKeys { keys }] if keys == "VolumeDown")
    );
    assert!(
        matches!(old.left.press_actions.as_slice(), [Action::SendKeys { keys }] if keys == "VolumeMute")
    );
    assert!(serde_json::from_str::<VolumeOp>(r#"{"WheelSteps":3}"#).is_err());
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CornerBinding {
    pub name: String,
    pub valid: bool,
    pub actions: Vec<Action>,
}

impl Default for CornerBinding {
    fn default() -> Self {
        Self {
            name: "未命名触发角".into(),
            valid: false,
            actions: vec![],
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HotCornerConfig {
    pub top_left: CornerBinding,
    pub top_right: CornerBinding,
    pub bottom_left: CornerBinding,
    pub bottom_right: CornerBinding,
    pub corner_size_dp: u32,
    pub dwell_ms: u64,
    pub cooldown_ms: u64,
    #[serde(default, skip_serializing)]
    pub pause_in_fullscreen: Option<bool>,
    pub excluded_apps: Vec<String>,
}

impl Default for HotCornerConfig {
    fn default() -> Self {
        let keys = |k: &str| vec![Action::SendKeys { keys: k.into() }];
        Self {
            top_left: CornerBinding {
                name: "切换任务视图".into(),
                valid: true,
                actions: keys("Win+Tab"),
            },
            top_right: CornerBinding {
                name: "关闭当前程序".into(),
                valid: false,
                actions: keys("Alt+F4"),
            },
            bottom_left: CornerBinding {
                name: "开始菜单".into(),
                valid: true,
                actions: keys("Win"),
            },
            bottom_right: CornerBinding {
                name: "显示桌面".into(),
                valid: true,
                actions: keys("Win+D"),
            },
            corner_size_dp: 8,
            dwell_ms: 180,
            cooldown_ms: 800,
            pause_in_fullscreen: None,
            excluded_apps: vec![],
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowEnhanceConfig {
    pub snap: crate::enhance::window_enhance::SnapConfig,
    pub alt_drag: bool,
    pub alt_resize: bool,
    pub wheel_through: bool,
    pub wheel_natural: bool,
    #[serde(default, skip_serializing)]
    pub pause_in_fullscreen: Option<bool>,
    pub excluded_apps: Vec<String>,
}

impl Default for WindowEnhanceConfig {
    fn default() -> Self {
        Self {
            snap: Default::default(),
            alt_drag: true,
            alt_resize: true,
            wheel_through: false,
            wheel_natural: false,
            pause_in_fullscreen: None,
            excluded_apps: vec![],
        }
    }
}

pub type DisplayCombination = BTreeMap<String, String>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowSlot {
    pub program: String,
    pub class_name: String,
    pub monitor: String,
    pub work: [i32; 2],
    pub offset: [i32; 2],
    pub size: [i32; 2],
    pub maximized: bool,
    pub choose_window: bool,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RecordingPrivacy {
    pub restore: BTreeMap<ModuleId, bool>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClipboardConfig {
    pub max_items: usize,
    pub max_chars: usize,
    pub excluded_apps: Vec<String>,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            max_items: 24,
            max_chars: 16384,
            excluded_apps: vec![
                "KeePass.exe".into(),
                "1Password.exe".into(),
                "Bitwarden.exe".into(),
            ],
        }
    }
}
fn yes() -> bool {
    true
}

pub fn item(label: &str, action: Action) -> RadialItem {
    RadialItem::Action {
        label: label.into(),
        action,
        disabled: false,
    }
}
fn page(name: &str, items: Vec<RadialItem>) -> Page {
    Page {
        name: name.into(),
        sectors: 6,
        items,
    }
}
fn submenu(label: &str, items: Vec<RadialItem>) -> RadialItem {
    RadialItem::SubMenu {
        label: label.into(),
        pages: vec![page(label, items)],
    }
}
pub fn launch(label: &str, path: &str) -> RadialItem {
    item(
        label,
        Action::LaunchOrSwitch {
            path: path.into(),
            args: String::new(),
            working_dir: String::new(),
            admin: false,
            switch_if_running: true,
            toggle_minimize: true,
            process_name: match path {
                "wt.exe" => Some("WindowsTerminal.exe".into()),
                "calc.exe" => Some("CalculatorApp.exe".into()),
                _ => None,
            },
        },
    )
}

impl Default for Config {
    fn default() -> Self {
        use Internal::*;
        use WindowOp::*;
        let keys = |label, keys: &str| item(label, Action::SendKeys { keys: keys.into() });
        let op = |label, op| item(label, Action::WindowOp { op });
        let internal = |label, command| item(label, Action::Internal { command });
        let main = page(
            "灵控主盘",
            vec![
                op("窗口置顶", ToggleTopMost),
                item(
                    "搜选中文字",
                    Action::OpenUrl {
                        url: "https://www.bing.com/search?q=%selection%".into(),
                    },
                ),
                keys("系统截图", "Win+Shift+S"),
                submenu(
                    "常用程序",
                    vec![
                        launch("终端", "wt.exe"),
                        launch("记事本", "notepad.exe"),
                        launch("计算器", "calc.exe"),
                        launch("资源管理器", "explorer.exe"),
                        launch("任务管理器", "taskmgr.exe"),
                        op("定位程序", LocateExecutable),
                    ],
                ),
                RadialItem::SubMenu {
                    label: "窗口与系统".into(),
                    pages: vec![
                        page(
                            "窗口与系统",
                            vec![
                                RadialItem::DynamicSubMenu {
                                    label: "活跃窗口".into(),
                                    kind: DynamicMenuKind::ActiveWindows,
                                },
                                op("跨屏移动", MoveToNextMonitor),
                                op("窗口半透明", CycleOpacity),
                                keys("静音切换", "VolumeMute"),
                                keys("播放暂停", "MediaPlayPause"),
                                op("最小化", Minimize),
                            ],
                        ),
                        page(
                            "效率扩展",
                            vec![
                                RadialItem::DynamicSubMenu {
                                    label: "剪贴板历史".into(),
                                    kind: DynamicMenuKind::ClipboardHistory,
                                },
                                RadialItem::DynamicSubMenu {
                                    label: "模块开关".into(),
                                    kind: DynamicMenuKind::ModuleToggles,
                                },
                                internal("设置中心", OpenSettings),
                                op("关闭同类", CloseSimilar),
                                internal("排除手势", ExcludeCurrentApp),
                                op("最大化", ToggleMaximize),
                            ],
                        ),
                    ],
                },
                submenu(
                    "MouseInc-X",
                    vec![
                        item(
                            "指针放大",
                            Action::ToggleModule {
                                module: ModuleId::PointerLocator,
                            },
                        ),
                        internal("定位样式", TogglePointerStyle),
                        internal("重载配置", ReloadConfig),
                        internal("打开配置", OpenConfigFile),
                        internal("暂停全部", PauseAll),
                        internal("退出", Exit),
                    ],
                ),
            ],
        );
        let edit = page(
            "快捷编辑",
            vec![
                keys("复制", "Ctrl+C"),
                keys("粘贴", "Ctrl+V"),
                keys("撤销", "Ctrl+Z"),
                keys("前进", "Alt+Right"),
                keys("后退", "Alt+Left"),
                item(
                    "常用片段",
                    Action::PasteSnippet {
                        text: "收到，谢谢！".into(),
                    },
                ),
            ],
        );
        let browser = page(
            "浏览器",
            vec![
                keys("新建标签", "Ctrl+T"),
                keys("恢复标签", "Ctrl+Shift+T"),
                keys("关闭标签", "Ctrl+W"),
                keys("前进", "Alt+Right"),
                keys("后退", "Alt+Left"),
                keys("地址栏", "Ctrl+L"),
            ],
        );
        Self {
            schema_version: 1,
            setup_pending: false,
            modules: ModuleId::defaults(),
            uninstalled: BTreeSet::from([ModuleId::BongoCat]),
            extensions: Vec::new(),
            pointer: PointerConfig::default(),
            radial: RadialConfig {
                hotkey: "Alt+Space".into(),
                mode: Mode::Auto,
                light_theme: false,
                profiles: BTreeMap::from([(
                    "browser".into(),
                    vec![main.clone(), edit.clone(), browser],
                )]),
                pages: vec![main, edit],
            },
            gesture: GestureConfig::default(),
            gesture_packs: vec![],
            hotkeys: HotkeysConfig::default(),
            wheel_edge: WheelEdgeConfig::default(),
            hot_corner: HotCornerConfig::default(),
            window_enhance: WindowEnhanceConfig::default(),
            window_layouts: BTreeMap::new(),
            layout_displays: BTreeMap::new(),
            clipboard: ClipboardConfig::default(),
            recording_privacy: None,
            demo_shortcuts: BTreeSet::new(),
            live_echo: Default::default(),
            drag_tools: Default::default(),
            panel_hotkey: String::new(),
            scenarios: BTreeMap::new(),
            displays: BTreeMap::new(),
            tray_pins: Vec::new(),
            pet: PetConfig::default(),
            pet_library: Default::default(),
            theme: ThemeConfig::default(),
            fullscreen_pause: FullscreenPauseConfig::default(),
            agent: AgentConfig::default(),
            app_profiles: BTreeMap::from([(
                "msedge.exe".into(),
                AppPolicy {
                    profile_id: Some("browser".into()),
                    ..Default::default()
                },
            )]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PointerConfig, PointerSensitivityPreset, VolumeConfig, VolumeOsdMode};

    #[test]
    fn volume_config_preserves_legacy_show_osd_and_supports_osd_mode() {
        let legacy_off: VolumeConfig = serde_json::from_str(r#"{"show_osd":false}"#).unwrap();
        assert!(!legacy_off.show_osd);
        assert_eq!(legacy_off.osd_mode, VolumeOsdMode::Off);
        assert_eq!(legacy_off.effective_osd_mode(), VolumeOsdMode::Off);

        let legacy_on: VolumeConfig = serde_json::from_str(r#"{"show_osd":true}"#).unwrap();
        assert_eq!(legacy_on.osd_mode, VolumeOsdMode::Native);
        assert_eq!(legacy_on.effective_osd_mode(), VolumeOsdMode::Native);
        assert_eq!(legacy_on.cold_start_ms, 0);
        assert!(
            serde_json::to_value(&legacy_on)
                .unwrap()
                .get("cold_start_ms")
                .is_none()
        );
        for step_percent in [1, 5] {
            let mut volume = VolumeConfig {
                step_percent,
                cold_start_ms: 80,
                ..legacy_on.clone()
            };
            assert_eq!(volume.effective_osd_mode(), VolumeOsdMode::Compact);
            let value = serde_json::to_value(&volume).unwrap();
            assert_eq!(
                serde_json::from_value::<VolumeConfig>(value).unwrap(),
                volume
            );
            volume.step_percent = 2;
            assert_eq!(volume.effective_osd_mode(), VolumeOsdMode::Native);
        }

        let compact: VolumeConfig = serde_json::from_str(r#"{"osd_mode":"Compact"}"#).unwrap();
        assert_eq!(compact.effective_osd_mode(), VolumeOsdMode::Compact);

        let toggled = VolumeConfig {
            show_osd: false,
            ..Default::default()
        };
        assert_eq!(toggled.effective_osd_mode(), VolumeOsdMode::Off);

        assert!(serde_json::from_str::<VolumeConfig>(r#"{"unknown":1}"#).is_err());
    }

    #[test]
    fn sensitivity_presets_distinguish_custom_thresholds_and_shake_windows() {
        let mut pointer = PointerConfig::default();
        pointer.excluded_apps.push("game.exe".into());
        for preset in PointerSensitivityPreset::ALL {
            preset.apply(&mut pointer);
            assert_eq!(PointerSensitivityPreset::detect(&pointer), Some(preset));
            pointer.fast_move_ratio -= 0.01;
            assert_eq!(PointerSensitivityPreset::detect(&pointer), None);
            preset.apply(&mut pointer);
            pointer.shake_window_ms += 1;
            assert_eq!(PointerSensitivityPreset::detect(&pointer), None);
        }
    }
}
