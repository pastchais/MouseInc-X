use super::{Placement, Session};
use crate::config::{PetConfig, PetPosition};
use anyhow::{Context, Result, bail};
use bongocat_overlay::{OverlayWindowBounds, ProductOverlaySession};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromPoint, MonitorFromWindow},
    UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos},
};

#[derive(PartialEq)]
pub(super) struct Screen {
    id: String,
    work: RECT,
    primary: bool,
}

impl PetPosition {
    pub(crate) fn percentages(self, options: &PetConfig) -> (u8, u8) {
        match self {
            Self::TopLeft => (0, 0),
            Self::TopRight => (100, 0),
            Self::BottomLeft => (0, 100),
            Self::BottomRight => (100, 100),
            Self::Center => (50, 50),
            Self::Free => (options.x_percent, options.y_percent),
        }
    }
}

impl Screen {
    pub(super) fn selected(monitor: &str) -> Result<Self> {
        if monitor.is_empty() {
            return Self::read(unsafe {
                MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTONEAREST)
            });
        }
        let mut available = screens()?;
        if available.is_empty() {
            bail!("没有可用的桌宠显示器");
        }
        let index = available
            .iter()
            .position(|screen| screen.id == monitor)
            .unwrap_or(0);
        Ok(available.swap_remove(index))
    }

    fn read(handle: HMONITOR) -> Result<Self> {
        let (id, info) = crate::modules::context::monitor_device(handle)?;
        Ok(Self {
            id,
            work: info.rcWork,
            primary: info.rcMonitor.left == 0 && info.rcMonitor.top == 0,
        })
    }

    fn remaining(&self, bounds: OverlayWindowBounds) -> (i32, i32) {
        (
            (self.work.right - self.work.left - bounds.width as i32).max(0),
            (self.work.bottom - self.work.top - bounds.height as i32).max(0),
        )
    }

    fn origin(&self, bounds: OverlayWindowBounds, options: &PetConfig) -> (i32, i32) {
        let (width, height) = self.remaining(bounds);
        let (horizontal, vertical) = options.position.percentages(options);
        (
            self.work.left + (width * i32::from(horizontal) + 50) / 100,
            self.work.top + (height * i32::from(vertical) + 50) / 100,
        )
    }

    fn percentages(&self, bounds: OverlayWindowBounds) -> (u8, u8) {
        let percent = |offset: i32, remaining: i32| {
            if remaining == 0 {
                return 50;
            }
            ((offset.clamp(0, remaining) * 100 + remaining / 2) / remaining) as u8
        };
        let (width, height) = self.remaining(bounds);
        (
            percent(bounds.x - self.work.left, width),
            percent(bounds.y - self.work.top, height),
        )
    }
}

fn screens() -> Result<Vec<Screen>> {
    let mut screens = crate::modules::context::monitor_handles()?
        .into_iter()
        .map(Screen::read)
        .collect::<Result<Vec<_>>>()?;
    screens.sort_by_key(|screen| !screen.primary);
    Ok(screens)
}

#[cfg(feature = "settings-ui")]
pub(crate) fn monitors() -> Result<Vec<(String, String)>> {
    Ok(screens()?
        .into_iter()
        .enumerate()
        .map(|(index, screen)| {
            let number = screen
                .id
                .strip_prefix(r"\\.\DISPLAY")
                .and_then(|raw| raw.parse().ok())
                .unwrap_or(index + 1);
            let role = if screen.primary { "（主屏）" } else { "" };
            (screen.id, format!("显示器 {number}{role}"))
        })
        .collect())
}

fn hwnd(overlay: &ProductOverlaySession) -> Result<HWND> {
    let handle = overlay
        .window_handle()
        .map_err(|error| anyhow::anyhow!("获取桌宠窗口失败，{error}"))?;
    let RawWindowHandle::Win32(window) = handle.as_raw() else {
        bail!("桌宠窗口类型无效");
    };
    Ok(HWND(window.hwnd.get() as *mut _))
}

pub(super) fn place(
    overlay: &ProductOverlaySession,
    options: &PetConfig,
) -> Result<OverlayWindowBounds> {
    let target = Screen::selected(&options.monitor)?;
    let handle = hwnd(overlay)?;
    for _ in 0..2 {
        let bounds = overlay.window_bounds()?;
        let (left, top) = target.origin(bounds, options);
        if (left, top) == (bounds.x, bounds.y) {
            return Ok(bounds);
        }
        unsafe {
            SetWindowPos(
                handle,
                None,
                left,
                top,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
            )?;
        }
    }
    overlay.window_bounds().context("无法读取桌宠位置")
}

pub(super) fn capture(
    overlay: &ProductOverlaySession,
    current: &Session,
    scale: u16,
) -> Result<Placement> {
    let screen =
        Screen::read(unsafe { MonitorFromWindow(hwnd(overlay)?, MONITOR_DEFAULTTONEAREST) })?;
    let (x_percent, y_percent) = screen.percentages(overlay.window_bounds()?);
    Ok(Placement {
        monitor: screen.id,
        position: PetPosition::Free,
        x_percent,
        y_percent,
        scale_percent: scale,
        revision: current.revision,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_position_round_trips_on_negative_displays_and_clamps_oversized_pets() {
        let screen = Screen {
            id: "second".into(),
            primary: false,
            work: RECT {
                left: -1600,
                top: -500,
                right: 0,
                bottom: 500,
            },
        };
        let options = PetConfig {
            position: PetPosition::Free,
            x_percent: 75,
            y_percent: 10,
            ..Default::default()
        };
        let bounds = OverlayWindowBounds::new(-550, -410, 200, 100);
        assert_eq!(screen.origin(bounds, &options), (bounds.x, bounds.y));
        assert_eq!(screen.percentages(bounds), (75, 10));
        let oversized = OverlayWindowBounds::new(-900, 0, 2000, 1500);
        assert_eq!(screen.origin(oversized, &options), (-1600, -500));
        assert_eq!(screen.percentages(oversized), (50, 50));
    }
}
