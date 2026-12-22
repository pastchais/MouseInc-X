use crate::{
    config::{Config, Page, RadialItem, ThemePreset},
    modules::ModuleId,
};
pub const PAGES: [&str; 15] = [
    "模块总览",
    ModuleId::RadialMenu.label(),
    ModuleId::PointerLocator.label(),
    "应用规则",
    ModuleId::MouseGesture.label(),
    "效率增强",
    "外观与主题",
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

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Setting(Setting),
    Page(usize),
    Manage,
    Radial(Position),
    RadialOptions,
    PointerAdvanced,
    NewProfile,
    App(String),
    Gesture { scope: usize, rule: Option<usize> },
    Template(Option<usize>),
    GestureTriggers,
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
            Self::Setting(Setting::Volume) => 5,
            Self::Setting(Setting::PetInstall) => 9,
            Self::Setting(_) => BONGOCAT,
            Self::Manage => 0,
            Self::Radial(_) | Self::RadialOptions | Self::NewProfile => 1,
            Self::PointerAdvanced => 2,
            Self::App(_) => 3,
            Self::Gesture { .. }
            | Self::Template(_)
            | Self::GestureTriggers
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
    // 搜索面板里按 Tab 可以就地切换对应模块；页面和增强模块都通过导航元数据反查。
    #[cfg(feature = "settings-ui")]
    pub(super) fn toggle_module(&self) -> Option<ModuleId> {
        match &self.target {
            Target::Page(view) => module_on_page(*view),
            Target::Enhancement { tab, .. } => enhancement_module(*tab),
            _ => None,
        }
    }
}

// 索引只在打开搜索时构建。输入和方向键共用同一组结果与目标索引。
#[derive(Default)]
pub struct Index {
    pub entries: Vec<Hit>,
    shortcuts: usize,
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
                let title = format!(
                    "{} · {trail} › {} › 第 {} 格",
                    item.label(),
                    p.name,
                    slot + 1
                );
                if let RadialItem::SubMenu { pages, .. } = item {
                    let mut nested = pos.clone();
                    nested.parents.push((page, slot));
                    self.sectors(
                        pages,
                        &nested,
                        &format!("{trail} › {} › {}", p.name, item.label()),
                    );
                }
                self.add(title, Target::Radial(pos), "扇区");
            }
        }
    }

    pub fn new(cfg: &Config) -> Self {
        use self::Setting as Field;
        use Target::*;
        let mut index = Self::default();
        let grouped = NAV_GROUPS
            .into_iter()
            .flat_map(|(_, views)| views.iter().copied());
        for view in [0, 8, ABOUT].into_iter().chain(grouped) {
            if page_available(cfg, view, None) {
                let aliases = match view {
                    0 => "功能模块",
                    1 => "RadialMenu",
                    ABOUT => {
                        "关于 更新 软件更新 版本 优化线路 代理 回滚 回退 日志 诊断 诊断包 GitHub 发布记录"
                    }
                    2 => "PointerLocator 鼠标放大",
                    4 => "MouseGesture 手势包 预设 相似轨迹 重复绑定 手势冲突",
                    3 => "应用方案 复制 共享 自动场景 应用规则诊断 生效来源",
                    6 => "外观与配置 保存前检查 冲突 场景 工作 游戏 录屏 模块导入导出 分享 强调色",
                    BONGOCAT => {
                        "桌宠 Live2D 模型 键鼠 键盘 手柄 大小 位置 不透明度 帧率 置顶 鼠标穿透 跟随指针 镜像 空闲隐藏 全屏时隐藏桌宠"
                    }
                    9 => "已安装",
                    SUPER_DRAG => "拖拽暂存 超级拖拽 拖动 文字 链接 文件 搜索 多选 锁定",
                    SELECTION_BAR => "选中 复制 搜索",
                    PRESENTATION => {
                        "LiveEcho 演示快捷键 组合键 手势 鼠标 屏幕显示 键帽 试按 字体 颜色 停留时间"
                    }
                    7 => "MCP 服务器 Skill 后台无打扰 后台窗口控制 复制 MCP JSON",
                    8 => "试用 体验",
                    _ => "",
                };
                index.add(PAGES[view], Page(view), aliases);
            }
        }
        index.shortcuts = index.entries.len();
        if cfg.installed(ModuleId::WheelEdge) {
            index.add("音量反馈", Setting(Field::Volume),
                "试听 音量调节提示音 音量提示音 音效 每格音量 步长 显示方式 系统原生 紧凑浮层 变化提示音 泡泡 清脆 系统默认 自定义提示音 WAV 静音时播放提示音 解除静音时提示 冷启动前导 声音 首声");
        }
        if cfg.installed(ModuleId::BongoCat) {
            for (field, title, keywords) in [
                (
                    Field::PetModels,
                    "桌宠模型",
                    "添加模型 导入本地模型 重新定位 模型目录 Live2D model3 键鼠 键盘 手柄",
                ),
                (
                    Field::PetPresets,
                    "桌宠预设",
                    "保存预设 切换预设 复制预设 重命名 场景",
                ),
                (
                    Field::PetPlacement,
                    "桌宠位置",
                    "显示器 自由位置 记住拖动位置 回到屏内 水平位置 垂直位置",
                ),
                (
                    Field::PetDisplay,
                    "桌宠显示",
                    "大小 缩放 不透明度 帧率上限 水平镜像",
                ),
                (
                    Field::PetInput,
                    "桌宠互动",
                    "跟随指针 反转水平跟随 反转垂直跟随 键盘响应 手柄响应 显示所有按键",
                ),
                (
                    Field::PetWindow,
                    "桌宠窗口",
                    "窗口置顶 鼠标穿透 临时交互键 悬停时隐藏 悬停延迟 空闲时隐藏 空闲时间 全屏时隐藏桌宠",
                ),
                (
                    Field::PetBehaviors,
                    "表情与动作",
                    "随机表现 随机间隔 试播 表情 动作音效",
                ),
            ] {
                index.add(title, Setting(field), keywords);
            }
        } else {
            index.add(
                "添加桌宠",
                Setting(Field::PetInstall),
                "BongoCat Live2D 桌宠",
            );
        }
        index.add("管理模块", Manage, "添加 移除 启用 停用");
        index.add(
            "按应用设置开关",
            Page(3),
            "分模块策略 强制开启 强制关闭 运行中选择",
        );
        index.add("主题与外观", Page(6), "跟随系统 深色 浅色");
        index.add(
            "备份与恢复",
            Page(6),
            "自动备份与恢复 恢复默认 配置差异 导入 MouseInc 配置",
        );
        index.add(
            "全屏自动暂停",
            Page(6),
            "运行行为 全屏例外 全屏例外应用 退出全屏后自动恢复 全屏时隐藏桌宠",
        );
        index.add(
            "数据与存储",
            Page(6),
            "更改位置 自定义目录 便携目录 默认目录 清理缓存 恢复默认位置 打开目录",
        );
        index.add("JSON 预览", Json, "预览 JSON");
        index.add("可用扩展", AvailableExtensions, "安装扩展");
        index.add("自定义扩展", CustomExtensions, "动作扩展 添加扩展 删除扩展");
        for (preset, alias) in [
            (ThemePreset::Graphite, "曜石青 石墨精密 graphite"),
            (ThemePreset::Tactile, "素陶暖 工业机械 tactile"),
            (ThemePreset::Fluent, "霜雾银 win11 清透 fluent"),
        ] {
            index.add(format!("主题预设 › {}", preset.label()), Page(6), alias);
        }
        for name in cfg.app_profiles.keys() {
            index.add(name.clone(), App(name.clone()), "应用进程");
        }
        for (i, ext) in cfg.extensions.iter().enumerate() {
            index.add(ext.name.clone(), Extension(i), "托盘");
        }
        if cfg.installed(ModuleId::PointerLocator) {
            index.add("自动校准快甩", Page(2), "快速移动放大 波形 防误触");
            index.add("灵敏度预设", Page(2), "沉稳防误触 均衡 高灵敏");
            index.add("摇动定位与全屏暂停", Page(2), "来回摇动定位 全屏自动暂停");
            index.add(
                "定位效果与放大倍率",
                Page(2),
                "最大放大倍率 max_scale 视觉样式 光环",
            );
            index.add(
                "快甩阈值与摇动幅度",
                PointerAdvanced,
                "快甩灵敏度 fast_move_ratio 折返",
            );
            index.add(
                "高级时间参数",
                PointerAdvanced,
                "window_ms shake_window_ms grow_ms hold_ms shrink_ms 快甩判定窗口",
            );
            index.add("排除应用", PointerAdvanced, "白名单");
        }
        if cfg.installed(ModuleId::MouseGesture) {
            index.add(
                "手势试画与模板",
                Template(None),
                "手势模板 手绘试画 导出 GIF 动图 继承全局 覆写 冲突 Sign",
            );
            index.add(
                "手势触发键",
                GestureTriggers,
                "侧键 中键 修饰键 触发键与设置",
            );
            index.add(
                "识别与轨迹设置",
                GestureAdvanced,
                "识别与外观 高级 手势灵敏度 轨迹 排除应用",
            );
            for (i, template) in cfg.gesture.templates.iter().enumerate() {
                index.add(
                    format!("{} · 模板", template.sign),
                    Template(Some(i)),
                    "手势模板",
                );
            }
            for (i, rule) in cfg.gesture.global_rules.iter().enumerate() {
                index.add(
                    format!("{} · {} · 全局", rule.name, rule.sign),
                    Gesture {
                        scope: 0,
                        rule: Some(i),
                    },
                    "全局规则",
                );
            }
            for (i, group) in cfg.gesture.app_groups.iter().enumerate() {
                let scope = i + 1;
                let apps = group.match_apps.join(" ");
                index.add(
                    format!("{} · 应用组", group.name),
                    Gesture { scope, rule: None },
                    &apps,
                );
                for (j, rule) in group.rules.iter().enumerate() {
                    index.add(
                        format!("{} · {} · {}", rule.name, rule.sign, group.name),
                        Gesture {
                            scope,
                            rule: Some(j),
                        },
                        &apps,
                    );
                }
            }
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
                &format!("{id:?} {keywords}"),
            );
        }
        if cfg.installed(ModuleId::Hotkeys) {
            for (item, rule) in cfg.hotkeys.rules.iter().enumerate() {
                let trigger = crate::hotkeys::SideShortcut::parse(&rule.keys)
                    .map_or(rule.keys.as_str(), |key| key.label());
                index.add(
                    format!("{} · {trigger}", rule.name),
                    Enhancement { tab: 0, item },
                    "全局热键 快捷键",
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
                    "边缘滚轮",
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
                    "触发角",
                );
            }
        }
        if cfg.installed(ModuleId::RadialMenu) {
            index.add(
                format!("呼出快捷键 · {}", cfg.radial.hotkey),
                Page(1),
                "呼出热键 hotkey",
            );
            index.add(
                "圆盘与页面设置",
                RadialOptions,
                "选择方式与圆盘主题 智能选择 按住划选 点击选择 Auto Hold Tap",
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
        index
    }

    pub fn matches(&self, query: &str) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return (0..self.shortcuts).collect();
        }
        let words: Vec<_> = query.split_whitespace().collect();
        let mut starts = Vec::new();
        let mut controls = Vec::new();
        let mut rest = Vec::new();
        for (i, hit) in self.entries.iter().enumerate() {
            if hit.keywords.starts_with(&query) {
                starts.push(i);
            } else if words.iter().all(|word| hit.keywords.contains(word)) {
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
    let index = Index::new(cfg);
    index
        .matches(query)
        .into_iter()
        .map(|i| index.entries[i].clone())
        .collect()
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
fn settings_search_targets_the_matching_group() {
    let mut cfg = Config::default();
    cfg.set_installed(ModuleId::BongoCat, true).unwrap();
    for (query, expected) in [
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
    for query in [
        "全屏自动暂停",
        "全屏例外",
        "数据与存储",
        "更改位置",
        "清理缓存",
    ] {
        assert_eq!(search(&c, query)[0].target, Target::Page(6), "{query}");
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
