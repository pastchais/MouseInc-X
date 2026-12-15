use super::cursor_capture::Image;
use crate::{config::Style, radial::overlay::Overlay};
use anyhow::{Context, Result};
use tiny_skia::*;
use windows::Win32::Foundation::POINT;

pub fn draw(
    window: &Overlay,
    image: &Image,
    pos: POINT,
    scale: f32,
    dpi: u32,
    style: Style,
    halo_accent: [u8; 4],
) -> Result<()> {
    let unit = dpi as f32 / 96.;
    let pad = if style == Style::MagnifyCursor {
        2
    } else {
        (56. * unit).ceil() as i32
    };
    let x = (image.x * scale).round() as i32 + pad;
    let y = (image.y * scale).round() as i32 + pad;
    let w = (image.pix.width() as f32 * scale).ceil() as u32 + 2 * pad as u32;
    let h = (image.pix.height() as f32 * scale).ceil() as u32 + 2 * pad as u32;
    let mut pix = Pixmap::new(w, h).context("指针画布")?;
    if style != Style::MagnifyCursor {
        let r = unit * (18. + 6. * scale);
        let circle = PathBuilder::from_circle(x as f32, y as f32, r).unwrap();
        let outer = PathBuilder::from_circle(x as f32, y as f32, r + 7.5 * unit).unwrap();
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color_rgba8(
            halo_accent[0],
            halo_accent[1],
            halo_accent[2],
            if style == Style::HaloRing { 72 } else { 42 },
        );
        pix.stroke_path(
            &outer,
            &paint,
            &Stroke {
                width: 2.0 * unit,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
        for (width, color) in [
            (6.5, [10, 12, 16, 130]),
            (4.5, [248, 250, 252, 225]),
            (2.8, halo_accent),
        ] {
            paint.set_color_rgba8(
                color[0],
                color[1],
                color[2],
                if style == Style::HaloRing {
                    color[3]
                } else {
                    color[3] / 2
                },
            );
            pix.stroke_path(
                &circle,
                &paint,
                &Stroke {
                    width: width * unit,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
    }
    if style != Style::HaloRing {
        pix.draw_pixmap(
            0,
            0,
            image.pix.as_ref(),
            &PixmapPaint {
                quality: FilterQuality::Bicubic,
                ..Default::default()
            },
            Transform::from_scale(scale, scale).post_translate(pad as f32, pad as f32),
            None,
        );
    }
    window.show(&pix, pos.x - x, pos.y - y, 255)
}
