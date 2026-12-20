# MouseInc-X

MouseInc-X 是一款 Windows 鼠标工具，使用 Rust 2024 和 GPUI 构建。可在托盘打开设置中心，管理鼠标手势、指针定位、圆盘菜单、热键和窗口增强等模块。

## 使用

从托盘打开设置中心，在「功能模块」启停功能，在「管理模块」移除或重新添加。移除只隐藏功能入口并停用模块，重新添加后默认停用，原有参数会保留。超级拖拽、划词工具栏、快捷指令面板、窗口吸附和三项滚轮增强默认关闭。

- **手势触发键**　在「鼠标手势 → 触发键与设置」添加右键、中键或侧键 X1、X2，可组合 Ctrl、Shift、Alt、Win。选择「按应用切换」或指定规则组。启用窗口缩放时，Alt + 右键优先调整窗口大小。
- **应用方案**　进入「应用规则 → 添加方案」添加手势包，或从其他应用复制手势和灵控圆盘。默认独立复制。选择共享时，先核对预览中的受影响应用和冲突项。写入草稿后可撤销本批操作。
- **按应用试画**　进入「应用规则 → 试画手势」，选择目标进程并画一笔，查看识别方向、规则来源和匹配动作。可直接编辑或停用命中规则，也可用当前轨迹新建手势草稿。
- **音量试听**　在「效率增强 → 边缘滚轮」启用模块，默认在屏幕左边缘滚动调节系统音量，中键切换静音。试听和百分比浮层可分别关闭。旧版音量键绑定可选「切换此边缘的三个动作」，再点「试听一次」。
- **滚轮增强**　在同页分别开启。按住 Ctrl 在任一边缘滚动，调节前台进程在默认输出设备上的音量。按住 Shift 滚动，调节指针所在显示器的亮度，每格约 5%，需显示器支持并启用 DDC/CI。在主屏或副屏任务栏滚动可循环切换窗口。
- **窗口吸附**　在「效率增强 → 窗口增强」开启「拖动窗口吸附」。拖动标题栏到屏幕边缘，看到预览后松开。按住 Shift 可选择内部区域，Esc 取消。支持预设布局和自定义行列比例。
- **超级拖拽**　把文字、HTTP 或 HTTPS 链接、文件拖到屏幕左侧或右侧的投放区。松开后，浏览器会把文字交给所选搜索引擎或打开链接。文件可选定位首个文件或复制全部路径。按 Esc 取消。
- **划词工具栏**　在支持 Windows 文本选区的应用中，用左键划选文字。点击按钮后才读取选区。复制使用本机剪贴板，搜索会通过浏览器把文字发送给所选搜索引擎。只需本地复制时开启「只显示复制」。
- **快捷指令面板**　启用后按 `Ctrl+Alt+Space` 搜索模块开关、设置、窗口操作、当前应用的手势和已启用的扩展。用 ↑ ↓ 选择，Enter 执行，Esc 取消。可在模块页录制其他热键。
- **键鼠回显**　分别开启浮动键帽、鼠标提示和动作名称。在「自定义筛选」勾选组合键，或选「快捷键演示」。点击「键帽试按与外观」中的试按框查看效果，按 Esc 退出。可更改样式、字体、强调色和停留时间，也可在示意图中拖动键帽定位。
- **BongoCat 桌宠**　在「功能模块」中添加 BongoCat 集成，再检测本机安装版或选择便携版 `bongocat-app.exe`。MouseInc-X 不会自动安装或启动外部程序，模型、位置和退出由 BongoCat 管理。[官方桌面版下载](https://github.com/ayangweb/BongoCat/releases/latest)
- **切换场景**　在「外观与配置」选择工作、游戏或录屏，也可把当前全局模块开关保存为自定义场景。全局应用时已有应用规则优先。若只想调整一个程序，先在「应用规则」选中它，再点「应用到所选程序」。模块有应用覆盖或排除名单时，若无法识别当前程序名，该模块会按关闭处理。
- **分享功能包**　在「外观与配置」按类别导入或导出手势与手势包、圆盘、键帽样式、动作扩展。JSON 文件上限为 4 MiB。导入会替换草稿中对应类别的内容。分享前请检查路径、命令和文本片段。
- **托盘菜单**　默认提供打开设置中心、暂停和退出。在「管理模块 → 托盘置顶」选择最多两个动作。启用的扩展也可从「扩展快捷面板」搜索执行。
- **软件更新**　默认手动检查本仓库的稳定版，也可设置每日或每周检查。高级选项可填写按顺序尝试的 HTTPS Releases 来源，官方 GitHub 会作为后备线路。中断的下载会保存在 `%LOCALAPPDATA%\MouseInc-X\updates`，再次下载时尝试 HTTP Range 续传；服务器不支持续传或续传位置无效时会清空残片并完整重下。安装前核对文件大小、SHA-256 和 Windows 签名状态，确认后安装并重启，安装失败时尝试恢复旧版本。[查看发布版本](https://github.com/pastchais/MouseInc-X/releases)
- **关于**　在设置中心「配置」页底部可查看 MouseInc-X 版本，并打开项目主页和发布记录。
- **日志诊断**　可在设置中心暂停记录或限时开启诊断。日志保存在 `%LOCALAPPDATA%\MouseInc-X\logs`。导出前可预览内容，确认后生成本地 JSON 文件，由你决定是否分享。
- **旧版迁移**　检测到 MouseInc 2.13.4 且同目录的 `MouseInc.json` 可读取时，起始页才显示迁移入口。导入只读访问旧配置。便携版可先运行旧版，或在启动 MouseInc-X 前将环境变量 `MOUSEINC_LEGACY_DIR` 指向旧版 `MouseInc.exe` 所在目录。

## 从源码构建

在 Windows x64 上安装 Rust stable（MSVC 工具链）、Visual Studio C++ 构建工具和 Windows SDK。在仓库根目录运行以下命令。

```powershell
cargo build --release --locked
cargo run --release --locked -- --settings
```

默认构建包含设置界面。使用 `cargo run --release --locked` 启动常驻程序。Cargo 默认将发布版写入 `target\release\MouseInc-X.exe`。

## 验证

```powershell
cargo test --locked
cargo test --locked --no-default-features
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --all-targets --no-default-features -- -D warnings
cargo run --locked -- --selftest
```

## Windows 构建与发布

向 `main` 推送或提交拉取请求时，[Windows 工作流](https://github.com/pastchais/MouseInc-X/actions/workflows/windows.yml) 会执行上面的验证。`main` 推送和手动运行还会生成试构建包，可在对应运行的 Artifacts 中下载。

发布稳定版时，先同步 `Cargo.toml` 和 `Cargo.lock` 的版本，在 `docs/releases/vX.Y.Z.md` 写好版本说明。向本仓库推送与版本完全匹配的新标签 `vX.Y.Z` 后，工作流会在检查和构建通过后创建 GitHub Release。版本说明包含 SHA-256，更新器按以下名称读取附件。

- `MouseInc-X-vX.Y.Z-windows-x86_64.exe`
- `MouseInc-X-vX.Y.Z-windows-x86_64.exe.sha256`

## 许可

本项目尚未指定开源许可证。第三方依赖遵循各自的许可条款。
