use crate::{config::*, pointer::cursor_capture};
use anyhow::{Result, ensure};
use std::collections::HashMap;
use tiny_skia::*;
use windows::{
    Win32::{
        Storage::FileSystem::*,
        UI::{Shell::*, WindowsAndMessaging::DestroyIcon},
    },
    core::{HSTRING, PCWSTR},
};

pub fn extract(path: &str) -> Result<Pixmap> {
    let mut file = HSTRING::from(path);
    let mut buffer = vec![0; 32768];
    unsafe {
        if !path.contains(['\\', '/']) {
            let len = SearchPathW(
                PCWSTR::null(),
                &file,
                PCWSTR::null(),
                Some(&mut buffer),
                None,
            ) as usize;
            if len > 0 && len < buffer.len() {
                file = HSTRING::from_wide(&buffer[..len]);
            }
        }
        let mut info = SHFILEINFOW::default();
        ensure!(
            SHGetFileInfoW(
                &file,
                FILE_FLAGS_AND_ATTRIBUTES::default(),
                Some(&mut info),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON
            ) != 0,
            "图标提取失败 {path}"
        );
        let image = cursor_capture::capture(info.hIcon);
        DestroyIcon(info.hIcon)?;
        Ok(image?.pix)
    }
}

#[derive(Default)]
pub struct Icons(HashMap<String, Option<Pixmap>>);
impl Icons {
    pub fn warm(&mut self, page: &Page) {
        for item in &page.items {
            let Some(path) = Self::file(item) else {
                continue;
            };
            if self.0.len() >= 96 {
                self.0.clear();
            }
            self.0
                .entry(path.to_owned())
                .or_insert_with(|| extract(path).ok());
        }
    }

    fn file(item: &RadialItem) -> Option<&str> {
        match item {
            RadialItem::Action {
                action: Action::LaunchOrSwitch { path, .. },
                disabled: false,
                ..
            }
            | RadialItem::Window { path, .. }
                if !path.is_empty() =>
            {
                Some(path)
            }
            _ => None,
        }
    }

    pub fn draw(
        &self,
        pix: &mut Pixmap,
        item: &RadialItem,
        x: f32,
        y: f32,
        size: f32,
        color: Color,
    ) {
        if let Some(path) = Self::file(item)
            && let Some(Some(image)) = self.0.get(path)
        {
            let transform =
                Transform::from_scale(size / image.width() as f32, size / image.height() as f32)
                    .post_translate(x - size / 2., y - size / 2.);
            pix.draw_pixmap(
                0,
                0,
                image.as_ref(),
                &PixmapPaint {
                    quality: FilterQuality::Bicubic,
                    ..Default::default()
                },
                transform,
                None,
            );
            return;
        }
        let mut path = PathBuilder::new();
        let mut lines = |points: &[(i32, i32)]| {
            path.move_to(points[0].0 as f32, points[0].1 as f32);
            for &(a, b) in &points[1..] {
                path.line_to(a as f32, b as f32);
            }
        };
        use Action::*;
        let action = match item {
            RadialItem::Action { action, .. } => Some(action),
            _ => None,
        };
        match action {
            Some(WindowOp {
                op: crate::config::WindowOp::ToggleTopMost,
            }) => {
                lines(&[
                    (8, 3),
                    (16, 3),
                    (16, 9),
                    (20, 13),
                    (20, 15),
                    (4, 15),
                    (4, 13),
                    (8, 9),
                    (8, 3),
                ]);
                lines(&[(12, 15), (12, 22)]);
            }
            Some(OpenUrl { .. }) => {
                lines(&[(15, 15), (21, 21)]);
                path.push_circle(10., 10., 7.);
            }
            Some(SendKeys { keys }) if keys == "Win+Shift+S" => {
                lines(&[(3, 9), (3, 4), (8, 4)]);
                lines(&[(16, 4), (21, 4), (21, 9)]);
                lines(&[(3, 15), (3, 20), (8, 20)]);
                lines(&[(16, 20), (21, 20), (21, 15)]);
                path.push_circle(12., 12., 4.);
            }
            Some(SystemVolume { op }) => {
                lines(&[(3, 9), (7, 9), (12, 5), (12, 19), (7, 15), (3, 15), (3, 9)]);
                match op {
                    crate::config::VolumeOp::ToggleMute => {
                        lines(&[(16, 10), (21, 15)]);
                        lines(&[(21, 10), (16, 15)]);
                    }
                    crate::config::VolumeOp::Up => {
                        lines(&[(15, 12), (21, 12)]);
                        lines(&[(18, 9), (18, 15)]);
                    }
                    crate::config::VolumeOp::Down | crate::config::VolumeOp::WheelSteps(_) => {
                        lines(&[(15, 12), (21, 12)])
                    }
                }
            }
            Some(SendKeys { keys }) if keys.starts_with("Volume") => {
                lines(&[(3, 9), (7, 9), (12, 5), (12, 19), (7, 15), (3, 15), (3, 9)]);
                lines(&[(16, 10), (21, 15)]);
                lines(&[(21, 10), (16, 15)]);
            }
            Some(SendKeys { keys }) if keys.starts_with("Media") => {
                lines(&[(4, 5), (14, 12), (4, 19), (4, 5)]);
                lines(&[(17, 6), (17, 18)]);
                lines(&[(21, 6), (21, 18)]);
            }
            Some(SendKeys { keys }) if keys.contains("Right") => {
                lines(&[(4, 12), (20, 12)]);
                lines(&[(13, 5), (20, 12), (13, 19)]);
            }
            Some(SendKeys { keys }) if keys.contains("Left") || keys == "Ctrl+Z" => {
                lines(&[(4, 12), (20, 12)]);
                lines(&[(11, 5), (4, 12), (11, 19)]);
            }
            Some(SendKeys { keys }) if keys == "Ctrl+C" => {
                lines(&[(7, 16), (4, 16), (4, 3), (15, 3), (15, 6)]);
                lines(&[(8, 7), (20, 7), (20, 21), (8, 21), (8, 7)]);
            }
            _ if matches!(action, Some(PasteSnippet { .. } | SendKeys { .. }))
                || matches!(item, RadialItem::Clipboard { .. }) =>
            {
                lines(&[(8, 5), (5, 5), (5, 21), (19, 21), (19, 5), (16, 5)]);
                lines(&[(9, 3), (15, 3), (15, 7), (9, 7), (9, 3)]);
                lines(&[(9, 12), (15, 12)]);
                lines(&[(9, 16), (13, 16)]);
            }
            Some(RunCommand { .. } | LaunchOrSwitch { .. }) => {
                lines(&[(3, 5), (21, 5), (21, 19), (3, 19), (3, 5)]);
                lines(&[(7, 9), (10, 12), (7, 15)]);
                lines(&[(13, 15), (17, 15)]);
            }
            Some(ToggleModule { .. }) => {
                lines(&[(8, 6), (16, 6)]);
                lines(&[(8, 18), (16, 18)]);
                path.push_circle(16., 12., 3.);
                path.move_to(16., 6.);
                path.cubic_to(24., 6., 24., 18., 16., 18.);
                path.move_to(8., 18.);
                path.cubic_to(0., 18., 0., 6., 8., 6.);
            }
            Some(WindowOp {
                op: crate::config::WindowOp::Minimize,
            }) => lines(&[(4, 18), (20, 18)]),
            Some(
                WindowOp {
                    op: crate::config::WindowOp::CycleOpacity,
                }
                | Internal {
                    command: crate::config::Internal::TogglePointerStyle,
                },
            ) => {
                path.push_circle(9., 12., 7.);
                path.push_circle(15., 12., 7.);
            }
            Some(Internal {
                command: crate::config::Internal::Exit,
            }) => {
                lines(&[(5, 5), (19, 19)]);
                lines(&[(5, 19), (19, 5)]);
            }
            Some(Internal {
                command: crate::config::Internal::PauseAll,
            }) => {
                lines(&[(8, 5), (8, 19)]);
                lines(&[(16, 5), (16, 19)]);
            }
            Some(Internal {
                command: crate::config::Internal::ReloadConfig,
            }) => {
                lines(&[(4, 4), (4, 10), (10, 10)]);
                path.move_to(4., 10.);
                path.cubic_to(8., -2., 24., 5., 20., 15.);
                path.cubic_to(17., 23., 7., 21., 5., 16.);
            }
            Some(
                Internal { .. }
                | WindowOp {
                    op: crate::config::WindowOp::LocateExecutable,
                },
            )
            | None
                if item.label().contains("程序") || item.label().contains("配置") =>
            {
                lines(&[(2, 6), (9, 6), (11, 8), (22, 8), (22, 19), (2, 19), (2, 6)]);
                lines(&[(2, 11), (22, 11)]);
            }
            None if item.label() == "MouseInc-X" => {
                path.push_circle(12., 12., 7.);
                path.push_circle(12., 12., 2.6);
                for i in 0..8 {
                    let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                    path.move_to(12. + c * 7., 12. + s * 7.);
                    path.line_to(12. + c * 10., 12. + s * 10.);
                }
            }
            Some(WindowOp { .. }) | None => {
                lines(&[(3, 4), (21, 4), (21, 20), (3, 20), (3, 4)]);
                lines(&[(3, 9), (21, 9)]);
                lines(&[(11, 9), (11, 20)]);
            }
            _ => lines(&[
                (14, 2),
                (4, 14),
                (11, 14),
                (10, 22),
                (20, 10),
                (13, 10),
                (14, 2),
            ]),
        }
        let mut paint = Paint::default();
        paint.set_color(color);
        let stroke = Stroke {
            width: 1.75,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        let transform = Transform::from_scale(size / 24., size / 24.)
            .post_translate(x - size / 2., y - size / 2.);
        pix.stroke_path(&path.finish().unwrap(), &paint, &stroke, transform, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::{
        GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources,
    };

    fn gui_resources() -> (u32, u32) {
        unsafe {
            (
                GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS),
                GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS),
            )
        }
    }

    #[test]
    fn shell_icon_extraction_releases_hicon_resources() -> Result<()> {
        let _lock = crate::audit_windows_tests::resource_test_lock();
        let path = std::env::current_exe()?;
        let _ = extract(&path.to_string_lossy())?;
        let before = gui_resources();
        for _ in 0..16 {
            let image = extract(&path.to_string_lossy())?;
            assert!(image.width() > 0 && image.height() > 0);
        }
        let after = gui_resources();
        assert!(
            after.0 <= before.0 + 4,
            "GDI resources grew during icon extraction: {before:?} -> {after:?}"
        );
        assert!(
            after.1 <= before.1 + 4,
            "USER resources grew during icon extraction: {before:?} -> {after:?}"
        );
        Ok(())
    }
}
