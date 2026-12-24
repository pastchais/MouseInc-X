pub mod cursor_capture;
pub(crate) mod detector;
pub(crate) mod overlay;
use crate::{
    config::{Config, Style},
    modules::{ModuleId, context, pause::fullscreen_blocks_input},
    radial::overlay::Overlay,
};
use anyhow::{Result, ensure};
use detector::{Detector, MotionSample};
use tiny_skia::Pixmap;
use windows::Win32::{
    Foundation::*,
    UI::{
        Input::{KeyboardAndMouse::*, *},
        WindowsAndMessaging::*,
    },
};
pub const TIMER: usize = 11;
const SPOTLIGHT_INTERVAL_MS: u64 = 16;

pub fn raw_input(hwnd: HWND, on: bool) -> Result<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 2,
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
        hwndTarget: if on { hwnd } else { HWND::default() },
    };
    unsafe {
        RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32)?;
    }
    Ok(())
}
pub fn buttons(l: LPARAM) -> Option<(u16, i16)> {
    let mut raw = RAWINPUT::default();
    let mut len = size_of::<RAWINPUT>() as u32;
    unsafe {
        let count = GetRawInputData(
            HRAWINPUT(l.0 as _),
            RID_INPUT,
            Some((&raw mut raw).cast()),
            &mut len,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        if count == u32::MAX || raw.header.dwType != RIM_TYPEMOUSE.0 {
            return None;
        }
        let b = raw.data.mouse.Anonymous.Anonymous;
        Some((b.usButtonFlags, b.usButtonData as i16))
    }
}
pub fn down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

#[derive(Debug, PartialEq, Eq)]
enum Packet {
    Interrupt,
    Sample,
    Skip,
}

fn classify_packet(flags: u16, now: u64, last: Option<u64>) -> Packet {
    if flags & 0x0fff != 0 {
        return Packet::Interrupt;
    }
    if last.is_some_and(|time| now.saturating_sub(time) < detector::SAMPLE_INTERVAL_MS) {
        return Packet::Skip;
    }
    Packet::Sample
}

pub struct Pointer {
    hwnd: HWND,
    window: Option<Overlay>,
    detector: Detector,
    cache: cursor_capture::Cache,
    spotlight_buf: Option<Pixmap>,
    timer: bool,
    previewing: bool,
    last_sample: Option<u64>,
    last_frame: Option<u64>,
    foreground: HWND,
    name: String,
}
impl Pointer {
    pub fn new(hwnd: HWND) -> Result<Self> {
        Ok(Self {
            hwnd,
            window: None,
            detector: Detector::default(),
            cache: Default::default(),
            spotlight_buf: None,
            timer: false,
            previewing: false,
            last_sample: None,
            last_frame: None,
            foreground: HWND::default(),
            name: String::new(),
        })
    }
    pub fn enable(&mut self, on: bool) -> Result<()> {
        if !on {
            self.interrupt();
            self.cache = Default::default();
            self.window = None;
        }
        raw_input(self.hwnd, on)
    }
    pub fn interrupt(&mut self) {
        self.last_sample = None;
        self.stop_effect();
    }
    fn stop_effect(&mut self) {
        self.previewing = false;
        self.detector.interrupt();
        self.last_frame = None;
        self.spotlight_buf = None;
        if self.timer {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER);
            }
            self.timer = false;
        }
        if let Some(window) = &self.window {
            window.hide();
        }
    }
    fn allowed(&mut self, cfg: &Config) -> bool {
        if crate::drag_tools::is_dragging() || [1, 2, 4, 5, 6].into_iter().any(down) {
            return false;
        }
        let fg = unsafe { GetForegroundWindow() };
        if fg != self.foreground {
            self.foreground = fg;
            self.name = context::process_name(fg);
        }
        let policy = cfg.module_policy(ModuleId::PointerLocator, &self.name);
        if policy.excluded {
            return false;
        }
        if !self.previewing && !policy.effective {
            return false;
        }
        !fullscreen_blocks_input(fg)
    }
    pub fn input(&mut self, flags: u16, now: u64, cfg: &Config) -> Result<()> {
        // Inspect every packet before coalescing motion, including horizontal wheels.
        match classify_packet(flags, now, self.last_sample) {
            Packet::Interrupt => {
                self.interrupt();
                return Ok(());
            }
            Packet::Skip => return Ok(()),
            Packet::Sample => self.last_sample = Some(now),
        }
        let Ok(cursor) = cursor_capture::current() else {
            self.stop_effect();
            return Ok(());
        };
        if cursor.flags != CURSOR_SHOWING || !self.allowed(cfg) {
            self.stop_effect();
            return Ok(());
        }
        let pt = cursor.ptScreenPos;
        let Ok((rect, _)) = context::screen(pt) else {
            self.stop_effect();
            return Ok(());
        };
        let sample = MotionSample {
            timestamp_ms: now,
            x: pt.x,
            y: pt.y,
            monitor_width: rect.right - rect.left,
        };
        if self.detector.sample(sample, &cfg.pointer) && !self.timer {
            self.start(now, cfg)?;
        }
        Ok(())
    }
    pub fn preview(&mut self, now: u64, cfg: &Config) -> Result<()> {
        self.previewing = true;
        self.detector.trigger(now, &cfg.pointer);
        if let Err(error) = self.start(now, cfg) {
            self.interrupt();
            return Err(error);
        }
        Ok(())
    }
    fn start(&mut self, now: u64, cfg: &Config) -> Result<()> {
        let period = if cfg.pointer.style == Style::Spotlight {
            SPOTLIGHT_INTERVAL_MS as u32
        } else {
            10
        };
        ensure!(
            unsafe { SetTimer(Some(self.hwnd), TIMER, period, None) } != 0,
            "指针定时器"
        );
        self.timer = true;
        self.last_frame = None;
        self.frame(now, cfg)
    }
    pub fn frame(&mut self, now: u64, cfg: &Config) -> Result<()> {
        if cfg.pointer.style == Style::Spotlight
            && self
                .last_frame
                .is_some_and(|last| now.saturating_sub(last) < SPOTLIGHT_INTERVAL_MS)
        {
            return Ok(());
        }
        let motion = crate::theme::system_animations_enabled();
        let Some(effect) = self.detector.effect(now, &cfg.pointer, motion) else {
            self.interrupt();
            return Ok(());
        };
        let Ok(cursor) = cursor_capture::current() else {
            self.interrupt();
            return Ok(());
        };
        if cursor.flags != CURSOR_SHOWING || !self.allowed(cfg) {
            self.interrupt();
            return Ok(());
        }
        let Ok((monitor, dpi)) = context::screen(cursor.ptScreenPos) else {
            self.interrupt();
            return Ok(());
        };
        let Ok(image) = self.cache.get(cursor.hCursor, dpi) else {
            self.interrupt();
            return Ok(());
        };
        self.last_frame = Some(now);
        let pal = crate::theme::BrandPalette::resolve(&cfg.theme);
        if self.window.is_none() {
            self.window = Some(Overlay::new(true)?);
        }
        overlay::draw_buffered(
            self.window.as_ref().unwrap(),
            image,
            cursor.ptScreenPos,
            effect.scale,
            dpi,
            cfg.pointer.style,
            pal.pointer_halo(&cfg.pointer),
            effect,
            monitor,
            &mut self.spotlight_buf,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Packet, classify_packet, detector::SAMPLE_INTERVAL_MS};

    #[test]
    fn high_rate_motion_limits_probes_without_skipping_buttons_or_wheels() {
        for rate in [1000_u64, 4000, 8000] {
            let mut last = None;
            let mut probes = 0;
            for sample in 0..rate {
                let now = sample * 1000 / rate;
                if classify_packet(0, now, last) == Packet::Sample {
                    probes += 1;
                    last = Some(now);
                }
                for button in 0..12 {
                    assert_eq!(classify_packet(1 << button, now, last), Packet::Interrupt);
                }
            }
            assert_eq!(probes, 1000 / SAMPLE_INTERVAL_MS);
            assert_eq!(classify_packet(0, 999, None), Packet::Sample);
        }
    }
}
