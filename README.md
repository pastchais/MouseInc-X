# MouseInc-X

MouseInc-X 是一款 Windows x64 鼠标工具。通过托盘打开设置中心，可按应用配置手势、圆盘菜单和热键，也可以快速定位指针、调节音量、排列窗口或跨窗口暂存文件。

## 开始使用

1. 从[正式版下载页](https://github.com/pastchais/MouseInc-X/releases/latest)下载文件名以 `-portable.zip` 结尾的便携包。主程序未签名，解压前可用同名 `.zip.sha256` 核对文件。
2. 完整解压到有写入权限的目录，保留 `vcruntime140.dll`。升级前先从托盘退出旧版，备份 `MouseInc-X.json` 和自定义数据。
3. 运行 `MouseInc-X.exe`，按起始页提示完成练习。以后可从托盘进入「模块总览」启停功能，在「管理模块」添加或移除模块。

日常设置即时生效。`Ctrl+K` 搜索设置或动作，`Ctrl+Z` 撤销，`Ctrl+Y` 重做。需要临时停用时，可从托盘暂停常驻核心。

## 使用指南

| 想做什么 | 从哪里开始 |
| --- | --- |
| 首次配置、从 MouseInc 2.13.4 迁移、设置开机自启 | [设置与启动](docs/guide.md#设置与启动) |
| 为不同程序设置手势、交换圆盘扇区、排查热键冲突 | [手势与应用规则](docs/guide.md#手势与应用规则) |
| 在屏幕边缘调音量、调亮度或切换窗口 | [指针与屏幕边缘](docs/guide.md#指针与屏幕边缘) |
| 调整分屏、恢复布局、暂存文件或处理选中文字 | [窗口与拖拽](docs/guide.md#窗口与拖拽) |
| 显示键帽、设置桌宠、切换录屏保护 | [演示与场景](docs/guide.md#演示与场景) |
| 迁移数据、分享配置、更新或回退程序 | [配置与维护](docs/guide.md#配置与维护) |
| 连接 MCP 客户端、查看工具参数 | [Agent 接入](skills/mouseinc-x/SKILL.md) |

[使用指南全文](docs/guide.md) · [便携包说明](docs/portable.txt) · [版本记录](docs/releases/)

## 从源码构建

在 Windows x64 上安装 Rust stable（MSVC）、Visual Studio C++ 构建工具和 Windows SDK。在仓库根目录运行以下命令。

```powershell
cargo build --release --locked
cargo run --release --locked -- --settings
```

默认构建包含 GPUI 设置中心。目录分工、命令行参数、测试与打包流程见[开发指南](docs/development.md)。

## 许可

本项目尚未指定开源许可证。桌宠使用 [BongoCat 2.4.1 的运行库与预设模型](https://github.com/ayangweb/BongoCat/tree/v2.4.1)，构建时从锁定的依赖中读取模型。第三方依赖遵循各自的许可条款。[BongoCat 许可](https://github.com/ayangweb/BongoCat/blob/v2.4.1/LICENSE) · [Live2D Cubism 许可](https://github.com/ayangweb/BongoCat/blob/v2.4.1/vendor/cubism/5-r.5/LICENSE.md)
