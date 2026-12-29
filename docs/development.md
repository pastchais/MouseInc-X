# Windows 开发与发布

[项目首页](../README.md) · [使用指南](guide.md) · [Windows 工作流](../.github/workflows/windows.yml)

## 目录分工

| 关注点 | 入口 |
| --- | --- |
| 启动模式、常驻核心与托盘 | [main.rs](../src/main.rs) 解析命令行，[app.rs](../src/app.rs) 管理运行状态，[tray](../src/tray/) 处理托盘菜单 |
| 输入与动作 | [mouse_hook.rs](../src/mouse_hook.rs) 分发鼠标事件，[modules](../src/modules/) 管理模块和暂停状态，[actions](../src/actions/) 执行动作 |
| 功能模块 | [手势](../src/gesture/)、[热键](../src/hotkeys/)、[圆盘](../src/radial/)、[指针](../src/pointer/)、[窗口与边缘](../src/enhance/)、[拖拽与划词](../src/drag_tools/)、[剪贴板](../src/clipboard/)、[键鼠回显](../src/presentation/)、[桌宠](../src/bongocat.rs) |
| 设置和存储 | [settings](../src/settings/) 管理 GPUI 界面与交互，[config](../src/config/) 负责配置结构、迁移、合并和备份 |
| 进程通信与自动化 | [ipc](../src/ipc/) 连接核心与客户端，[mcp](../src/mcp/) 提供标准输入输出服务。设置导出和 `mouseinc://skill` 共用[技能说明](../skills/mouseinc-x/SKILL.md) |
| 更新和诊断 | [update](../src/update/) 处理下载、校验、安装与回退，[diagnostics.rs](../src/diagnostics.rs) 管理日志 |
| 构建与打包 | [build.rs](../build.rs) 嵌入图标、[Windows 版本资源](../packaging/version.rc)与锁定的桌宠模型。[打包入口](../.github/package.ps1) 生成更新附件，[便携包脚本](../packaging/portable.ps1) 收集运行库、说明和许可 |

## 构建与运行

使用 Windows x64、Rust stable 的 MSVC 工具链、Visual Studio C++ 构建工具和 Windows SDK。从仓库根目录执行命令，脚本使用 PowerShell 7。首次构建需要获取 `Cargo.lock` 中的依赖，包括固定提交的 BongoCat 源码。

```powershell
cargo build --locked --release
cargo run --locked --release -- --selftest
```

在 Cargo 的 `target_directory` 下查找 `release\MouseInc-X.exe`。默认目录是 `target`，已设置共享缓存时可用以下命令查看实际路径。

```powershell
(cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).target_directory
```

| 启动参数 | 用途 |
| --- | --- |
| 无参数 | 启动托盘常驻核心 |
| `--settings` | 打开设置中心。默认启用 `settings-ui`，使用 `--no-default-features` 构建时省去设置中心和更新模块 |
| `--selftest` | 运行内置自检后退出 |
| `--validate-config` | 加载和校验配置。指定文件尚未创建时会写入初始配置 |
| `--export-gesture-gif <标识> [--out <路径>]` | 导出手势动画，默认放在配置旁的 `exports\gestures` |
| `--mcp` | 通过标准输入输出接收和返回 JSON-RPC 消息，每行一条，使用无 BOM 的 UTF-8 |

一次选择一种启动模式。用 `--config` 可指定独立的配置文件，文件名必须为 `MouseInc-X.json`。以下命令在临时目录初始化并校验测试配置。

```powershell
$testDir = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))
cargo run --locked -- --validate-config --config (Join-Path $testDir.FullName 'MouseInc-X.json')
```

## 验证

开发时可用 `cargo test --locked <测试名>` 定位问题。合并前按 Windows 工作流验证两种构建。测试脚本会核对发现和执行的用例数量，并将由父测试调用的子进程单独计数。

```powershell
cargo fmt --all -- --check
./.github/test-windows-report.Tests.ps1
./.github/test-windows.ps1 -Suite Audit -NoDefaultFeatures
./.github/test-windows.ps1 -NoDefaultFeatures
cargo clippy --locked --all-targets --no-default-features -- -D warnings
./.github/test-windows.ps1 -Suite Audit
./.github/test-windows.ps1
cargo clippy --locked --all-targets -- -D warnings
cargo run --locked -- --selftest
```

涉及设置交互时，用独立配置复核受影响的操作。可从「应用规则」试画手势，检查命中来源，切换主题后撤销并重新打开设置核对持久化。快甩、触发角和边缘滚轮通过全屏练习验证。记录构建版本、缩放比例、屏幕布局及复现步骤。

## 本地打包

完成默认功能的 Release 构建后，按需要选择一条命令。便携包还需要 Visual Studio 中带 Microsoft 签名的 x64 可再发行运行库。

| 命令 | 产物目录 | 内容 |
| --- | --- | --- |
| `./.github/package.ps1 -Portable` | `dist/vX.Y.Z/` | 更新附件、便携 ZIP 和 ZIP 校验文件 |
| `./.github/package.ps1` | `dist/updates/vX.Y.Z/` | 仅更新附件 |

两种模式都会生成独立 EXE、对应的 `.exe.sha256`、`latest-manifest.json` 和 `release-notes.md`。更新清单列出 EXE 和对应校验文件。便携 ZIP 包含同一份程序、`vcruntime140.dll`、[便携说明](portable.txt)、版本说明和第三方许可。

脚本先在目标目录旁生成临时文件，全部完成后再改名。同版本目标已存在时会停止。需要重新打包时，先核对并移走该版本的已有产物。清理旧构建时只处理确认过的产物，保留 `MouseInc-X.json`、`.backups` 和 `MouseInc-X.backups`。Cargo 缓存可能由多个项目共享。

## 发布版本

1. 同步 [Cargo.toml](../Cargo.toml) 和 [Cargo.lock](../Cargo.lock) 中 MouseInc-X 的版本。在 [releases](releases/) 新建 `vX.Y.Z.md`。设置中心「关于」、更新清单和便携包共用该文件。摘要可写成 `- **标题**　具体变化`。
2. 拉取请求运行检查。推送到 `main` 或手动运行工作流时，还会生成可从对应运行的 Artifacts 下载的试构建。
3. 在主仓库推送与 Cargo 版本匹配的新标签 `vX.Y.Z` 后，工作流等待检查和打包成功，核对两份 SHA-256 与 ZIP 内的程序，再创建 GitHub Release。历史标签对应的说明保存在原路径。
