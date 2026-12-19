# MouseInc-X

MouseInc-X 是一款 Windows 鼠标工具，使用 Rust 2024 和 GPUI 构建。可在托盘打开设置中心，管理鼠标手势、指针定位、圆盘菜单、热键和窗口增强等模块。

## 使用

- **按应用试画**　进入「应用规则 → 试画手势」，选择目标进程并画一笔。切换应用可以复用这笔轨迹，查看匹配动作、规则来源和阻止原因。试画只显示结果，可在修正后对照草稿与已保存的配置。
- **音量与全屏**　启用「屏幕边缘滚轮」后，左边缘滚轮调节系统音量，每次实际变化都会播放对应目标音量的短反馈声。鼠标手势与边缘滚轮默认在全屏时直通或暂停。程序根据 Shell 的 D3D 全屏/演示状态，或指针所在应用窗口未最大化且覆盖所属显示器来判断全屏。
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
