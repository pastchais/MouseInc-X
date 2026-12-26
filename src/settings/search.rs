use crate::{
    config::{Action, Config, Page, RadialItem, ThemeAppearance, ThemePreset},
    modules::ModuleId,
    presentation::Operation,
};
pub(crate) fn process_key(name: &str) -> Option<String> {
    let name = name.trim().to_lowercase();
    (name.len() > 4
        && name.ends_with(".exe")
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']))
    .then_some(name)
}

pub const PAGES: [&str; 15] = [
    "模块总览",
    ModuleId::RadialMenu.label(),
    ModuleId::PointerLocator.label(),
    "应用规则",
    ModuleId::MouseGesture.label(),
    "效率增强",
    "偏好设置",
    "Agent 接入",
    "桌面练习",
    "扩展与集成",
    "关于",
    ModuleId::LiveEcho.label(),
    ModuleId::BongoCat.label(),
    ModuleId::SuperDrag.label(),
    ModuleId::SelectionBar.label(),
];
pub const PRESENTATION: usize = 11;
pub const ABOUT: usize = 10;
pub const BONGOCAT: usize = 12;
pub const SUPER_DRAG: usize = 13;
pub const SELECTION_BAR: usize = 14;
pub const NAV_GROUPS: [(&str, &[usize]); 5] = [
    ("鼠标核心", &[2, 1, 4, 3]),
    ("桌面交互", &[5]),
    ("可选扩展", &[SUPER_DRAG, SELECTION_BAR]),
    ("反馈集成", &[PRESENTATION, BONGOCAT]),
    ("应用与配置", &[9, 7, 6]),
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModuleIcon {
    Page,
    Hotkeys,
    WheelEdge,
    HotCorner,
    WindowEnhance,
    ClipboardTools,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModuleRoute {
    Page(usize),
    Enhancement(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ModuleNavigation {
    pub(super) id: ModuleId,
    pub(super) route: ModuleRoute,
    pub(super) icon: ModuleIcon,
}

pub(super) const MODULE_NAVIGATION: [ModuleNavigation; ModuleId::AVAILABLE.len()] = [
    ModuleNavigation {
        id: ModuleId::PointerLocator,
        route: ModuleRoute::Page(2),
        icon: ModuleIcon::Page,
    },
    ModuleNavigation {
        id: ModuleId::RadialMenu,
        route: ModuleRoute::Page(1),
        icon: ModuleIcon::Page,
    },
    ModuleNavigation {
        id: ModuleId::MouseGesture,
        route: ModuleRoute::Page(4),
        icon: ModuleIcon::Page,
    },
    ModuleNavigation {
        id: ModuleId::Hotkeys,
        route: ModuleRoute::Enhancement(0),
        icon: ModuleIcon::Hotkeys,
    },
    ModuleNavigation {
        id: ModuleId::WheelEdge,
        route: ModuleRoute::Enhancement(1),
        icon: ModuleIcon::WheelEdge,
    },
    ModuleNavigation {
        id: ModuleId::HotCorner,
        route: ModuleRoute::Enhancement(2),
        icon: ModuleIcon::HotCorner,
    },
    ModuleNavigation {
        id: ModuleId::WindowEnhance,
        route: ModuleRoute::Enhancement(3),
        icon: ModuleIcon::WindowEnhance,
    },
    ModuleNavigation {
        id: ModuleId::ClipboardTools,
        route: ModuleRoute::Enhancement(4),
        icon: ModuleIcon::ClipboardTools,
    },
    ModuleNavigation {
        id: ModuleId::LiveEcho,
        route: ModuleRoute::Page(PRESENTATION),
        icon: ModuleIcon::Page,
    },
    ModuleNavigation {
        id: ModuleId::BongoCat,
        route: ModuleRoute::Page(BONGOCAT),
        icon: ModuleIcon::Page,
    },
    ModuleNavigation {
        id: ModuleId::SuperDrag,
        route: ModuleRoute::Page(SUPER_DRAG),
        icon: ModuleIcon::Page,
    },
    ModuleNavigation {
        id: ModuleId::SelectionBar,
        route: ModuleRoute::Page(SELECTION_BAR),
        icon: ModuleIcon::Page,
    },
];

pub(super) fn module_navigation(id: ModuleId) -> &'static ModuleNavigation {
    MODULE_NAVIGATION
        .iter()
        .find(|navigation| navigation.id == id)
        .expect("模块导航元数据缺失")
}

pub(super) fn module_target(id: ModuleId) -> Target {
    let navigation = module_navigation(id);
    match navigation.route {
        ModuleRoute::Enhancement(tab) => Target::Enhancement { tab, item: 0 },
        ModuleRoute::Page(page) => Target::Page(page),
    }
}

// 侧栏「扩展与集成」分组只列出已安装的可选扩展与集成；增删模块后随 draft.installed 即时变化。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ExtensionNavItem {
    pub id: ModuleId,
    pub target: Target,
}

pub(super) const EXTENSION_NAV: [ModuleId; 5] = [
    ModuleId::SuperDrag,
    ModuleId::SelectionBar,
    ModuleId::LiveEcho,
    ModuleId::ClipboardTools,
    ModuleId::BongoCat,
];

pub(super) fn extension_nav_items(cfg: &Config) -> Vec<ExtensionNavItem> {
    EXTENSION_NAV
        .into_iter()
        .filter(|id| cfg.installed(*id))
        .map(|id| ExtensionNavItem {
            id,
            target: module_target(id),
        })
        .collect()
}

pub(super) fn enhancement_modules() -> impl Iterator<Item = ModuleId> + 'static {
    MODULE_NAVIGATION
        .into_iter()
        .filter_map(|navigation| match navigation.route {
            ModuleRoute::Enhancement(_) => Some(navigation.id),
            ModuleRoute::Page(_) => None,
        })
}

pub(super) fn enhancement_module(tab: usize) -> Option<ModuleId> {
    MODULE_NAVIGATION
        .into_iter()
        .find(|navigation| navigation.route == ModuleRoute::Enhancement(tab))
        .map(|navigation| navigation.id)
}

pub(super) fn module_on_page(page: usize) -> Option<ModuleId> {
    MODULE_NAVIGATION
        .iter()
        .find(|navigation| navigation.route == ModuleRoute::Page(page))
        .map(|navigation| navigation.id)
}

pub fn page_available(cfg: &Config, view: usize, subtab: Option<usize>) -> bool {
    if view == 5 {
        return match subtab {
            Some(tab) => enhancement_module(tab).is_some_and(|id| cfg.installed(id)),
            None => enhancement_modules().any(|id| cfg.installed(id)),
        };
    }
    if let Some(id) = module_on_page(view) {
        return cfg.installed(id);
    }
    matches!(view, 0 | 3 | 6..=9 | ABOUT)
}
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Position {
    pub profile: Option<String>,
    pub parents: Vec<(usize, usize)>,
    pub page: usize,
    pub slot: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Fullscreen,
    Scenarios,
    Backups,
    Storage,
    Setup,
    GesturePacks,
    PathCheck,
    WindowLayouts,
    RecordingPrivacy,
    Sharing,
    Startup,
    Volume,
    PetInstall,
    PetModels,
    PetPresets,
    PetPlacement,
    PetDisplay,
    PetInput,
    PetWindow,
    PetBehaviors,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    ToggleModule(ModuleId),
    CoreStart,
    CorePause,
    CoreResume,
    Appearance(ThemeAppearance),
    ThemePreset(ThemePreset),
    Scenario(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Setting(Setting),
    Command(Command),
    Page(usize),
    Manage,
    Radial(Position),
    RadialOptions,
    PointerAdvanced,
    NewProfile,
    App(String),
    AppTrial(String),
    InheritedGesture { app: String, rule: usize },
    Gesture { scope: usize, rule: Option<usize> },
    Template(Option<usize>),
    GestureTriggers,
    InputDiagnosis,
    GestureAdvanced,
    Enhancement { tab: usize, item: usize },
    Json,
    AvailableExtensions,
    CustomExtensions,
    Extension(usize),
}

impl Target {
    pub fn view(&self) -> usize {
        match self {
            Self::Page(view) => *view,
            Self::Setting(
                Setting::PathCheck
                | Setting::RecordingPrivacy
                | Setting::Sharing
                | Setting::Fullscreen
                | Setting::Scenarios
                | Setting::Backups
                | Setting::Storage
                | Setting::Setup,
            ) => 6,
            Self::Setting(Setting::GesturePacks) => 4,
            Self::Setting(Setting::Startup) => ABOUT,
            Self::Setting(Setting::Volume | Setting::WindowLayouts) => 5,
            Self::Setting(Setting::PetInstall) => 9,
            Self::Setting(_) => BONGOCAT,
            Self::Command(Command::ToggleModule(id)) => module_target(*id).view(),
            Self::Command(Command::CoreStart | Command::CorePause | Command::CoreResume) => 0,
            Self::Command(Command::Appearance(_) | Command::ThemePreset(_)) => 6,
            Self::Command(Command::Scenario(_)) => 6,
            Self::Manage => 0,
            Self::Radial(_) | Self::RadialOptions | Self::NewProfile => 1,
            Self::PointerAdvanced => 2,
            Self::App(_) => 3,
            Self::AppTrial(_)
            | Self::InheritedGesture { .. }
            | Self::Gesture { .. }
            | Self::Template(_)
            | Self::GestureTriggers
            | Self::InputDiagnosis
            | Self::GestureAdvanced => 4,
            Self::Enhancement { .. } => 5,
            Self::Json => 6,
            Self::AvailableExtensions | Self::CustomExtensions | Self::Extension(_) => 9,
        }
    }
}

#[derive(Clone)]
pub struct Hit {
    pub title: String,
    pub target: Target,
    keywords: String,
}

impl Hit {
    fn matches_terms(&self, words: &[&str]) -> bool {
        words.iter().all(|word| {
            if !word.contains('+') {
                return self.keywords.contains(word);
            }
            let (source, output) = self
                .keywords
                .split_once(" · 执行 ")
                .unwrap_or((&self.keywords, ""));
            let field = if words.contains(&"触发") {
                source
            } else if words.contains(&"执行") {
                output
            } else {
                &self.keywords
            };
            field.split_whitespace().any(|part| part == *word)
        })
    }

    #[cfg(feature = "settings-ui")]
    pub(super) fn toggle_module(&self) -> Option<ModuleId> {
        match &self.target {
            Target::Page(view) => module_on_page(*view),
            Target::Enhancement { tab, .. } => enhancement_module(*tab),
            Target::Command(Command::ToggleModule(id)) => Some(*id),
            _ => None,
        }
    }
}

fn chord_label(keys: &str) -> Option<String> {
    let chord = crate::actions::hotkey_parse::parse(keys).ok()?;
    let mut label = String::new();
    for (mask, name) in [(2, "Ctrl+"), (1, "Alt+"), (4, "Shift+"), (8, "Win+")] {
        if chord.modifiers & mask != 0 {
            label.push_str(name);
        }
    }
    let key = keys.rsplit('+').next()?.trim().to_ascii_uppercase();
    label.push_str(match chord.key {
        27 => "Esc",
        33 => "PgUp",
        34 => "PgDn",
        44 => "PrtSc",
        45 => "Insert",
        46 => "Delete",
        166 => "BrowserBack",
        167 => "BrowserForward",
        _ => &key,
    });
    Some(label)
}

fn normalize_query(query: &str) -> String {
    if !query.contains('+') {
        return query.trim().to_lowercase();
    }
    let compact = query
        .split('+')
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("+");
    compact
        .split_whitespace()
        .map(|word| chord_label(word).unwrap_or_else(|| word.to_owned()))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn describe_actions(title: &mut String, actions: &[Action]) {
    for action in actions {
        let label = match action {
            Action::Sequence { steps } => {
                describe_actions(title, steps);
                continue;
            }
            Action::Delay { .. } => continue,
            Action::SendKeys { keys } => {
                let Some(keys) = chord_label(keys) else {
                    continue;
                };
                match Operation::binding(&keys) {
                    Operation::SendKeys => keys,
                    operation => format!("{} {keys}", operation.label()),
                }
            }
            Action::SystemVolume { op } => op.label().into(),
            _ => Operation::from_action(action, None).label(),
        };
        title.push_str(if title.is_empty() {
            " · 执行 "
        } else {
            " → "
        });
        title.push_str(&label);
    }
}

fn source_title(mut title: String, active: bool, actions: &[Action]) -> String {
    if !active {
        title.insert_str(0, "已停用 · ");
    }
    let mut output = String::new();
    describe_actions(&mut output, actions);
    title.push_str(&output);
    title
}

fn item_pinyin(label: &str) -> &'static str {
    match label {
        "系统截图" | "截图" => "xitong jietu jietu jt 截图",
        "窗口置顶" | "置顶" => "chuangkou zhiding zhiding zt zd 置顶",
        "录屏" | "屏幕录制" => "luping lp 录制",
        _ => "",
    }
}

fn module_pinyin(id: ModuleId) -> &'static str {
    match id {
        ModuleId::PointerLocator => "zhizhen dingwei zzdw zhizhen zz",
        ModuleId::RadialMenu => "yuanpan caidan ypcd yuanpan yp",
        ModuleId::MouseGesture => "shubiao shoushi sbss shoushi ss",
        ModuleId::Hotkeys => "rejian kuaijiejian rj kjj",
        ModuleId::WheelEdge => "bianyuan gunlun bygl lun gd gundong",
        ModuleId::HotCorner => "chufajiao cfj jiao",
        ModuleId::WindowEnhance => "chuangkou zengqiang ckzq chuangkou",
        ModuleId::ClipboardTools => "jiantieban gongju jtb gj",
        ModuleId::LiveEcho => "jianshu huixian jshx huixian",
        ModuleId::BongoCat => "zhuochong zc zhuo chong",
        ModuleId::SuperDrag => "tuozhuai tuozai zhancun tzzc",
        ModuleId::SelectionBar => "huaci gongjulan hcgjl xuanzhong",
    }
}

// 索引只在打开搜索时构建。输入和方向键共用同一组结果与目标索引。
#[derive(Default)]
pub struct Index {
    pub entries: Vec<Hit>,
    shortcuts: usize,
    applications: std::ops::Range<usize>,
    global_gestures: std::ops::Range<usize>,
    fixed: usize,
}

impl Index {
    fn add(&mut self, title: impl Into<String>, target: Target, aliases: &str) {
        let title = title.into();
        let keywords = format!("{title} {} {aliases}", PAGES[target.view()]).to_lowercase();
        self.entries.push(Hit {
            title,
            target,
            keywords,
        });
    }

    fn sectors(&mut self, pages: &[Page], base: &Position, trail: &str) {
        for (page, p) in pages.iter().enumerate() {
            for (slot, item) in p.items.iter().enumerate() {
                let pos = Position {
                    page,
                    slot,
                    ..base.clone()
                };
                let mut title = format!(
                    "{} · {trail} › {} › 第 {} 格",
                    item.label(),
                    p.name,
                    slot + 1
                );
                if let RadialItem::Action {
                    action, disabled, ..
                } = item
                {
                    title = source_title(title, !disabled, std::slice::from_ref(action));
                }
                if let RadialItem::SubMenu { pages, .. } = item {
                    let mut nested = pos.clone();
                    nested.parents.push((page, slot));
                    self.sectors(
                        pages,
                        &nested,
                        &format!("{trail} › {} › {}", p.name, item.label()),
                    );
                }
                self.add(
                    title,
                    Target::Radial(pos),
                    &format!("扇区 {}", item_pinyin(item.label())),
                );
            }
        }
    }

    pub fn new(cfg: &Config) -> Self {
        use self::Setting as Field;
        use crate::search::Command as SearchCommand;
        use Target::*;
        let mut index = Self::default();
        let grouped = NAV_GROUPS
            .into_iter()
            .flat_map(|(_, views)| views.iter().copied());
        for view in [0, 8, ABOUT].into_iter().chain(grouped) {
            if page_available(cfg, view, None) {
                let aliases = match view {
                    0 => "功能模块 mokuai zonglan mkzl zonglan",
                    1 => "RadialMenu yuanpan caidan yp ypcd yuanpan cd 圆盘菜单",
                    ABOUT => {
                        "关于 更新 软件更新 版本 优化线路 代理 回滚 回退 日志 诊断 诊断包 GitHub 发布记录 guanyu gy guan yu gengxin gx"
                    }
                    2 => "PointerLocator 鼠标放大 zhizhen dingwei zzdw zhizhen zz 指针定位",
                    4 => {
                        "MouseGesture 手势包 预设 相似轨迹 重复绑定 手势冲突 shubiao shoushi sbss shoushi ss shoushi"
                    }
                    3 => {
                        "应用方案 复制 共享 自动场景 应用规则诊断 生效来源 yingyong guize yy gz yingyong"
                    }
                    6 => {
                        "外观与主题 外观与配置 保存前检查 冲突 场景 工作 游戏 录屏隐私保护 模块导入导出 分享 强调色 waiguan peizhi wgpz waiguan zhuti wgzt zhuti luping lp pianhao phsz"
                    }
                    BONGOCAT => {
                        "桌宠 Live2D 模型 键鼠 键盘 手柄 大小 位置 不透明度 帧率 置顶 窗口置顶 鼠标穿透 跟随指针 镜像 空闲隐藏 全屏时隐藏桌宠 zhuochong zc zhuo chong zhiding zd"
                    }
                    9 => "已安装 kuozhan jicheng kzjc kuozhan 扩展",
                    SUPER_DRAG => {
                        "拖拽暂存 超级拖拽 拖动 文字 链接 文件 搜索 多选 锁定 失效 批量重新定位 找回 暂存舱 tuozhuai tuozai zhancun tzzc tz"
                    }
                    SELECTION_BAR => "选中 复制 搜索 huaci gongjulan hcgjl hc 划词",
                    PRESENTATION => {
                        "LiveEcho 演示快捷键 组合键 手势 鼠标 屏幕显示 键帽 试按 字体 颜色 停留时间 jianshu huixian jshx huixian 回显"
                    }
                    7 => {
                        "MCP 服务器 Skill 后台无打扰 后台窗口控制 复制 MCP JSON agent jieru jr 接入"
                    }
                    8 => "试用 体验 zhuomian lianxi zmlx 练习",
                    _ => "",
                };
                index.add(PAGES[view], Page(view), aliases);
            }
        }
        index.shortcuts = index.entries.len();
        index.add(
            "开机自启",
            Setting(Field::Startup),
            "开机启动 登录时启动 自动启动 自启动 系统启动项 Windows startup autostart kaiji ziqi kjzq",
        );
        if cfg.installed(ModuleId::WheelEdge) {
            index.add("音量反馈", Setting(Field::Volume),
                "试听 音量调节提示音 音量提示音 音效 每格音量 步长 显示方式 系统原生 紧凑浮层 变化提示音 泡泡 清脆 系统默认 自定义提示音 WAV 静音时播放提示音 解除静音时提示 冷启动前导 声音 首声 yinliang fankui yl ylfk");
        }
        if cfg.installed(ModuleId::BongoCat) {
            for (field, title, keywords) in [
                (
                    Field::PetModels,
                    "桌宠模型",
                    "添加模型 导入本地模型 重新定位 模型目录 Live2D model3 键鼠 键盘 手柄 zhuochong moxing zcmx",
                ),
                (
                    Field::PetPresets,
                    "桌宠预设",
                    "保存预设 切换预设 复制预设 重命名 场景 zhuochong yushe zcys",
                ),
                (
                    Field::PetPlacement,
                    "桌宠位置",
                    "显示器 自由位置 记住拖动位置 回到屏内 水平位置 垂直位置 zhuochong weizhi zcwz",
                ),
                (
                    Field::PetDisplay,
                    "桌宠显示",
                    "大小 缩放 不透明度 帧率上限 水平镜像 zhuochong xianshi zcxs",
                ),
                (
                    Field::PetInput,
                    "桌宠互动",
                    "跟随指针 反转水平跟随 反转垂直跟随 键盘响应 手柄响应 显示所有按键 zhuochong hudong zchd",
                ),
                (
                    Field::PetWindow,
                    "桌宠窗口",
                    "窗口置顶 鼠标穿透 临时交互键 悬停时隐藏 悬停延迟 空闲时隐藏 空闲时间 全屏时隐藏桌宠 zhuochong chuangkou zcck zhiding zd",
                ),
                (
                    Field::PetBehaviors,
                    "表情与动作",
                    "随机表现 随机间隔 试播 表情 动作音效 biaoqing dongzuo bqdz",
                ),
            ] {
                index.add(title, Setting(field), keywords);
            }
        } else {
            index.add(
                "添加桌宠",
                Setting(Field::PetInstall),
                "BongoCat Live2D 桌宠 zhuochong zc",
            );
        }
        index.add(
            "管理模块",
            Manage,
            "添加 移除 启用 停用 托盘置顶 zhiding zd guanli mokuai glmk",
        );
        index.add(
            "按应用设置开关",
            Page(3),
            "分模块策略 强制开启 强制关闭 运行中选择 anyingyong yingyong guize aykg",
        );
        index.add("主题与外观", Page(6), "主题外观 waiguan zhuti ztwg zhuti");
        index.add(
            "起始配置",
            Setting(Field::Setup),
            "新手引导 初始化 校准 qishi peizhi qspz",
        );
        index.add(
            "切换场景",
            Setting(Field::Scenarios),
            "工作 游戏 录屏 场景管理 changjing",
        );
        index.add(
            "备份与恢复",
            Setting(Field::Backups),
            "自动备份与恢复 恢复默认 配置差异 导入 MouseInc 配置 beifen huifu bf",
        );
        index.add(
            "全屏自动暂停",
            Setting(Field::Fullscreen),
            "运行行为 全屏例外 全屏例外应用 退出全屏后自动恢复 全屏时隐藏桌宠 quanping zidong zanting qpzdzt",
        );
        index.add(
            "数据与存储",
            Setting(Field::Storage),
            "更改位置 自定义目录 便携目录 默认目录 清理缓存 恢复默认位置 打开目录 shuju cunchu sjcc",
        );
        if cfg.installed(ModuleId::WindowEnhance) {
            index.add(
                "窗口布局快照",
                Setting(Field::WindowLayouts),
                "保存布局 恢复布局 显示器组合 关联屏幕 推荐布局 多屏 窗口位置 kuai zhao",
            );
        }
        index.add(
            "配置体检",
            Setting(Field::PathCheck),
            "检查路径 失效 程序路径 重定位 修复 tijian",
        );
        index.add(
            "录屏隐私保护",
            Setting(Field::RecordingPrivacy),
            "录屏保护 保护名单 允许的快捷键 隐私模式",
        );
        index.add(
            "分享功能包",
            Setting(Field::Sharing),
            "逐项合并 导出 分享包 导入",
        );
        index.add("JSON 预览", Json, "预览 JSON json yulan 高级配置 草稿");
        index.add("可用扩展", AvailableExtensions, "安装扩展 kuozhan kz");
        index.add(
            "自定义扩展",
            CustomExtensions,
            "动作扩展 添加扩展 删除扩展 zidingyi kuozhan zdykz",
        );
        for (preset, alias) in [
            (
                ThemePreset::Graphite,
                "曜石青 石墨精密 graphite zhuti yushe ztys",
            ),
            (
                ThemePreset::Tactile,
                "素陶暖 工业机械 tactile zhuti yushe ztys",
            ),
            (
                ThemePreset::Fluent,
                "霜雾银 win11 清透 fluent zhuti yushe ztys",
            ),
        ] {
            index.add(
                format!("主题预设 › {}", preset.label()),
                Target::Command(SearchCommand::ThemePreset(preset)),
                alias,
            );
        }
        for name in cfg.app_profiles.keys() {
            index.add(name.clone(), App(name.clone()), "应用进程");
        }
        for (i, ext) in cfg.extensions.iter().enumerate() {
            index.add(ext.name.clone(), Extension(i), "托盘");
        }
        if cfg.installed(ModuleId::PointerLocator) {
            index.add(
                "自动校准快甩",
                Page(2),
                "快速移动放大 波形 防误触 zhizhen zzdw 指针",
            );
            index.add(
                "灵敏度预设",
                Page(2),
                "沉稳防误触 均衡 高灵敏 lingmindu lmdys",
            );
            index.add(
                "摇动定位与全屏暂停",
                Page(2),
                "来回摇动定位 全屏自动暂停 yaodong dingwei yd",
            );
            index.add(
                "定位效果与放大倍率",
                Page(2),
                "最大放大倍率 max_scale 视觉样式 光环 dingwei xiaoguo dwxg fangda",
            );
            index.add(
                "快甩阈值与摇动幅度",
                PointerAdvanced,
                "快甩灵敏度 fast_move_ratio 折返 kuaisi yuzhi ksyz",
            );
            index.add(
                "高级时间参数",
                PointerAdvanced,
                "window_ms shake_window_ms grow_ms hold_ms shrink_ms 快甩判定窗口 gaoji shijian gjks",
            );
            index.add("排除应用", PointerAdvanced, "白名单 paichu yingyong pcyy");
        }
        if cfg.installed(ModuleId::MouseGesture) {
            index.add(
                "手势试画与模板",
                Template(None),
                "手势模板 手绘试画 导出 GIF 动图 继承全局 覆写 冲突 Sign shoushi muban ss mb 试画",
            );
            index.add(
                "手势触发键",
                GestureTriggers,
                "侧键 中键 修饰键 触发键与设置 chufajian cfj",
            );
            index.add(
                "按键诊断",
                InputDiagnosis,
                "查绑定 手势冲突 触发键诊断 Alt+右键 窗口缩放 侧键冲突 X1 X2 单击 双击 长按",
            );
            index.add(
                "识别与轨迹设置",
                GestureAdvanced,
                "识别与外观 高级 手势灵敏度 轨迹 排除应用 shibie guiji sbgj",
            );
            index.add(
                "手势包",
                Setting(Field::GesturePacks),
                "套用手势包 通用简易 浏览器手势包",
            );
            for (i, template) in cfg.gesture.templates.iter().enumerate() {
                index.add(
                    format!("{} · 模板", template.sign),
                    Template(Some(i)),
                    "手势模板",
                );
            }
            let start = index.entries.len();
            for (i, rule) in cfg.gesture.global_rules.iter().enumerate() {
                index.add(
                    source_title(
                        format!("{} · {} · 全局", rule.name, rule.sign),
                        rule.valid,
                        &rule.actions,
                    ),
                    Gesture {
                        scope: 0,
                        rule: Some(i),
                    },
                    "全局规则",
                );
            }
            index.global_gestures = start..index.entries.len();
            for (i, group) in cfg.gesture.app_groups.iter().enumerate() {
                let scope = i + 1;
                let apps = group.match_apps.join(" ");
                let scope_label = match group.match_apps.as_slice() {
                    [] => group.name.clone(),
                    [only] => format!("{} · {only}", group.name),
                    [first, ..] => format!(
                        "{} · {first} 等 {} 个应用",
                        group.name,
                        group.match_apps.len()
                    ),
                };
                index.add(
                    format!("{} · 应用组", group.name),
                    Gesture { scope, rule: None },
                    &apps,
                );
                for (j, rule) in group.rules.iter().enumerate() {
                    index.add(
                        source_title(
                            format!("{} · {} · {scope_label}", rule.name, rule.sign),
                            rule.valid,
                            &rule.actions,
                        ),
                        Gesture {
                            scope,
                            rule: Some(j),
                        },
                        &apps,
                    );
                }
            }
            let mut indexed = std::collections::HashSet::new();
            let first_app = index.entries.len();
            for app in cfg
                .app_profiles
                .keys()
                .chain(&cfg.gesture.excluded_apps)
                .chain(
                    cfg.gesture
                        .app_groups
                        .iter()
                        .flat_map(|group| &group.match_apps),
                )
            {
                if let Some(key) = process_key(app)
                    && indexed.insert(key.clone())
                {
                    index.add(
                        format!("{app} · 手势试画"),
                        AppTrial(key),
                        "按应用 失效 排除 诊断 修复 滑动 shoushi",
                    );
                }
            }
            index.applications = first_app..index.entries.len();
        }
        for navigation in MODULE_NAVIGATION {
            let ModuleRoute::Enhancement(tab) = navigation.route else {
                continue;
            };
            let id = navigation.id;
            if !cfg.installed(id) {
                continue;
            }
            let keywords = match id {
                ModuleId::Hotkeys => "自定义快捷键 组合键 侧键 X1 X2 单击 双击 长按",
                ModuleId::WheelEdge => {
                    "多屏 显示器 滚动 滚轮中键 音量 前台应用音量 显示器亮度 DDC/CI 任务栏切换窗口 试听 静音 显示方式 系统原生 紧凑浮层 变化提示音 泡泡 清脆 系统默认 自定义提示音 WAV 静音时播放提示音"
                }
                ModuleId::HotCorner => "多屏 显示器 停留时间 dwell",
                ModuleId::WindowEnhance => {
                    "Alt拖动窗口 Alt调整大小 滚轮穿透 自然滚动 窗口吸附 多屏 显示器 分屏 分区"
                }
                ModuleId::ClipboardTools => "动态子盘 隐私排除 清空历史",
                _ => unreachable!(),
            };
            index.add(
                id.label(),
                Enhancement { tab, item: 0 },
                &format!("{id:?} {keywords} {pinyin}", pinyin = module_pinyin(id)),
            );
        }
        if cfg.installed(ModuleId::Hotkeys) {
            for (item, rule) in cfg.hotkeys.rules.iter().enumerate() {
                let trigger = crate::hotkeys::SideShortcut::parse(&rule.keys)
                    .map(|key| key.label().to_owned())
                    .or_else(|| chord_label(&rule.keys))
                    .unwrap_or_else(|| rule.keys.clone());
                index.add(
                    source_title(
                        format!("{} · 触发 {trigger}", rule.name),
                        rule.valid,
                        &rule.actions,
                    ),
                    Enhancement { tab: 0, item },
                    &format!(
                        "全局热键 快捷键 rejian rj {}",
                        crate::hotkeys::SideShortcut::parse(&rule.keys).map_or("", |key| key.key())
                    ),
                );
            }
        }
        if cfg.installed(ModuleId::WheelEdge) {
            let edge = &cfg.wheel_edge;
            for (item, (side, binding)) in [
                ("左边缘", &edge.left),
                ("右边缘", &edge.right),
                ("上边缘", &edge.top),
                ("下边缘", &edge.bottom),
            ]
            .into_iter()
            .enumerate()
            {
                index.add(
                    format!("{} · {side}", binding.name),
                    Enhancement { tab: 1, item },
                    "边缘滚轮 bianyuan gunlun bygl",
                );
            }
        }
        if cfg.installed(ModuleId::HotCorner) {
            let corner = &cfg.hot_corner;
            for (item, (side, binding)) in [
                ("左上角", &corner.top_left),
                ("右上角", &corner.top_right),
                ("左下角", &corner.bottom_left),
                ("右下角", &corner.bottom_right),
            ]
            .into_iter()
            .enumerate()
            {
                index.add(
                    format!("{} · {side}", binding.name),
                    Enhancement { tab: 2, item },
                    "触发角 chufajiao cfj",
                );
            }
        }
        if cfg.installed(ModuleId::RadialMenu) {
            index.add(
                format!(
                    "呼出快捷键 · 触发 {}",
                    chord_label(&cfg.radial.hotkey)
                        .as_deref()
                        .unwrap_or(&cfg.radial.hotkey)
                ),
                Page(1),
                "呼出热键 hotkey yuanpan yp",
            );
            index.add(
                "圆盘与页面设置",
                RadialOptions,
                "选择方式与圆盘主题 智能选择 按住划选 点击选择 Auto Hold Tap yuanpan zhuti ypzt",
            );
            index.add("新建应用盘", NewProfile, "Profile");
            index.sectors(&cfg.radial.pages, &Position::default(), "全局默认");
            for (name, pages) in &cfg.radial.profiles {
                index.sectors(
                    pages,
                    &Position {
                        profile: Some(name.clone()),
                        ..Default::default()
                    },
                    name,
                );
            }
        }
        index.add(
            "启动常驻核心",
            Target::Command(SearchCommand::CoreStart),
            "核心 常驻 启动 运行 启动核心 开启核心 qidong hexin qd",
        );
        index.add(
            "暂停常驻核心",
            Target::Command(SearchCommand::CorePause),
            "核心 常驻 暂停 暂停核心 停止核心 zanting hexin zt",
        );
        index.add(
            "恢复常驻核心",
            Target::Command(SearchCommand::CoreResume),
            "核心 常驻 恢复 恢复核心 继续核心 huifu hexin hf",
        );
        for (appearance, label, alias) in [
            (
                ThemeAppearance::Light,
                "浅色",
                "浅色 亮色 明亮 主题模式 颜色模式 qianse ls wg",
            ),
            (
                ThemeAppearance::Dark,
                "深色",
                "深色 暗色 暗黑 主题模式 颜色模式 shense ss wg",
            ),
            (
                ThemeAppearance::System,
                "跟随系统",
                "跟随系统 系统主题 自动 主题模式 颜色模式 gensui xitong gsxt wg",
            ),
        ] {
            index.add(
                format!("外观 › {label}"),
                Target::Command(SearchCommand::Appearance(appearance)),
                alias,
            );
        }
        let scenarios = crate::config::SCENARIO_PRESETS
            .iter()
            .map(|(name, _)| *name)
            .chain(cfg.scenarios.keys().map(String::as_str));
        for name in scenarios {
            let pinyin = match name {
                "工作" => "gongzuo gz",
                "游戏" => "youxi yx",
                "录屏" => "luping lp",
                _ => "",
            };
            index.add(
                format!("场景 › {name}"),
                Target::Command(SearchCommand::Scenario(name.to_owned())),
                &format!("切换场景 应用场景 场景模式 {name}场景 scenario changjing {pinyin}"),
            );
        }
        for id in ModuleId::AVAILABLE {
            if !cfg.installed(id) {
                continue;
            }
            let enabled = cfg.modules.get(&id).copied().unwrap_or(false);
            let title = format!("{} {}", if enabled { "关闭" } else { "开启" }, id.label());
            index.add(
                title,
                Target::Command(SearchCommand::ToggleModule(id)),
                &format!(
                    "开关 切换 开启 关闭 启用 停用 模块 {label} {pinyin} {id:?}",
                    label = id.label(),
                    pinyin = module_pinyin(id),
                ),
            );
        }
        index.fixed = index.entries.len();
        index
    }

    pub(crate) fn matched_app(&self, query: &str) -> Option<String> {
        let query = query.to_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        let mut exact = words.iter().filter_map(|word| process_key(word));
        if let Some(app) = exact.next() {
            return exact.next().is_none().then_some(app);
        }
        let mut apps = self.entries[self.applications.clone()]
            .iter()
            .filter_map(|hit| {
                let Target::AppTrial(app) = &hit.target else {
                    return None;
                };
                let stem = app.strip_suffix(".exe").unwrap_or(app);
                words.iter().any(|word| stem.contains(word)).then_some(app)
            });
        let app = apps.next()?;
        apps.next().is_none().then(|| app.clone())
    }

    fn app_sources(&mut self, cfg: &Config, query: &str, words: &[&str]) {
        if words.len() < 2 || words.contains(&"试画") {
            return;
        }
        let Some(app) = self.matched_app(query) else {
            return;
        };
        let terms: Vec<_> = words
            .iter()
            .copied()
            .filter(|word| !app.contains(word) && !matches!(*word, "手势" | "鼠标手势"))
            .collect();
        if terms.is_empty() {
            return;
        }
        let mut configured = None;
        for (index, entry) in self.global_gestures.clone().enumerate() {
            let rule = &cfg.gesture.global_rules[index];
            let hit = &self.entries[entry];
            if !rule.valid || !hit.matches_terms(&terms) {
                continue;
            }
            let bindings =
                configured.get_or_insert_with(|| crate::gesture::resolver::configured(cfg, &app));
            if crate::gesture::resolver::get_rule(bindings, &rule.sign)
                .is_some_and(|binding| binding.scope == 0 && binding.index == index)
            {
                let title = hit.title.replacen(" · 全局", " · 继承全局", 1);
                self.add(
                    format!("{app} · {title}"),
                    Target::InheritedGesture {
                        app: app.clone(),
                        rule: index,
                    },
                    "",
                );
            }
        }
        let profile = crate::modules::context::policy(cfg, &app)
            .and_then(|policy| policy.profile_id.as_ref());
        for entry in 0..self.fixed {
            let hit = &self.entries[entry];
            let module = match &hit.target {
                Target::Radial(position) if position.profile.as_ref() == profile => {
                    ModuleId::RadialMenu
                }
                Target::Enhancement { tab: 0, .. } if hit.title.contains(" · 触发 ") => {
                    ModuleId::Hotkeys
                }
                _ => continue,
            };
            if !hit.matches_terms(&terms) || hit.matches_terms(words) {
                continue;
            }
            let state = if cfg.module_policy(module, &app).effective {
                ""
            } else {
                " · 此应用未启用"
            };
            self.add(
                format!("{app} · {}{state}", hit.title),
                hit.target.clone(),
                "",
            );
        }
    }

    pub fn matches(&mut self, cfg: &Config, query: &str) -> Vec<usize> {
        self.entries.truncate(self.fixed);
        let query = normalize_query(query);
        if query.is_empty() {
            return (0..self.shortcuts).collect();
        }
        let words: Vec<_> = query.split_whitespace().collect();
        self.app_sources(cfg, &query, &words);
        let mut starts = Vec::new();
        let mut controls = Vec::new();
        let mut rest = Vec::new();
        for (i, hit) in self.entries.iter().enumerate() {
            if hit.keywords.starts_with(&query) {
                starts.push(i);
            } else if hit.matches_terms(&words) {
                if matches!(hit.target, Target::Setting(_)) {
                    controls.push(i);
                } else {
                    rest.push(i);
                }
            }
        }
        starts.extend(controls);
        starts.extend(rest);
        starts
    }
}

#[cfg(test)]
fn search(cfg: &Config, query: &str) -> Vec<Hit> {
    let mut index = Index::new(cfg);
    index
        .matches(cfg, query)
        .into_iter()
        .map(|i| index.entries[i].clone())
        .collect()
}
#[test]
fn reverse_search_separates_trigger_output_and_private_content() {
    use crate::config::{GestureAppGroup, GestureRule, HotkeyRule};
    let mut cfg = Config::default();
    let output = Action::Sequence {
        steps: vec![
            Action::PasteSnippet {
                text: "private-content".into(),
            },
            Action::SendKeys {
                keys: "CONTROL + w".into(),
            },
        ],
    };
    cfg.hotkeys.rules = vec![
        HotkeyRule {
            name: "快捷操作".into(),
            keys: "Ctrl+W".into(),
            valid: true,
            actions: vec![Action::OpenUrl {
                url: "private-content".into(),
            }],
        },
        HotkeyRule {
            name: "侧键操作".into(),
            keys: "X2Hold".into(),
            valid: true,
            actions: vec![output.clone()],
        },
    ];
    cfg.gesture.global_rules = vec![GestureRule {
        name: "下划".into(),
        sign: "DOWN".into(),
        valid: true,
        actions: vec![output.clone()],
    }];
    cfg.gesture.app_groups = vec![GestureAppGroup {
        name: "开发".into(),
        match_apps: vec!["editor.exe".into()],
        ignore_global: false,
        rules: vec![GestureRule {
            name: "替代".into(),
            sign: "DOWN".into(),
            valid: true,
            actions: vec![Action::SendKeys {
                keys: "Shift+Ctrl+t".into(),
            }],
        }],
    }];
    cfg.radial.profiles.clear();
    cfg.radial.pages = vec![crate::config::Page {
        name: "入口".into(),
        sectors: 6,
        items: vec![RadialItem::SubMenu {
            label: "子菜单".into(),
            pages: vec![crate::config::Page {
                name: "浏览".into(),
                sectors: 6,
                items: vec![RadialItem::Action {
                    label: "结束".into(),
                    action: output,
                    disabled: false,
                }],
            }],
        }],
    }];
    assert!(search(&cfg, "private-content").is_empty());
    let hits = search(&cfg, "关闭标签页");
    assert!(hits.iter().any(|hit| hit.title.contains("侧键 X2 长按")));
    assert!(
        hits.iter()
            .any(|hit| matches!(&hit.target, Target::Radial(pos) if pos.parents == [(0, 0)]))
    );
    assert!(
        hits.iter()
            .any(|hit| matches!(hit.target, Target::Gesture { scope: 0, .. }))
    );
    assert_eq!(search(&cfg, "触发 Ctrl + W").len(), 1);
    assert_eq!(search(&cfg, "执行 Control+w").len(), 3);
    assert!(
        search(&cfg, "editor.exe Ctrl+w")
            .iter()
            .all(|hit| !matches!(hit.target, Target::InheritedGesture { .. }))
    );
    assert!(
        search(&cfg, "new.exe ctrl+w")
            .iter()
            .any(|hit| matches!(hit.target, Target::InheritedGesture { rule: 0, .. }))
    );
    assert!(
        search(&cfg, "editor.exe ctrl+shift+t")
            .iter()
            .any(|hit| matches!(hit.target, Target::Gesture { scope: 1, .. }))
    );
}

#[test]
fn large_rules_search_keeps_one_trial_per_app() {
    let cfg = Config {
        app_profiles: (0..1000)
            .map(|index| (format!("app-{index:04}.exe"), Default::default()))
            .collect(),
        ..Default::default()
    };
    let start = std::time::Instant::now();
    let mut index = Index::new(&cfg);
    let build = start.elapsed();
    let start = std::time::Instant::now();
    for item in 0..30 {
        let process = format!("app-{item:04}.exe");
        let matches = index.matches(&cfg, &format!("{process} 试画"));
        assert_eq!(matches.len(), 1);
        assert_eq!(index.entries[matches[0]].target, Target::AppTrial(process));
    }
    eprintln!(
        "search: 1000 apps build {build:?}, 30 queries {:?}",
        start.elapsed()
    );
}

#[test]
fn grouped_pages_keep_their_ids_and_search_targets() {
    let mut cfg = Config::default();
    assert!(!page_available(&cfg, BONGOCAT, None));
    assert!(page_available(&cfg, ABOUT, None));
    cfg.set_installed(ModuleId::BongoCat, true).unwrap();
    let mut pages = vec![0, 8, ABOUT];
    for (_, views) in NAV_GROUPS {
        pages.extend_from_slice(views);
    }
    pages.sort_unstable();
    assert_eq!(pages, (0..PAGES.len()).collect::<Vec<_>>());
    assert_eq!(NAV_GROUPS[0].0, "鼠标核心");
    assert_eq!(NAV_GROUPS[0].1, &[2, 1, 4, 3]);
    assert_eq!(NAV_GROUPS[1].0, "桌面交互");
    assert_eq!(NAV_GROUPS[2].0, "可选扩展");
    assert_eq!(NAV_GROUPS[3].0, "反馈集成");
    for page in pages {
        assert!(page_available(&cfg, page, None));
        assert!(
            search(&cfg, PAGES[page])
                .iter()
                .any(|hit| hit.target == Target::Page(page))
        );
    }
    for query in ["关于", "软件更新", "优化线路", "诊断包", "发布记录"] {
        assert_eq!(search(&cfg, query)[0].target, Target::Page(ABOUT));
    }
    for (query, target) in [
        ("功能模块", Target::Page(0)),
        ("外观与配置", Target::Page(6)),
        ("动作扩展", Target::CustomExtensions),
        ("安装扩展", Target::AvailableExtensions),
        ("圆盘主题", Target::RadialOptions),
        ("触发键", Target::GestureTriggers),
        ("识别与外观", Target::GestureAdvanced),
    ] {
        assert_eq!(search(&cfg, query)[0].target, target, "{query}");
    }
    for obsolete in ["Keycast", "像素猫", "翻译"] {
        assert!(search(&cfg, obsolete).is_empty());
    }
}

#[test]
fn search_uses_unambiguous_app_and_can_target_a_new_executable() {
    let mut cfg = Config::default();
    cfg.gesture.excluded_apps = vec!["editor.exe".into(), "editor-pro.exe".into()];
    let index = Index::new(&cfg);
    assert_eq!(index.matched_app("editor 后退"), None);
    assert_eq!(
        index.matched_app("EDITOR.EXE 后退").as_deref(),
        Some("editor.exe")
    );
    assert!(matches!(&search(&cfg, "edge.exe 后退")[0].target,
        Target::InheritedGesture { app, .. } if app == "edge.exe"));
}

#[test]
fn application_trials_include_excluded_and_group_only_processes() -> anyhow::Result<()> {
    let mut cfg = Config::default();
    cfg.set_installed(ModuleId::RadialMenu, false)?;
    cfg.gesture.excluded_apps = vec!["blocked.exe".into(), "BLOCKED.exe".into()];
    cfg.gesture.app_groups.push(crate::config::GestureAppGroup {
        name: "编辑".into(),
        match_apps: vec!["note.exe".into()],
        ignore_global: false,
        rules: vec![crate::config::GestureRule {
            name: "后退".into(),
            sign: "LEFT".into(),
            valid: true,
            actions: vec![],
        }],
    });
    let hits = search(&cfg, "BLOCKED 后退");
    assert_eq!(hits.len(), 1);
    assert!(
        matches!(&hits[0].target, Target::InheritedGesture { app, rule } if app == "blocked.exe" && cfg.gesture.global_rules[*rule].name == "后退")
    );
    let mut index = Index::new(&cfg);
    let fixed = index.entries.len();
    assert_eq!(index.matches(&cfg, "blocked 后退").len(), 1);
    assert_eq!(index.entries.len(), fixed + 1);
    assert_eq!(index.matches(&cfg, "blocked 试画").len(), 1);
    assert_eq!(index.entries.len(), fixed);
    assert!(
        search(&cfg, "手势 后退")
            .iter()
            .all(|hit| !matches!(hit.target, Target::AppTrial(_)))
    );
    let action = &search(&cfg, "note.exe 后退")[0];
    assert!(action.title.contains("note.exe"));
    assert!(
        matches!(action.target, Target::Gesture { scope, rule: Some(0) } if scope == cfg.gesture.app_groups.len())
    );
    assert_eq!(
        search(&cfg, "note 试画")[0].target,
        Target::AppTrial("note.exe".into())
    );
    cfg.gesture.app_groups.last_mut().unwrap().ignore_global = true;
    assert!(search(&cfg, "note.exe 前进").is_empty());
    cfg.set_installed(ModuleId::MouseGesture, false)?;
    assert!(search(&cfg, "blocked 后退").is_empty());
    Ok(())
}

#[test]
fn uninstalled_features_leave_no_search_targets() {
    let mut cfg = Config::default();
    for id in ModuleId::AVAILABLE {
        cfg.set_installed(id, false).unwrap();
    }
    assert!(Index::new(&cfg).entries.iter().all(|h| !matches!(
        h.target.view(),
        1 | 2 | 4 | 5 | PRESENTATION | BONGOCAT | SUPER_DRAG | SELECTION_BAR
    )));
    assert_eq!(search(&cfg, "关于")[0].target, Target::Page(ABOUT));
    assert_eq!(search(&cfg, "软件更新")[0].target, Target::Page(ABOUT));
    cfg.set_installed(ModuleId::HotCorner, true).unwrap();
    assert!(!search(&cfg, "触发角").is_empty());
    assert!(search(&cfg, "边缘滚轮").is_empty());
    assert!(search(&cfg, "键鼠回显").is_empty());
    cfg.set_installed(ModuleId::LiveEcho, true).unwrap();
    assert_eq!(search(&cfg, "回显")[0].target, Target::Page(PRESENTATION));
    assert!(search(&cfg, "操作历史").is_empty());
    assert_eq!(
        search(&cfg, "BongoCat")[0].target,
        Target::Setting(Setting::PetInstall)
    );
    cfg.set_installed(ModuleId::BongoCat, true).unwrap();
    assert_eq!(search(&cfg, "BongoCat")[0].target, Target::Page(BONGOCAT));
}

#[test]
fn pinyin_aliases_and_action_commands_are_searchable() {
    let mut cfg = Config::default();
    cfg.set_installed(ModuleId::PointerLocator, true).unwrap();
    cfg.set_installed(ModuleId::MouseGesture, true).unwrap();
    cfg.set_installed(ModuleId::HotCorner, false).unwrap();
    for (query, expected) in [
        ("zhizhen", Target::Page(2)),
        ("shubiao", Target::Page(4)),
        ("yuanpan", Target::Page(1)),
        ("quanping", Target::Setting(Setting::Fullscreen)),
        ("waiguan", Target::Page(6)),
        ("zhuochong", Target::Setting(Setting::PetInstall)),
    ] {
        assert_eq!(search(&cfg, query)[0].target, expected, "{query}");
    }
    for id in [
        ModuleId::WheelEdge,
        ModuleId::RadialMenu,
        ModuleId::SuperDrag,
        ModuleId::SelectionBar,
    ] {
        cfg.set_installed(id, true).unwrap();
    }
    for (query, expected) in [
        ("yl", Target::Setting(Setting::Volume)),
        ("yinliang", Target::Setting(Setting::Volume)),
        ("ss", Target::Page(4)),
        ("shoushi", Target::Page(4)),
        ("yp", Target::Page(1)),
        ("zc", Target::Setting(Setting::PetInstall)),
        ("tz", Target::Page(SUPER_DRAG)),
        ("tuozhuai", Target::Page(SUPER_DRAG)),
        ("hc", Target::Page(SELECTION_BAR)),
        ("huaci", Target::Page(SELECTION_BAR)),
        ("gd", Target::Enhancement { tab: 1, item: 0 }),
        ("gundong", Target::Enhancement { tab: 1, item: 0 }),
        ("lp", Target::Command(Command::Scenario("录屏".into()))),
        ("gx", Target::Page(ABOUT)),
        ("gengxin", Target::Page(ABOUT)),
    ] {
        assert!(
            search(&cfg, query).iter().any(|hit| hit.target == expected),
            "{query}"
        );
    }
    for query in ["jt", "jietu", "zt", "zhiding"] {
        assert!(
            search(&cfg, query)
                .iter()
                .any(|hit| matches!(hit.target, Target::Radial(_))),
            "{query}"
        );
    }
    for (query, expected) in [
        (
            "深色",
            Target::Command(Command::Appearance(ThemeAppearance::Dark)),
        ),
        (
            "浅色",
            Target::Command(Command::Appearance(ThemeAppearance::Light)),
        ),
        (
            "跟随系统",
            Target::Command(Command::Appearance(ThemeAppearance::System)),
        ),
        (
            "工作场景",
            Target::Command(Command::Scenario("工作".into())),
        ),
        ("gongzuo", Target::Command(Command::Scenario("工作".into()))),
        ("luping", Target::Command(Command::Scenario("录屏".into()))),
        ("启动常驻核心", Target::Command(Command::CoreStart)),
        ("暂停常驻核心", Target::Command(Command::CorePause)),
        ("恢复常驻核心", Target::Command(Command::CoreResume)),
        ("启动核心", Target::Command(Command::CoreStart)),
        (
            "开启 指针定位",
            Target::Command(Command::ToggleModule(ModuleId::PointerLocator)),
        ),
        (
            "关闭 指针定位",
            Target::Command(Command::ToggleModule(ModuleId::PointerLocator)),
        ),
        (
            "zzdw",
            Target::Command(Command::ToggleModule(ModuleId::PointerLocator)),
        ),
        (
            "石墨",
            Target::Command(Command::ThemePreset(ThemePreset::Graphite)),
        ),
    ] {
        assert!(
            search(&cfg, query).iter().any(|hit| hit.target == expected),
            "{query}"
        );
    }
    assert!(!Index::new(&cfg).entries.iter().any(|hit| matches!(
        hit.target,
        Target::Command(Command::ToggleModule(id)) if id == ModuleId::HotCorner
    )));
    assert!(search(&cfg, "触发角").is_empty());
    let hit = search(&cfg, "启用 鼠标手势").remove(0);
    assert_eq!(
        hit.target,
        Target::Command(Command::ToggleModule(ModuleId::MouseGesture))
    );
}

#[test]
fn scenario_commands_index_builtin_and_custom_scenarios_on_the_appearance_page() {
    let mut cfg = Config::default();
    cfg.scenarios.insert(
        "会议".into(),
        [(ModuleId::MouseGesture, true)].into_iter().collect(),
    );
    for name in ["工作", "游戏", "录屏", "会议"] {
        let target = Target::Command(Command::Scenario(name.into()));
        assert_eq!(target.view(), 6);
        assert_eq!(PAGES[target.view()], "偏好设置");
        assert!(
            search(&cfg, &format!("场景 {name}"))
                .iter()
                .any(|hit| hit.target == target),
            "{name} 场景未进入命令面板"
        );
    }
}

#[test]
fn settings_search_targets_the_matching_group() {
    let mut cfg = Config::default();
    cfg.set_installed(ModuleId::BongoCat, true).unwrap();
    for (query, expected) in [
        ("开机自启", Setting::Startup),
        ("登录时启动", Setting::Startup),
        ("kjzq", Setting::Startup),
        ("音量反馈", Setting::Volume),
        ("试听", Setting::Volume),
        ("泡泡", Setting::Volume),
        ("静音时播放提示音", Setting::Volume),
        ("冷启动前导", Setting::Volume),
        ("悬停时隐藏", Setting::PetWindow),
        ("显示所有按键", Setting::PetInput),
        ("临时交互键", Setting::PetWindow),
        ("桌宠 预设", Setting::PetPresets),
    ] {
        assert_eq!(
            search(&cfg, query)[0].target,
            Target::Setting(expected),
            "{query}"
        );
    }
}
#[test]
fn extension_nav_tracks_installed_modules() {
    let mut cfg = Config::default();
    for id in ModuleId::AVAILABLE {
        cfg.set_installed(id, false).unwrap();
    }
    assert!(extension_nav_items(&cfg).is_empty());
    cfg.set_installed(ModuleId::BongoCat, true).unwrap();
    assert_eq!(
        extension_nav_items(&cfg),
        vec![ExtensionNavItem {
            id: ModuleId::BongoCat,
            target: Target::Page(BONGOCAT),
        }]
    );
    cfg.set_installed(ModuleId::ClipboardTools, true).unwrap();
    cfg.set_installed(ModuleId::SuperDrag, true).unwrap();
    let items = extension_nav_items(&cfg);
    assert_eq!(
        items.iter().map(|item| item.id).collect::<Vec<_>>(),
        vec![
            ModuleId::SuperDrag,
            ModuleId::ClipboardTools,
            ModuleId::BongoCat
        ]
    );
    assert_eq!(items[1].target, Target::Enhancement { tab: 4, item: 0 });
    cfg.set_installed(ModuleId::BongoCat, false).unwrap();
    assert!(
        extension_nav_items(&cfg)
            .iter()
            .all(|item| item.id != ModuleId::BongoCat)
    );
    cfg.set_installed(ModuleId::SelectionBar, true).unwrap();
    cfg.set_installed(ModuleId::LiveEcho, true).unwrap();
    assert_eq!(
        extension_nav_items(&cfg)
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        vec![
            ModuleId::SuperDrag,
            ModuleId::SelectionBar,
            ModuleId::LiveEcho,
            ModuleId::ClipboardTools
        ]
    );
}

#[test]
fn module_navigation_metadata_matches_the_module_catalog() {
    assert_eq!(MODULE_NAVIGATION.len(), ModuleId::AVAILABLE.len());

    for (id, navigation) in ModuleId::AVAILABLE.into_iter().zip(MODULE_NAVIGATION) {
        assert_eq!(navigation.id, id);
        assert_eq!(module_navigation(id), &navigation);
        assert_eq!(
            matches!(navigation.route, ModuleRoute::Page(_)),
            navigation.icon == ModuleIcon::Page
        );

        match navigation.route {
            ModuleRoute::Enhancement(tab) => {
                assert_eq!(enhancement_module(tab), Some(id));
                assert_eq!(module_target(id), Target::Enhancement { tab, item: 0 });
            }
            ModuleRoute::Page(page) => {
                assert!(page < PAGES.len());
                assert_eq!(PAGES[page], id.label());
                assert_eq!(module_target(id), Target::Page(page));
                assert_eq!(module_on_page(page), Some(id));
            }
        }
    }

    let enhancements = enhancement_modules().collect::<Vec<_>>();
    for (tab, id) in enhancements.iter().enumerate() {
        assert_eq!(enhancement_module(tab), Some(*id));
    }
    assert_eq!(enhancement_module(enhancements.len()), None);
}

#[test]
fn module_catalog_covers_product_groups_defaults_and_listener_boundary() -> anyhow::Result<()> {
    use crate::modules::ProductGroup;

    let expected_groups = [
        (
            ProductGroup::MouseCore,
            &[
                ModuleId::PointerLocator,
                ModuleId::RadialMenu,
                ModuleId::MouseGesture,
            ][..],
        ),
        (
            ProductGroup::DesktopInteraction,
            &[
                ModuleId::Hotkeys,
                ModuleId::WheelEdge,
                ModuleId::HotCorner,
                ModuleId::WindowEnhance,
                ModuleId::ClipboardTools,
            ][..],
        ),
        (
            ProductGroup::OptionalExtension,
            &[ModuleId::SuperDrag, ModuleId::SelectionBar][..],
        ),
        (
            ProductGroup::FeedbackIntegration,
            &[ModuleId::LiveEcho, ModuleId::BongoCat][..],
        ),
    ];

    let grouped_count = expected_groups
        .iter()
        .map(|(_, ids)| ids.len())
        .sum::<usize>();
    assert_eq!(grouped_count, ModuleId::AVAILABLE.len());
    for (group, expected) in expected_groups {
        let actual = ModuleId::AVAILABLE
            .into_iter()
            .filter(|id| id.metadata().group == group)
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }

    let enabled_by_default = ModuleId::defaults()
        .into_iter()
        .filter_map(|(id, enabled)| enabled.then_some(id))
        .collect::<Vec<_>>();
    assert_eq!(
        enabled_by_default,
        [ModuleId::PointerLocator, ModuleId::RadialMenu]
    );

    let mut cfg = Config::default();
    cfg.set_installed(ModuleId::BongoCat, true)?;
    cfg.set_enabled(ModuleId::BongoCat, true)?;
    assert!(!ModuleId::BongoCat.metadata().built_in);
    assert!(ModuleId::builtins().all(|id| id != ModuleId::BongoCat));
    assert!(!cfg.needs_listener(ModuleId::BongoCat));
    Ok(())
}

#[test]
fn chinese_and_nested_search() {
    let mut c = Config::default();
    c.gesture.global_rules.clear();
    c.gesture.global_rules.push(crate::config::GestureRule {
        sign: "UP".into(),
        name: "复制文本".into(),
        valid: true,
        actions: vec![],
    });
    c.gesture.app_groups.push(crate::config::GestureAppGroup {
        name: "浏览器分组".into(),
        match_apps: vec!["chrome.exe".into()],
        ignore_global: false,
        rules: vec![crate::config::GestureRule {
            sign: "UP".into(),
            name: "页面顶部".into(),
            valid: true,
            actions: vec![],
        }],
    });
    let hits = search(&c, "记事本");
    let Target::Radial(pos) = &hits[0].target else {
        panic!("未定位到扇区")
    };
    assert_eq!(pos.parents, [(0, 3)]);
    assert_eq!(
        search(&c, "CHROME.exe   页面顶部")[0].target,
        Target::Gesture {
            scope: 1,
            rule: Some(0)
        }
    );
    assert_eq!(
        search(&c, "复制文本")[0].target,
        Target::Gesture {
            scope: 0,
            rule: Some(0)
        }
    );
    assert_eq!(
        search(&c, "CTRL+ALT+T")[0].target,
        Target::Enhancement { tab: 0, item: 1 }
    );
    assert_eq!(
        search(&c, "显示桌面")[0].target,
        Target::Enhancement { tab: 2, item: 3 }
    );
    assert_eq!(
        search(&c, "上边缘")[0].target,
        Target::Enhancement { tab: 1, item: 2 }
    );
    assert_eq!(
        search(&c, "fast_move_ratio")[0].target,
        Target::PointerAdvanced
    );
    assert_eq!(search(&c, "JSON")[0].target, Target::Json);
    assert!(
        search(&c, "BROWSER")
            .iter()
            .any(|h| h.title.contains("地址栏"))
    );
    assert!(
        search(&c, "MSedge")
            .iter()
            .any(|h| matches!(h.target, Target::App(_)) && h.target.view() == 3)
    );
    assert!(
        search(&c, "页面顶部")
            .iter()
            .any(|h| h.target.view() == 4 && h.title.contains("UP"))
    );
    assert!(
        search(&c, "浏览器分组")
            .iter()
            .any(|h| h.target.view() == 4)
    );
    assert!(
        search(&c, "音量调节")
            .iter()
            .any(|h| h.target.view() == 5 && matches!(h.target, Target::Enhancement {tab: 1, ..}))
    );
    assert!(
        search(&c, "显示桌面")
            .iter()
            .any(|h| h.target.view() == 5 && matches!(h.target, Target::Enhancement {tab: 2, ..}))
    );
    assert!(
        search(&c, "剪贴板历史")
            .iter()
            .any(|h| h.target.view() == 5 && matches!(h.target, Target::Enhancement {tab: 4, ..}))
    );
    assert!(search(&c, "MCP").iter().any(|h| h.target.view() == 7));
    assert!(search(&c, "曜石青").iter().any(|h| h.target.view() == 6));
    assert!(search(&c, "石墨精密").iter().any(|h| h.target.view() == 6));
    assert_eq!(search(&c, "工业机械")[0].title, "主题预设 › 素陶暖");
    assert_eq!(search(&c, "霜雾银")[0].title, "主题预设 › 霜雾银");
    assert!(search(&c, "GIF").iter().any(|h| h.target.view() == 4));
    for (query, field) in [
        ("全屏自动暂停", Setting::Fullscreen),
        ("全屏例外", Setting::Fullscreen),
        ("数据与存储", Setting::Storage),
        ("更改位置", Setting::Storage),
        ("清理缓存", Setting::Storage),
    ] {
        assert_eq!(
            search(&c, query)[0].target,
            Target::Setting(field),
            "{query}"
        );
    }
    for query in ["泡泡", "清脆", "系统默认", "自定义提示音"] {
        assert!(
            search(&c, query)
                .iter()
                .any(|hit| { hit.target == Target::Enhancement { tab: 1, item: 0 } }),
            "{query}"
        );
    }
    assert!(search(&c, "不存在的扇区").is_empty());
}
