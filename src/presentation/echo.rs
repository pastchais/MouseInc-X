mod input;
mod paint;
#[cfg(feature = "settings-ui")]
pub(crate) mod trial;

use crate::{
    config::Config,
    gesture::overlay::FontFile,
    modules::{ModuleId, context},
    presentation::shortcuts::{Chord, Filter, Label},
    radial::overlay::Overlay,
    theme::BrandPalette,
};
use anyhow::{Context, Result, ensure};
use paint::{Canvas, Frame, REBOUND, RIPPLE, fraction};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, POINT},
        System::{
            StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_IO},
            Threading::GetCurrentThreadId,
        },
        UI::WindowsAndMessaging::*,
    },
    core::BOOL,
};

pub use super::shortcuts::KeyboardScope;

pub const UPDATE: u32 = WM_APP + 25;
pub const TIMER: usize = 19;
const FADE: Duration = Duration::from_millis(140);
const TICK: Duration = Duration::from_millis(16);
const SAFETY_CHECK: Duration = Duration::from_millis(80);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EchoPosition {
    #[default]
    TopCenter,
    BottomCenter,
    BottomLeft,
    BottomRight,
    Free {
        x: u16,
        y: u16,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EchoStyle {
    #[default]
    Raised,
    Compact,
    Contrast,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EchoFont {
    #[default]
    System,
    SegoeUi,
    Consolas,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EchoConfig {
    pub keyboard: bool,
    pub mouse: bool,
    pub actions: bool,
    pub scope: KeyboardScope,
    pub position: EchoPosition,
    pub style: EchoStyle,
    pub font: EchoFont,
    pub accent: String,
    pub hold_ms: u16,
    pub size: u16,
    pub opacity: u8,
    pub reduce_motion: bool,
}

impl Default for EchoConfig {
    fn default() -> Self {
        Self {
            keyboard: true,
            mouse: false,
            actions: true,
            scope: KeyboardScope::Custom,
            position: EchoPosition::TopCenter,
            style: EchoStyle::Raised,
            font: EchoFont::System,
            accent: String::new(),
            hold_ms: 650,
            size: 100,
            opacity: 100,
            reduce_motion: false,
        }
    }
}

impl EchoConfig {
    fn hold(&self) -> Duration {
        Duration::from_millis(u64::from(self.hold_ms))
    }

    pub(crate) fn accent_rgb(&self) -> Result<Option<u32>> {
        let value = self.accent.trim();
        if value.is_empty() {
            return Ok(None);
        }
        let digits = value.strip_prefix('#').unwrap_or(value);
        ensure!(
            digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()),
            "键帽强调色请使用六位色值，如 #2684FF"
        );
        Ok(Some(u32::from_str_radix(digits, 16)?))
    }

    pub fn validate(&self) -> Result<()> {
        self.accent_rgb()?;
        if let EchoPosition::Free { x, y } = self.position {
            ensure!(x <= 1000 && y <= 1000, "键帽位置超出屏幕工作区");
        }
        ensure!(
            (150..=3000).contains(&self.hold_ms),
            "键帽停留时间应在 150 至 3000 毫秒之间"
        );
        ensure!(
            (70..=160).contains(&self.size),
            "键鼠回显大小应在 70% 至 160% 之间"
        );
        ensure!(
            (20..=100).contains(&self.opacity),
            "键鼠回显不透明度应在 20% 至 100% 之间"
        );
        Ok(())
    }
}

pub fn observe_mouse(msg: u32, info: &MSLLHOOKSTRUCT) {
    input::observe_mouse(msg, info);
}

pub fn right_click(point: POINT, time: u32) {
    input::right_click(point, time);
}

pub(crate) fn dismiss_mouse() {
    input::dismiss_mouse();
}

#[derive(Clone, PartialEq, Eq)]
enum KeysRenderKey {
    #[cfg(feature = "settings-ui")]
    Sample {
        point: (i32, i32),
        style: EchoStyle,
        font: EchoFont,
        position: EchoPosition,
        size: u16,
        accent: u32,
        dark: bool,
    },
    Action {
        point: (i32, i32),
        title: String,
        success: bool,
        style: EchoStyle,
        position: EchoPosition,
        size: u16,
        accent: u32,
        dark: bool,
    },
    Chord {
        point: (i32, i32),
        label: Label,
        modifiers: u8,
        pressed: u8,
        count: u8,
        key_released: bool,
        mod_released: [bool; 4],
        style: EchoStyle,
        font: EchoFont,
        position: EchoPosition,
        size: u16,
        accent: u32,
        dark: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MouseRenderKey {
    text: &'static str,
    point: (i32, i32),
    modifiers: u8,
    count: u8,
    pressed: bool,
    style: EchoStyle,
    size: u16,
    accent: u32,
    dark: bool,
}

struct CachedSlot<K> {
    key: Option<K>,
    origin: POINT,
    alpha: u8,
    visible: bool,
}

impl<K> Default for CachedSlot<K> {
    fn default() -> Self {
        Self {
            key: None,
            origin: POINT::default(),
            alpha: 0,
            visible: false,
        }
    }
}

impl<K> CachedSlot<K> {
    fn hide(&mut self, overlay: &Option<Overlay>) {
        if self.visible
            && let Some(win) = overlay
        {
            win.hide();
        }
        self.visible = false;
        self.key = None;
    }
}

#[derive(Default)]
pub struct Echo {
    owner: HWND,
    pub(super) enabled: bool,
    allowed: bool,
    foreground: HWND,
    input: input::Input,
    keys: Option<Overlay>,
    mouse: Option<Overlay>,
    keys_cache: CachedSlot<KeysRenderKey>,
    mouse_cache: CachedSlot<MouseRenderKey>,
    font: Fonts,
    keyboard_origin: Option<POINT>,
    notice: Option<Notice>,
    motion: bool,
    timer: bool,
}

struct Notice {
    point: POINT,
    ends: Instant,
    kind: NoticeKind,
}

enum NoticeKind {
    #[cfg(feature = "settings-ui")]
    Sample,
    Action {
        title: String,
        success: bool,
    },
}

impl Echo {
    pub fn sync(&mut self, owner: HWND, cfg: &Config, enabled: bool) -> Result<()> {
        self.reset(owner);
        self.owner = owner;
        self.enabled = false;
        self.foreground = HWND::default();
        self.allowed = false;
        if !enabled {
            return self.input.stop();
        }
        self.motion = animations_enabled(&cfg.live_echo);
        self.input.start(owner)?;
        self.enabled = true;
        if let Err(err) = self.refresh(cfg, foreground(), true) {
            self.enabled = false;
            self.input.stop()?;
            return Err(err);
        }
        Ok(())
    }

    fn refresh(&mut self, cfg: &Config, window: HWND, force: bool) -> Result<()> {
        if !self.enabled || (!force && window == self.foreground) {
            return Ok(());
        }
        self.hide_view(self.owner);
        self.foreground = window;
        self.allowed = false;
        let allowed = !window.is_invalid() && {
            let name = context::process_name(window);
            !name.is_empty() && cfg.enabled_for(ModuleId::LiveEcho, &name)
        };
        let filter = cfg.live_echo.keyboard.then(|| Filter::for_config(cfg));
        self.input.refresh(
            window,
            allowed,
            filter,
            cfg.live_echo.mouse && cfg.recording_privacy.is_none(),
        )?;
        self.allowed = allowed;
        Ok(())
    }

    pub fn update(&mut self, owner: HWND, cfg: &Config) -> Result<()> {
        let state = self.input.snapshot();
        let window = foreground();
        if self.enabled && (window != self.foreground || state.invalidated) {
            return self.refresh(cfg, window, state.invalidated);
        }
        if !self.enabled {
            if window.is_invalid() || window != self.foreground {
                self.hide_view(owner);
                return Ok(());
            }
        } else if !self.allowed && self.notice.is_none() {
            return Ok(());
        }
        if state.keys.is_some() || state.mouse.is_some_and(|mouse| mouse.count > 0) {
            self.notice = None;
        }
        let result = self.draw(owner, cfg, state);
        if result.is_err() {
            self.reset(owner);
        }
        result
    }

    pub fn tick(&mut self, owner: HWND, cfg: &Config) -> Result<()> {
        if !self.timer {
            return Ok(());
        }
        self.update(owner, cfg)
    }

    pub fn claim_hotkey(&mut self, params: LPARAM, cfg: &Config) -> Result<()> {
        // WM_HOTKEY carries the modifiers in LOWORD and the virtual key in HIWORD.
        if input::claim_hotkey((params.0 >> 16) as u16, u32::from(params.0 as u16)) {
            self.update(self.owner, cfg)?;
        }
        Ok(())
    }

    pub fn show(
        &mut self,
        owner: HWND,
        point: POINT,
        cfg: &Config,
        title: &str,
        success: bool,
    ) -> Result<()> {
        if !self.enabled
            || !cfg.live_echo.actions
            || cfg.recording_privacy.is_some()
            || title.is_empty()
        {
            return Ok(());
        }
        let window = foreground();
        self.refresh(cfg, window, false)?;
        if !self.allowed || window.is_invalid() {
            return Ok(());
        }
        self.input.dismiss();
        self.notice = Some(Notice {
            point,
            ends: Instant::now() + cfg.live_echo.hold(),
            kind: NoticeKind::Action {
                title: title.chars().take(80).collect(),
                success,
            },
        });
        self.update(owner, cfg)
    }

    #[cfg(feature = "settings-ui")]
    pub fn preview(&mut self, owner: HWND, cfg: &Config) -> Result<()> {
        cfg.require_installed(ModuleId::LiveEcho)?;
        ensure!(
            cfg.recording_privacy.is_none(),
            "录屏保护期间不显示示例键帽"
        );
        cfg.live_echo.validate()?;
        self.owner = owner;
        let window = foreground();
        ensure!(!window.is_invalid(), "当前桌面无法预览键鼠回显");
        self.refresh(cfg, window, false)?;
        self.foreground = window;
        self.motion = animations_enabled(&cfg.live_echo);
        self.input.dismiss();
        self.notice = Some(Notice {
            point: context::cursor_pos()?,
            ends: Instant::now() + cfg.live_echo.hold(),
            kind: NoticeKind::Sample,
        });
        self.update(owner, cfg)
    }

    fn draw(&mut self, owner: HWND, cfg: &Config, input: input::Snapshot) -> Result<()> {
        let now = Instant::now();
        let motion = self.motion && !cfg.live_echo.reduce_motion;
        let options = &cfg.live_echo;
        let palette = BrandPalette::radial(cfg);
        let accent_key = options.accent_rgb()?.unwrap_or(palette.accent);
        let mut wait = Wait::default();
        let mut keys_active = false;
        if let Some(notice) = &self.notice {
            if let Some(alpha) = wait.opacity(now, Some(notice.ends), motion, options.opacity) {
                keys_active = true;
                let key = match &notice.kind {
                    #[cfg(feature = "settings-ui")]
                    NoticeKind::Sample => KeysRenderKey::Sample {
                        point: (notice.point.x, notice.point.y),
                        style: options.style,
                        font: options.font,
                        position: options.position,
                        size: options.size,
                        accent: accent_key,
                        dark: palette.dark,
                    },
                    NoticeKind::Action { title, success } => KeysRenderKey::Action {
                        point: (notice.point.x, notice.point.y),
                        title: title.clone(),
                        success: *success,
                        style: options.style,
                        position: options.position,
                        size: options.size,
                        accent: accent_key,
                        dark: palette.dark,
                    },
                };
                if self.keys_cache.key.as_ref() == Some(&key) {
                    present_cached(&self.keys, &mut self.keys_cache, alpha)?;
                } else {
                    let canvas = Canvas::new(notice.point, options, palette)?;
                    let frame = match &notice.kind {
                        #[cfg(feature = "settings-ui")]
                        NoticeKind::Sample => canvas.keys(
                            self.font.get(options.font)?,
                            Chord::sample(),
                            options.position,
                            motion,
                            now,
                        )?,
                        NoticeKind::Action { title, success } => canvas.notice(
                            self.font.get(EchoFont::System)?,
                            title,
                            *success,
                            options.position,
                        )?,
                    };
                    upload_and_present(
                        &mut self.keys,
                        &mut self.keys_cache,
                        Some(key),
                        frame,
                        alpha,
                    )?;
                }
            } else {
                self.notice = None;
            }
        } else if let Some(chord) = input.keys
            && let Some(alpha) = wait.keys(now, chord, motion, options)
        {
            keys_active = true;
            let point = match self.keyboard_origin {
                Some(point) => point,
                None => {
                    let point = context::cursor_pos()?;
                    self.keyboard_origin = Some(point);
                    point
                }
            };
            let rebounding = motion
                && chord
                    .modifier_up
                    .into_iter()
                    .chain([chord.key_up])
                    .flatten()
                    .any(|at| now.saturating_duration_since(at) < REBOUND);
            let key = KeysRenderKey::Chord {
                point: (point.x, point.y),
                label: chord.label,
                modifiers: chord.modifiers,
                pressed: chord.pressed,
                count: chord.count,
                key_released: chord.key_up.is_some(),
                mod_released: chord.modifier_up.map(|o| o.is_some()),
                style: options.style,
                font: options.font,
                position: options.position,
                size: options.size,
                accent: accent_key,
                dark: palette.dark,
            };
            // 静态停留与淡出阶段直接复用已上传 DIB，仅更新不透明度，零字形重绘。
            if !rebounding && self.keys_cache.key.as_ref() == Some(&key) {
                present_cached(&self.keys, &mut self.keys_cache, alpha)?;
            } else {
                let canvas = Canvas::new(point, options, palette)?;
                let frame = canvas.keys(
                    self.font.get(options.font)?,
                    chord,
                    options.position,
                    motion,
                    now,
                )?;
                upload_and_present(
                    &mut self.keys,
                    &mut self.keys_cache,
                    (!rebounding).then_some(key),
                    frame,
                    alpha,
                )?;
            }
        }
        if !keys_active {
            self.keyboard_origin = None;
            self.keys_cache.hide(&self.keys);
        }

        let mut mouse_active = false;
        if let Some(cursor) = input.mouse.filter(|cursor| cursor.count > 0)
            && let Some(alpha) = wait.opacity(
                now,
                cursor.released.map(|at| at + Duration::from_millis(320)),
                motion,
                options.opacity,
            )
        {
            mouse_active = true;
            let rippling =
                motion && cursor.ripple() && now.saturating_duration_since(cursor.first) < RIPPLE;
            if rippling {
                wait.frame();
            }
            let key = MouseRenderKey {
                text: cursor.text(),
                point: (cursor.point.x, cursor.point.y),
                modifiers: cursor.modifiers,
                count: cursor.count,
                pressed: cursor.pressed(),
                style: options.style,
                size: options.size,
                accent: accent_key,
                dark: palette.dark,
            };
            if !rippling && self.mouse_cache.key == Some(key) {
                present_cached(&self.mouse, &mut self.mouse_cache, alpha)?;
            } else {
                let canvas = Canvas::new(cursor.point, options, palette)?;
                let frame = canvas.mouse(self.font.get(EchoFont::System)?, cursor, motion, now)?;
                upload_and_present(
                    &mut self.mouse,
                    &mut self.mouse_cache,
                    (!rippling).then_some(key),
                    frame,
                    alpha,
                )?;
            }
        }
        if !mouse_active {
            self.mouse_cache.hide(&self.mouse);
        }

        if let Some(delay) = wait.0 {
            let ms = delay.as_nanos().div_ceil(1_000_000).max(1) as u32;
            ensure!(
                unsafe { SetTimer(Some(owner), TIMER, ms, None) } != 0,
                "启动键鼠回显定时器失败"
            );
            self.timer = true;
        } else {
            self.hide_view(owner);
        }
        Ok(())
    }

    /// 隐藏视图但保留 Overlay 窗口与 DIB，下次按键零开销复用。
    fn hide_view(&mut self, owner: HWND) {
        if std::mem::take(&mut self.timer) {
            unsafe {
                let _ = KillTimer(Some(owner), TIMER);
            }
        }
        self.keys_cache.hide(&self.keys);
        self.mouse_cache.hide(&self.mouse);
        self.notice = None;
        self.keyboard_origin = None;
    }

    fn clear_view(&mut self, owner: HWND) {
        self.hide_view(owner);
        self.keys = None;
        self.mouse = None;
    }

    pub fn reset(&mut self, owner: HWND) {
        self.input.clear();
        self.clear_view(owner);
        self.font = Fonts::default();
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        self.clear_view(self.owner);
    }
}

fn foreground() -> HWND {
    // Secure desktops may still leave a stale foreground HWND on this thread's desktop.
    let mut active = BOOL::default();
    let result = unsafe {
        GetThreadDesktop(GetCurrentThreadId()).and_then(|desktop| {
            GetUserObjectInformationW(
                HANDLE(desktop.0),
                UOI_IO,
                Some((&raw mut active).cast()),
                size_of::<BOOL>() as u32,
                None,
            )
        })
    };
    if result.is_ok() && active.as_bool() {
        unsafe { GetForegroundWindow() }
    } else {
        HWND::default()
    }
}

fn animations_enabled(options: &EchoConfig) -> bool {
    !options.reduce_motion && crate::theme::system_animations_enabled()
}

#[derive(Default)]
struct Fonts {
    system: Option<FontFile>,
    keyboard: Option<(EchoFont, FontFile)>,
}

impl Fonts {
    fn get(&mut self, choice: EchoFont) -> Result<&FontFile> {
        let filename = match choice {
            EchoFont::System => {
                if self.system.is_none() {
                    self.system = Some(FontFile::load_system()?);
                }
                return Ok(self.system.as_ref().unwrap());
            }
            EchoFont::SegoeUi => "segoeui.ttf",
            EchoFont::Consolas => "consola.ttf",
        };
        if !self
            .keyboard
            .as_ref()
            .is_some_and(|(font, _)| *font == choice)
        {
            let dir = std::path::PathBuf::from(std::env::var_os("WINDIR").context("WINDIR")?);
            let font = FontFile::open(dir.join("Fonts").join(filename))
                .with_context(|| format!("无法加载键帽字体 {filename}，请选择系统字体"))?;
            font.face()?;
            self.keyboard = Some((choice, font));
        }
        Ok(&self.keyboard.as_ref().unwrap().1)
    }
}

fn upload_and_present<K>(
    overlay: &mut Option<Overlay>,
    cache: &mut CachedSlot<K>,
    key: Option<K>,
    frame: Frame,
    alpha: u8,
) -> Result<()> {
    if overlay.is_none() {
        *overlay = Some(Overlay::new(true)?);
    }
    let win = overlay.as_ref().unwrap();
    win.upload(&frame.pixels)?;
    win.present(frame.origin.x, frame.origin.y, alpha)?;
    cache.key = key;
    cache.origin = frame.origin;
    cache.alpha = alpha;
    cache.visible = true;
    Ok(())
}

fn present_cached<K>(
    overlay: &Option<Overlay>,
    cache: &mut CachedSlot<K>,
    alpha: u8,
) -> Result<()> {
    if cache.visible && cache.alpha == alpha {
        return Ok(());
    }
    if let Some(win) = overlay {
        win.present(cache.origin.x, cache.origin.y, alpha)?;
        cache.alpha = alpha;
        cache.visible = true;
    }
    Ok(())
}

#[derive(Default)]
struct Wait(Option<Duration>);

impl Wait {
    fn until(&mut self, wait: Duration) {
        self.0 = Some(self.0.map_or(wait, |old| old.min(wait)));
    }

    fn frame(&mut self) {
        self.until(TICK);
    }

    fn keys(
        &mut self,
        now: Instant,
        chord: Chord,
        motion: bool,
        options: &EchoConfig,
    ) -> Option<u8> {
        let alpha = self.opacity(
            now,
            chord.finished.map(|at| at + options.hold()),
            motion,
            options.opacity,
        )?;
        if motion
            && chord
                .modifier_up
                .into_iter()
                .chain([chord.key_up])
                .flatten()
                .any(|at| now.saturating_duration_since(at) < REBOUND)
        {
            self.frame();
        }
        Some(alpha)
    }

    fn opacity(
        &mut self,
        now: Instant,
        end: Option<Instant>,
        motion: bool,
        percent: u8,
    ) -> Option<u8> {
        let alpha = (u16::from(percent) * 255 / 100) as u8;
        match end {
            None => {
                self.until(SAFETY_CHECK);
                Some(alpha)
            }
            Some(end) if now < end => {
                self.until(SAFETY_CHECK.min(end - now));
                Some(alpha)
            }
            Some(end) if motion && now < end + FADE => {
                self.until(TICK.min(end + FADE - now));
                Some((f32::from(alpha) * (1.0 - fraction(now - end, FADE))).round() as u8)
            }
            Some(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_echo_releases_its_own_resources() -> Result<()> {
        let mut cfg = Config::default();
        cfg.live_echo.keyboard = false;
        cfg.live_echo.mouse = false;
        cfg.live_echo.actions = true;
        let mut echo = Echo::default();
        let owner = HWND::default();
        for running in [true, false, true, false] {
            echo.sync(owner, &cfg, running)?;
            assert_eq!(echo.enabled, running);
            assert_eq!(echo.input.listening(), running);
            if running {
                echo.keyboard_origin = Some(POINT::default());
            } else {
                assert!(echo.keyboard_origin.is_none());
                assert!(echo.keys.is_none() && echo.mouse.is_none() && echo.notice.is_none());
                assert!(!echo.timer);
            }
        }
        Ok(())
    }

    #[test]
    fn reduced_motion_stops_at_hold_and_regular_motion_fades() {
        let end = Instant::now() + EchoConfig::default().hold();
        assert_eq!(Wait::default().opacity(end, Some(end), false, 100), None);
        assert_eq!(
            Wait::default().opacity(end + FADE / 2, Some(end), true, 100),
            Some(128)
        );
        assert_eq!(
            Wait::default().opacity(end + FADE, Some(end), true, 100),
            None
        );
    }

    #[test]
    fn legacy_defaults_and_custom_limits_are_validated() -> Result<()> {
        let mut cfg: EchoConfig =
            serde_json::from_str(r#"{"position":"BottomLeft","scope":"Demo"}"#)?;
        assert_eq!(cfg.hold_ms, 650);
        assert_eq!(cfg.style, EchoStyle::Raised);
        assert_eq!(cfg.font, EchoFont::System);
        assert_eq!(cfg.accent_rgb()?, None);
        cfg.position = EchoPosition::Free { x: 1000, y: 0 };
        cfg.accent = "#56A1ff".into();
        cfg.hold_ms = 3000;
        cfg.validate()?;
        assert_eq!(cfg.accent_rgb()?, Some(0x56a1ff));
        let restored: EchoConfig = serde_json::from_value(serde_json::to_value(&cfg)?)?;
        assert_eq!(cfg, restored);
        cfg.position = EchoPosition::Free { x: 1001, y: 500 };
        assert!(cfg.validate().is_err());
        cfg.position = EchoPosition::TopCenter;
        cfg.hold_ms = 149;
        assert!(cfg.validate().is_err());
        cfg.hold_ms = 150;
        cfg.accent = "#FFé_00".into();
        assert!(cfg.validate().is_err());
        Ok(())
    }
}
