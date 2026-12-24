# MouseInc-X v0.7.0 体验跃迁与性能内存极致优化方案

> **协同架构**：由 **Antigravity** 负责总体方案制定、零冲突边界划分、代码审阅、真机性能与视觉验收；由 **Codex**（底层核心、内存回收、构建瘦身、钩子与浮层引擎）与 **Claude Code / DeepSeek**（设置中心瘦身、视觉质感升级、命令引擎、交互与无障碍闭环）在独立 Git Worktree 中分波次并行实施。  
> **底线原则**：**零功能缺失**、**单 EXE 便携与热更新 100% 兼容**、**严格遵循 UI 零冗余小字原则与统一布局规范**、**所有优化必须有可复现的真机定量验证**。

---

## 0. 已锁定约束（两路代理必须严格遵守）

1. **技术栈与单文件兼容**：保持纯 Rust 2024 + Win32 + GPUI 架构，保持单文件 `MouseInc-X.exe` 便携分发、热更新与 `MouseInc-X.backups` 回滚机制完全兼容。
2. **禁止破坏 `catch_unwind`**：`src/config/storage.rs` 与 `src/update/mod.rs` 依赖 `std::panic::catch_unwind`，`[profile.release]` **不得**设置 `panic = "abort"`。
3. **UI 零冗余小字原则**：禁止在设置中心与桌面浮层中增加解释性副标题、教学说明段落、设计意图声明或重复状态词；依靠布局层级、状态徽章、键帽芯片与控件实时预览自解释；规则说明仅写入代码注释。
4. **设置中心统一布局**：保留左侧导航（上搜索、中常用模块+可展开扩展、底外观/关于/常驻状态）、右侧主标题+右侧模块开关、统一分组容器与复杂编辑器双栏布局；保持即时生效 + `Ctrl+Z` / `Ctrl+Y` 撤销重做。
5. **产品边界不变**：划词工具栏不加翻译；托盘首层保持精简；BongoCat 继续内置集成共用托盘；所有模块保持可增删改启停。
6. **严守文件边界**：Wave 1 期间严禁越界修改对方独占文件，确保合并零冲突。

---

## 1. 现状基线与优化目标

| 指标 | 当前基线（v0.6.2 / v0.14.0 实测） | v0.7.0 目标 |
| --- | --- | --- |
| 发布版 EXE 体积 | **48.07 MB**（`.text` 30.96 MB + `.rdata` 12.87 MB） | LTO + 体积优化显著下降（预计 **-30% ~ -45%**） |
| 常驻核心启动加载 DLL | **43 个 DLL**（无条件静态加载 `d3d11`/`dxgi`/`dcomp`/`dwrite`/`gdiplus`/`icuuc`/`uiautomationcore`/`WINTRUST` 等） | 通过 MSVC `/DELAYLOAD` 使常驻核心仅加载基础 Win32 DLL（**零 D3D/DXGI/DComp/DWrite/GDI+/UIAutomation/WinTrust 常驻映射**） |
| 常驻核心空闲 Working Set | 17–24 MB（受 48 MB 映像 + 重型 DLL 拖累） | 显著压缩 Working Set 与 Private Bytes，CPU 恒为 **0.000%** |
| 4K 聚光灯/大手势隐藏后残留内存 | 最高 **33–66 MB** 永久滞留（`OverlayBuffer` 只扩不收） | 隐藏后 TTL 自动释放，**残留归零（0 MB）** |
| 系统中文字体内存映射 | `msyh.ttc`（~22 MB）被 5 个模块重复 `MapViewOfFile` | 全进程**唯一共享映射** + 闲置可卸载 + 字形光栅缓存 |
| 高回报率鼠标钩子路径 | `WM_MOUSEMOVE` 顺序穿过 5 个模块函数 | 顶层无锁 `AtomicU32` 活跃掩码快速短路，无活跃态 **< 200 ns** |
| 设置中心内存与空闲 CPU | 112–118 MB，45–48 线程，撤销栈存 60 份全量 `Config`，1.5s 空闲轮询 | 增量 Patch 撤销栈（撤销内存降 **>10×**）；消除空闲轮询；悬停手势预览改纯矢量动画免位图显存爆发；离页释放纹理与缓存 |
| 易用性与视觉体验 | 规则生效黑盒、`Ctrl+K` 仅跳页、Mica 被不透明背景遮挡、无障碍标签不全 | 真 Mica/Mica Alt 侧栏与 3 级光影表面；`Ctrl+K` 拼音/别名 + 直接执行命令；异常徽章一点修复；手势绘制实时动作预判 HUD；全键盘与无障碍闭环 |

---

## 2. 波次划分与零冲突文件边界

### Wave 1（两路独立 Worktree 并行，100% 零文件重叠）

| 轨道 | 负责代理 | 主题 | 独占修改文件范围 |
| --- | --- | --- | --- |
| **W1-Core** | **Codex** | 构建瘦身与 `/DELAYLOAD`、核心内存高水位回收、全局单份字体+字形缓存、模块懒加载与零空闲定时器、钩子亚微秒短路、4K 聚光灯/手势/圆盘/桌宠热路径与体验升级、自检与基准补强 | `Cargo.toml`, `Cargo.lock`（仅必要时）, `build.rs`, `src/main.rs`, `src/font_cache.rs`（新建）, `src/app.rs`, `src/mouse_hook.rs`, `src/radial/*`, `src/gesture/*`, `src/pointer/*`, `src/enhance/*`, `src/drag_tools.rs`, `src/drag_tools/*`, `src/presentation/*`, `src/bongocat.rs`, `src/bongocat/*`, `src/modules/*`, `src/selftest.rs` |
| **W1-UI** | **Claude Code (`auto/deepseek-v4.1-flash[1m]`)** | 设置中心内存与 CPU 大瘦身（增量撤销栈、空闲零轮询、手势纯矢量预览替代 GIF 位图解码、离页资源回收）、Win11 真 Mica 与 3 级表面质感、设计 Token、`Ctrl+K` 拼音别名+直达动作引擎、异常一键修复、内联微型预览与无障碍闭环 | `src/theme.rs`, `src/settings/*`（含 `src/settings/views/*`、`src/settings/practice/*` 等全部子目录） |

> **跨界接口契约（两路共同遵守）**：
> - **W1-Core** 必须保持所有被 `src/settings/*` 引用的既有公开签名不变：`radial::overlay::Overlay::{new, interactive, show, upload, present, hide}`、`pointer::{down, overlay::{draw, halo_radius, spotlight_radius}}`、`gesture::{edit, gif_export, recognizer, resolver, trigger}`、`bongocat::{cover, monitors, behaviors, import_model, PetCommand}`、`enhance::{wheel_edge::for_display, hot_corner::for_display, window_enhance::SnapConfig}`、`drag_tools::{DragSummonButton, Edge, Search}`、`presentation::*`。新增方法（如 `Overlay::release_buffer()`）只做向后兼容增量。
> - **W1-UI** 必须保持 `src/theme.rs` 中 `BrandPalette` 既有公开字段与方法签名 100% 兼容，且同时在默认特性与 `--no-default-features` 下零警告通过编译与测试。

### Wave 2（合并 Wave 1 验收通过后，小范围联调与实机基准）

1. 将 W1-UI 在 `src/theme.rs` 中确立的统一表面与微动效 Token 透传对齐到桌面浮层（手势 HUD、圆盘、拖拽暂存舱、划词栏、键帽回显），实现设置端与桌面端 100% 一致的视觉语言。
2. 跨边界体验增强（如核心离线时切换模块开关的一键自动拉起核心闭环、实时窗口生效透视联动）。
3. 由 **Antigravity** 在当前 Windows 主机跑全量质量门禁 + 真实发布包前后对比基准（EXE 体积、加载 DLL 列表、空闲/活跃内存、4K 帧耗、浅/深色与最小窗/200% DPI 截图核验），沉淀验收报告。

---

## 3. W1-Core 详细技术规格（Codex）

### 3.1 构建瘦身与延迟加载（`Cargo.toml`, `build.rs`）
1. **Release 编译优化**（`Cargo.toml`）：
   - `[profile.release]` 增加 `lto = "fat"`（或 `"thin"` 若构建超时，优先 `"fat"` 实测体积）、`codegen-units = 1`、`opt-level = "s"`、`strip = true`；**严禁**设置 `panic = "abort"`。
   - `[profile.release.package.tiny-skia]`、`tiny-skia-path`、`ab_glyph`、`gif`、`image` 显式设为 `opt-level = 3`，确保软件光栅与编解码性能不降反升。
2. **MSVC `/DELAYLOAD` 延迟加载重型 DLL**（`build.rs`）：
   - 在 Windows MSVC 目标上链接 `delayimp.lib`，仅对确认安全且纯函数导入的重型非核心 DLL 传递 `/DELAYLOAD:<dll>`（例如仅在 `CARGO_FEATURE_SETTINGS_UI` 启用时添加 `d3d11.dll`, `d3dcompiler_47.dll`, `dcomp.dll`, `dwrite.dll`, `dxgi.dll`, `gdiplus.dll`, `uiautomationcore.dll`, `WINTRUST.dll`, `comdlg32.dll`；以及 `dxva2.dll`, `wtsapi32.dll` 等按需调用 DLL）。
   - **必须验证**：① 默认特性与 `--no-default-features` 均无链接错误；② 发布版常驻核心运行 `--validate-config` 或后台驻留时，检查进程已加载模块列表确认 `d3d11.dll`/`dxgi.dll`/`dwrite.dll`/`dcomp.dll`/`WINTRUST.dll` 等**未被加载**；③ `--settings` 与 `--selftest` 均可正常加载并运行无崩溃。

### 3.2 核心内存高水位回收与单份共享字体池（`src/font_cache.rs`, `src/radial/overlay.rs` 等）
1. **统一共享字体池（`src/font_cache.rs`）**：
   - 将分散在 `src/gesture/overlay.rs`、`src/radial/render.rs`（消除重复 `struct FontFile`）、`src/drag_tools/bay.rs`、`src/drag_tools/surface.rs`、`src/presentation/echo.rs` 的系统字体映射统一收口到 `src/font_cache.rs`：
     - `SharedFont` 使用 `Mutex<Weak<FontFile>>`（或按路径缓存的 `Weak` 表），进程内同一字体文件（如 `msyh.ttc`）**最多只映射一次**；当无模块持有强引用或进入长时间空闲时自动 `UnmapViewOfFile`。
     - 保留 `gesture::overlay::FontFile` 作为薄兼容包装或 re-export，避免破坏任何内部引用。
   - 提供轻量 **字形位图 LRU 缓存**（按 `(font_id, glyph_id, px_tenths)` 缓存覆盖率字节，容量上限 ≤ 2 MiB，支持 `clear()`），加速高频重绘的圆盘/手势 HUD/键帽/暂存舱文字渲染。
2. **Overlay DIB 与 Pixmap 闲置自动回收（`src/radial/overlay.rs` 及各浮层）**：
   - 为 `Overlay` 新增 `pub fn release_buffer(&self)`（释放 `OverlayBuffer.dib` 并将 `content` 归零，但保留 `HWND` 以便毫秒级复用）和 `pub fn allocated_bytes(&self) -> usize`（供自检断言用）。
   - 在 `Pointer::stop_effect()`、`GestureOverlay::hide()`、`Radial::close()`、`Echo::hide_view()`、`DragTools` 隐藏时：
     - 大缓冲（如聚光灯 `spotlight_buf`、手势全屏/大尺寸 DIB > 256 KiB）在隐藏后立即释放或通过低开销一次性回收定时器（3–5 秒未复用即调用 `release_buffer()`）归还操作系统，彻底根治 4K 屏使用一次就永久占 33–66 MB 的高水位泄漏。
     - `WindowEnhance` 的吸附预览 `Overlay` 隐藏后同样释放 DIB。
3. **BongoCat 模型持久化内容寻址缓存（`src/bongocat.rs`）**：
   - 将 `extract_models()` 每次启动新建 `TempDir` 重复写盘的逻辑，改为按内嵌资源版本/内容哈希缓存到 `%LOCALAPPDATA%\MouseInc-X\pet-assets\<hash>\`（校验必需文件完整后直接复用，损坏则原子重建），消除每次启停桌宠的重复磁盘写入与临时目录残渣，同时保留对已有单元测试的兼容。

### 3.3 懒加载、零空闲定时器与钩子亚微秒短路
1. **模块惰性资源分配（`src/app.rs`, `src/pointer/mod.rs`, `src/radial/mod.rs`, `src/gesture/mod.rs`, `src/drag_tools.rs`）**：
   - 未启用模块不提前创建 `Overlay` HWND、不预加载 `FontFile`、不预热 `Radial` 渲染缓存；`Pointer` 等模块改为首次实际显示时再懒创建 `Overlay`，禁用模块时 `release_buffer()` 释放全部缓冲。
2. **零空闲轮询定时器（`src/enhance/hot_corner.rs`, `src/enhance/window_enhance.rs`）**：
   - 检查 `hot_corner.rs`（60ms `HOT_CORNER_TIMER`）与 `window_enhance.rs`（40ms `SNAP_TIMER`）：
     - `hot_corner` 改为由共享鼠标钩子/原始输入事件触发（仅当光标实际进入角落热区开始 `Dwelling` 时才启动一次性/短周期定时器，一旦离开角落或触发即 `KillTimer`；若模块独立运行无钩子，保持无闪烁回落但尽量事件驱动，且静止时绝不高频唤醒）。
     - `window_enhance` 仅在实际发生窗口拖动（检测到 `GUI_INMOVESIZE` 或自管拖拽）期间运行 `SNAP_TIMER`，空闲态确保 `KillTimer` 零唤醒。
3. **共享鼠标钩子无锁快路径（`src/mouse_hook.rs`）**：
   - 引入 `AtomicU32` 活跃位掩码（`HOOK_ACTIVE_MASK`：记录 `MOUSE_MOVE_NEEDED`、`GESTURE_ACTIVE`、`DRAG_ACTIVE`、`WINDOW_DRAG`、`WHEEL_ACTIVE`、`ECHO_MOUSE` 等状态，在模块启用/状态转换时更新）。
   - 在 `shared_hook_proc` 面对最高频的 `WM_MOUSEMOVE` 时：若当前无任何模块需要追踪移动（例如没有正在画手势、没有正在拖拽、没有开启热角移动通知），**一条原子读直接透传 `CallNextHookEx`**，绝不依次调用 5 个模块函数与借用 `thread_local! RefCell`。

### 3.4 热路径渲染加速与桌面核心交互升级
1. **高速像素上传与 4K 聚光灯提速（`src/radial/overlay.rs`, `src/pointer/overlay.rs`）**：
   - 优化 `Dib::copy_pixmap`：对 `w == cap_w` 主路径采用 4 像素/8 像素展开的块级 RGBA→BGRA 转换（编译器可自动向量化为 AVX2/SSE2），并避免在 `pixels()` 中无条件重复调用昂贵的 `GdiFlush()`（仅在必要时同步）。
   - 优化 `draw_spotlight`：采用低成本遮罩绘制（例如用纯色填充背景 + 圆形挖空/径向渐变仅在光标周围 `(2r + 32px)` 局部矩形内精确抗锯齿绘制，而非对全屏 800 万像素跑 `tiny-skia` 路径光栅化！），把 4K 聚光灯单帧 CPU 耗时压降一个数量级以上。
2. **手势渲染提速与「实时动作预判 HUD」（`src/gesture/mod.rs`, `src/gesture/overlay.rs`）**：
   - 手势绘制过程对 Catmull-Rom 重建加帧率/点数节流（与显示器刷新率对齐，避免 1000–8000Hz 鼠标每来一个点都全量重算整条贝塞尔丝带），并复用 `Pixmap` 缓冲减少每帧堆分配。
   - **实用性大升级**：绘制手势过程中，HUD 实时展示**当前候选匹配动作名 + 方向符号**（按当前应用规则解析；匹配成功用主题强调色高对比胶囊，未匹配则柔和显示当前识别方向简写；按 `Esc` 或取消时平滑收起），让用户“松手前心中有数”，大幅降低误触发率。
3. **圆盘「轻甩即触发（Flick-Release）」与动画顺滑度（`src/radial/mod.rs`）**：
   - 确保按住快捷键/触发键呼出圆盘后，朝任意扇区轻甩并松手能零延迟稳定触发该扇区（含防边缘微小回弹的释放角度容差），并在关闭后自动释放临时帧缓冲；保持现有单击/滚轮切页/数字键 `1–8` 全部能力不变。
4. **自检与性能断言补强（`src/selftest.rs`）**：
   - 补齐断言：① `Overlay::release_buffer()` 后 `allocated_bytes() == 0`；② 多模块共享 `font_cache` 仅映射单份字体；③ 4K 聚光灯单帧渲染耗时记录；④ 手势 120 帧 + 增量绘制耗时与 GDI 句柄零泄漏验证；⑤ `mouse_hook` 无活跃掩码快速路径单元测试。

---

## 4. W1-UI 详细技术规格（Claude Code / DeepSeek）

### 4.1 设置中心内存与 CPU 深度瘦身（`src/settings/state.rs`, `src/settings/gif_player.rs`, `src/settings/gesture_canvas.rs`）
1. **增量 Patch 撤销栈（替代 60 份全量 `Config` 克隆）**：
   - 当前 `History`（`src/settings/state.rs`）每次操作把完整 `before: Config` 与 `after: Config` 各深拷贝一份（上限 30 步 = 60 份完整配置树）。
   - 改为**紧凑增量补丁（Delta Patch）**：
     - 对相邻配置状态计算紧凑 JSON 差异补丁（仅存变更字段的逆向/正向补丁，结合 `serde_json::Value` 递归最小 diff，或仅存压缩字节流），保留完全一致的 180ms 连续操作合并、`Ctrl+Z`/`Ctrl+Y` 行为、`config::merge_changes` 外部合并语义以及全部现有单元测试。
     - 同步优化 `describe_change` 与 `changed()`，避免无必要时反复克隆整棵配置树。
2. **消除设置中心空闲轮询与多余唤醒**：
   - 优化 `wake_delay()` 与后台 `worker`：当没有挂起保存、没有下载、没有 Toast、没有滑块预览且核心状态稳定时，使用自适应退避间隔（如 `1.5s → 4s → 8s`，窗口失焦/最小化时放宽至 `15s`），同时任何用户交互或 IPC 回包依然通过 `WakeSignal` 毫秒级即时唤醒，把设置中心静置 CPU 压至趋近 **0.000%**。
   - 页面切换离开时（`go()` / `clear_controls()`）主动释放不再需要的 transient 缓存：对 `app_icons` 统一调用 `cx.drop_image(..., Some(win))` 防止显存/纹理泄漏，清理不再展示的 `backups` / `displays` / `running_apps` 列表。
3. **手势悬停预览改纯矢量动画（告别多帧位图显存爆发）**：
   - 当前鼠标滑过手势列表时，`gif_player.rs` 会为每个手势在后台光栅化完整 `FRAME_COUNT` 帧 RGBA 图像并上传为 `RenderImage` 纹理，占用大量 CPU 与显存。
   - **升级**：列表悬停与手势编辑器内联预览改为复用 `gesture_canvas.rs` 的**轻量纯矢量渐进描边动画**（按时间进度实时绘制平滑轨迹、箭头与尾迹，任何 DPI 下矢量锐利、零位图纹理占用、切换手势零加载延迟）；保留 `gif_player.rs` 的 GIF 文件导出与导出结果弹窗播放功能，**零功能缺失**。

### 4.2 视觉质感升级（`src/theme.rs`, `src/settings/mod.rs`, `src/settings/shell.rs`, `src/settings/views/overview.rs`）
> 严格遵守 **UI 零冗余小字原则** 与 **设置中心统一布局**，在浅色标准窗与深色最小窗下均确保高对比与完整可读性。

1. **统一设计 Token 升级（`src/theme.rs`）**：
   - 在 `BrandPalette` 增量补充统一的表面层次与浮层 Token（所有既有字段保持不变，确保 `W1-Core` 零破坏）：
     - 3 级表面色阶（画布底层、卡片分组层、交互悬浮/键帽芯片层）；
     - 侧栏与标题栏半透明材质叠加透明度（`sidebar_mica_alpha`）；
     - 深色模式卡片顶部 1px 极淡高光描边色（`card_highlight`）；
     - 浮层通用微动效与圆角规格常量（供 Wave 2 桌面浮层直接复用）。
   - 同时检查 `Graphite` / `Tactile` / `Fluent` 三套预设的浅色与深色对比度，确保正文与次要标签均达到 WCAG AA 以上清晰度。
2. **真 Win11 Mica / Mica Alt 透出与光影层级（`src/settings/mod.rs`, `src/settings/shell.rs`）**：
   - 当前 `sync_dwm_dark_mode` 已开启 `DWMWA_SYSTEMBACKDROP_TYPE`，但根容器涂了完全不透明背景色遮住了材质。
   - 让窗口标题栏与左侧导航栏采用恰当的半透明表面色（配合 DWM Mica/Mica Alt 透出桌面柔光；在旧版 Windows 或不支持 Mica 时自动落到干净实底，绝不透黑或发灰）；右侧正文区保持纯净高对比表面。
   - 深色模式分组卡片增加 `1px` 极细顶部微光边线；仅为悬浮层（`Ctrl+K` 命令面板、Toast、弹出菜单）启用克制柔和阴影与清晰层级边框。
   - 优化 Toast 位置与外观（精致圆角胶囊，固定在底部安全区不遮挡卡片最后一行操作按钮；含等宽数字显示）。
3. **总览页与列表页视觉扫描效率升级（`src/settings/views/overview.rs` 及各视图）**：
   - 在模块总览行中，用紧凑清晰的**微型键帽/状态胶囊**（如 `Alt+Space`、`右键`、`4 边缘`）替换单调灰字，一眼可扫清所有模块当前绑定与状态；绝不增加多余解释句。
   - 数值读数、毫秒数、百分比与计数全部保持等宽数字对齐（使用 `mono_font_family` 或等宽数字容器，拖动滑块时数字不跳动）。

### 4.3 易用性、实用性与无障碍闭环
1. **`Ctrl+K` 升级为「拼音别名 + 直接执行命令面板」（`src/settings/search.rs`, `src/settings/palette.rs`）**：
   - **搜索增强**：为全部页面、模块与高频设置补充拼音全拼、首字母与口语别名（如 `yl`/`yinliang`→音量、`ss`/`shoushi`→手势、`yp`/`yuanpan`→灵控圆盘、`zc`/`zhuochong`→BongoCat、`tz`/`tuozhuai`→拖拽暂存、`hc`/`huaci`→划词工具栏、`gd`/`gundong`→边缘滚轮、`jt`/`jietu`→截图、`lp`/`luping`→录屏、`zt`/`zhiding`→置顶、`gx`/`gengxin`→更新）。
   - **直达动作（Action Commands）**：在搜索结果中支持无需进页面直接执行高频动作并支持 `Ctrl+Z` 撤销：
     - 开启 / 关闭任意已安装模块（如输入 `手势` 除跳转到手势页外，直接提供「开启/关闭 鼠标手势」可执行项）；
     - 启动 / 暂停 / 恢复常驻核心；
     - 切换外观（跟随系统 / 浅色 / 深色）与主题预设；
     - 应用场景（工作 / 游戏 / 录屏）。
2. **异常徽章「一点即修」（`src/settings/views/overview.rs`, `src/settings/shell.rs`）**：
   - `热键冲突` 徽章改为可点击按钮，点击直达冲突热键所在模块/配置行；
   - `桌宠异常` / `桌宠未启动` 徽章点击直达桌宠页或触发重试；
   - `仅按应用` 徽章点击直达「应用规则」对应模块；
   - 常驻核心未启动时，首页顶部提示行附带紧凑「立即启动」动作，且保留侧栏底部状态控制，减少寻找路径。
3. **关键设置「内联微型实时预览」与渐进披露（`src/settings/views/pointer.rs`, `src/settings/views/radial.rs`, `src/settings/views/gesture.rs`）**：
   - 在指针定位页滑块旁展示实时微型光圈/放大预览（随倍率、样式、光圈颜色与主题即时变化）；
   - 确认高频核心控件位于首屏上方，冷门微调参数干净收入可折叠「高级」区，不堆叠长段说明。
4. **全键盘与无障碍树闭环（`src/settings/views/*`, `src/settings/shell.rs`）**：
   - 为所有模块总览行、开关、设置入口、移除确认按钮（带具体模块名，如 `确认移除 指针定位` 与 `取消移除 指针定位`，消除重名按钮）以及下拉选择控件补齐唯一、准确的 `accessibility_label`。
   - 补齐对应单元测试（增量撤销栈往返与合并、`Ctrl+K` 拼音/直达命令匹配、主题对比度与 `--no-default-features` 编译验证）。

---

## 5. 强制验收门禁（每路交付 & 合并后总验收）

每个 Worktree 提交前**必须全量通过**以下命令并在回复中如实附结果：

```powershell
cargo fmt --all -- --check
cargo test --locked
cargo test --locked --no-default-features
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --all-targets --no-default-features -- -D warnings
cargo run --locked -- --selftest
```

**Antigravity 总验收清单**：
1. **零冲突合并与代码逐行审查**：核对无文件越界、无功能删减、无 UI 冗余小字、无引入新安全或稳定性风险。
2. **全量测试与发布构建**：跑通 `.github/test-windows.ps1`、默认与 `--no-default-features` 全测、`cargo build --release --locked`、`--selftest`。
3. **实机性能与内存对比验收**：同机对比 `v0.6.2` 与 `v0.7.0` 发布版：
   - EXE 体积与 PE 节大小；
   - 常驻核心实际加载 DLL 列表（验证 `/DELAYLOAD` 生效）；
   - 核心空闲 & 活跃后回收的 Private / Working Set / CPU / 句柄数；
   - 设置中心启动时间、空闲 CPU、内存与线程数；
   - 4K 聚光灯与手势 120 帧耗时。
4. **实机交互与界面视觉验收**：在隔离临时配置下实际启动设置中心（浅色标准窗、深色最小窗），截图核查 Mica 材质、层次质感、中文排版、`Ctrl+K` 拼音/命令直达、撤销重做、无障碍标签与核心联动。
