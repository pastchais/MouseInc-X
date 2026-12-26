use super::*;
use serde_json::Value;
use std::collections::BTreeSet;

pub struct DiffEntry {
    pub field: String,
    pub before: String,
    pub after: String,
}

#[test]
fn preset_and_scenario_names_are_not_config_keys() -> anyhow::Result<()> {
    let mut before = Config::default();
    before.save_pet_preset("modules", false)?;
    before.save_pet_preset("accent_color", false)?;
    before
        .pet_library
        .scenarios
        .insert("model".into(), "modules".into());
    let mut after = before.clone();
    after.pet.scale_percent = 125;
    after.save_pet_preset("modules", true)?;
    after
        .pet_library
        .scenarios
        .insert("model".into(), "accent_color".into());
    let changes = compute_diff(&before, &after);
    assert!(
        changes
            .iter()
            .any(|entry| entry.field == "桌宠预设 · modules · 桌宠大小" && entry.after == "125%")
    );
    assert!(
        changes
            .iter()
            .any(|entry| entry.field == "场景桌宠 · model" && entry.after == "accent_color")
    );
    Ok(())
}

#[test]
fn scenario_diff_keeps_user_labels_and_resolves_module_names() {
    let before = Config::default();
    let mut after = before.clone();
    after
        .scenarios
        .insert("移动办公".into(), [(ModuleId::SuperDrag, true)].into());
    let added = compute_diff(&before, &after);
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].field, "自定义场景 · 移动办公 · 拖拽暂存");
    assert_eq!(added[0].after, "开");
    assert_eq!(compute_diff(&after, &before)[0].before, "开");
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
            .any(|entry| entry.field.contains("鼠标手势") && entry.after == "已移除")
    );
    assert!(
        changes
            .iter()
            .any(|entry| entry.field.contains("全局热键") && entry.after == "已添加")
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

#[test]
fn volume_changes_show_the_actual_step_and_operation() {
    let saved = Config::default();
    let mut draft = saved.clone();
    draft.wheel_edge.volume.step_percent = 5;
    draft.wheel_edge.volume.preview_sound = false;
    draft.wheel_edge.left.up_actions = vec![Action::SystemVolume { op: VolumeOp::Down }];
    let changes = compute_diff(&saved, &draft);
    assert!(
        changes
            .iter()
            .any(|e| e.field.contains("每格音量") && e.before == "2%" && e.after == "5%")
    );
    assert!(
        changes
            .iter()
            .any(|e| e.field.contains("变化提示音") && e.after == "关")
    );
    assert!(
        changes.iter().any(|e| e.field.contains("音量操作")
            && e.before == "增大音量"
            && e.after == "减小音量")
    );
}

#[test]
fn new_volume_drag_and_pack_labels_are_semantic() {
    let saved = Config::default();
    let mut draft = saved.clone();
    draft.wheel_edge.volume.osd_mode = crate::config::VolumeOsdMode::Off;
    draft.wheel_edge.volume.show_osd = false;
    draft.drag_tools.click_summon = true;
    draft.drag_tools.click_summon_button = crate::drag_tools::DragSummonButton::Middle;
    let changes = compute_diff(&saved, &draft);
    assert!(changes.iter().any(|e| {
        e.field.contains("显示方式") && e.before == "系统原生" && e.after == "关闭"
    }));
    assert!(!changes.iter().any(|e| e.field.contains("百分比浮层")));
    assert!(
        changes
            .iter()
            .any(|e| e.field.contains("拖拽时点按唤出") && e.after == "开")
    );
    assert!(
        changes
            .iter()
            .any(|e| e.field.contains("唤出按键") && e.after == "中键")
    );
    assert_eq!(label("Common"), "通用简易");
    assert_eq!(label("Media"), "媒体控制");
}

fn label(key: &str) -> &str {
    match key {
        "scenarios" => "自定义场景",
        "scenario" => "自动场景",
        "displays" => "分屏设置",
        "app_volume" => "Ctrl 调节前台应用音量",
        "monitor_brightness" => "Shift 调节显示器亮度",
        "taskbar_switch" => "任务栏滚轮切换窗口",
        "window_layouts" => "窗口布局快照",
        "layout_displays" => "布局关联的显示器",
        "program" => "程序路径",
        "class_name" => "窗口类",
        "work" => "屏幕工作区",
        "offset" => "相对位置",
        "maximized" => "最大化",
        "choose_window" => "手动匹配窗口",
        "snap" => "拖动窗口吸附",
        "columns" => "分屏列宽",
        "rows" => "分屏行高",
        "triggers" => "手势触发键",
        "button" => "鼠标按键",
        "modifiers" => "修饰键",
        "group" => "指定应用组",
        "Right" => "右键",
        "Middle" => "中键",
        "X1" => "侧键 1",
        "X2" => "侧键 2",
        "drag_tools" => "拖拽与划词",
        "edge" => "停靠边缘",
        "shake_summon" => "开启拖拽摇动唤出",
        "click_summon" => "拖拽时点按唤出",
        "click_summon_button" => "唤出按键",
        "auto_remove_on_drag_out" => "拖出后自动移出",
        "auto_hide_when_empty" => "清空后自动隐藏",
        "files" => "文件操作",
        "search" => "搜索引擎",
        "local_only" => "只显示复制",
        "Reveal" => "定位首个文件",
        "CopyPaths" => "复制全部路径",
        "Bing" => "必应",
        "Baidu" => "百度",
        "font" => "键帽字体",
        "accent" => "键帽强调色",
        "Raised" => "立体",
        "Compact" => "紧凑",
        "Contrast" => "高对比",
        "SegoeUi" => "Segoe UI",
        "Free" => "自由位置",
        "extensions" => "动作扩展",
        "enabled" => "启用",
        "disabled" => "停用",
        "actions" => "动作",
        "pointer" => "指针",
        "gesture" => "鼠标手势",
        "gesture_packs" => "手势包",
        "app" => "目标应用",
        "pack" => "方案",
        "entries" => "手势包规则",
        "installed" => "添加时规则",
        "previous" => "原规则",
        "Common" => "通用简易",
        "Browser" => "浏览器",
        "Explorer" => "文件资源管理器",
        "Code" => "VS Code",
        "Window" => "窗口布局",
        "Media" => "媒体控制",
        "recording_privacy" => "录屏隐私保护",
        "restore" => "结束录屏时还原",
        "demo_shortcuts" => "自定义快捷键",
        "live_echo" => "键鼠回显",
        "keyboard" => "键盘键帽",
        "mouse" => "鼠标提示",
        "scope" => "显示范围",
        "position" => "位置",
        "Custom" => "自定义筛选",
        "Demo" => "快捷键演示",
        "TopCenter" => "顶部居中",
        "BottomCenter" => "底部居中",
        "BottomLeft" => "左下角",
        "BottomRight" => "右下角",
        "tray_pins" => "托盘置顶",
        "pet" => "BongoCat 桌宠",
        "pet_library" => "桌宠偏好",
        "custom_model" => "本地模型目录",
        "custom_models" => "本地模型",
        "presets" => "命名预设",
        "preferences" => "分模型设置",
        "monitor" => "显示器",
        "x_percent" => "水平位置",
        "y_percent" => "垂直位置",
        "interaction_key" => "临时交互键",
        "hover_delay_seconds" => "悬停延迟",
        "gamepad" => "手柄响应",
        "mirror_pointer_x" => "反转水平跟随",
        "mirror_pointer_y" => "反转垂直跟随",
        "random_behavior" => "随机表现",
        "random_interval_seconds" => "随机间隔",
        "motion_sound" => "动作音效",
        "model" => "桌宠模型",
        "TopLeft" => "左上角",
        "TopRight" => "右上角",
        "scale_percent" => "桌宠大小",
        "opacity_percent" => "桌宠不透明度",
        "maximum_fps" => "帧率上限",
        "always_on_top" => "窗口置顶",
        "click_through" => "鼠标穿透",
        "hide_on_pointer_hover" => "悬停时隐藏",
        "hide_on_idle" => "空闲时隐藏",
        "hide_on_idle_delay_seconds" => "空闲时间",
        "mirror" => "水平镜像",
        "show_all_pressed_keys" => "显示所有按键",
        "reduce_motion" => "减少动效",
        "size" => "尺寸",
        "opacity" => "不透明度",
        "x" => "水平位置",
        "y" => "垂直位置",
        "hotkeys" => "全局热键",
        "wheel_edge" => "边缘滚轮",
        "hot_corner" => "触发角",
        "window_enhance" => "窗口增强",
        "clipboard" => "剪贴板历史",
        "theme" => "主题外观",
        "preset" => "主题预设",
        "appearance" => "深浅模式",
        "accent_color" => "强调色",
        "halo_color" => "光圈颜色",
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
        "volume" => "音量调节",
        "step_percent" => "每格音量",
        "preview_sound" => "变化提示音",
        "sound_style" => "提示音类型",
        "custom_sound_path" => "自定义音效文件",
        "mute_sound" => "解除静音时提示",
        "cold_start_ms" => "冷启动前导",
        "Bubble" => "泡泡",
        "Crisp" => "清脆",
        "osd_mode" => "显示方式",
        "show_osd" => "百分比浮层",
        "fullscreen_pause" => "全屏自动暂停",
        "auto_resume" => "退出全屏自动恢复",
        "hide_bongocat" => "全屏时隐藏桌宠",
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
        "match_apps" => "匹配应用",
        "ignore_global" => "忽略全局规则",
        "sign" => "手势标识",
        "points" => "轨迹坐标",
        "valid" => "规则",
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
        "SystemVolume" => "系统音量",
        "Up" => "增大音量",
        "Down" => "减小音量",
        "ToggleMute" => "切换静音",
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
        "LeftHalf" => "左半屏",
        "RightHalf" => "右半屏",
        "Center" => "窗口居中",
        "RestoreLayout" => "恢复上次布局",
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
        Value::String(_) if matches!(key, "accent_color" | "halo_color") => {
            serde_json::from_value::<AccentColor>(v.clone())
                .expect("颜色来自已校验的配置")
                .label()
                .to_owned()
        }
        Value::Null => "未设置".into(),
        Value::Bool(on) => if *on { "开" } else { "关" }.into(),
        Value::Number(n) if key == "max_scale" => format!("{n}×"),
        Value::Number(n)
            if matches!(
                key,
                "step_percent" | "opacity" | "scale_percent" | "opacity_percent"
            ) =>
        {
            format!("{n}%")
        }
        Value::String(_) if key == "model" => serde_json::from_value::<PetModel>(v.clone())
            .expect("桌宠模型来自已校验配置")
            .label()
            .into(),
        Value::Number(n) if key == "trace_width" => format!("{n} px"),
        Value::Number(n) if matches!(key, "columns" | "rows") => format!("{n}%"),
        Value::Number(n) if key == "modifiers" => {
            let mask = n.as_u64().unwrap_or_default();
            let keys = ["Ctrl", "Shift", "Alt", "Win"]
                .into_iter()
                .enumerate()
                .filter_map(|(bit, name)| (mask & (1 << bit) != 0).then_some(name))
                .collect::<Vec<_>>();
            if keys.is_empty() {
                "无".into()
            } else {
                keys.join(" + ")
            }
        }
        Value::Number(n) if key.ends_with("ms") => format!("{n} ms"),
        Value::String(_) if key == "sound_style" => {
            serde_json::from_value::<crate::config::VolumeSoundStyle>(v.clone())
                .expect("提示音来自已校验配置")
                .label()
                .into()
        }
        Value::String(_) if key == "demo_shortcuts" => {
            let shortcut: crate::presentation::Shortcut =
                serde_json::from_value(v.clone()).unwrap();
            format!("{} · {}", shortcut.keys(), shortcut.label())
        }
        Value::String(s) if key == "edge" => if s == "Left" { "左侧" } else { "右侧" }.into(),
        Value::String(s) if key == "font" && s == "System" => "系统字体".into(),
        Value::String(s) if key == "position" && s == "Center" => "居中".into(),
        Value::String(s) if key == "osd_mode" => match s.as_str() {
            "Native" => "系统原生",
            "Compact" => "紧凑浮层",
            "Off" => "关闭",
            _ => s.as_str(),
        }
        .into(),
        Value::String(s)
            if matches!(
                key,
                "type"
                    | "op"
                    | "style"
                    | "mode"
                    | "kind"
                    | "command"
                    | "preset"
                    | "appearance"
                    | "pack"
                    | "scope"
                    | "position"
                    | "font"
                    | "button"
                    | "click_summon_button"
                    | "search"
                    | "files"
            ) =>
        {
            label(s).to_owned()
        }
        Value::String(s) => s.clone(),
        Value::Array(a) => format!("{} 项", a.len()),
        Value::Object(_) if key == "position" && v["Free"].is_object() => {
            format!("自由位置 ({}, {})", v["Free"]["x"], v["Free"]["y"])
        }
        Value::Object(_) if key == "triggers" => {
            let button = display("button", &v["button"]);
            let modifiers = display("modifiers", &v["modifiers"]);
            let button = if modifiers == "无" {
                button
            } else {
                format!("{modifiers} + {button}")
            };
            format!("{button} · {}", v["group"].as_str().unwrap_or("自动匹配"))
        }
        Value::Object(_) if v["type"] == "SystemVolume" => {
            label(v["op"].as_str().unwrap_or("SystemVolume")).into()
        }
        Value::Object(_) if key == "gesture_packs" => {
            label(v["pack"].as_str().unwrap_or("gesture_packs")).into()
        }
        Value::Object(_) if key == "tray_pins" => {
            let pin: TrayPin = serde_json::from_value(v.clone()).unwrap();
            pin.label().into()
        }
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
    if key == "pet_library" && path == "桌宠偏好" {
        for (group, title, field) in [
            ("presets", "桌宠预设", "pet"),
            ("scenarios", "场景桌宠", "name"),
        ] {
            let names = a[group]
                .as_object()
                .into_iter()
                .chain(b[group].as_object())
                .flat_map(|map| map.keys())
                .collect::<BTreeSet<_>>();
            for name in names {
                visit(
                    out,
                    &format!("{title} · {name}"),
                    field,
                    &a[group][name],
                    &b[group][name],
                );
            }
        }
        visit(out, "当前桌宠预设", "name", &a["selected"], &b["selected"]);
        visit(
            out,
            "本地桌宠模型",
            "custom_models",
            &a["custom_models"],
            &b["custom_models"],
        );
        if a["preferences"] != b["preferences"] {
            let count = |library: &Value| {
                library["preferences"]
                    .as_object()
                    .map_or(0, |map| map.len())
            };
            if count(a) != 0 || count(b) != 0 {
                out.push(DiffEntry {
                    field: "分模型设置".into(),
                    before: format!("{} 项", count(a)),
                    after: format!("已更新 · {} 项", count(b)),
                });
            }
        }
        return;
    }
    if key == "scenarios" && path == "自定义场景" {
        let names = a
            .as_object()
            .into_iter()
            .chain(b.as_object())
            .flat_map(|map| map.keys())
            .collect::<BTreeSet<_>>();
        for name in names {
            let empty = Value::Object(Default::default());
            let before = a.get(name).unwrap_or(&empty);
            let after = b.get(name).unwrap_or(&empty);
            let field = format!("{path} · {name}");
            if before == after && a.get(name) != b.get(name) {
                out.push(DiffEntry {
                    field,
                    before: display(key, &a[name]),
                    after: display(key, &b[name]),
                });
            } else {
                visit(out, &field, "modules", before, after);
            }
        }
        return;
    }
    if matches!(key, "extensions" | "gesture_packs" | "tray_pins")
        && (a.is_array() || b.is_array())
        && (a.is_null() || b.is_null())
    {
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
                // show_osd 仅为旧配置镜像；osd_mode 同时变化时只展示 osd_mode，避免重复差异。
                if k == "show_osd" && x.get("osd_mode") != y.get("osd_mode") {
                    continue;
                }
                let name = if key == "pet" && k == "keyboard" {
                    "键盘响应"
                } else if key == "pet" && k == "pointer" {
                    "跟随指针"
                } else if path == "键鼠回显" && k == "hold_ms" {
                    "键帽停留时间"
                } else if matches!(key, "profiles" | "app_profiles") {
                    k.as_str()
                } else if matches!(key, "extensions" | "rules" | "global_rules" | "app_groups")
                    && k == "name"
                {
                    "名称"
                } else if path == "键鼠回显" && k == "actions" {
                    "手势与动作名称"
                } else if k == "op" && (a["type"] == "SystemVolume" || b["type"] == "SystemVolume")
                {
                    "音量操作"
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
                    "gesture_packs" => after["app"]
                        .as_str()
                        .or_else(|| before["app"].as_str())
                        .unwrap_or("目标应用")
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
                    "已添加"
                } else {
                    "已移除"
                }
            };
            out.push(DiffEntry {
                field: format!("管理模块 · {}", id.label()),
                before: status(saved).into(),
                after: status(draft).into(),
            });
        }
        let snapshot = |config: &Config| {
            let mut value = serde_json::to_value(config).expect("持久化配置");
            if saved.pet != draft.pet {
                value["pet"] = serde_json::to_value(&config.pet).expect("桌宠配置");
            }
            if saved.pet_library != draft.pet_library {
                value["pet_library"] = serde_json::to_value(&config.pet_library).expect("桌宠偏好");
            }
            value
        };
        visit(&mut out, "", "", &snapshot(saved), &snapshot(draft))
    }
    out
}
