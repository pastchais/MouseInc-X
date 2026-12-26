//! Standard MCP JSON-RPC 2.0 Stdio server (`MouseInc-X.exe --mcp`).
//! Strictly background-only: never moves the physical mouse cursor, never steals focus,
//! and applies config mutations live via Named Pipe when the daemon is running.

use crate::{
    actions::background,
    config::{
        self, Action, Config, GestureRule, PointerSensitivityPreset, RadialItem, ThemeAppearance,
        ThemePreset,
    },
    gesture::gif_export,
    ipc::{Reply, Request, client::Client},
    modules::ModuleId,
    theme::BrandPalette,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
};

pub const AGENT_SKILL_MD: &str = r#"---
name: mouseinc-x
description: Operate and customize MouseInc-X strictly in the background via its built-in MCP server (`MouseInc-X.exe --mcp`) without ever stealing the user's mouse cursor or foreground focus. Use when configuring modules, themes, pointer sensitivity, radial menus, mouse gestures, exporting gesture GIFs, reading clipboard history, or managing Windows in the background.
---

# MouseInc-X Agent Skill（严格后台无打扰操作规范）

MouseInc-X 内置单文件 MCP 服务器（`MouseInc-X.exe --mcp`），所有工具均遵循**严格后台无打扰原则**：
- **绝不移动用户物理鼠标**（零 `SetCursorPos` / 零模拟拖拽）
- **绝不抢夺前台焦点**（窗口操作统一使用 `SWP_NOACTIVATE`、`SW_SHOWMINNOACTIVE`、`SW_SHOWNOACTIVATE`、`PostMessageW`）
- **绝不弹出浮层或向活动窗口注入按键**
- 配置修改在常驻核心在线时通过 Named Pipe 实时生效，离线时安全原子写盘并自动备份（保留最近 10 份快照）。

## MCP 配置示例

```json
{
  "mcpServers": {
    "mouseinc-x": {
      "command": "MouseInc-X.exe",
      "args": ["--mcp"]
    }
  }
}
```

## 常用能力速查

| 场景 | MCP 工具 | 说明 |
| --- | --- | --- |
| 查询状态与运行模块 | `mouseinc_get_status` | 查看在线状态、运行模块、主题、热键冲突 |
| 开关功能模块 | `mouseinc_set_module` | 切换已添加模块的全局开关，按应用启用的例外继续生效 |
| 切换品牌主题预设 | `mouseinc_set_theme` | `graphite` / `tactile` / `fluent` + `system` / `dark` / `light` |
| 校准指针防误触灵敏度 | `mouseinc_set_pointer_sensitivity` | 一键 `calm` / `balanced` / `sensitive` 或自定义参数 |
| 定制灵控 6 格圆盘 | `mouseinc_list_radial` / `mouseinc_upsert_radial_slot` | 调整任意页任意扇区标签与动作 |
| 管理手势与导出 GIF | `mouseinc_list_gestures` / `mouseinc_upsert_gesture_rule` / `mouseinc_delete_gesture_rule` / `mouseinc_export_gesture_gif` | 按 `sign` 增删改手势规则，应用组规则另传 `group_name`，也可导出动画 |
| 读写剪贴板历史 | `mouseinc_get_clipboard_history` / `mouseinc_clear_clipboard_history` | 读取常驻内存历史或一键清空 |
| 后台无焦点窗口管理 | `mouseinc_list_windows` / `mouseinc_window_control_background` | 置顶、透明度、最小化、移屏、调整尺寸、投递消息，绝不抢焦点 |
| 后台静默启动 | `mouseinc_launch_background` | 以 `CREATE_NO_WINDOW` 或 `SW_SHOWMINNOACTIVE` 启动程序 |
"#;

#[cfg(feature = "settings-ui")]
pub fn mcp_config_snippet(exe: &Path, cfg_path: &Path) -> String {
    let payload = json!({
        "mcpServers": {
            "mouseinc-x": {
                "command": exe.display().to_string(),
                "args": ["--mcp", "--config", cfg_path.display().to_string()]
            }
        }
    });
    serde_json::to_string_pretty(&payload).unwrap_or_default()
}

#[cfg(feature = "settings-ui")]
pub fn export_skill_file(cfg_path: &Path) -> Result<PathBuf> {
    let dir = cfg_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("skills")
        .join("mouseinc-x");
    std::fs::create_dir_all(&dir)?;
    let out = dir.join("SKILL.md");
    std::fs::write(&out, AGENT_SKILL_MD)?;
    Ok(out)
}

fn connect_core(cfg_path: &Path) -> Result<Option<Client>> {
    match Client::connect(cfg_path) {
        Ok(client) => Ok(Some(client)),
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|cause| cause.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error).context("连接常驻核心失败"),
    }
}

fn load_live_config(cfg_path: &Path) -> Result<(Config, bool)> {
    let Some(mut client) = connect_core(cfg_path)? else {
        return Ok((config::load(cfg_path)?, false));
    };
    let request = match client.request(Request::GetStatus)? {
        Reply::Status {
            supports_changes: true,
            ..
        } => Request::GetSavedConfig,
        Reply::Status {
            preview_active: false,
            ..
        } => Request::GetConfig,
        Reply::Status { .. } => bail!("请先保存或取消旧版设置中心预览"),
        Reply::Error(reason) => bail!("读取常驻状态失败 · {reason}"),
        _ => bail!("常驻核心状态响应异常"),
    };
    match client.request(request)? {
        Reply::Config(cfg) => Ok((*cfg, true)),
        Reply::Error(reason) => bail!("读取已保存配置失败 · {reason}"),
        _ => bail!("常驻核心配置响应异常"),
    }
}

fn persist_config(cfg_path: &Path, base: &Config, cfg: &mut Config) -> Result<bool> {
    config::validate(cfg)?;
    if let Some(mut client) = connect_core(cfg_path)? {
        let request = match client.request(Request::GetStatus)? {
            Reply::Status {
                supports_changes: true,
                ..
            } => Request::SaveChanges {
                base: Box::new(base.clone()),
                edited: Box::new(cfg.clone()),
            },
            Reply::Status { .. } => Request::SaveConfig(Box::new(cfg.clone())),
            Reply::Error(msg) => bail!("无法读取常驻状态 · {msg}"),
            _ => bail!("常驻核心状态响应异常"),
        };
        match client.request(request)? {
            Reply::Config(saved) => *cfg = *saved,
            Reply::Ok => (),
            Reply::Error(msg) => bail!("常驻核心拒绝保存配置: {msg}"),
            _ => bail!("常驻核心保存响应异常"),
        }
        return Ok(true);
    }
    *cfg = config::save_changes(cfg_path, base, cfg)?;
    Ok(false)
}

fn parse_module(name: &str) -> Result<ModuleId> {
    match name.trim() {
        "PointerLocator" | "pointer" => Ok(ModuleId::PointerLocator),
        "RadialMenu" | "radial" => Ok(ModuleId::RadialMenu),
        "MouseGesture" | "gesture" => Ok(ModuleId::MouseGesture),
        "Hotkeys" | "hotkeys" => Ok(ModuleId::Hotkeys),
        "WheelEdge" | "wheel_edge" => Ok(ModuleId::WheelEdge),
        "HotCorner" | "hot_corner" => Ok(ModuleId::HotCorner),
        "WindowEnhance" | "window_enhance" => Ok(ModuleId::WindowEnhance),
        "ClipboardTools" | "clipboard" => Ok(ModuleId::ClipboardTools),
        "LiveEcho" | "live_echo" => Ok(ModuleId::LiveEcho),
        "SuperDrag" | "super_drag" => Ok(ModuleId::SuperDrag),
        "SelectionBar" | "selection_bar" => Ok(ModuleId::SelectionBar),
        other => bail!("未知模块 {other}"),
    }
}

fn tools_schema() -> Value {
    json!([
        {
            "name": "mouseinc_get_status",
            "description": "获取 MouseInc-X 运行状态、已启用模块、主题预设、指针灵敏度档位与热键冲突列表（只读后台）",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "mouseinc_set_module",
            "description": "切换已添加模块的全局开关，按应用启用的例外继续生效",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "module": { "type": "string", "enum": ModuleId::builtins().collect::<Vec<_>>() },
                    "enabled": { "type": "boolean" }
                },
                "required": ["module", "enabled"]
            }
        },
        {
            "name": "mouseinc_set_theme",
            "description": "切换 MouseInc-X 品牌主题预设与深浅外观，自动联动托盘图标、设置中心与浮层",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "enum": ["graphite", "tactile", "fluent"] },
                    "appearance": { "type": "string", "enum": ["system", "dark", "light"] },
                    "sync_overlays": { "type": "boolean" }
                }
            }
        },
        {
            "name": "mouseinc_set_pointer_sensitivity",
            "description": "调整鼠标快速移动/摇动放大的灵敏度预设（calm/balanced/sensitive）或精细阈值",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "enum": ["calm", "balanced", "sensitive"] },
                    "fast_move_enabled": { "type": "boolean" },
                    "shake_enabled": { "type": "boolean" },
                    "fast_move_ratio": { "type": "number", "minimum": 0.10, "maximum": 0.85 },
                    "window_ms": { "type": "integer", "minimum": 40, "maximum": 500 },
                    "shake_min_reversals": { "type": "integer", "minimum": 2, "maximum": 12 },
                    "shake_amplitude_ratio": { "type": "number", "minimum": 0.02, "maximum": 0.30 }
                }
            }
        },
        {
            "name": "mouseinc_list_radial",
            "description": "查看灵控圆盘的所有页面与扇区配置",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "mouseinc_upsert_radial_slot",
            "description": "修改灵控圆盘指定页面指定扇区（最多 8 格）的名称与动作并即时生效",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "page_index": { "type": "integer", "minimum": 0 },
                    "slot_index": { "type": "integer", "minimum": 0, "maximum": 7 },
                    "label": { "type": "string" },
                    "action": { "type": "object", "description": "MouseInc-X 统一 Action JSON 对象，如 {\"type\":\"SendKeys\",\"keys\":\"Ctrl+C\"}" }
                },
                "required": ["page_index", "slot_index", "label", "action"]
            }
        },
        {
            "name": "mouseinc_list_gestures",
            "description": "列出已注册手势模板、全局规则与应用组规则",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "mouseinc_upsert_gesture_rule",
            "description": "新增或更新全局/指定应用组的鼠标手势规则并保存生效",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "sign": { "type": "string" },
                    "name": { "type": "string" },
                    "actions": { "type": "array", "items": { "type": "object" } },
                    "valid": { "type": "boolean" },
                    "group_name": { "type": "string", "description": "可选：填入应用组名称；留空则写入全局规则" }
                },
                "required": ["sign", "name", "actions"]
            }
        },
        {
            "name": "mouseinc_delete_gesture_rule",
            "description": "按标识删除一条全局或应用组手势规则，保留轨迹模板",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "sign": { "type": "string", "minLength": 1 },
                    "group_name": { "type": "string", "description": "指定应用组名称，留空为全局规则" }
                },
                "additionalProperties": false,
                "required": ["sign"]
            }
        },
        {
            "name": "mouseinc_export_gesture_gif",
            "description": "将指定手势模板（或自定义轨迹点）导出为循环动画 GIF89a 文件",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "sign": { "type": "string", "description": "手势模板标识，如 UP-RIGHT" },
                    "label": { "type": "string", "description": "可选中文说明文字" },
                    "out_path": { "type": "string", "description": "可选 GIF 文件名或 exports/gestures 下的完整路径，默认 exports/gestures/<sign>.gif" },
                    "points": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 } }
                },
                "required": ["sign"]
            }
        },
        {
            "name": "mouseinc_list_hotkeys",
            "description": "列出当前配置的全局热键规则",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "mouseinc_get_clipboard_history",
            "description": "读取常驻核心当前缓存的剪贴板文本历史（只读后台）",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "mouseinc_clear_clipboard_history",
            "description": "清空常驻核心内存中的剪贴板历史",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "mouseinc_list_windows",
            "description": "枚举当前桌面可见顶层窗口（hwnd、标题、进程名、坐标尺寸、最小化/置顶状态），绝不触碰鼠标或焦点",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "mouseinc_window_control_background",
            "description": "在后台无打扰控制目标窗口（绝不移动鼠标、绝不抢前台焦点）：支持 toggle_topmost / set_topmost / set_opacity / minimize / restore_inactive / move_resize / move_to_next_monitor / close / post_message",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer" },
                    "process_name": { "type": "string" },
                    "op": { "type": "string", "enum": ["toggle_topmost","set_topmost","set_opacity","minimize","restore_inactive","move_resize","move_to_next_monitor","close","post_message"] },
                    "enabled": { "type": "boolean" },
                    "alpha": { "type": "integer", "minimum": 50, "maximum": 255 },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" },
                    "msg": { "type": "integer" },
                    "wparam": { "type": "integer" },
                    "lparam": { "type": "integer" }
                },
                "required": ["op"]
            }
        },
        {
            "name": "mouseinc_launch_background",
            "description": "在后台静默或最小化无焦点启动程序/命令（绝不抢占用户当前焦点和鼠标）",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "args": { "type": "string" },
                    "hidden": { "type": "boolean", "description": "true 为无窗口静默执行；false 为最小化无焦点启动" }
                },
                "required": ["path"]
            }
        }
    ])
}

fn gesture_rules<'a>(cfg: &'a mut Config, args: &Value) -> Result<&'a mut Vec<GestureRule>> {
    let Some(value) = args.get("group_name") else {
        return Ok(&mut cfg.gesture.global_rules);
    };
    let name = value.as_str().context("group_name 必须为字符串")?.trim();
    if name.is_empty() {
        return Ok(&mut cfg.gesture.global_rules);
    }
    let mut groups = cfg
        .gesture
        .app_groups
        .iter_mut()
        .filter(|g| g.name.eq_ignore_ascii_case(name));
    let group = groups
        .next()
        .with_context(|| format!("未找到应用组 {name}"))?;
    ensure!(
        groups.next().is_none(),
        "存在重名应用组 {name}，请在设置中心确认"
    );
    Ok(&mut group.rules)
}

fn call_tool(cfg_path: &Path, name: &str, args: &Value) -> Result<Value> {
    let (mut cfg, online) = load_live_config(cfg_path)?;
    let base = cfg.clone();
    ensure!(
        cfg.agent.mcp_enabled,
        "MouseInc-X 已在设置中关闭 Agent MCP 接入（请在设置中心「Agent 接入」重新开启）"
    );

    match name {
        "mouseinc_set_pointer_sensitivity" => cfg.require_installed(ModuleId::PointerLocator)?,
        "mouseinc_list_radial" | "mouseinc_upsert_radial_slot" => {
            cfg.require_installed(ModuleId::RadialMenu)?
        }
        "mouseinc_list_gestures"
        | "mouseinc_upsert_gesture_rule"
        | "mouseinc_delete_gesture_rule"
        | "mouseinc_export_gesture_gif" => cfg.require_installed(ModuleId::MouseGesture)?,
        "mouseinc_list_hotkeys" => cfg.require_installed(ModuleId::Hotkeys)?,
        "mouseinc_get_clipboard_history" | "mouseinc_clear_clipboard_history" => {
            cfg.require_installed(ModuleId::ClipboardTools)?
        }
        _ => {}
    }
    match name {
        "mouseinc_get_status" => {
            let live_status = Client::connect(cfg_path)
                .ok()
                .and_then(|mut c| c.request(Request::GetStatus).ok())
                .and_then(|r| match r {
                    Reply::Status {
                        version,
                        paused,
                        preview_active,
                        running,
                        hotkey_error,
                        hotkey_conflicts,
                        ..
                    } => Some(json!({
                        "online": true,
                        "version": version,
                        "paused": paused,
                        "preview_active": preview_active,
                        "running_modules": running,
                        "hotkey_error": hotkey_error,
                        "hotkey_conflicts": hotkey_conflicts,
                    })),
                    _ => None,
                })
                .unwrap_or_else(
                    || json!({ "online": false, "version": env!("CARGO_PKG_VERSION") }),
                );
            let sensitivity = PointerSensitivityPreset::detect(&cfg.pointer)
                .map(|p| p.label())
                .unwrap_or("自定义");
            Ok(json!({
                "daemon": live_status,
                "config_path": cfg_path.display().to_string(),
                "strict_background_only": cfg.agent.strict_background_only,
                "theme": cfg.theme,
                "pointer_sensitivity": sensitivity,
                "modules": cfg.modules,
                "uninstalled": cfg.uninstalled,
            }))
        }
        "mouseinc_set_module" => {
            let module = parse_module(args["module"].as_str().context("缺少 module")?)?;
            let enabled = args["enabled"].as_bool().context("缺少 enabled")?;
            cfg.set_enabled(module, enabled)?;
            let applied_live = persist_config(cfg_path, &base, &mut cfg)?;
            Ok(json!({
                "ok": true,
                "module": format!("{module:?}"),
                "enabled": enabled,
                "applied_live": applied_live,
                "daemon_was_online": online
            }))
        }
        "mouseinc_set_theme" => {
            if let Some(p) = args.get("preset").and_then(Value::as_str) {
                cfg.theme.preset = match p.to_ascii_lowercase().as_str() {
                    "graphite" => ThemePreset::Graphite,
                    "tactile" => ThemePreset::Tactile,
                    "fluent" => ThemePreset::Fluent,
                    other => bail!("未知主题预设 {other}"),
                };
            }
            if let Some(a) = args.get("appearance").and_then(Value::as_str) {
                cfg.theme.appearance = match a.to_ascii_lowercase().as_str() {
                    "system" => ThemeAppearance::System,
                    "dark" => ThemeAppearance::Dark,
                    "light" => ThemeAppearance::Light,
                    other => bail!("未知深浅模式 {other}"),
                };
            }
            if let Some(sync) = args.get("sync_overlays").and_then(Value::as_bool) {
                cfg.theme.sync_overlays = sync;
            }
            let applied_live = persist_config(cfg_path, &base, &mut cfg)?;
            Ok(json!({ "ok": true, "theme": cfg.theme, "applied_live": applied_live }))
        }
        "mouseinc_set_pointer_sensitivity" => {
            if let Some(p) = args.get("preset").and_then(Value::as_str) {
                let preset = match p.to_ascii_lowercase().as_str() {
                    "calm" => PointerSensitivityPreset::Calm,
                    "balanced" => PointerSensitivityPreset::Balanced,
                    "sensitive" => PointerSensitivityPreset::Sensitive,
                    other => bail!("未知灵敏度预设 {other}"),
                };
                preset.apply(&mut cfg.pointer);
            }
            if let Some(v) = args.get("fast_move_enabled").and_then(Value::as_bool) {
                cfg.pointer.fast_move_enabled = v;
            }
            if let Some(v) = args.get("shake_enabled").and_then(Value::as_bool) {
                cfg.pointer.shake_enabled = v;
            }
            if let Some(v) = args.get("fast_move_ratio").and_then(Value::as_f64) {
                cfg.pointer.fast_move_ratio = v;
            }
            if let Some(v) = args.get("window_ms").and_then(Value::as_u64) {
                cfg.pointer.window_ms = v;
            }
            if let Some(v) = args.get("shake_min_reversals").and_then(Value::as_u64) {
                cfg.pointer.shake_min_reversals = v as usize;
            }
            if let Some(v) = args.get("shake_amplitude_ratio").and_then(Value::as_f64) {
                cfg.pointer.shake_amplitude_ratio = v;
            }
            let applied_live = persist_config(cfg_path, &base, &mut cfg)?;
            Ok(json!({ "ok": true, "pointer": cfg.pointer, "applied_live": applied_live }))
        }
        "mouseinc_list_radial" => Ok(json!({
            "hotkey": cfg.radial.hotkey,
            "mode": cfg.radial.mode,
            "pages": cfg.radial.pages,
            "profiles": cfg.radial.profiles.keys().collect::<Vec<_>>(),
        })),
        "mouseinc_upsert_radial_slot" => {
            let page_idx = args["page_index"]
                .as_u64()
                .context("page_index 必须是非负整数")? as usize;
            let slot_idx = args["slot_index"]
                .as_u64()
                .context("slot_index 必须是非负整数")? as usize;
            let label = args["label"]
                .as_str()
                .context("缺少 label")?
                .trim()
                .to_owned();
            ensure!(!label.is_empty(), "扇区名称不能为空");
            ensure!(page_idx < cfg.radial.pages.len(), "page_index 越界");
            let page = &cfg.radial.pages[page_idx];
            ensure!(
                slot_idx < page.items.len() && slot_idx < usize::from(page.sectors),
                "slot_index 超出当前页面扇区范围"
            );
            let action: Action = serde_json::from_value(args["action"].clone())
                .context("action JSON 格式不符合 MouseInc-X Action 结构")?;
            cfg.radial.pages[page_idx].items[slot_idx] = RadialItem::Action {
                label,
                action,
                disabled: false,
            };
            let applied_live = persist_config(cfg_path, &base, &mut cfg)?;
            Ok(json!({ "ok": true, "applied_live": applied_live }))
        }
        "mouseinc_list_gestures" => Ok(json!({
            "templates": cfg.gesture.templates.iter().map(|t| &t.sign).collect::<Vec<_>>(),
            "global_rules": cfg.gesture.global_rules,
            "app_groups": cfg.gesture.app_groups.iter().map(|g| json!({
                "name": g.name,
                "match_apps": g.match_apps,
                "ignore_global": g.ignore_global,
                "rule_count": g.rules.len(),
                "rules": g.rules,
            })).collect::<Vec<_>>(),
        })),
        "mouseinc_upsert_gesture_rule" | "mouseinc_delete_gesture_rule" => {
            let sign = args["sign"]
                .as_str()
                .context("缺少 sign")?
                .trim()
                .to_owned();
            ensure!(!sign.is_empty(), "手势标识不能为空");
            let rules = gesture_rules(&mut cfg, args)?;
            let mut matching = rules
                .iter()
                .enumerate()
                .filter(|(_, rule)| rule.sign == sign);
            let index = matching.next().map(|(index, _)| index);
            ensure!(
                matching.next().is_none(),
                "同一范围有多条 {sign} 规则，请在设置中心确认"
            );
            if name == "mouseinc_delete_gesture_rule" {
                rules.remove(index.with_context(|| format!("未找到手势规则 {sign}"))?);
            } else {
                let rule = GestureRule {
                    sign: sign.clone(),
                    name: args["name"]
                        .as_str()
                        .context("缺少 name")?
                        .trim()
                        .to_owned(),
                    valid: args.get("valid").and_then(Value::as_bool).unwrap_or(true),
                    actions: serde_json::from_value(args["actions"].clone())
                        .context("actions 必须是合法的 Action JSON 数组")?,
                };
                if let Some(index) = index {
                    rules[index] = rule;
                } else {
                    rules.push(rule);
                }
            }
            let applied_live = persist_config(cfg_path, &base, &mut cfg)?;
            Ok(json!({ "ok": true, "sign": sign, "applied_live": applied_live }))
        }
        "mouseinc_export_gesture_gif" => {
            let sign = args["sign"].as_str().context("缺少 sign")?.trim();
            let pts: Vec<[f32; 2]> = if let Some(arr) = args.get("points").and_then(Value::as_array)
            {
                ensure!(arr.len() >= 2, "points 至少需要两个坐标点");
                arr.iter()
                    .enumerate()
                    .map(|(index, point)| {
                        let pair = point
                            .as_array()
                            .with_context(|| format!("points[{index}] 必须是两个数字"))?;
                        ensure!(pair.len() == 2, "points[{index}] 必须恰好包含两个坐标");
                        let x = pair[0]
                            .as_f64()
                            .with_context(|| format!("points[{index}][0] 必须是有限数字"))?;
                        let y = pair[1]
                            .as_f64()
                            .with_context(|| format!("points[{index}][1] 必须是有限数字"))?;
                        ensure!(
                            x.is_finite() && y.is_finite(),
                            "points[{index}] 必须是有限数字"
                        );
                        let x = x as f32;
                        let y = y as f32;
                        ensure!(
                            x.is_finite() && y.is_finite(),
                            "points[{index}] 超出可表示范围"
                        );
                        Ok([x, y])
                    })
                    .collect::<Result<Vec<_>>>()?
            } else if args.get("points").is_some() {
                bail!("points 必须是坐标数组");
            } else {
                cfg.gesture
                    .templates
                    .iter()
                    .find(|t| t.sign.eq_ignore_ascii_case(sign))
                    .map(|t| t.points.clone())
                    .with_context(|| format!("未找到手势模板 {sign}"))?
            };
            let label = args
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    cfg.gesture
                        .global_rules
                        .iter()
                        .find(|r| r.sign.eq_ignore_ascii_case(sign))
                        .map(|r| r.name.clone())
                });
            let requested_path = args.get("out_path").and_then(Value::as_str);
            let pal = BrandPalette::resolve(&cfg.theme);
            let (out_path, bytes) = gif_export::export_for_mcp(
                cfg_path,
                requested_path,
                &pts,
                sign,
                label.as_deref(),
                &pal,
            )?;
            let path_text = out_path.to_string_lossy();
            let reported_path = if let Some(unc) = path_text.strip_prefix(r"\\?\UNC\") {
                format!(r"\\{unc}")
            } else if let Some(ordinary) = path_text.strip_prefix(r"\\?\")
                && ordinary.as_bytes().get(1) == Some(&b':')
                && ordinary
                    .as_bytes()
                    .get(2)
                    .is_some_and(|separator| *separator == b'\\' || *separator == b'/')
            {
                ordinary.to_owned()
            } else {
                path_text.into_owned()
            };
            Ok(json!({
                "ok": true,
                "path": reported_path,
                "bytes": bytes,
                "sign": sign,
            }))
        }
        "mouseinc_list_hotkeys" => Ok(json!({
            "enabled": cfg.modules[&ModuleId::Hotkeys],
            "rules": cfg.hotkeys.rules,
        })),
        "mouseinc_get_clipboard_history" => {
            let mut client =
                Client::connect(cfg_path).context("常驻核心未运行，无法读取内存剪贴板历史")?;
            match client.request(Request::GetClipboardHistory)? {
                Reply::ClipboardHistory(items) => {
                    Ok(json!({ "count": items.len(), "items": items }))
                }
                Reply::Error(e) => bail!("{e}"),
                _ => bail!("未知 IPC 回复"),
            }
        }
        "mouseinc_clear_clipboard_history" => {
            let mut client = Client::connect(cfg_path).context("常驻核心未运行")?;
            match client.request(Request::ClearClipboardHistory)? {
                Reply::Ok => Ok(json!({ "ok": true })),
                Reply::Error(e) => bail!("{e}"),
                _ => bail!("未知 IPC 回复"),
            }
        }
        "mouseinc_list_windows" => {
            ensure!(
                cfg.agent.allow_window_control,
                "已在设置中关闭后台窗口管理权限"
            );
            let windows = background::list_windows()?;
            Ok(json!({ "count": windows.len(), "windows": windows }))
        }
        "mouseinc_window_control_background" => {
            ensure!(
                cfg.agent.allow_window_control,
                "已在设置中关闭后台窗口管理权限"
            );
            let hwnd = args.get("hwnd").and_then(Value::as_i64).map(|v| v as isize);
            let proc_name = args.get("process_name").and_then(Value::as_str);
            let op = args["op"].as_str().context("缺少 op")?;
            let msg = background::control_window(hwnd, proc_name, op, args)?;
            Ok(json!({ "ok": true, "message": msg, "stole_focus": false, "moved_mouse": false }))
        }
        "mouseinc_launch_background" => {
            ensure!(cfg.agent.allow_app_launch, "已在设置中关闭后台启动程序权限");
            let path = args["path"].as_str().context("缺少 path")?;
            let extra = args.get("args").and_then(Value::as_str).unwrap_or("");
            let hidden = args.get("hidden").and_then(Value::as_bool).unwrap_or(true);
            let msg = background::launch_background(path, extra, hidden)?;
            Ok(json!({ "ok": true, "message": msg, "stole_focus": false, "moved_mouse": false }))
        }
        other => bail!("未知工具 {other}"),
    }
}

pub fn handle_message(cfg_path: &Path, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    // Notifications without `id` do not receive responses per JSON-RPC 2.0.
    let id = id?;

    let ok = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
    let err = |code: i32, msg: String| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } });

    Some(match method {
        "initialize" => {
            let proto = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            ok(json!({
                "protocolVersion": proto,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                },
                "serverInfo": {
                    "name": "mouseinc-x",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": "MouseInc-X MCP 服务器处于严格后台无打扰模式：所有配置、GIF 导出、窗口控制与程序启动均不移动用户鼠标，也不抢夺前台焦点。"
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({ "tools": tools_schema() })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(err(-32602, "缺少工具名 name".into()));
            };
            let tool_args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match call_tool(cfg_path, name, &tool_args) {
                Ok(data) => ok(json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&data).unwrap_or_default()
                    }],
                    "isError": false
                })),
                Err(e) => ok(json!({
                    "content": [{ "type": "text", "text": format!("{e:#}") }],
                    "isError": true
                })),
            }
        }
        "resources/list" => ok(json!({
            "resources": [
                {
                    "uri": "mouseinc://config",
                    "name": "MouseInc-X Configuration",
                    "mimeType": "application/json"
                },
                {
                    "uri": "mouseinc://skill",
                    "name": "MouseInc-X Agent Skill Guide",
                    "mimeType": "text/markdown"
                }
            ]
        })),
        "resources/read" => match params.get("uri").and_then(Value::as_str) {
            Some("mouseinc://config") => match load_live_config(cfg_path) {
                Ok((cfg, _)) if !cfg.agent.mcp_enabled => {
                    err(-32001, "MouseInc-X 已在设置中关闭 Agent MCP 接入".into())
                }
                Ok((cfg, _)) => ok(json!({
                    "contents": [{
                        "uri": "mouseinc://config",
                        "mimeType": "application/json",
                        "text": serde_json::to_string_pretty(&cfg).unwrap_or_default()
                    }]
                })),
                Err(e) => err(-32000, format!("{e:#}")),
            },
            Some("mouseinc://skill") => ok(json!({
                "contents": [{
                    "uri": "mouseinc://skill",
                    "mimeType": "text/markdown",
                    "text": AGENT_SKILL_MD
                }]
            })),
            _ => err(-32602, "未知资源 URI".into()),
        },
        _ => err(-32601, format!("未知方法 {method}")),
    })
}

pub fn run_stdio(cfg_path: PathBuf) -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => handle_message(&cfg_path, &req),
            Err(e) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("JSON 解析失败: {e}") }
            })),
        };
        if let Some(resp) = response {
            serde_json::to_writer(&mut out, &resp)?;
            out.write_all(b"\n")?;
            out.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn canonical_export_path(path: &Path) -> Result<String> {
        Ok(std::fs::canonicalize(path)?
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned())
    }

    fn config_with_radial_sectors(sectors: u8) -> Config {
        let mut cfg = Config::default();
        let page = &mut cfg.radial.pages[0];
        page.sectors = sectors;
        page.items = (0..sectors)
            .map(|_| RadialItem::Action {
                label: "空槽".into(),
                action: Action::Delay { ms: 1 },
                disabled: false,
            })
            .collect();
        cfg.radial.pages.truncate(1);
        cfg
    }

    #[test]
    fn disabled_mcp_rejects_config_resource_reads_without_changing_config() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("MouseInc-X.json");
        let mut cfg = Config::default();
        cfg.agent.mcp_enabled = false;
        config::save(&path, &cfg)?;
        let original = std::fs::read(&path)?;

        let refused = handle_message(
            &path,
            &json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"resources/read",
                "params":{"uri":"mouseinc://config"}
            }),
        )
        .unwrap();
        assert!(refused["error"].is_object());

        let call = handle_message(
            &path,
            &json!({
                "jsonrpc":"2.0",
                "id":2,
                "method":"tools/call",
                "params":{"name":"mouseinc_get_status","arguments":{}}
            }),
        )
        .unwrap();
        assert_eq!(call["result"]["isError"], true);

        let resources = handle_message(
            &path,
            &json!({"jsonrpc":"2.0","id":3,"method":"resources/list"}),
        )
        .unwrap();
        assert_eq!(
            resources["result"]["resources"].as_array().unwrap().len(),
            2
        );

        let skill = handle_message(
            &path,
            &json!({
                "jsonrpc":"2.0",
                "id":4,
                "method":"resources/read",
                "params":{"uri":"mouseinc://skill"}
            }),
        )
        .unwrap();
        assert!(skill["result"]["contents"][0]["text"].is_string());
        assert_eq!(std::fs::read(&path)?, original);
        Ok(())
    }

    #[test]
    fn radial_slot_upsert_accepts_last_slot_of_four_six_and_eight_sector_pages() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("MouseInc-X.json");
        for sectors in [4, 6, 8] {
            let cfg = config_with_radial_sectors(sectors);
            config::save(&path, &cfg)?;
            let slot = usize::from(sectors - 1);
            call_tool(
                &path,
                "mouseinc_upsert_radial_slot",
                &json!({
                    "page_index":0,
                    "slot_index":slot,
                    "label":"目标槽位",
                    "action":serde_json::to_value(Action::Delay { ms: 10 })?
                }),
            )?;
            let updated = config::load(&path)?;
            assert_eq!(updated.radial.pages[0].sectors, sectors);
            assert!(matches!(
                &updated.radial.pages[0].items[slot],
                RadialItem::Action { label, action: Action::Delay { ms: 10 }, disabled: false } if label == "目标槽位"
            ));
            assert!(matches!(
                &updated.radial.pages[0].items[0],
                RadialItem::Action { label, .. } if label == "空槽"
            ));
        }
        Ok(())
    }

    #[test]
    fn invalid_radial_slot_requests_return_errors_without_changing_config() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("MouseInc-X.json");
        let cfg = config_with_radial_sectors(4);
        config::save(&path, &cfg)?;
        let original = std::fs::read(&path)?;
        let valid_action = serde_json::to_value(Action::Delay { ms: 10 })?;
        let requests = [
            json!({"page_index":1,"slot_index":0,"label":"x","action":valid_action}),
            json!({"page_index":-1,"slot_index":0,"label":"x","action":valid_action}),
            json!({"page_index":0.5,"slot_index":0,"label":"x","action":valid_action}),
            json!({"page_index":0,"slot_index":-1,"label":"x","action":valid_action}),
            json!({"page_index":0,"slot_index":4,"label":"x","action":valid_action}),
            json!({"page_index":0,"slot_index":0,"label":"   ","action":valid_action}),
            json!({"page_index":0,"slot_index":0,"label":"x","action":{"type":"Unknown"}}),
            json!({"slot_index":0,"label":"x","action":valid_action}),
        ];

        for request in requests {
            let result = catch_unwind(AssertUnwindSafe(|| {
                call_tool(&path, "mouseinc_upsert_radial_slot", &request)
            }));
            assert!(
                matches!(result, Ok(Err(_))),
                "request should return an error without panicking: {request}"
            );
            assert_eq!(std::fs::read(&path)?, original);
        }
        Ok(())
    }

    #[test]
    fn disabled_window_and_app_permissions_reject_before_side_effects() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("MouseInc-X.json");
        let mut cfg = Config::default();
        cfg.agent.allow_window_control = false;
        cfg.agent.allow_app_launch = false;
        config::save(&path, &cfg)?;
        let original = std::fs::read(&path)?;

        let denied_windows = call_tool(&path, "mouseinc_list_windows", &json!({})).unwrap_err();
        assert!(
            denied_windows
                .to_string()
                .contains("已在设置中关闭后台窗口管理权限")
        );
        let denied_control = call_tool(
            &path,
            "mouseinc_window_control_background",
            &json!({"hwnd":0,"op":"close"}),
        )
        .unwrap_err();
        assert!(
            denied_control
                .to_string()
                .contains("已在设置中关闭后台窗口管理权限")
        );
        let denied_launch = call_tool(
            &path,
            "mouseinc_launch_background",
            &json!({"path":"missing.exe"}),
        )
        .unwrap_err();
        assert!(
            denied_launch
                .to_string()
                .contains("已在设置中关闭后台启动程序权限")
        );
        assert_eq!(std::fs::read(&path)?, original);
        Ok(())
    }

    #[test]
    fn malformed_gif_points_do_not_create_or_replace_output_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("MouseInc-X.json");
        config::save(&path, &Config::default())?;
        let output = gif_export::default_gif_path(&path, "custom");
        let malformed = json!({
            "sign":"UP-RIGHT",
            "out_path":output.display().to_string(),
            "points":[[0,0],[1],[100,100]]
        });
        let refused = handle_message(
            &path,
            &json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"tools/call",
                "params":{"name":"mouseinc_export_gesture_gif","arguments":malformed}
            }),
        )
        .unwrap();
        assert_eq!(refused["result"]["isError"], true);
        assert!(!output.exists());

        std::fs::create_dir_all(output.parent().unwrap())?;
        let original = b"existing export";
        std::fs::write(&output, original)?;
        let refused = handle_message(
            &path,
            &json!({
                "jsonrpc":"2.0",
                "id":2,
                "method":"tools/call",
                "params":{"name":"mouseinc_export_gesture_gif","arguments":malformed}
            }),
        )
        .unwrap();
        assert_eq!(refused["result"]["isError"], true);
        assert_eq!(std::fs::read(&output)?, original);
        Ok(())
    }

    #[test]
    fn valid_gif_export_creates_parent_and_replaces_existing_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("MouseInc-X.json");
        config::save(&path, &Config::default())?;
        let output = gif_export::default_gif_path(&path, "custom");
        let args = json!({
            "sign":"UP-RIGHT",
            "out_path":output.display().to_string(),
            "points":[[0,0],[100,100]]
        });
        let result = call_tool(&path, "mouseinc_export_gesture_gif", &args)?;
        let bytes = std::fs::read(&output)?;
        assert!(bytes.starts_with(b"GIF89a"));
        assert_eq!(result["bytes"].as_u64(), Some(bytes.len() as u64));
        assert_eq!(result["path"], canonical_export_path(&output)?);

        std::fs::write(&output, b"old file")?;
        let result = call_tool(&path, "mouseinc_export_gesture_gif", &args)?;
        let bytes = std::fs::read(&output)?;
        assert!(bytes.starts_with(b"GIF89a"));
        assert_eq!(result["bytes"].as_u64(), Some(bytes.len() as u64));
        Ok(())
    }

    #[test]
    fn gif_export_rejects_paths_outside_the_export_directory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("MouseInc-X.json");
        let cfg = Config::default();
        config::save(&path, &cfg)?;
        let args = json!({
            "sign":"UP-RIGHT",
            "out_path":path.display().to_string(),
            "points":[[0,0],[100,100]]
        });
        let error = call_tool(&path, "mouseinc_export_gesture_gif", &args).unwrap_err();
        assert!(error.to_string().contains("手势导出目录"));
        assert!(config::load(&path)? == cfg);
        Ok(())
    }

    #[test]
    fn gif_export_uses_optional_template_and_default_path() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("MouseInc-X.json");
        let cfg = Config::default();
        let sign = cfg.gesture.templates[0].sign.clone();
        config::save(&path, &cfg)?;
        let expected = gif_export::default_gif_path(&path, &sign);
        let result = call_tool(&path, "mouseinc_export_gesture_gif", &json!({"sign":sign}))?;
        assert_eq!(result["path"], canonical_export_path(&expected)?);
        let bytes = std::fs::read(&expected)?;
        assert!(bytes.starts_with(b"GIF89a"));
        assert_eq!(result["bytes"].as_u64(), Some(bytes.len() as u64));
        Ok(())
    }

    #[test]
    fn gif_export_reports_the_actual_absolute_path_for_a_filename() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let config_path = directory.path().join("MouseInc-X.json");
        config::save(&config_path, &Config::default())?;
        let result = call_tool(
            &config_path,
            "mouseinc_export_gesture_gif",
            &json!({
                "sign":"UP",
                "out_path":"relative.gif",
                "points":[[0,100],[0,0]]
            }),
        )?;
        let expected = gif_export::default_gif_path(&config_path, "relative");
        assert_eq!(result["path"], canonical_export_path(&expected)?);
        assert!(expected.is_absolute());
        assert!(std::fs::read(expected)?.starts_with(b"GIF89a"));
        Ok(())
    }

    #[test]
    fn gesture_crud_respects_scope_and_uninstall() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("mx-mcp-rules-{}", std::process::id()));
        let path = dir.join("MouseInc-X.json");
        let mut cfg = Config::default();
        cfg.gesture.app_groups.push(config::GestureAppGroup {
            name: "Browser".into(),
            match_apps: vec!["browser.exe".into()],
            ignore_global: false,
            rules: vec![],
        });
        config::save(&path, &cfg)?;
        let upsert = "mouseinc_upsert_gesture_rule";
        let delete = "mouseinc_delete_gesture_rule";
        let mut args = json!({"sign":"LEFT", "name":"后退", "actions":[{"type":"SendKeys","keys":"Alt+Left"}]});
        call_tool(&path, upsert, &args)?;
        args["group_name"] = json!("Browser");
        call_tool(&path, upsert, &args)?;
        args["name"] = json!("上一页");
        call_tool(&path, upsert, &args)?;
        let list = call_tool(&path, "mouseinc_list_gestures", &json!({}))?;
        assert_eq!(list["app_groups"][0]["rule_count"], 1);
        assert_eq!(list["app_groups"][0]["rules"][0]["name"], "上一页");
        let group = json!({"sign":"LEFT", "group_name":"Browser"});
        call_tool(&path, delete, &group)?;
        assert!(call_tool(&path, delete, &group).is_err());
        assert!(call_tool(&path, delete, &json!({"sign":"LEFT", "group_name":123})).is_err());
        let mut cfg = config::load(&path)?;
        assert!(cfg.gesture.app_groups[0].rules.is_empty());
        assert_eq!(cfg.gesture.global_rules[0].name, "后退");
        cfg.set_installed(ModuleId::MouseGesture, false)?;
        config::save(&path, &cfg)?;
        let enable = json!({"module":"MouseGesture", "enabled":true});
        assert!(call_tool(&path, "mouseinc_set_module", &enable).is_err());
        assert!(call_tool(&path, delete, &json!({"sign":"LEFT"})).is_err());
        assert!(call_tool(&path, upsert, &args).is_err());
        assert!(cfg == config::load(&path)?);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn mcp_initialize_list_theme_sensitivity_gif_and_guardrails() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("mx-mcp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let cfg_path = dir.join("MouseInc-X.json");
        config::save(&cfg_path, &Config::default())?;

        // Initialize
        let init = handle_message(
            &cfg_path,
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}),
        )
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "mouseinc-x");

        // Notification has no reply
        assert!(
            handle_message(
                &cfg_path,
                &json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .is_none()
        );

        let list = handle_message(
            &cfg_path,
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        )
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 16);
        let module_tool = tools
            .iter()
            .find(|t| t["name"] == "mouseinc_set_module")
            .unwrap();
        let modules = module_tool["inputSchema"]["properties"]["module"]["enum"]
            .as_array()
            .unwrap();
        for module in modules {
            parse_module(module.as_str().unwrap())?;
        }
        assert!(parse_module("BongoCat").is_err());
        assert!(parse_module("Keycast").is_err());
        assert!(
            tools
                .iter()
                .any(|t| t["name"] == "mouseinc_delete_gesture_rule")
        );

        // Set theme + pointer sensitivity
        let set_theme = handle_message(
            &cfg_path,
            &json!({
                "jsonrpc":"2.0","id":3,"method":"tools/call",
                "params":{"name":"mouseinc_set_theme","arguments":{"preset":"tactile","appearance":"dark"}}
            }),
        )
        .unwrap();
        assert_eq!(set_theme["result"]["isError"], false);

        let set_sens = handle_message(
            &cfg_path,
            &json!({
                "jsonrpc":"2.0","id":4,"method":"tools/call",
                "params":{"name":"mouseinc_set_pointer_sensitivity","arguments":{"preset":"balanced"}}
            }),
        )
        .unwrap();
        assert_eq!(set_sens["result"]["isError"], false);

        let loaded = config::load(&cfg_path)?;
        assert_eq!(loaded.theme.preset, ThemePreset::Tactile);
        assert_eq!(loaded.theme.appearance, ThemeAppearance::Dark);
        assert!((loaded.pointer.fast_move_ratio - 0.36).abs() < 1e-6);

        // Export GIF via MCP tool
        let gif_path = gif_export::default_gif_path(&cfg_path, "UP-RIGHT");
        let exp = handle_message(
            &cfg_path,
            &json!({
                "jsonrpc":"2.0","id":5,"method":"tools/call",
                "params":{"name":"mouseinc_export_gesture_gif","arguments":{"sign":"UP-RIGHT","out_path":gif_path.display().to_string()}}
            }),
        )
        .unwrap();
        assert_eq!(exp["result"]["isError"], false);
        assert!(std::fs::read(&gif_path)?.starts_with(b"GIF89a"));

        // Disable MCP -> tools cleanly refuse
        let mut disabled = loaded;
        disabled.agent.mcp_enabled = false;
        config::save(&cfg_path, &disabled)?;
        let refused = handle_message(
            &cfg_path,
            &json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"mouseinc_get_status","arguments":{}}}),
        )
        .unwrap();
        assert_eq!(refused["result"]["isError"], true);

        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn background_launch_errors_are_reported_before_success() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cfg_path = dir.path().join("MouseInc-X.json");
        let marker = dir.path().join("permission-side-effect.txt");
        let mut cfg = Config::default();
        cfg.agent.allow_app_launch = false;
        config::save(&cfg_path, &cfg)?;

        let denied = handle_message(
            &cfg_path,
            &json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"mouseinc_launch_background","arguments":{
                    "path":"cmd.exe",
                    "args":format!("/D /C echo launched > \"{}\"", marker.display()),
                    "hidden":true
                }}
            }),
        )
        .unwrap();
        assert_eq!(denied["result"]["isError"], true);
        assert!(!marker.exists());

        cfg.agent.allow_app_launch = true;
        config::save(&cfg_path, &cfg)?;
        let missing = handle_message(
            &cfg_path,
            &json!({
                "jsonrpc":"2.0","id":2,"method":"tools/call",
                "params":{"name":"mouseinc_launch_background","arguments":{
                    "path":dir.path().join("missing executable.exe").display().to_string(),
                    "hidden":true
                }}
            }),
        )
        .unwrap();
        assert_eq!(missing["result"]["isError"], true);
        assert!(
            missing["result"]["content"][0]["text"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
        Ok(())
    }
}
