use super::*;
use serde_json::Value;
use std::collections::BTreeSet;

pub struct DiffEntry {
    pub field: String,
    pub before: String,
    pub after: String,
}

#[test]
fn semantic_changes() {
    let saved = Config::default();
    let mut draft = saved.clone();
    assert!(compute_diff(&saved, &draft).is_empty());
    draft.pointer.max_scale = 3.;
    draft.modules.insert(ModuleId::MouseGesture, true);
    draft.radial.pages[0].items[1] = item(
        "Google 搜索",
        Action::OpenUrl {
            url: "https://google.com".into(),
        },
    );
    let changes = compute_diff(&saved, &draft);
    assert!(
        changes
            .iter()
            .any(|e| e.field.contains("灵控主盘 · 扇区 2") && e.after == "Google 搜索")
    );
    assert!(
        changes
            .iter()
            .any(|e| e.before == "2.5×" && e.after == "3.0×")
    );
    assert!(
        changes
            .iter()
            .any(|e| e.field.contains("鼠标手势") && e.before == "关" && e.after == "开")
    );
}

#[test]
fn install_changes_identify_the_affected_modules() {
    let mut before = Config::default();
    before.set_installed(ModuleId::Hotkeys, false).unwrap();
    let mut after = before.clone();
    after.set_installed(ModuleId::Hotkeys, true).unwrap();
    after.set_installed(ModuleId::MouseGesture, false).unwrap();
    let changes = compute_diff(&before, &after);
    assert_eq!(changes.len(), 2);
    assert!(
        changes
            .iter()
            .any(|entry| entry.field.contains("鼠标手势") && entry.after == "已卸载")
    );
    assert!(
        changes
            .iter()
            .any(|entry| entry.field.contains("全局热键") && entry.after == "已安装")
    );
}

#[test]
fn extension_diff_tracks_insertion_toggle_and_removal() {
    let before = Config::default();
    let mut after = before.clone();
    after.extensions.push(Extension {
        name: "工作区".into(),
        enabled: false,
        actions: vec![Action::Delay { ms: 100 }],
    });
    let added = compute_diff(&before, &after);
    assert_eq!(added[0].field, "动作扩展 · 工作区");
    let removed = compute_diff(&after, &before);
    assert_eq!(removed[0].field, "动作扩展 · 工作区");
    let mut enabled = after.clone();
    enabled.extensions[0].enabled = true;
    let changed = compute_diff(&after, &enabled);
    assert_eq!(changed[0].field, "动作扩展 · 工作区 · 启用");
    assert_eq!(changed[0].after, "开");
}

#[test]
fn gesture_changes_appear_in_semantic_diff() {
    let saved = Config::default();
    let mut draft = saved.clone();
    draft.gesture.global_rules.push(GestureRule {
        sign: "UP".into(),
        name: "页面顶部".into(),
        valid: true,
        actions: vec![],
    });
    draft.gesture.templates.pop();
    draft.gesture.trace_width = 4.0;
    let changes = compute_diff(&saved, &draft);
    assert!(changes.iter().any(|item| item.field.contains("页面顶部")));
    assert!(changes.iter().any(|item| item.field.contains("模板")));
    assert!(
        changes
            .iter()
            .any(|item| item.field.contains("线宽") && item.after == "4.0 px")
    );
}

#[test]
fn enhance_changes_appear_in_semantic_diff() {
    let saved = Config::default();
    let mut draft = saved.clone();
    draft.modules.insert(ModuleId::Hotkeys, true);
    draft.hotkeys.rules.push(HotkeyRule {
        name: "快速计算器".into(),
        keys: "Ctrl+Alt+K".into(),
        valid: true,
        actions: vec![],
    });
    draft.wheel_edge.edge_width_dp = 14;
    draft.hot_corner.dwell_ms = 240;
    draft.window_enhance.wheel_natural = true;
    draft.clipboard.max_items = 30;
    let changes = compute_diff(&saved, &draft);
    assert!(changes.iter().any(|c| c.field.contains("全局热键")));
    assert!(changes.iter().any(|c| c.field.contains("快速计算器")));
    assert!(changes.iter().any(|c| c.field.contains("边缘宽度")));
    assert!(
        changes
            .iter()
            .any(|c| c.field.contains("触发角") && c.after == "240 ms")
    );
    assert!(changes.iter().any(|c| c.field.contains("自然滚动")));
    assert!(changes.iter().any(|c| c.field.contains("剪贴板历史")));
}
fn label(key: &str) -> &str {
    match key {
        "extensions" => "动作扩展",
        "enabled" => "启用",
        "actions" => "动作",
        "pointer" => "指针",
        "gesture" => "鼠标手势",
        "hotkeys" => "全局热键",
        "wheel_edge" => "边缘滚轮",
        "hot_corner" => "触发角",
        "window_enhance" => "窗口增强",
        "clipboard" => "剪贴板历史",
        "theme" => "主题外观",
        "preset" => "主题预设",
        "appearance" => "深浅模式",
        "sync_overlays" => "浮层随主题联动",
        "Graphite" => ThemePreset::Graphite.label(),
        "Tactile" => ThemePreset::Tactile.label(),
        "Fluent" => ThemePreset::Fluent.label(),
        "System" => "跟随系统",
        "Dark" => "深色",
        "Light" => "浅色",
        "agent" => "Agent 接入",
        "mcp_enabled" => "启用 MCP 服务器",
        "strict_background_only" => "严格后台无打扰",
        "allow_window_control" => "允许后台窗口控制",
        "allow_app_launch" => "允许后台静默启动",
        "shake_min_reversals" => "摇动折返段数",
        "shake_amplitude_ratio" => "摇动单段幅度",
        "rules" => "规则列表",
        "left" => "左边缘",
        "right" => "右边缘",
        "top" => "上边缘",
        "bottom" => "下边缘",
        "top_left" => "左上角",
        "top_right" => "右上角",
        "bottom_left" => "左下角",
        "bottom_right" => "右下角",
        "up_actions" => "上滚动作",
        "down_actions" => "下滚动作",
        "press_actions" => "中键动作",
        "edge_width_dp" => "边缘宽度",
        "corner_size_dp" => "角落尺寸",
        "dwell_ms" => "停留时长",
        "cooldown_ms" => "冷却时长",
        "alt_drag" => "Alt 拖动窗口",
        "alt_resize" => "Alt 调整窗口大小",
        "wheel_through" => "非激活滚轮穿透",
        "wheel_natural" => "自然滚动",
        "max_items" => "最大保留条数",
        "max_chars" => "单条字符上限",
        "ClipboardHistory" => "剪贴板历史",
        "templates" => "手势模板",
        "global_rules" => "全局规则",
        "app_groups" => "应用组",
        "trace_width" => "轨迹线宽",
        "trace_color" => "轨迹颜色",
        "fail_color" => "失败颜色",
        "draw_trace" => "显示轨迹",
        "draw_result" => "显示识别提示",
        "trace_arrow" => "轨迹箭头",
        "random_color" => "随机颜色",
        "font_size" => "提示字号",
        "sensitive" => "灵敏度",
        "start_distance" => "起始距离",
        "timeout_ms" => "手势超时",
        "wheel_switch" => "滚轮切换",
        "radial" => "灵控圆盘",
        "profiles" => "应用盘",
        "modules" => "模块开关",
        "app_profiles" => "应用规则",
        "profile_id" => "绑定圆盘",
        "max_scale" => "最大倍率",
        "fast_move_enabled" => "快速移动放大",
        "shake_enabled" => "摇动定位",
        "fast_move_ratio" => "快甩阈值",
        "pause_in_fullscreen" => "全屏暂停",
        "style" => "视觉样式",
        "excluded_apps" => "排除应用",
        "grow_ms" => "放大时长",
        "hold_ms" => "停留时长",
        "shrink_ms" => "缩小时长",
        "window_ms" => "快甩窗口",
        "shake_window_ms" => "摇动窗口",
        "hotkey" => "呼出热键",
        "mode" => "交互模式",
        "light_theme" => "浅色主题",
        "name" => "页名",
        "label" => "名称",
        "action" => "动作",
        "type" => "类型",
        "LaunchOrSwitch" => "启动或切换程序",
        "OpenUrl" => "打开网址",
        "SendKeys" => "发送组合键",
        "PasteSnippet" => "粘贴文本片段",
        "WindowOp" => "窗口操作",
        "ToggleModule" => "切换模块",
        "RunCommand" => "运行命令",
        "Sequence" => "动作序列",
        "Delay" => "等待",
        "ActiveWindows" => "活跃窗口速切",
        "ModuleToggles" => "模块开关",
        "ToggleTopMost" => "切换置顶",
        "Minimize" => "最小化",
        "ToggleMaximize" => "切换最大化",
        "Close" => "关闭窗口",
        "CloseSimilar" => "关闭同类窗口",
        "OpenSettings" => "打开设置中心",
        "ExcludeCurrentApp" => "排除当前程序",
        "PostMessage" => "发送窗口消息",
        "LegacyUnsupported" => "旧版待适配",
        "MoveToNextMonitor" => "移到下一显示器",
        "CycleOpacity" => "循环透明度",
        "LocateExecutable" => "定位程序",
        "OpenConfigFile" => "打开配置文件",
        "ReloadConfig" => "重新加载配置",
        "TogglePointerStyle" => "切换指针样式",
        "PauseAll" => "暂停或恢复全部",
        "Exit" => "退出核心",
        "kind" => "动态子盘",
        "steps" => "动作步骤",
        "ms" => "等待时间",
        "url" => "网址",
        "path" => "路径",
        "args" => "参数",
        "working_dir" => "工作目录",
        "process_name" => "进程名",
        "admin" => "管理员运行",
        "switch_if_running" => "已开切窗",
        "toggle_minimize" => "再次最小化",
        "keys" => "组合键",
        "op" => "窗口操作",
        "command" => "指令",
        "hidden" => "静默运行",
        "text" => "文本",
        "module" => "目标模块",
        "MagnifyCursor" => "原生指针放大",
        "HaloRing" => "高对比光环",
        "MagnifyWithHalo" => "放大 + 光环",
        "Auto" => "智能选择",
        "HoldAndFlick" => "按住划选",
        "TapAndClick" => "点击选择",
        _ => key,
    }
}
fn display(key: &str, v: &Value) -> String {
    match v {
        Value::Null => "未设置".into(),
        Value::Bool(on) => if *on { "开" } else { "关" }.into(),
        Value::Number(n) if key == "max_scale" => format!("{n}×"),
        Value::Number(n) if key == "trace_width" => format!("{n} px"),
        Value::Number(n) if key.ends_with("ms") => format!("{n} ms"),
        Value::String(s)
            if matches!(
                key,
                "type" | "op" | "style" | "mode" | "kind" | "command" | "preset" | "appearance"
            ) =>
        {
            label(s).to_owned()
        }
        Value::String(s) => s.clone(),
        Value::Array(a) => format!("{} 项", a.len()),
        Value::Object(_) => v["name"]
            .as_str()
            .or(v["label"].as_str())
            .or(v["type"].as_str())
            .unwrap_or("已设置")
            .into(),
        _ => v.to_string(),
    }
}
fn visit(out: &mut Vec<DiffEntry>, path: &str, key: &str, a: &Value, b: &Value) {
    if a == b {
        return;
    }
    // 空扩展列表在持久化时省略，首次添加和最后一次卸载仍要显示具体名称。
    if key == "extensions" && (a.is_array() || b.is_array()) && (a.is_null() || b.is_null()) {
        let empty = Value::Array(Vec::new());
        return visit(
            out,
            path,
            key,
            if a.is_null() { &empty } else { a },
            if b.is_null() { &empty } else { b },
        );
    }
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()).collect::<BTreeSet<_>>() {
                if path.is_empty() && matches!(k.as_str(), "uninstalled" | "setup_pending") {
                    continue;
                }
                let name = if matches!(key, "profiles" | "app_profiles") {
                    k.as_str()
                } else if key == "extensions" && k == "name" {
                    "名称"
                } else if key == "modules" {
                    serde_json::from_value::<ModuleId>(Value::String(k.clone()))
                        .unwrap()
                        .label()
                } else {
                    label(k)
                };
                let next = if matches!(k.as_str(), "pages" | "items") {
                    path.into()
                } else if path.is_empty() {
                    name.into()
                } else {
                    format!("{path} · {name}")
                };
                visit(out, &next, k, &a[k], &b[k]);
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            for i in 0..x.len().max(y.len()) {
                let before = x.get(i).unwrap_or(&Value::Null);
                let after = y.get(i).unwrap_or(&Value::Null);
                let name = match key {
                    "items" => format!("扇区 {}", i + 1),
                    "extensions" => after["name"]
                        .as_str()
                        .or_else(|| before["name"].as_str())
                        .unwrap_or("扩展")
                        .into(),
                    "pages" | "profiles" => before["name"]
                        .as_str()
                        .or_else(|| after["name"].as_str())
                        .unwrap_or("新页")
                        .into(),
                    _ if after["name"].is_string() => after["name"].as_str().unwrap().into(),
                    _ => format!("第 {} 项", i + 1),
                };
                visit(out, &format!("{path} · {name}"), key, before, after);
            }
        }
        _ => out.push(DiffEntry {
            field: path.into(),
            before: display(key, a),
            after: display(key, b),
        }),
    }
}
pub fn compute_diff(saved: &Config, draft: &Config) -> Vec<DiffEntry> {
    let mut out = vec![];
    if saved != draft {
        if saved.setup_pending != draft.setup_pending {
            let status = |pending| if pending { "待完成" } else { "已完成" };
            out.push(DiffEntry {
                field: "起始配置".into(),
                before: status(saved.setup_pending).into(),
                after: status(draft.setup_pending).into(),
            });
        }
        for &id in saved.uninstalled.symmetric_difference(&draft.uninstalled) {
            let status = |cfg: &Config| {
                if cfg.installed(id) {
                    "已安装"
                } else {
                    "已卸载"
                }
            };
            out.push(DiffEntry {
                field: format!("模块管理 · {}", id.label()),
                before: status(saved).into(),
                after: status(draft).into(),
            });
        }
        visit(
            &mut out,
            "",
            "",
            &serde_json::to_value(saved).expect("持久化配置"),
            &serde_json::to_value(draft).expect("持久化配置"),
        )
    }
    out
}
