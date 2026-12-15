use crate::{
    config::{Config, Page, RadialItem, ThemePreset},
    modules::ModuleId,
};
pub const PAGES: [&str; 10] = [
    "功能模块",
    "灵控圆盘",
    "指针定位",
    "应用规则",
    "鼠标手势",
    "效率增强",
    "外观与配置",
    "Agent 接入",
    "桌面练习",
    "自定义扩展",
];
pub const ENHANCEMENTS: [ModuleId; 5] = [
    ModuleId::Hotkeys,
    ModuleId::WheelEdge,
    ModuleId::HotCorner,
    ModuleId::WindowEnhance,
    ModuleId::ClipboardTools,
];

pub fn page_available(cfg: &Config, view: usize, subtab: Option<usize>) -> bool {
    match view {
        1 => cfg.installed(ModuleId::RadialMenu),
        2 => cfg.installed(ModuleId::PointerLocator),
        4 => cfg.installed(ModuleId::MouseGesture),
        5 => match subtab {
            Some(tab) => ENHANCEMENTS.get(tab).is_some_and(|&id| cfg.installed(id)),
            None => ENHANCEMENTS.iter().any(|&id| cfg.installed(id)),
        },
        _ => true,
    }
}
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Position {
    pub profile: Option<String>,
    pub parents: Vec<(usize, usize)>,
    pub page: usize,
    pub slot: usize,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Page(usize),
    Manage,
    Radial(Position),
    PointerAdvanced,
    NewProfile,
    App(String),
    Gesture { scope: usize, rule: Option<usize> },
    Trial,
    Template(usize),
    GestureAdvanced,
    Enhancement { tab: usize, item: usize },
    Json,
    Extension(usize),
}

impl Target {
    pub fn view(&self) -> usize {
        match self {
            Self::Page(view) => *view,
            Self::Manage => 0,
            Self::Radial(_) | Self::NewProfile => 1,
            Self::PointerAdvanced => 2,
            Self::App(_) => 3,
            Self::Gesture { .. } | Self::Trial | Self::Template(_) | Self::GestureAdvanced => 4,
            Self::Enhancement { .. } => 5,
            Self::Json => 6,
            Self::Extension(_) => 9,
        }
    }
}

#[derive(Clone)]
pub struct Hit {
    pub title: String,
    pub target: Target,
    keywords: String,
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
        use Target::*;
        let mut index = Self::default();
        for view in [0, 8, 2, 1, 4, 5, 3, 9, 6, 7] {
            if page_available(cfg, view, None) {
                let aliases = match view {
                    1 => "RadialMenu",
                    2 => "PointerLocator 鼠标放大",
                    4 => "MouseGesture",
                    7 => "MCP 服务器 Skill 后台无打扰 后台窗口控制 复制 MCP JSON",
                    8 => "试用 体验",
                    _ => "",
                };
                index.add(PAGES[view], Page(view), aliases);
            }
        }
        index.shortcuts = index.entries.len();
        index.add("管理模块", Manage, "安装 卸载 重装");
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
        index.add("JSON 预览", Json, "预览 JSON");
        for (preset, alias) in [
            (ThemePreset::Graphite, "石墨精密 graphite"),
            (ThemePreset::Tactile, "工业机械 tactile"),
            (ThemePreset::Fluent, "win11 清透 fluent"),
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
                Trial,
                "手势模板 手绘试画 导出 GIF 动图 继承全局 覆写 冲突 Sign",
            );
            index.add(
                "识别与外观",
                GestureAdvanced,
                "高级 手势灵敏度 轨迹 排除应用",
            );
            for (i, template) in cfg.gesture.templates.iter().enumerate() {
                index.add(format!("{} · 模板", template.sign), Template(i), "手势模板");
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
        for (tab, id) in ENHANCEMENTS.into_iter().enumerate() {
            if !cfg.installed(id) {
                continue;
            }
            let keywords = match id {
                ModuleId::Hotkeys => "自定义快捷键 组合键",
                ModuleId::WheelEdge => "滚动 滚轮中键",
                ModuleId::HotCorner => "停留时间 dwell",
                ModuleId::WindowEnhance => "Alt拖动窗口 Alt调整大小 滚轮穿透 自然滚动",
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
                index.add(
                    format!("{} · {}", rule.name, rule.keys),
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
                "选择方式与圆盘主题",
                Page(1),
                "智能选择 按住划选 点击选择 Auto Hold Tap",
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
        let mut rest = Vec::new();
        for (i, hit) in self.entries.iter().enumerate() {
            if hit.keywords.starts_with(&query) {
                starts.push(i);
            } else if words.iter().all(|word| hit.keywords.contains(word)) {
                rest.push(i);
            }
        }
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
fn uninstalled_features_leave_no_search_targets() {
    let mut cfg = Config::default();
    for id in ModuleId::AVAILABLE {
        cfg.set_installed(id, false).unwrap();
    }
    assert!(
        Index::new(&cfg)
            .entries
            .iter()
            .all(|h| !matches!(h.target.view(), 1 | 2 | 4 | 5))
    );
    cfg.set_installed(ModuleId::HotCorner, true).unwrap();
    assert!(!search(&cfg, "触发角").is_empty());
    assert!(search(&cfg, "边缘滚轮").is_empty());
}
#[test]
fn chinese_and_nested_search() {
    let mut c = Config::default();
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
    assert!(search(&c, "石墨精密").iter().any(|h| h.target.view() == 6));
    assert_eq!(search(&c, "工业机械")[0].title, "主题预设 › 暖橙");
    assert_eq!(search(&c, "清透蓝")[0].title, "主题预设 › 清透蓝");
    assert!(search(&c, "GIF").iter().any(|h| h.target.view() == 4));
    assert!(search(&c, "不存在的扇区").is_empty());
}
