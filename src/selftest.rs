use crate::{
    app,
    clipboard::ClipboardHistory,
    config::{self, Config},
    enhance::hot_corner::HotCornerEngine,
    gesture::{GestureEngine, overlay, recognizer},
    hotkeys::Hotkeys,
    modules::FeatureModule,
    mouse_hook::MouseHook,
    pointer::{Pointer, cursor_capture},
    radial::{
        self,
        layout::Navigation,
        render::{PageKey, Renderer},
    },
};
use anyhow::{Context, Result, ensure};
use windows::Win32::{
    System::Threading::*,
    UI::{HiDpi::*, Input::*, WindowsAndMessaging::*},
};

fn devices() -> Result<u32> {
    let mut count = 0;
    ensure!(
        unsafe {
            GetRegisteredRawInputDevices(None, &mut count, size_of::<RAWINPUTDEVICE>() as u32)
        } != u32::MAX,
        "查询 Raw Input 失败"
    );
    Ok(count)
}
pub fn run() -> Result<()> {
    ensure!(
        unsafe {
            AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
        }
        .as_bool(),
        "DPI context"
    );
    println!("[OK] DPI PerMonitorV2");
    let cursor = cursor_capture::current()?;
    let hcursor = if cursor.flags == CURSOR_SHOWING && !cursor.hCursor.is_invalid() {
        cursor.hCursor
    } else {
        unsafe { LoadCursorW(None, IDC_ARROW)? }
    };
    let icon = HICON(hcursor.0);
    let image = cursor_capture::capture(icon)?;
    let gdi = || unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
    let before = gdi();
    for _ in 0..32 {
        cursor_capture::capture(icon)?;
    }
    ensure!(gdi() <= before, "GDI 句柄增长");
    println!(
        "[OK] cursor {}x{} hotspot=({}, {}) GDI stable x32",
        image.pix.width(),
        image.pix.height(),
        image.x,
        image.y
    );
    let cfg = Config::default();
    ensure!(
        !cfg.modules[&crate::modules::ModuleId::MouseGesture],
        "手势默认配置必须关闭"
    );
    let mut gesture = GestureEngine::default();
    gesture.enable(false)?;
    let mut mouse_hook = MouseHook::default();
    mouse_hook.sync(false)?;
    ensure!(!mouse_hook.hooked(), "关闭态安装了共享鼠标钩子");
    ensure!(
        cfg.gesture.global_rules.len() == 9
            && cfg
                .gesture
                .global_rules
                .iter()
                .all(|rule| rule.valid && !rule.actions.is_empty()),
        "默认通用手势预载异常"
    );
    ensure!(
        cfg.gesture
            .templates
            .iter()
            .any(|template| template.sign == "LEFT-UP")
            && cfg
                .gesture
                .templates
                .iter()
                .any(|template| template.sign == "C")
            && cfg
                .gesture
                .templates
                .iter()
                .any(|template| template.sign == "Z"),
        "默认手势模板预载异常"
    );
    ensure!(
        cfg.app_profiles.get("msedge.exe").is_some_and(|policy| {
            policy.profile_id.as_deref() == Some("browser") && policy.modules.is_empty()
        }),
        "Edge 默认应用策略异常"
    );
    let candidates = recognizer::recognize(&[[0., 100.], [0., 0.]], &cfg.gesture.templates);
    ensure!(
        candidates
            .first()
            .is_some_and(|candidate| candidate.sign == "UP"),
        "手势识别自检"
    );
    let trace = overlay::render_trace_styled(
        &[[4., 4.], [28., 24.]],
        48,
        48,
        tiny_skia::Color::from_rgba8(59, 130, 246, 255),
        3.,
        true,
    )
    .context("手势轨迹离屏渲染")?;
    ensure!(
        trace.pixels().iter().any(|pixel| pixel.alpha() > 0),
        "手势轨迹渲染为空"
    );
    let hud = overlay::render_hud_offscreen(
        &overlay::HudSpec {
            title: "UP · 页面顶部",
            subtitle: Some("浏览器 · 96%"),
            accent: tiny_skia::Color::from_rgba8(59, 130, 246, 255),
            matched: true,
            font_size: 22.,
            direction: None,
            cancelled: false,
            cursor: None,
            opacity: 1.0,
        },
        1.5,
    )?;
    ensure!(
        hud.pixels().iter().any(|pixel| pixel.alpha() > 200),
        "手势 HUD 渲染为空"
    );
    // 校验音量 100% / 已静音 100% / 亮度 / 长中文标题在 100%~200% DPI 下均零截断。
    for (title, progress) in [
        ("音量 100%", Some(1.0)),
        ("已静音 100%", Some(1.0)),
        ("应用音量 85%", Some(0.85)),
        ("亮度 100%", Some(1.0)),
        ("在文件资源管理器中显示当前窗口程序", None),
    ] {
        for scale in [1.0, 1.5, 2.0] {
            let spec = overlay::HudSpec {
                title,
                subtitle: None,
                accent: tiny_skia::Color::from_rgba8(24, 184, 155, 255),
                matched: true,
                font_size: 21.,
                direction: progress.is_none().then_some(0.0),
                cancelled: false,
                cursor: None,
                opacity: 1.0,
            };
            ensure!(
                overlay::hud_text_fits(&spec, progress, scale)?,
                "HUD 文本被截断：{title} @ {:.0}%",
                scale * 100.0
            );
            let pix = overlay::render_hud_offscreen_with_progress(&spec, progress, scale)?;
            ensure!(
                pix.pixels().iter().any(|pixel| pixel.alpha() > 200),
                "HUD 离屏渲染为空：{title}"
            );
        }
    }
    // 4K / 200% DPI 轨迹与 HUD 离屏渲染
    let trace_4k = overlay::render_trace_styled(
        &[[20., 20.], [20., 620.], [340., 620.]],
        420,
        660,
        tiny_skia::Color::from_rgba8(24, 184, 155, 255),
        6.0,
        true,
    )
    .context("4K/200% DPI 手势轨迹渲染")?;
    ensure!(
        trace_4k.pixels().iter().any(|p| p.alpha() > 200),
        "4K/200% DPI 手势轨迹渲染为空"
    );
    println!("[OK] gesture recognizer, trace+HUD offscreen render, zero-truncation volume/CJK HUD");
    let json = serde_json::to_vec(&cfg)?;
    let copy: Config = serde_json::from_slice(&json)?;
    config::validate(&copy)?;
    ensure!(serde_json::to_vec(&copy)? == json, "配置往返失败");
    println!(
        "[OK] config round-trip schema=1 pages={}",
        copy.radial.pages.len()
    );
    let renderer = Renderer::new()?;
    println!("[OK] font {}", renderer.family);
    let first_font = crate::font_cache::FontFile::load_system()?;
    let second_font = crate::font_cache::FontFile::load_system()?;
    ensure!(first_font.id() == second_font.id(), "系统字体映射未共享");
    ensure!(
        crate::font_cache::live_mapping_count() == 1,
        "系统字体存在重复映射"
    );
    drop((first_font, second_font));
    println!("[OK] shared font mapping count=1");
    let pal = crate::theme::BrandPalette::resolve(&copy.theme);
    let tray_icon = crate::theme::create_hicon(32, &copy.theme)?;
    unsafe {
        let _ = DestroyIcon(tray_icon);
    }
    let nav = Navigation::new(copy.radial.pages.clone());
    for scale in [1., 1.25, 1.5, 2.] {
        let scene = renderer.build(&PageKey::new(&nav, scale, pal))?;
        let mut pix = scene.rest_frame.clone();
        let rest_start = std::time::Instant::now();
        for _ in 0..120 {
            scene.paint(&mut pix, &[0.; 6], None, None);
            std::hint::black_box(&pix);
        }
        let rest_ms = rest_start.elapsed().as_secs_f64() * 1000. / 120.;
        let start = std::time::Instant::now();
        for n in 0..120 {
            let t = (n % 20) as f32 / 19.;
            scene.paint(
                &mut pix,
                &[1. - t, t, 0., 0., 0., 0.],
                Some(1),
                Some(n as f32 * 0.04),
            );
            std::hint::black_box(&pix);
        }
        println!(
            "[OK] radial {:.0}% rest {:.3} ms/frame · hover {:.3} ms/frame (120 frames)",
            scale * 100.,
            rest_ms,
            start.elapsed().as_secs_f64() * 1000. / 120.
        );
        ensure!(pix.width() == (340. * scale) as u32, "画布尺寸");
        for i in 0..6 {
            let (y, x) = radial::layout::angle(i, 6).sin_cos();
            ensure!(
                pix.pixel(
                    ((170. + x * 80.) * scale) as u32,
                    ((170. + y * 80.) * scale) as u32
                )
                .is_some_and(|p| p.alpha() > 200),
                "扇区 {i} 为空"
            );
        }
    }
    ensure!(
        crate::font_cache::glyph_cache_bytes() <= 2 * 1024 * 1024,
        "字形位图缓存超过 2 MiB"
    );
    crate::font_cache::clear_glyph_cache();
    ensure!(
        crate::font_cache::glyph_cache_bytes() == 0,
        "字形缓存清理失败"
    );
    println!("[OK] radial 6 sectors 100%/125%/150%/200% offscreen");
    for sectors in [4u8, 8] {
        let mut pages = copy.radial.pages.clone();
        let page = &mut pages[0];
        page.sectors = sectors;
        page.items.truncate(usize::from(sectors));
        while page.items.len() < usize::from(sectors) {
            let index = page.items.len();
            page.items.push(config::item(
                &format!("动作 {index}"),
                config::Action::SendKeys {
                    keys: "Ctrl+C".into(),
                },
            ));
        }
        let nav = Navigation::new(pages);
        let scene = renderer.build(&PageKey::new(&nav, 1.25, pal))?;
        let pix = &scene.rest_frame;
        for i in 0..usize::from(sectors) {
            let (y, x) = radial::layout::angle(i, usize::from(sectors)).sin_cos();
            ensure!(
                pix.pixel(
                    ((170. + x * 80.) * 1.25) as u32,
                    ((170. + y * 80.) * 1.25) as u32
                )
                .is_some_and(|p| p.alpha() > 200),
                "{sectors} 扇区 {i} 为空"
            );
        }
    }
    println!("[OK] radial 4/6/8 sectors at 100%/125%/150%/200% DPI offscreen");
    let icon = radial::icons::extract("explorer.exe")?;
    ensure!(
        icon.pixels().iter().any(|p| p.alpha() > 0),
        "Shell 图标为空"
    );
    println!(
        "[OK] Shell icon explorer.exe {}x{}",
        icon.width(),
        icon.height()
    );
    drop(renderer);
    app::register_class()?;
    let hwnd = app::window(WS_EX_TOOLWINDOW)?;
    let release_window = crate::radial::overlay::Overlay::new(true)?;
    release_window.upload(&tiny_skia::Pixmap::new(512, 256).context("DIB 回收测试画布")?)?;
    ensure!(
        release_window.allocated_bytes() == 512 * 256 * 4,
        "DIB 分配尺寸异常"
    );
    let release_hwnd = release_window.0;
    release_window.release_buffer();
    ensure!(release_window.allocated_bytes() == 0, "Overlay DIB 未释放");
    ensure!(
        unsafe { IsWindow(Some(release_hwnd)).as_bool() },
        "释放缓冲时销毁了 HWND"
    );
    println!("[OK] overlay release_buffer bytes=0 HWND retained");

    let spotlight_window = crate::radial::overlay::Overlay::new(true)?;
    let monitor_4k = windows::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: 3840,
        bottom: 2160,
    };
    let mut spotlight = None;
    let spotlight_first_start = std::time::Instant::now();
    crate::pointer::overlay::draw_buffered(
        &spotlight_window,
        &image,
        windows::Win32::Foundation::POINT { x: 1920, y: 1080 },
        1.0,
        192,
        crate::config::Style::Spotlight,
        [24, 184, 155, 255],
        crate::pointer::detector::PointerEffect {
            scale: 1.0,
            fade: 1.0,
            ripple: 0.0,
        },
        monitor_4k,
        &mut spotlight,
    )?;
    let spotlight_first_ms = spotlight_first_start.elapsed().as_secs_f64() * 1000.0;
    let first_buffer = spotlight.as_ref().context("聚光灯首帧缓冲为空")?;
    ensure!(
        first_buffer.converted_pixels() == image.pix.data().len() / 4,
        "聚光灯首帧重复转换"
    );
    let spotlight_inner = crate::pointer::overlay::spotlight_radius(1.0) * 2.0;
    ensure!(
        spotlight_window.alpha_at(1920 + (spotlight_inner * 0.75) as u32, 1080) == Some(0),
        "聚光灯首帧中心透明区出现暗环"
    );
    let mut hot_times = [0.0f64; 100];
    for (frame, elapsed) in hot_times.iter_mut().enumerate() {
        let spotlight_hot_start = std::time::Instant::now();
        crate::pointer::overlay::draw_buffered(
            &spotlight_window,
            &image,
            windows::Win32::Foundation::POINT {
                x: if frame % 2 == 0 { 1920 } else { 2520 },
                y: 1080,
            },
            1.0,
            192,
            crate::config::Style::Spotlight,
            [24, 184, 155, 255],
            crate::pointer::detector::PointerEffect {
                scale: 1.0,
                fade: 1.0,
                ripple: 0.0,
            },
            monitor_4k,
            &mut spotlight,
        )?;
        *elapsed = spotlight_hot_start.elapsed().as_secs_f64() * 1000.0;
    }
    hot_times.sort_unstable_by(f64::total_cmp);
    let spotlight_hot_ms = hot_times[94];
    let hot_buffer = spotlight.as_ref().context("聚光灯热帧缓冲为空")?;
    ensure!(
        spotlight_window.alpha_at(1920 + 200, 1080) == Some(208),
        "聚光灯热帧未恢复上一帧脏矩形"
    );
    let mut previous_alpha = 0;
    for offset in (spotlight_inner as u32 + 8..=(spotlight_inner * 1.9) as u32).step_by(8) {
        let alpha = spotlight_window
            .alpha_at(2520 + offset, 1080)
            .context("聚光灯过渡环像素越界")?;
        ensure!(alpha >= previous_alpha, "聚光灯过渡环出现二次叠暗");
        ensure!(alpha <= 208, "聚光灯像素 Alpha 超过 dim(208)");
        previous_alpha = alpha;
    }
    println!(
        "[OK] spotlight hot draw {:.3} ms, convert {} pixels {:.3} ms, present {:.3} ms, DIB {} bytes",
        hot_buffer.draw.as_secs_f64() * 1000.,
        hot_buffer.converted_pixels(),
        hot_buffer.convert.as_secs_f64() * 1000.,
        hot_buffer.present.as_secs_f64() * 1000.,
        spotlight_window.allocated_bytes(),
    );
    spotlight_window.hide();
    ensure!(
        spotlight_window.allocated_bytes() == 0,
        "聚光灯隐藏后 DIB 未回收"
    );
    drop(spotlight);
    println!(
        "[OK] 4K spotlight first {:.3} ms, hot P95 {:.3} ms (100 frames), no dark ring, DIB released",
        spotlight_first_ms, spotlight_hot_ms
    );

    // 手势轨迹 + HUD 120 帧真实分层窗口渲染耗时与 GDI 零泄漏校验
    {
        let mut g_overlay = overlay::GestureOverlay::new()?;
        let monitor = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2160,
        };
        let mut pts = vec![windows::Win32::Foundation::POINT { x: 100, y: 100 }];
        // 预热首帧后开始检测 GDI 句柄零增长
        pts.push(windows::Win32::Foundation::POINT { x: 120, y: 100 });
        g_overlay.draw_trace(
            &pts,
            tiny_skia::Color::from_rgba8(24, 184, 155, 255),
            3.0,
            true,
            192,
        )?;
        g_overlay.draw_hud(
            monitor,
            192,
            &overlay::HudSpec {
                title: "关闭标签页",
                subtitle: None,
                accent: tiny_skia::Color::from_rgba8(24, 184, 155, 255),
                matched: true,
                font_size: 22.0,
                direction: Some(0.0),
                cancelled: false,
                cursor: Some(windows::Win32::Foundation::POINT { x: 120, y: 100 }),
                opacity: 1.0,
            },
        )?;
        let gdi_before = gdi();
        let frame_start = std::time::Instant::now();
        for i in 0..120 {
            let p = windows::Win32::Foundation::POINT {
                x: 120 + i * 3,
                y: 100 + (i / 3) * 2,
            };
            pts.push(p);
            g_overlay.draw_trace(
                &pts,
                tiny_skia::Color::from_rgba8(24, 184, 155, 255),
                3.0,
                true,
                192,
            )?;
            g_overlay.draw_hud(
                monitor,
                192,
                &overlay::HudSpec {
                    title: "关闭标签页",
                    subtitle: None,
                    accent: tiny_skia::Color::from_rgba8(24, 184, 155, 255),
                    matched: true,
                    font_size: 22.0,
                    direction: Some(0.3),
                    cancelled: false,
                    cursor: Some(p),
                    opacity: 1.0,
                },
            )?;
        }
        let elapsed_ms = frame_start.elapsed().as_secs_f64() * 1000.0 / 120.0;
        let gdi_after = gdi();
        g_overlay.hide();
        ensure!(
            gdi_after <= gdi_before,
            "手势轨迹 + HUD 120 帧渲染后 GDI 句柄增长：{gdi_before} -> {gdi_after}"
        );
        println!(
            "[OK] gesture trace+HUD 200% DPI {:.3} ms/frame (120 frames), GDI stable ({gdi_before} -> {gdi_after})",
            elapsed_ms
        );
    }
    let mut pointer = Pointer::new(hwnd)?;
    let mut module = FeatureModule::default();
    let original = devices()?;
    for paused in [false, true, false, true] {
        module.sync(true, paused, |on| pointer.enable(on))?;
        ensure!(
            devices()? == original + u32::from(!paused),
            "Raw Input 生命周期"
        );
    }
    let mut radial = radial::Radial::new(hwnd)?;
    for _ in 0..2 {
        radial.register("Ctrl+Alt+Shift+F24")?;
        radial.disable()?;
    }
    let mut hotkeys = Hotkeys::new(hwnd);
    let mut test_config = Config::default();
    test_config.hotkeys.rules = vec![config::HotkeyRule {
        name: "自检热键".into(),
        keys: "Ctrl+Alt+Shift+F24".into(),
        valid: true,
        actions: vec![config::Action::Internal {
            command: config::Internal::PauseAll,
        }],
    }];
    hotkeys.sync(true, false, &test_config);
    ensure!(hotkeys.conflicts().is_empty(), "全局热键注册失败");
    test_config.hotkeys.rules[0].keys = "Ctrl+Alt+Shift+F23".into();
    hotkeys.sync(true, false, &test_config);
    ensure!(hotkeys.conflicts().is_empty(), "全局热键重新绑定失败");
    radial
        .register("Ctrl+Alt+Shift+F24")
        .context("旧热键未释放")?;
    radial.disable()?;
    hotkeys.sync(false, false, &test_config);
    radial
        .register("Ctrl+Alt+Shift+F23")
        .context("停用后热键未释放")?;
    radial.disable()?;
    let mut clip = ClipboardHistory::new(hwnd);
    clip.enable(true)?;
    ensure!(clip.listening(), "剪贴板监听未启动");
    clip.enable(false)?;
    ensure!(!clip.listening(), "剪贴板监听未注销");
    let mut corner = HotCornerEngine::new(hwnd);
    corner.enable(true)?;
    corner.enable(false)?;
    unsafe {
        DestroyWindow(hwnd)?;
    }
    println!(
        "[OK] modules Raw Input, hotkey, clipboard listener, hot corner timer, shared mouse hook lifecycle"
    );
    Ok(())
}
