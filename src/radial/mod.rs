pub mod icons;
pub mod layout;
pub mod overlay;
pub mod render;

use crate::{
    actions::{
        self,
        hotkey_parse::{Chord, parse},
    },
    config::*,
    modules::context::{self, InvocationContext},
    pointer,
};
use anyhow::{Result, ensure};
use layout::{Navigation, Release};
use overlay::Overlay;
use render::{PageCache, PageKey, Scene};
use std::{
    cell::Cell,
    f32::consts::{PI, TAU},
    sync::Arc,
    time::{Duration, Instant},
};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::{
            DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW,
            MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromPoint,
        },
        Media::{timeBeginPeriod, timeEndPeriod},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::PCWSTR,
};

pub const FRAME: u32 = WM_APP + 21;
pub const KEY: u32 = WM_APP + 12;
pub const ID: i32 = 0x4d58;

fn display_interval(point: POINT) -> Duration {
    let mut dm = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let hz = unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let device = if GetMonitorInfoW(monitor, (&raw mut info.monitorInfo)).as_bool() {
            PCWSTR(info.szDevice.as_ptr())
        } else {
            PCWSTR::null()
        };
        let ok = EnumDisplaySettingsW(device, ENUM_CURRENT_SETTINGS, &mut dm).as_bool()
            || (!device.is_null()
                && EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut dm).as_bool());
        if ok && dm.dmDisplayFrequency >= 30 {
            dm.dmDisplayFrequency.clamp(60, 144) as u64
        } else {
            60
        }
    };
    Duration::from_nanos(1_000_000_000 / hz)
}

fn is_radial_key(vk: u32) -> bool {
    matches!(vk, 8 | 27 | 49..=56 | 97..=104)
}

fn unit_for_screen(rect: RECT, dpi: u32) -> f32 {
    (dpi as f32 / 96.).min((rect.right - rect.left).min(rect.bottom - rect.top) as f32 / 364.)
}
thread_local! {static DEST:Cell<HWND>=Cell::new(HWND::default());}
unsafe extern "system" fn keyboard(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32 {
            let vk = (*(l.0 as *const KBDLLHOOKSTRUCT)).vkCode;
            let dest = DEST.get();
            if !dest.is_invalid() && is_radial_key(vk) {
                if matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
                    let _ = PostMessageW(Some(dest), KEY, WPARAM(vk as usize), LPARAM(0));
                }
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, w, l)
    }
}

struct TimerResolution;
impl TimerResolution {
    fn acquire() -> Result<Self> {
        ensure!(unsafe { timeBeginPeriod(1) } == 0, "无法启用圆盘高精度计时");
        Ok(Self)
    }
}
impl Drop for TimerResolution {
    fn drop(&mut self) {
        unsafe {
            timeEndPeriod(1);
        }
    }
}
fn angle_delta(from: f32, to: f32) -> f32 {
    (to - from + PI).rem_euclid(TAU) - PI
}
// 140ms 临界阻尼绽放：无回弹，关闭系统动画时直接落在终态。
fn critically_damped(t: f32) -> f32 {
    let ease = |x: f32| 1. - (1. + 8. * x) * (-8. * x).exp();
    (ease(t.clamp(0., 1.)) / ease(1.)).clamp(0., 1.)
}
fn bloom_scale(t: f32) -> f32 {
    0.86 + 0.14 * critically_damped(t)
}
struct Session {
    ctx: InvocationContext,
    center: POINT,
    unit: f32,
    nav: Navigation,
    hover: Option<usize>,
    holding: bool,
    _precision: TimerResolution,
    interval: Duration,
    start: Instant,
    last: Instant,
    next: Instant,
    animating: bool,
    motion: bool,
    frame_dirty: bool,
    full_uploaded: bool,
    levels: [f32; 8],
    direction: Option<f32>,
    target: Option<f32>,
    flick_target: Option<usize>,
    scene: Arc<Scene>,
    frame: Pixmap,
    scaled: Pixmap,
    wheel: layout::Wheel,
}
impl Session {
    fn offset(&self, pt: POINT) -> (f32, f32) {
        // Keep a stationary edge tap neutral even when the visual center was clamped.
        let origin = if self.holding {
            self.ctx.open_cursor_pos
        } else {
            self.center
        };
        (
            (pt.x - origin.x) as f32 / self.unit,
            (pt.y - origin.y) as f32 / self.unit,
        )
    }
    fn hit(&self, pt: POINT) -> Option<usize> {
        let (dx, dy) = self.offset(pt);
        let sectors = layout::page_sectors(self.nav.page());
        layout::hit(dx, dy, self.holding, sectors).filter(|&i| i < self.nav.page().items.len())
    }
    fn track(&mut self, pt: POINT) {
        let hover = self.hit(pt);
        let (dx, dy) = self.offset(pt);
        if self.holding {
            self.flick_target = layout::flick_release_candidate(
                self.flick_target,
                hover,
                dx,
                dy,
                layout::page_sectors(self.nav.page()),
            );
        }
        let target = (dx.hypot(dy) > 26.).then(|| dy.atan2(dx));
        if self.hover != hover || self.target != target {
            self.hover = hover;
            self.target = target;
            self.animating = true;
            self.frame_dirty = true;
        }
    }
    fn present(&mut self, overlay: &Overlay) -> Result<()> {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.05);
        self.last = now;
        let t = if self.motion {
            ((now - self.start).as_secs_f32() / 0.140).min(1.)
        } else {
            1.
        };
        self.animating = self.motion && t < 1.;
        for (i, level) in self.levels.iter_mut().enumerate() {
            let target = if self.hover == Some(i) { 1. } else { 0. };
            let prev = *level;
            if self.motion {
                *level += (target - *level) * (1. - (-24. * dt).exp());
                if (*level - target).abs() < 0.005 {
                    *level = target;
                } else {
                    self.animating = true;
                }
            } else {
                *level = target;
            }
            if (*level - prev).abs() > 1e-4 {
                self.frame_dirty = true;
            }
        }
        let next_dir = if self.motion {
            match (self.direction, self.target) {
                (Some(a), Some(b)) if angle_delta(a, b).abs() > 0.002 => {
                    self.animating = true;
                    Some(a + angle_delta(a, b) * (1. - (-30. * dt).exp()))
                }
                _ => self.target,
            }
        } else {
            self.target
        };
        if next_dir != self.direction {
            self.direction = next_dir;
            self.frame_dirty = true;
        }
        let mut uploaded_now = false;
        if self.frame_dirty {
            self.scene
                .paint(&mut self.frame, &self.levels, self.hover, self.direction);
            self.frame_dirty = false;
            self.full_uploaded = false;
        }
        let side = self.frame.width() as i32;
        let x = self.center.x - side / 2;
        let y = self.center.y - side / 2;
        if t >= 1. {
            if !self.full_uploaded {
                overlay.upload(&self.frame)?;
                self.full_uploaded = true;
                uploaded_now = true;
            }
            let _ = uploaded_now;
            return overlay.present(x, y, 255);
        }
        self.full_uploaded = false;
        let scale = bloom_scale(t);
        let pad = (1. - scale) * side as f32 / 2.;
        self.scaled.data_mut().fill(0);
        self.scaled.draw_pixmap(
            0,
            0,
            self.frame.as_ref(),
            &PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..Default::default()
            },
            Transform::from_scale(scale, scale).post_translate(pad, pad),
            None,
        );
        let alpha = (110. + 145. * critically_damped(t)) as u8;
        overlay.show(&self.scaled, x, y, alpha)
    }
}
pub type Choice = Option<(InvocationContext, Action)>;
pub struct Radial {
    hwnd: HWND,
    pub window: Overlay,
    renderer: Option<PageCache>,
    session: Option<Session>,
    hook: Option<HHOOK>,
    temporary_raw: bool,
    chord: Option<Chord>,
    registered: bool,
    clipboard_snapshot: Vec<Arc<String>>,
    clipboard_enabled: bool,
}
impl Radial {
    pub fn new(hwnd: HWND) -> Result<Self> {
        Ok(Self {
            hwnd,
            window: Overlay::with_hwnd(HWND::default()),
            renderer: None,
            session: None,
            hook: None,
            temporary_raw: false,
            chord: None,
            registered: false,
            clipboard_snapshot: Vec::new(),
            clipboard_enabled: false,
        })
    }
    pub fn set_clipboard_context(&mut self, items: Vec<Arc<String>>, enabled: bool) {
        self.clipboard_snapshot = items;
        self.clipboard_enabled = enabled;
    }
    pub fn visible(&self) -> bool {
        self.session.is_some()
    }
    pub fn raise_topmost(&self) -> Result<()> {
        if self.visible() {
            self.window.raise_topmost()?;
        }
        Ok(())
    }
    pub fn register(&mut self, text: &str) -> Result<()> {
        let chord = parse(text)?;
        self.chord = Some(chord);
        if self.renderer.is_none() {
            self.renderer = Some(PageCache::new()?);
        }
        unsafe {
            RegisterHotKey(
                Some(self.hwnd),
                ID,
                HOT_KEY_MODIFIERS(chord.modifiers) | MOD_NOREPEAT,
                chord.key as u32,
            )?;
        }
        self.registered = true;
        Ok(())
    }
    pub fn disable(&mut self) -> Result<()> {
        let _ = self.close();
        if self.registered {
            self.registered = false;
            unsafe {
                let _ = UnregisterHotKey(Some(self.hwnd), ID);
            }
        }
        self.chord = None;
        self.renderer = None;
        self.window = Overlay::with_hwnd(HWND::default());
        Ok(())
    }
    pub fn close(&mut self) -> Result<()> {
        DEST.set(HWND::default());
        if let Some(session) = self.session.take() {
            self.window.hide();
            if matches!(
                session.nav.page().items.first(),
                Some(RadialItem::Clipboard { .. })
            ) {
                self.renderer = None;
            }
        }
        if !self.registered {
            self.renderer = None;
        }
        self.clipboard_snapshot.clear();
        self.clipboard_enabled = false;
        if let Some(h) = self.hook.take() {
            unsafe {
                let _ = UnhookWindowsHookEx(h);
            }
        }
        if self.temporary_raw {
            self.temporary_raw = false;
            let _ = pointer::raw_input(self.hwnd, false);
        }
        Ok(())
    }
    pub fn warm(&mut self, cfg: &Config) -> Result<()> {
        if let Some(renderer) = &mut self.renderer {
            let (rect, dpi) = context::screen(context::cursor_pos()?)?;
            renderer.warm(PageKey::first(
                &cfg.radial.pages,
                unit_for_screen(rect, dpi),
                crate::theme::BrandPalette::radial(cfg),
            ))?;
        }
        Ok(())
    }
    pub fn open(
        &mut self,
        ctx: InvocationContext,
        cfg: &Config,
        preview: bool,
        pointer_on: bool,
        target: Option<(Option<&str>, usize)>,
    ) -> Result<()> {
        // 打开途中出错时也让临时快照随局部变量释放。
        let clipboard_snapshot = std::mem::take(&mut self.clipboard_snapshot);
        let clipboard_enabled = std::mem::take(&mut self.clipboard_enabled);
        let pt = ctx.open_cursor_pos;
        let (rect, dpi) = context::screen(pt)?;
        let unit = unit_for_screen(rect, dpi);
        let center = POINT {
            x: layout::clamp(pt.x, rect.left, rect.right, unit),
            y: layout::clamp(pt.y, rect.top, rect.bottom, unit),
        };
        let (profile, index) =
            target.unwrap_or_else(|| (ctx.policy(cfg).and_then(|p| p.profile_id.as_deref()), 0));
        let pages = match profile {
            Some(id) => cfg
                .radial
                .profiles
                .get(id)
                .ok_or_else(|| anyhow::anyhow!("未知圆盘 {id}"))?,
            None => &cfg.radial.pages,
        };
        ensure!(index < pages.len(), "圆盘页码越界");
        let mut nav = Navigation::new(pages.clone());
        nav.index = index;
        if self.renderer.is_none() {
            self.renderer = Some(PageCache::new()?);
        }
        let pal = crate::theme::BrandPalette::radial(cfg);
        let scene = self
            .renderer
            .as_mut()
            .unwrap()
            .get(PageKey::new(&nav, unit, pal))?;
        if self.window.0.is_invalid() {
            self.window = Overlay::new(false)?;
        }
        let holding = !preview && cfg.radial.mode != Mode::TapAndClick;
        let interval = display_interval(pt);
        let start = Instant::now();
        self.session = Some(Session {
            ctx,
            center,
            unit,
            nav,
            hover: None,
            holding,
            _precision: TimerResolution::acquire()?,
            interval,
            start,
            last: start,
            next: start + interval,
            animating: true,
            motion: crate::theme::system_animations_enabled(),
            frame_dirty: true,
            full_uploaded: false,
            levels: [0.; 8],
            direction: None,
            target: None,
            flick_target: None,
            frame: scene.rest_frame.clone(),
            scaled: scene.base.clone(),
            scene,
            wheel: layout::Wheel::default(),
        });
        if let Err(e) = self.show(pointer_on) {
            self.close()?;
            return Err(e);
        }
        self.set_clipboard_context(clipboard_snapshot, clipboard_enabled);
        Ok(())
    }
    fn show(&mut self, pointer_on: bool) -> Result<()> {
        self.session.as_mut().unwrap().present(&self.window)?;
        unsafe {
            DEST.set(self.hwnd);
            self.hook = Some(SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(keyboard),
                Some(GetModuleHandleW(None)?.into()),
                0,
            )?);
        }
        if !pointer_on {
            pointer::raw_input(self.hwnd, true)?;
            self.temporary_raw = true;
        }
        Ok(())
    }
    pub fn motion(&mut self, pt: POINT) {
        if let Some(s) = &mut self.session {
            s.track(pt);
        }
    }
    pub fn wait_ms(&self) -> Option<u32> {
        let s = self.session.as_ref()?;
        if !s.holding && !s.animating && !self.renderer.as_ref()?.pending {
            return None;
        }
        Some(
            s.next
                .saturating_duration_since(Instant::now())
                .as_nanos()
                .div_ceil(1_000_000) as u32,
        )
    }
    pub fn frame(&mut self, cfg: &Config) -> Result<Choice> {
        let Some(s) = &mut self.session else {
            return Ok(None);
        };
        let pt = context::cursor_pos()?;
        let hover = s.hit(pt);
        let (dx, dy) = s.offset(pt);
        let release_hover = if s.holding {
            layout::flick_release_candidate(
                s.flick_target,
                hover,
                dx,
                dy,
                layout::page_sectors(s.nav.page()),
            )
        } else {
            hover
        };
        if s.holding
            && self
                .chord
                .is_some_and(|c| !pointer::down(c.key) || !c.modifier_keys().all(pointer::down))
        {
            match layout::release(cfg.radial.mode, release_hover) {
                Release::Select(i) => return self.select(i, cfg),
                Release::Cancel => {
                    self.close()?;
                    return Ok(None);
                }
                Release::Tap => s.holding = false,
            }
        }
        s.track(pt);
        if let Some(scene) = self.renderer.as_mut().unwrap().poll()? {
            s.scene = scene;
            s.animating = true;
            s.frame_dirty = true;
        }
        let now = Instant::now();
        s.next = if now > s.next + s.interval {
            now + s.interval
        } else {
            s.next + s.interval
        };
        if s.animating {
            s.present(&self.window)?;
        }
        Ok(None)
    }
    fn repaint(&mut self, cfg: &Config) -> Result<()> {
        let s = self.session.as_mut().unwrap();
        let key = PageKey::new(&s.nav, s.unit, crate::theme::BrandPalette::radial(cfg));
        s.scene = self.renderer.as_mut().unwrap().get(key)?;
        s.levels = [0.; 8];
        s.frame_dirty = true;
        s.track(context::cursor_pos()?);
        s.present(&self.window)
    }
    fn select(&mut self, i: usize, cfg: &Config) -> Result<Choice> {
        let s = self.session.as_mut().unwrap();
        let Some(item) = s.nav.page().items.get(i).cloned() else {
            self.close()?;
            return Ok(None);
        };
        let pages = match item {
            RadialItem::Action {
                action, disabled, ..
            } => {
                let choice = (!disabled).then(|| (s.ctx.clone(), action));
                self.close()?;
                return Ok(choice);
            }
            RadialItem::Window { hwnd, .. } => {
                let ctx = s.ctx.clone();
                self.close()?;
                return Ok(Some((ctx, Action::Switch { hwnd })));
            }
            RadialItem::Clipboard { index, .. } => {
                let ctx = s.ctx.clone();
                let entry = self.clipboard_snapshot.get(index).cloned();
                self.close()?;
                ensure!(cfg.recording_privacy.is_none(), "录屏保护期间不能粘贴历史");
                cfg.require_installed(crate::modules::ModuleId::ClipboardTools)?;
                let text = entry.ok_or_else(|| anyhow::anyhow!("剪贴板条目已失效"))?;
                return Ok(Some((
                    ctx,
                    Action::PasteSnippet {
                        text: Arc::unwrap_or_clone(text),
                    },
                )));
            }
            RadialItem::SubMenu { pages, .. } => pages,
            RadialItem::DynamicSubMenu { kind, .. } => {
                actions::dynamic(kind, cfg, &self.clipboard_snapshot, self.clipboard_enabled)?
            }
        };
        s.nav.enter(pages);
        s.holding = false;
        s.hover = None;
        s.wheel = layout::Wheel::default();
        self.repaint(cfg)?;
        Ok(None)
    }
    pub fn key(&mut self, vk: usize, cfg: &Config) -> Result<Choice> {
        let Some(s) = &mut self.session else {
            return Ok(None);
        };
        match vk {
            27 => self.close()?,
            8 => {
                s.nav.back();
                s.hover = None;
                s.holding = false;
                self.repaint(cfg)?;
            }
            49..=56 => return self.select(vk - 49, cfg),
            97..=104 => return self.select(vk - 97, cfg),
            _ => {}
        }
        Ok(None)
    }
    pub fn click(&mut self, pt: POINT, cfg: &Config) -> Result<Choice> {
        let Some(s) = &mut self.session else {
            return Ok(None);
        };
        s.holding = false;
        if let Some(i) = s.hit(pt) {
            return self.select(i, cfg);
        }
        let dist = ((pt.x - s.center.x) as f32).hypot((pt.y - s.center.y) as f32) / s.unit;
        if s.nav.nested() && dist <= layout::INNER {
            s.nav.back();
            s.hover = None;
            s.wheel = layout::Wheel::default();
            self.repaint(cfg)?;
            return Ok(None);
        }
        self.close()?;
        Ok(None)
    }
    pub fn back_or_close(&mut self, cfg: &Config) -> Result<()> {
        let Some(s) = &mut self.session else {
            return Ok(());
        };
        if s.nav.nested() {
            s.nav.back();
            s.holding = false;
            s.hover = None;
            s.wheel = layout::Wheel::default();
            self.repaint(cfg)?;
        } else {
            self.close()?;
        }
        Ok(())
    }
    pub fn wheel(&mut self, delta: i16, time: u32, raw: bool, cfg: &Config) -> Result<()> {
        let Some(s) = &mut self.session else {
            return Ok(());
        };
        let steps = s.wheel.push(delta, time, raw);
        if steps != 0 {
            let history = matches!(
                s.nav.page().items.first(),
                Some(RadialItem::Clipboard { .. })
            );
            s.nav.wheel(steps);
            if history {
                let index = s.nav.index;
                crate::clipboard::fill_page(
                    &mut s.nav.pages[index],
                    index,
                    &self.clipboard_snapshot,
                );
            }
            s.holding = false;
            s.hover = None;
            self.repaint(cfg)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_unit_matches_between_warm_and_open_across_small_and_hidpi_monitors() {
        let small = RECT {
            left: 0,
            top: 0,
            right: 640,
            bottom: 480,
        };
        assert!((unit_for_screen(small, 144) - (480.0 / 364.0)).abs() < 1e-4);

        let fhd = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert!((unit_for_screen(fhd, 144) - 1.5).abs() < 1e-4);
    }

    #[test]
    fn display_interval_stays_within_smooth_desktop_refresh_bounds() {
        let interval = display_interval(POINT::default());
        assert!(interval >= Duration::from_nanos(1_000_000_000 / 144));
        assert!(interval <= Duration::from_nanos(1_000_000_000 / 60));
    }

    #[test]
    fn radial_keyboard_hook_intercepts_all_eight_sectors_and_numpad() {
        for vk in [8, 27, 49, 54, 55, 56, 97, 102, 103, 104] {
            assert!(is_radial_key(vk), "vk {vk} should be intercepted");
        }
        for vk in [48, 57, 96, 105, 65] {
            assert!(!is_radial_key(vk), "vk {vk} should not be intercepted");
        }
    }

    #[test]
    fn radial_scene_rest_fast_path_and_hover_render_valid_pixels() -> Result<()> {
        let cfg = Config::default();
        let renderer = render::Renderer::new()?;
        let pal = crate::theme::BrandPalette::radial(&cfg);
        let nav = Navigation::new(cfg.radial.pages);
        let scene = renderer.build(&PageKey::new(&nav, 1.5, pal))?;

        let mut rest = scene.base.clone();
        scene.paint(&mut rest, &[0.; 6], None, None);
        assert_eq!(rest.data(), scene.rest_frame.data());

        let mut hovered = scene.base.clone();
        scene.paint(
            &mut hovered,
            &[1., 0., 0., 0., 0., 0.],
            Some(0),
            Some(-1.57),
        );
        assert_ne!(hovered.data(), scene.rest_frame.data());
        Ok(())
    }
}
