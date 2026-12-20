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
    println!("[OK] gesture recognizer, trace+HUD offscreen render, disabled hook state");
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
    let test_config = Config::default();
    hotkeys.sync(false, &test_config);
    ensure!(hotkeys.conflicts().is_empty(), "全局热键自检失败");
    hotkeys.disable();
    radial.register("Ctrl+Alt+Shift+F24")?;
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
