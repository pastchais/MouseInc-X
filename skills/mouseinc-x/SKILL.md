---
name: mouseinc-x
description: Operate and customize MouseInc-X strictly in the background via its built-in MCP server (`MouseInc-X.exe --mcp`) without ever stealing the user's mouse cursor or foreground focus. Use when configuring modules, themes, pointer sensitivity, radial menus, mouse gestures, inspecting hotkeys, exporting gesture GIFs, reading clipboard history, or managing Windows in the background.
---

# MouseInc-X Agent Skill（严格后台无打扰操作规范）

MouseInc-X 内置单文件 MCP 服务器（`MouseInc-X.exe --mcp`），所有工具均遵循**严格后台无打扰原则**：

- **绝不移动用户物理鼠标**（零 `SetCursorPos` / 零模拟拖拽）
- **绝不抢夺前台焦点**（窗口操作统一使用 `SWP_NOACTIVATE`、`SW_SHOWMINNOACTIVE`、`SW_SHOWNOACTIVATE`、`PostMessageW`）
- **绝不弹出浮层或向活动窗口注入按键**
- 配置修改在常驻核心在线时通过 Named Pipe 实时生效，离线时安全原子写盘并自动备份（保留最近 10 份快照）。

## MCP 客户端配置

在设置中心的「Agent 接入」点「复制 MCP JSON」，把生成的内容填入客户端。它会使用本机程序路径和当前配置路径。手动配置时，把示例中的两个路径换成实际路径。

```json
{
  "mcpServers": {
    "mouseinc-x": {
      "command": "C:\\Tools\\MouseInc-X\\MouseInc-X.exe",
      "args": ["--mcp", "--config", "C:\\Tools\\MouseInc-X\\MouseInc-X.json"]
    }
  }
}
```

先用 `mouseinc_get_status` 核对 `config_path` 和 `daemon.online`。`modules` 表示配置开关，在线时可通过 `daemon.running_modules` 查看实际运行状态。工具调用需要启用「MCP 服务器」，已移除的模块可在「管理模块」中重新添加。

## 可用工具速查

| 场景 | MCP 工具 | 说明 |
| --- | --- | --- |
| 查询状态与运行模块 | `mouseinc_get_status` | 查看在线状态、运行模块、主题、热键冲突 |
| 开关功能模块 | `mouseinc_set_module` | 切换已添加模块的全局开关，按应用启用的例外继续生效 |
| 切换品牌主题预设 | `mouseinc_set_theme` | `graphite` / `tactile` / `fluent` + `system` / `dark` / `light` |
| 校准指针防误触灵敏度 | `mouseinc_set_pointer_sensitivity` | 一键 `calm` / `balanced` / `sensitive` 或自定义阈值 |
| 编辑灵控圆盘 | `mouseinc_list_radial` / `mouseinc_upsert_radial_slot` | 先列出页面，按当前页的 4、6 或 8 个扇区选择位置。`page_index` 和 `slot_index` 从 0 开始 |
| 管理手势与导出 GIF | `mouseinc_list_gestures` / `mouseinc_upsert_gesture_rule` / `mouseinc_delete_gesture_rule` / `mouseinc_export_gesture_gif` | 按 `sign` 增删改手势规则，应用组规则另传 `group_name`，也可导出动画 |
| 查询全局热键 | `mouseinc_list_hotkeys` | 查看全局热键开关与规则 |
| 读写剪贴板历史 | `mouseinc_get_clipboard_history` / `mouseinc_clear_clipboard_history` | 常驻核心在线时读取或清空内存历史 |
| 后台无焦点窗口管理 | `mouseinc_list_windows` / `mouseinc_window_control_background` | 需启用「允许窗口控制」。可按窗口句柄或进程名定位目标，调整位置、尺寸、置顶与透明度 |
| 后台静默启动 | `mouseinc_launch_background` | 需启用「允许启动应用」。`hidden` 默认值为 `true`，设为 `false` 时请求最小化启动 |
