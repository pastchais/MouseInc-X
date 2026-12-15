//! A foreground, single-monitor practice surface. Only the backdrop accepts
//! input. All visuals above it are click-through and no action is dispatched.
mod calibration;
mod exercises;
mod radial;

use crate::{
    config::Config,
    gesture::overlay::{HudSpec, render_hud_offscreen},
    modules::{ModuleId, context},
    radial::overlay::Overlay,
};
use anyhow::{Context, Result, ensure};
use std::{sync::OnceLock, time::Instant};
use tiny_skia::{Color, Paint, Pixmap, Rect, Transform};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pointer,
    Radial,
    Gesture(usize),
    WheelEdge,
    HotCorner,
    Window,
}

impl Kind {
    pub fn module(self) -> ModuleId {
        match self {
            Self::Pointer => ModuleId::PointerLocator,
            Self::Radial => ModuleId::RadialMenu,
            Self::Gesture(_) => ModuleId::MouseGesture,
            Self::WheelEdge => ModuleId::WheelEdge,
            Self::HotCorner => ModuleId::HotCorner,
            Self::Window => ModuleId::WindowEnhance,
        }
    }
}

pub fn run(kind: Kind, cfg: Config) -> Result<Option<f64>> {
    // 快甩检测至少需要三个采样点。
    let min_window = 2 * crate::pointer::detector::SAMPLE_INTERVAL_MS;
    ensure!(
        kind != Kind::Pointer || cfg.pointer.window_ms >= min_window,
        "请在指针定位的高级设置中将快甩判定窗口调至至少 {min_window} 毫秒"
    );
    ensure!(
        !matches!(kind, Kind::Gesture(_)) || !cfg.gesture.templates.is_empty(),
        "请先在鼠标手势页创建模板"
    );
    static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
    if let Err(error) =
        REGISTERED.get_or_init(|| crate::app::register_class().map_err(|e| e.to_string()))
    {
        anyhow::bail!("桌面练习初始化失败，{error}");
    }
    let mut desktop = Desktop::open(kind, &cfg)?;
    match kind {
        Kind::Pointer => return calibration::run(&mut desktop, &cfg),
        Kind::Radial => radial::run(&mut desktop, &cfg)?,
        _ => exercises::run(&mut desktop, kind, &cfg)?,
    }
    Ok(None)
}

fn accent() -> Color {
    Color::from_rgba8(53, 213, 156, 255)
}

fn contains(rect: RECT, pt: POINT) -> bool {
    (rect.left..rect.right).contains(&pt.x) && (rect.top..rect.bottom).contains(&pt.y)
}

fn key_pressed(msg: &MSG) -> Option<u16> {
    (matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) && msg.lParam.0 & (1 << 30) == 0)
        .then_some(msg.wParam.0 as u16)
}

struct Desktop {
    screen: RECT,
    dpi: u32,
    unit: f32,
    input: Overlay,
    settings: HWND,
    hint: Overlay,
    clock: Instant,
    last_input: u64,
    last_point: POINT,
}

impl Desktop {
    fn open(kind: Kind, cfg: &Config) -> Result<Self> {
        let settings = unsafe { GetForegroundWindow() };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(settings, Some(&mut pid)) };
        ensure!(pid == std::process::id(), "请在设置窗口处于前台时开始练习");
        let pt = context::cursor_pos()?;
        let (screen, dpi) = context::screen(pt)?;
        let width = screen.right - screen.left;
        let height = screen.bottom - screen.top;
        let unit = (dpi as f32 / 96.)
            .min(width as f32 / 480.)
            .min(height as f32 / 400.);
        let input = Overlay::interactive()?;
        let mut shade = Pixmap::new(width as u32, height as u32).context("无法创建桌面练习背景")?;
        // A non-zero alpha over the whole client area keeps clicks on this window.
        shade.fill(Color::from_rgba8(8, 12, 16, 88));
        if matches!(kind, Kind::WheelEdge | Kind::HotCorner) {
            let size = match kind {
                Kind::WheelEdge => cfg.wheel_edge.edge_width_dp,
                _ => cfg.hot_corner.corner_size_dp,
            };
            let thickness = (size as f32 * dpi as f32 / 96.).round().max(1.);
            let mut paint = Paint::default();
            paint.set_color_rgba8(53, 213, 156, 172);
            let w = width as f32;
            let h = height as f32;
            let horizontal = if kind == Kind::WheelEdge {
                w
            } else {
                thickness
            };
            let vertical = if kind == Kind::WheelEdge {
                h
            } else {
                thickness
            };
            for (x, y, dx, dy) in [
                (0., 0., horizontal, thickness),
                (w - horizontal, h - thickness, horizontal, thickness),
                (0., h - vertical, thickness, vertical),
                (w - thickness, 0., thickness, vertical),
            ] {
                if let Some(rect) = Rect::from_xywh(x, y, dx, dy) {
                    shade.fill_rect(rect, &paint, Transform::identity(), None);
                }
            }
        }
        input.show(&shade, screen.left, screen.top, 255)?;
        unsafe {
            ensure!(GetForegroundWindow() == settings, "已切换窗口，练习已取消");
            let _ = SetForegroundWindow(input.0);
            ensure!(GetForegroundWindow() == input.0, "无法激活桌面练习窗口");
            let _ = SetFocus(Some(input.0));
            ensure!(GetFocus() == input.0, "练习窗口未获得键盘焦点");
            ensure!(
                SetTimer(Some(input.0), 1, 16, None) != 0,
                "无法启动练习计时器"
            );
        }
        let hint = Overlay::new(true)?;
        unsafe {
            ensure!(
                ShowWindowAsync(settings, SW_HIDE).as_bool(),
                "无法隐藏设置窗口"
            )
        };
        Ok(Self {
            screen,
            dpi,
            unit,
            input,
            settings,
            hint,
            clock: Instant::now(),
            last_input: 0,
            last_point: pt,
        })
    }

    fn now(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }

    fn hint(&self, title: &str, subtitle: &str) -> Result<()> {
        let pix = render_hud_offscreen(
            &HudSpec {
                title,
                subtitle: Some(subtitle),
                accent: accent(),
                matched: true,
                font_size: 18.,
            },
            self.unit,
        )?;
        let x = (self.screen.left + self.screen.right - pix.width() as i32) / 2;
        self.hint
            .show(&pix, x, self.screen.top + (24. * self.unit) as i32, 255)
    }

    fn next(&mut self) -> Result<Option<MSG>> {
        loop {
            let mut msg = MSG::default();
            match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
                -1 => return Err(windows::core::Error::from_thread().into()),
                0 => return Ok(None),
                _ => {}
            }
            let now = self.now();
            if unsafe { GetForegroundWindow() != self.input.0 || GetFocus() != self.input.0 }
                || now.saturating_sub(self.last_input) >= 45_000
            {
                return Ok(None);
            }
            if msg.hwnd == self.input.0 {
                if key_pressed(&msg) == Some(VK_ESCAPE.0)
                    || (msg.message == WM_SYSKEYDOWN && key_pressed(&msg) == Some(VK_F4.0))
                    || matches!(msg.message, WM_CLOSE | WM_DISPLAYCHANGE | WM_DPICHANGED)
                {
                    return Ok(None);
                }
                match msg.message {
                    WM_MOUSEFIRST..=WM_MOUSELAST => {
                        if !contains(self.screen, msg.pt) {
                            continue;
                        }
                        if msg.message != WM_MOUSEMOVE || msg.pt != self.last_point {
                            self.last_input = now;
                            self.last_point = msg.pt;
                        }
                        return Ok(Some(msg));
                    }
                    WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP | WM_HOTKEY => {
                        self.last_input = now;
                        return Ok(Some(msg));
                    }
                    WM_TIMER => {
                        msg.pt = context::cursor_pos()?;
                        return Ok(Some(msg));
                    }
                    _ => {}
                }
            }
            unsafe { DispatchMessageW(&msg) };
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.input.0), 1);
            let active = GetForegroundWindow() == self.input.0;
            let _ = ShowWindowAsync(
                self.settings,
                if active { SW_SHOW } else { SW_SHOWNOACTIVATE },
            );
        }
    }
}
