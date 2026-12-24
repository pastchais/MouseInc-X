use crate::theme::{BrandPalette, hex_rgb};
use ab_glyph::{Font, FontRef, ScaleFont, point};
use anyhow::{Context, Result, ensure};
use gif::{Encoder, Frame, Repeat};
use std::{
    fs,
    io::Write,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;
use tiny_skia::*;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub const SIZE: u32 = 280;
pub const FRAME_COUNT: usize = 21;

pub fn sanitize_sign_filename(sign: &str) -> String {
    let mut out = String::new();
    for ch in sign.trim().chars() {
        match ch {
            '/' => out.push_str("slash"),
            '\\' => out.push_str("bslash"),
            ' ' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push('_'),
            c => out.push(c),
        }
    }
    if out.is_empty() {
        "gesture".into()
    } else {
        out
    }
}

pub fn default_gif_path(config_path: &Path, sign: &str) -> PathBuf {
    let dir = config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("exports")
        .join("gestures");
    dir.join(format!("{}.gif", sanitize_sign_filename(sign)))
}

fn lock_export_directory(directory: &Path) -> Result<fs::File> {
    let handle = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(directory)
        .with_context(|| format!("锁定手势导出目录失败：{}", directory.display()))?;
    let metadata = handle
        .metadata()
        .with_context(|| format!("读取手势导出目录失败：{}", directory.display()))?;
    ensure!(
        metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "手势导出目录不能是链接或普通文件：{}",
        directory.display()
    );
    Ok(handle)
}

fn resolve_export_path(
    config_path: &Path,
    requested_path: Option<&str>,
    sign: &str,
) -> Result<(PathBuf, Vec<fs::File>)> {
    let requested = requested_path
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("{}.gif", sanitize_sign_filename(sign))));
    ensure!(
        !requested
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir)),
        "GIF 文件必须直接保存到手势导出目录"
    );
    let filename = requested.file_name().context("GIF 文件名无效")?;
    let filename_text = filename.to_str().context("GIF 文件名必须是有效文本")?;
    ensure!(
        !filename_text.ends_with([' ', '.'])
            && !filename_text
                .chars()
                .any(|character| character.is_control() || r#"<>:"/\|?*"#.contains(character)),
        "手势导出目录中的 GIF 文件名包含无效字符"
    );
    let stem = filename_text
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let numbered_device = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    ensure!(
        !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") && !numbered_device,
        "手势导出目录中的 GIF 文件名不能使用设备名称"
    );
    ensure!(
        requested
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gif")),
        "手势导出目录只接受 .gif 文件"
    );
    let config_dir = config_path.parent().context("配置文件没有父目录")?;
    let config_dir = fs::canonicalize(config_dir)
        .with_context(|| format!("解析配置目录失败：{}", config_dir.display()))?;
    let mut directory_handles = vec![lock_export_directory(&config_dir)?];
    let exports_dir = config_dir.join("exports");
    let output_dir = exports_dir.join("gestures");
    for directory in [&exports_dir, &output_dir] {
        match fs::create_dir(directory) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("创建手势导出目录失败：{}", directory.display()));
            }
        }
        directory_handles.push(lock_export_directory(directory)?);
    }
    if requested.is_absolute() {
        let requested_parent = requested.parent().context("GIF 文件路径无效")?;
        let requested_parent = fs::canonicalize(requested_parent)
            .with_context(|| format!("解析 GIF 文件目录失败：{}", requested_parent.display()))?;
        ensure!(
            crate::config::storage::paths_equal(&requested_parent, &output_dir),
            "GIF 文件必须直接保存到手势导出目录"
        );
    } else {
        ensure!(
            requested.components().count() == 1,
            "GIF 文件必须直接保存到手势导出目录"
        );
    }
    let output = output_dir.join(filename);
    match fs::symlink_metadata(&output) {
        Ok(metadata) => ensure!(
            metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
            "GIF 输出目标必须是普通文件：{}",
            output.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("读取 GIF 输出目标失败：{}", output.display()));
        }
    }
    Ok((output, directory_handles))
}

pub fn export_for_mcp(
    config_path: &Path,
    requested_path: Option<&str>,
    points: &[[f32; 2]],
    sign: &str,
    label: Option<&str>,
    pal: &BrandPalette,
) -> Result<(PathBuf, usize)> {
    let (path, _directory_handles) = resolve_export_path(config_path, requested_path, sign)?;
    let count = export_to_file(&path, points, sign, label, pal)?;
    Ok((path, count))
}

fn resample(points: &[[f32; 2]], count: usize) -> Vec<[f32; 2]> {
    if points.len() < 2 || count < 2 {
        return points.to_vec();
    }
    let mut cum = Vec::with_capacity(points.len());
    cum.push(0.0f32);
    for w in points.windows(2) {
        let d = (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
        cum.push(*cum.last().unwrap() + d);
    }
    let total = *cum.last().unwrap();
    if total <= 1e-4 {
        return vec![points[0]; count];
    }
    let mut out = Vec::with_capacity(count);
    let mut seg = 0usize;
    for i in 0..count {
        let target = total * (i as f32 / (count - 1) as f32);
        while seg + 1 < cum.len() - 1 && cum[seg + 1] < target {
            seg += 1;
        }
        let d0 = cum[seg];
        let d1 = cum[seg + 1];
        let t = if (d1 - d0).abs() > 1e-5 {
            ((target - d0) / (d1 - d0)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let a = points[seg];
        let b = points[seg + 1];
        out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
    }
    out
}

fn normalize_into_box(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let (mut min_x, mut max_x) = (f32::MAX, f32::MIN);
    let (mut min_y, mut max_y) = (f32::MAX, f32::MIN);
    for &[x, y] in points {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    let span_x = (max_x - min_x).max(1.0);
    let span_y = (max_y - min_y).max(1.0);
    let box_w = 176.0f32;
    let box_h = 152.0f32;
    let scale = (box_w / span_x).min(box_h / span_y);
    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let dst_cx = SIZE as f32 * 0.5;
    let dst_cy = 116.0f32;
    points
        .iter()
        .map(|&[x, y]| [dst_cx + (x - cx) * scale, dst_cy + (y - cy) * scale])
        .collect()
}

fn draw_centered_text(
    face: &FontRef<'_>,
    pix: &mut Pixmap,
    text: &str,
    (center_x, center_y): (f32, f32),
    size: f32,
    max_w: f32,
    color: [u8; 3],
) {
    let font = face.as_scaled(size * face.height_unscaled() / face.units_per_em().unwrap_or(1000.));
    let mut glyphs = Vec::new();
    let mut width = 0.0f32;
    for ch in text.chars() {
        let id = font.glyph_id(ch);
        let kern = glyphs.last().map_or(0., |&(prev, _)| font.kern(prev, id));
        if width + kern + font.h_advance(id) > max_w {
            let dots = font.glyph_id('…');
            while width + font.h_advance(dots) > max_w && !glyphs.is_empty() {
                width = glyphs.pop().unwrap().1;
            }
            glyphs.push((dots, width));
            width += font.h_advance(dots);
            break;
        }
        width += kern;
        glyphs.push((id, width));
        width += font.h_advance(id);
    }
    let baseline = center_y + (font.ascent() + font.descent()) * 0.5;
    let stride = pix.width() as usize;
    for (id, offset) in glyphs {
        let glyph = id.with_scale_and_position(
            font.scale(),
            point(center_x - width * 0.5 + offset, baseline),
        );
        let Some(outline) = face.outline_glyph(glyph) else {
            continue;
        };
        let min = outline.px_bounds().min;
        outline.draw(|gx, gy, cov| {
            let x = min.x as i32 + gx as i32;
            let y = min.y as i32 + gy as i32;
            if x < 0 || y < 0 || x >= pix.width() as i32 || y >= pix.height() as i32 {
                return;
            }
            let k = (y as usize * stride + x as usize) * 4;
            let dst = &mut pix.data_mut()[k..k + 4];
            for (out, src) in dst.iter_mut().zip([color[0], color[1], color[2], 255]) {
                *out = (*out as f32 * (1. - cov) + src as f32 * cov).round() as u8;
            }
        });
    }
}

fn draw_frame(
    curve: &[[f32; 2]],
    upto: usize,
    fade: f32,
    completed: bool,
    caption: &str,
    face: &FontRef<'_>,
    pal: &BrandPalette,
) -> Option<Pixmap> {
    let mut pix = Pixmap::new(SIZE, SIZE)?;
    let bg = hex_rgb(pal.bg);
    let card = hex_rgb(pal.card);
    let border = hex_rgb(pal.border);
    let fg = hex_rgb(pal.fg);
    let ac = hex_rgb(pal.accent);

    pix.fill(Color::from_rgba8(bg[0], bg[1], bg[2], 255));

    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };

    // Subtle coordinate grid
    paint.set_color_rgba8(border[0], border[1], border[2], 125);
    let grid_stroke = Stroke {
        width: 1.0,
        ..Default::default()
    };
    for coord in [70.0, 140.0, 210.0] {
        let mut v = PathBuilder::new();
        v.move_to(coord, 24.0);
        v.line_to(coord, 208.0);
        if let Some(p) = v.finish() {
            pix.stroke_path(&p, &paint, &grid_stroke, Transform::identity(), None);
        }
        let mut h = PathBuilder::new();
        h.move_to(24.0, coord * 0.8 + 10.0);
        h.line_to(256.0, coord * 0.8 + 10.0);
        if let Some(p) = h.finish() {
            pix.stroke_path(&p, &paint, &grid_stroke, Transform::identity(), None);
        }
    }

    // Faint silhouette of full trajectory (smoothed like the live brush)
    let smooth = super::overlay::smooth_trace(curve);
    let mut full = PathBuilder::new();
    full.move_to(smooth[0][0], smooth[0][1]);
    for p in &smooth[1..] {
        full.line_to(p[0], p[1]);
    }
    if let Some(full_path) = full.finish() {
        paint.set_color_rgba8(border[0], border[1], border[2], 190);
        pix.stroke_path(
            &full_path,
            &paint,
            &Stroke {
                width: 3.0,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }

    // Active animated trace shares the live spline + pressure-tapered brush.
    let ratio = upto as f32 / curve.len().max(1) as f32;
    let end = ((ratio * smooth.len() as f32).round() as usize).clamp(2, smooth.len());
    let slice = &smooth[..end];
    let fade = fade.clamp(0.0, 1.0);
    super::overlay::paint_brush(
        &mut pix,
        slice,
        Color::from_rgba8(ac[0], ac[1], ac[2], 255),
        fade,
        4.8,
        true,
        true,
        false,
    );
    let alpha = (fade * 255.0).round() as u8;

    // Start anchor
    paint.set_color_rgba8(fg[0], fg[1], fg[2], alpha);
    if let Some(c) = PathBuilder::from_circle(slice[0][0], slice[0][1], 4.2) {
        pix.fill_path(&c, &paint, FillRule::Winding, Transform::identity(), None);
    }

    // Tip directional arrow
    let tip = *slice.last().unwrap();
    let prev = slice[slice.len().saturating_sub(4)];
    let dx = tip[0] - prev[0];
    let dy = tip[1] - prev[1];
    let len = dx.hypot(dy);
    if len > 1e-3 {
        let (ux, uy) = (dx / len, dy / len);
        let head = 11.5;
        let wing = 5.5;
        let mut tri = PathBuilder::new();
        tri.move_to(tip[0] + ux * 4.0, tip[1] + uy * 4.0);
        tri.line_to(
            tip[0] - ux * head - uy * wing,
            tip[1] - uy * head + ux * wing,
        );
        tri.line_to(
            tip[0] - ux * head + uy * wing,
            tip[1] - uy * head - ux * wing,
        );
        tri.close();
        paint.set_color_rgba8(ac[0], ac[1], ac[2], alpha);
        if let Some(p) = tri.finish() {
            pix.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    if completed {
        paint.set_color_rgba8(ac[0], ac[1], ac[2], 140);
        if let Some(ring) = PathBuilder::from_circle(tip[0], tip[1], 11.5) {
            pix.stroke_path(
                &ring,
                &paint,
                &Stroke {
                    width: 2.0,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
    }

    // Bottom caption pill
    let pill = PathBuilder::from_rect(Rect::from_xywh(22.0, 226.0, 236.0, 34.0)?);
    paint.set_color_rgba8(card[0], card[1], card[2], 255);
    pix.fill_path(
        &pill,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    paint.set_color_rgba8(border[0], border[1], border[2], 255);
    pix.stroke_path(
        &pill,
        &paint,
        &Stroke {
            width: 1.0,
            ..Default::default()
        },
        Transform::identity(),
        None,
    );
    draw_centered_text(face, &mut pix, caption, (140.0, 243.0), 14.0, 216.0, fg);

    Some(pix)
}

// Both the preview and encoder consume the same opaque frames and GIF centisecond delays.
pub fn render_frames(
    points: &[[f32; 2]],
    sign: &str,
    label: Option<&str>,
    pal: &BrandPalette,
    mut emit: impl FnMut(Pixmap, u16) -> Result<()>,
) -> Result<()> {
    ensure!(points.len() >= 2, "手势轨迹点数不足，无法生成 GIF");
    let curve = normalize_into_box(&resample(points, 80));
    let caption = match label.filter(|s| !s.trim().is_empty()) {
        Some(name) => format!("{sign} · {name}"),
        None => sign.to_owned(),
    };
    let font = super::overlay::FontFile::load_system()?;
    let face = font.face()?;
    let draw_steps = FRAME_COUNT - 3;
    for step in 1..=FRAME_COUNT {
        let (fade, completed, delay) = match step - 1 {
            i if i < draw_steps => (1., false, 4),
            i if i == draw_steps => (1., true, 90),
            i if i == draw_steps + 1 => (0.65, false, 6),
            _ => (0.30, false, 6),
        };
        let upto = (curve.len() * step / draw_steps).min(curve.len());
        let pix = draw_frame(&curve, upto, fade, completed, &caption, &face, pal)
            .context("绘制 GIF 帧失败")?;
        emit(pix, delay)?;
    }
    Ok(())
}

pub fn encode_gif(
    points: &[[f32; 2]],
    sign: &str,
    label: Option<&str>,
    pal: &BrandPalette,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, SIZE as u16, SIZE as u16, &[])?;
    encoder.set_repeat(Repeat::Infinite)?;
    render_frames(points, sign, label, pal, |mut pix, delay| {
        let mut frame = Frame::from_rgba_speed(SIZE as u16, SIZE as u16, pix.data_mut(), 10);
        frame.delay = delay;
        encoder.write_frame(&frame)?;
        Ok(())
    })?;
    encoder.into_inner()?;
    Ok(bytes)
}

pub fn export_to_file(
    path: &Path,
    points: &[[f32; 2]],
    sign: &str,
    label: Option<&str>,
    pal: &BrandPalette,
) -> Result<usize> {
    let bytes = encode_gif(points, sign, label, pal)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("创建 GIF 目录 {}", parent.display()))?;

    let mut temporary = NamedTempFile::new_in(parent)
        .with_context(|| format!("在 {} 创建 GIF 临时文件失败", parent.display()))?;
    temporary
        .write_all(&bytes)
        .with_context(|| format!("写入 GIF 临时文件 {} 失败", temporary.path().display()))?;
    temporary
        .flush()
        .with_context(|| format!("刷新 GIF 临时文件 {} 失败", temporary.path().display()))?;
    temporary
        .as_file()
        .sync_all()
        .with_context(|| format!("同步 GIF 临时文件 {} 失败", temporary.path().display()))?;
    temporary
        .persist(path)
        .map_err(|error| error.error)
        .with_context(|| format!("替换 GIF 文件 {} 失败", path.display()))?;
    Ok(bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThemeConfig;
    use std::os::windows::fs::OpenOptionsExt;

    fn export_test_gif(path: &Path) -> Result<usize> {
        export_to_file(
            path,
            &[[0.0, 10.0], [10.0, 0.0]],
            "UP-RIGHT",
            None,
            &BrandPalette::resolve(&ThemeConfig::default()),
        )
    }

    #[test]
    fn mcp_export_paths_reject_traversal_streams_devices_and_other_extensions() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let config_path = directory.path().join("MouseInc-X.json");
        for requested in [
            r"..\outside.gif",
            r"nested\..\gesture.gif",
            "other.txt",
            "gesture.gif:stream.gif",
            "CON.gif",
            "LPT9.gif",
            "gesture.gif ",
            "gesture.gif.",
            "bad\0.gif",
        ] {
            assert!(
                resolve_export_path(&config_path, Some(requested), "UP").is_err(),
                "accepted unsafe export path {requested:?}"
            );
        }
        assert_eq!(fs::read_dir(directory.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn mcp_export_accepts_absolute_verbatim_and_case_variant_paths() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let config_path = directory.path().join("MouseInc-X.json");
        let (initial, handles) = resolve_export_path(&config_path, Some("custom.gif"), "UP")?;
        drop(handles);
        let ordinary = default_gif_path(&config_path, "custom");
        let uppercase = ordinary.to_string_lossy().to_ascii_uppercase();
        for requested in [
            ordinary.to_string_lossy().into_owned(),
            initial.to_string_lossy().into_owned(),
            uppercase,
        ] {
            let (resolved, _handles) = resolve_export_path(&config_path, Some(&requested), "UP")?;
            assert!(crate::config::storage::paths_equal(&resolved, &initial));
        }
        Ok(())
    }

    #[test]
    fn mcp_export_keeps_the_output_directory_locked_until_write_finishes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let config_path = directory.path().join("MouseInc-X.json");
        let (output, handles) = resolve_export_path(&config_path, Some("custom.gif"), "UP")?;
        let parent = output.parent().unwrap();
        let moved = parent.with_file_name("replaced");
        assert!(fs::rename(parent, &moved).is_err());
        export_test_gif(&output)?;
        drop(handles);
        fs::rename(parent, &moved)?;
        assert!(fs::read(moved.join("custom.gif"))?.starts_with(b"GIF89a"));
        Ok(())
    }

    #[test]
    fn mcp_export_rejects_directory_junctions() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let exports = directory.path().join("exports");
        fs::create_dir(&exports)?;
        let junction = exports.join("gestures");
        let powershell = PathBuf::from(std::env::var_os("SystemRoot").context("缺少 SystemRoot")?)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let result = std::process::Command::new(powershell)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:MOUSEINC_TEST_GIF_LINK -Target $env:MOUSEINC_TEST_GIF_TARGET | Out-Null",
            ])
            .env("MOUSEINC_TEST_GIF_LINK", &junction)
            .env("MOUSEINC_TEST_GIF_TARGET", outside.path())
            .output()
            .context("目录链接回归未执行：无法启动 Windows PowerShell")?;
        ensure!(
            result.status.success(),
            "目录链接回归未执行：创建 junction 失败：{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let refused = resolve_export_path(
            &directory.path().join("MouseInc-X.json"),
            Some("gesture.gif"),
            "UP",
        )
        .unwrap_err();
        fs::remove_dir(&junction)?;
        assert!(refused.to_string().contains("不能是链接"));
        assert_eq!(fs::read_dir(outside.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn export_creates_parents_and_replaces_only_with_complete_gif() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let output = directory.path().join("nested").join("gesture.gif");
        let count = export_test_gif(&output)?;
        let expected = fs::read(&output)?;
        assert!(expected.starts_with(b"GIF89a"));
        assert_eq!(count, expected.len());

        fs::write(&output, b"previous complete file")?;
        assert_eq!(export_test_gif(&output)?, count);
        assert_eq!(fs::read(&output)?, expected);
        assert_eq!(fs::read_dir(output.parent().unwrap())?.count(), 1);
        Ok(())
    }

    #[test]
    fn export_parent_file_error_identifies_the_parent_path() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let parent = directory.path().join("ordinary-file");
        fs::write(&parent, b"keep parent")?;
        let output = parent.join("gesture.gif");

        let error = export_test_gif(&output).unwrap_err();
        assert!(
            format!("{error:#}").contains(parent.to_str().unwrap()),
            "error must identify the failed parent path: {error:#}"
        );
        assert_eq!(fs::read(&parent)?, b"keep parent");
        Ok(())
    }

    #[test]
    fn export_failed_replacement_preserves_the_old_file_and_cleans_temporary_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let output = directory.path().join("gesture.gif");
        let original = b"previous complete file";
        fs::write(&output, original)?;
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&output)?;

        let error = export_test_gif(&output).unwrap_err();
        assert!(format!("{error:#}").contains(output.to_str().unwrap()));
        assert_eq!(fs::read(&output)?, original);
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        drop(locked);
        Ok(())
    }

    #[test]
    fn export_accepts_a_relative_filename() -> Result<()> {
        let output = tempfile::NamedTempFile::new_in(".")?.into_temp_path();
        let relative = Path::new(output.file_name().unwrap());

        let count = export_test_gif(relative)?;
        let bytes = fs::read(relative)?;
        assert_eq!(count, bytes.len());
        assert!(bytes.starts_with(b"GIF89a"));
        Ok(())
    }

    #[test]
    fn encodes_valid_animated_gif89a_and_decodes_frames() {
        let pts = [[0.0, 100.0], [0.0, 0.0], [100.0, 0.0]];
        let pal = BrandPalette::resolve(&ThemeConfig::default());
        let bytes = encode_gif(&pts, "UP-RIGHT", Some("关闭标签页"), &pal).unwrap();
        assert!(bytes.starts_with(b"GIF89a"));

        let mut dec = gif::DecodeOptions::new();
        dec.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = dec.read_info(std::io::Cursor::new(&bytes)).unwrap();
        assert_eq!(reader.width(), SIZE as u16);
        assert_eq!(reader.height(), SIZE as u16);
        let mut delays = Vec::new();
        while let Some(frame) = reader.read_next_frame().unwrap() {
            delays.push(frame.delay);
        }
        assert_eq!(delays, [vec![4; 18], vec![90, 6, 6]].concat());
        assert_eq!(sanitize_sign_filename("/ UP"), "slash_UP");
        assert_eq!(sanitize_sign_filename("\\ DOWN"), "bslash_DOWN");
    }
}
