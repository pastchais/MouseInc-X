use crate::config::{Config, ThemeAppearance, ThemeConfig, ThemePreset};
use anyhow::{Context, Result, ensure};
use tiny_skia::*;
use windows::{
    Win32::{
        Graphics::Gdi::*,
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO},
    },
    core::w,
};

#[cfg_attr(not(feature = "settings-ui"), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
pub struct BrandPalette {
    pub preset: ThemePreset,
    pub dark: bool,
    pub bg: u32,
    pub sidebar: u32,
    pub card: u32,
    pub popover: u32,
    pub input: u32,
    pub border: u32,
    pub hover: u32,
    pub fg: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub accent_active: u32,
    pub accent_fg: u32,
    pub ok: u32,
    pub nav_active_bg: u32,
    pub nav_active_fg: u32,
    pub switch_off: u32,
    pub radius: f32,
    pub logo_bg: u32,
    pub logo_fg: u32,
    pub radial_base: [u8; 4],
    pub radial_border: [u8; 4],
    pub radial_active: [u8; 4],
    pub radial_center: [u8; 4],
    pub radial_text: [u8; 4],
    pub radial_muted: [u8; 4],
    pub halo: [u8; 4],
}

pub fn system_is_dark() -> bool {
    let mut val = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut val).cast()),
            Some(&mut size),
        )
    };
    if status.is_ok() { val == 0 } else { true }
}

pub fn is_dark(cfg: &ThemeConfig) -> bool {
    match cfg.appearance {
        ThemeAppearance::System => system_is_dark(),
        ThemeAppearance::Dark => true,
        ThemeAppearance::Light => false,
    }
}

pub fn hex_rgb(c: u32) -> [u8; 3] {
    [
        ((c >> 16) & 0xff) as u8,
        ((c >> 8) & 0xff) as u8,
        (c & 0xff) as u8,
    ]
}

impl BrandPalette {
    pub fn for_preset(preset: ThemePreset, dark: bool) -> Self {
        match (preset, dark) {
            (ThemePreset::Graphite, true) => Self {
                preset,
                dark,
                bg: 0x111214,
                sidebar: 0x15171a,
                card: 0x1a1c20,
                popover: 0x1f2228,
                input: 0x121417,
                border: 0x272a32,
                hover: 0x21242b,
                fg: 0xededef,
                muted: 0x8a8f98,
                accent: 0x10b981,
                accent_hover: 0x0ea472,
                accent_active: 0x0c8f64,
                accent_fg: 0x06281e,
                ok: 0x10b981,
                nav_active_bg: 0x1f2524,
                nav_active_fg: 0xf3f4f6,
                switch_off: 0x2b2f38,
                radius: 8.0,
                logo_bg: 0x1d2228,
                logo_fg: 0xf3f5f7,
                radial_base: [24, 26, 31, 236],
                radial_border: [255, 255, 255, 34],
                radial_active: [16, 185, 129, 246],
                radial_center: [18, 20, 24, 248],
                radial_text: [236, 238, 242, 255],
                radial_muted: [148, 156, 168, 255],
                halo: [16, 185, 129, 255],
            },
            (ThemePreset::Graphite, false) => Self {
                preset,
                dark,
                bg: 0xfafafa,
                sidebar: 0xf3f4f6,
                card: 0xffffff,
                popover: 0xffffff,
                input: 0xffffff,
                border: 0xe2e5ea,
                hover: 0xe9ecef,
                fg: 0x111318,
                muted: 0x646b77,
                accent: 0x059669,
                accent_hover: 0x047857,
                accent_active: 0x065f46,
                accent_fg: 0xffffff,
                ok: 0x059669,
                nav_active_bg: 0xe4f3ec,
                nav_active_fg: 0x065f46,
                switch_off: 0xd4d8e0,
                radius: 8.0,
                logo_bg: 0x171b20,
                logo_fg: 0xffffff,
                radial_base: [248, 250, 252, 242],
                radial_border: [15, 23, 42, 34],
                radial_active: [5, 150, 105, 248],
                radial_center: [238, 242, 246, 250],
                radial_text: [17, 24, 39, 255],
                radial_muted: [92, 102, 118, 255],
                halo: [5, 150, 105, 255],
            },
            (ThemePreset::Tactile, true) => Self {
                preset,
                dark,
                bg: 0x131312,
                sidebar: 0x191817,
                card: 0x1f1e1c,
                popover: 0x262422,
                input: 0x151413,
                border: 0x302e2a,
                hover: 0x272522,
                fg: 0xf3f2ee,
                muted: 0x979186,
                accent: 0xf97316,
                accent_hover: 0xea580c,
                accent_active: 0xc2410c,
                accent_fg: 0x1f0d02,
                ok: 0x22c55e,
                nav_active_bg: 0x2b221a,
                nav_active_fg: 0xfff7ed,
                switch_off: 0x322f2b,
                radius: 6.0,
                logo_bg: 0x22201d,
                logo_fg: 0xf5f4f0,
                radial_base: [27, 26, 24, 238],
                radial_border: [245, 240, 232, 36],
                radial_active: [249, 115, 22, 248],
                radial_center: [19, 18, 17, 248],
                radial_text: [243, 242, 238, 255],
                radial_muted: [162, 154, 142, 255],
                halo: [249, 115, 22, 255],
            },
            (ThemePreset::Tactile, false) => Self {
                preset,
                dark,
                bg: 0xf5f3ee,
                sidebar: 0xece9e1,
                card: 0xfdfcf9,
                popover: 0xffffff,
                input: 0xffffff,
                border: 0xddd8cd,
                hover: 0xe4e0d6,
                fg: 0x1c1917,
                muted: 0x70695f,
                accent: 0xea580c,
                accent_hover: 0xc2410c,
                accent_active: 0x9a3412,
                accent_fg: 0xffffff,
                ok: 0x16a34a,
                nav_active_bg: 0xf9e6d8,
                nav_active_fg: 0x9a3412,
                switch_off: 0xd2ccc0,
                radius: 6.0,
                logo_bg: 0x1f1d1b,
                logo_fg: 0xfaf8f4,
                radial_base: [250, 248, 243, 244],
                radial_border: [28, 25, 23, 38],
                radial_active: [234, 88, 12, 248],
                radial_center: [239, 234, 224, 250],
                radial_text: [28, 25, 23, 255],
                radial_muted: [112, 105, 95, 255],
                halo: [234, 88, 12, 255],
            },
            (ThemePreset::Fluent, true) => Self {
                preset,
                dark,
                bg: 0x1c1c1e,
                sidebar: 0x18181a,
                card: 0x252528,
                popover: 0x2c2c30,
                input: 0x1e1e21,
                border: 0x35353a,
                hover: 0x2e2e33,
                fg: 0xf4f4f6,
                muted: 0x9c9ca6,
                accent: 0x3b82f6,
                accent_hover: 0x2563eb,
                accent_active: 0x1d4ed8,
                accent_fg: 0xffffff,
                ok: 0x34d399,
                nav_active_bg: 0x2a2c33,
                nav_active_fg: 0xffffff,
                switch_off: 0x3b3b42,
                radius: 8.0,
                logo_bg: 0x23262f,
                logo_fg: 0xf4f7fb,
                radial_base: [32, 34, 39, 238],
                radial_border: [255, 255, 255, 34],
                radial_active: [59, 130, 246, 248],
                radial_center: [23, 25, 29, 248],
                radial_text: [244, 244, 246, 255],
                radial_muted: [158, 162, 174, 255],
                halo: [59, 130, 246, 255],
            },
            (ThemePreset::Fluent, false) => Self {
                preset,
                dark,
                bg: 0xf3f5f8,
                sidebar: 0xebedf2,
                card: 0xffffff,
                popover: 0xffffff,
                input: 0xffffff,
                border: 0xdfe3ea,
                hover: 0xe4e8ef,
                fg: 0x14171f,
                muted: 0x5e6675,
                accent: 0x2563eb,
                accent_hover: 0x1d4ed8,
                accent_active: 0x1e40af,
                accent_fg: 0xffffff,
                ok: 0x059669,
                nav_active_bg: 0xe2eaf8,
                nav_active_fg: 0x1d4ed8,
                switch_off: 0xcfd5e0,
                radius: 8.0,
                logo_bg: 0x1c2333,
                logo_fg: 0xffffff,
                radial_base: [247, 249, 252, 244],
                radial_border: [15, 23, 42, 34],
                radial_active: [37, 99, 235, 248],
                radial_center: [233, 239, 247, 250],
                radial_text: [20, 23, 31, 255],
                radial_muted: [94, 102, 117, 255],
                halo: [37, 99, 235, 255],
            },
        }
    }

    pub fn resolve(cfg: &ThemeConfig) -> Self {
        Self::for_preset(cfg.preset, is_dark(cfg))
    }

    pub fn radial(cfg: &Config) -> Self {
        let dark = if cfg.theme.sync_overlays {
            is_dark(&cfg.theme)
        } else {
            !cfg.radial.light_theme
        };
        Self::for_preset(cfg.theme.preset, dark)
    }
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let mut p = PathBuilder::new();
    let k = r * 0.552_284_8;
    p.move_to(x + r, y);
    p.line_to(x + w - r, y);
    p.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    p.line_to(x + w, y + h - r);
    p.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    p.line_to(x + r, y + h);
    p.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    p.close();
    p.finish().unwrap()
}

fn arc_path(cx: f32, cy: f32, r: f32, start_deg: f32, end_deg: f32) -> Path {
    let mut p = PathBuilder::new();
    let steps = 28;
    for i in 0..=steps {
        let deg = start_deg + (end_deg - start_deg) * (i as f32 / steps as f32);
        let (s, c) = deg.to_radians().sin_cos();
        let x = cx + c * r;
        let y = cy + s * r;
        if i == 0 {
            p.move_to(x, y);
        } else {
            p.line_to(x, y);
        }
    }
    p.finish().unwrap()
}

/// Renders Logo A (six-segment radial arcs + piercing crisp cursor arrow) with anti-aliasing.
pub fn logo_a_pixmap(size: u32, pal: &BrandPalette) -> Option<Pixmap> {
    let mut pix = Pixmap::new(size, size)?;
    let scale = size as f32 / 64.0;
    let tr = Transform::from_scale(scale, scale);

    let bg = hex_rgb(pal.logo_bg);
    let fg = hex_rgb(pal.logo_fg);
    let ac = hex_rgb(pal.accent);

    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color_rgba8(bg[0], bg[1], bg[2], 255);
    pix.fill_path(
        &rounded_rect(2.0, 2.0, 60.0, 60.0, 15.0),
        &paint,
        FillRule::Winding,
        tr,
        None,
    );

    let stroke = Stroke {
        width: 4.8,
        line_cap: LineCap::Round,
        ..Default::default()
    };
    for (start_deg, end_deg, alpha) in [
        (-74.0, -17.0, 245u8),
        (7.0, 58.0, 190u8),
        (82.0, 132.0, 140u8),
        (155.0, 205.0, 105u8),
    ] {
        paint.set_color_rgba8(ac[0], ac[1], ac[2], alpha);
        pix.stroke_path(
            &arc_path(32.0, 32.0, 20.0, start_deg, end_deg),
            &paint,
            &stroke,
            tr,
            None,
        );
    }

    let mut arrow = PathBuilder::new();
    arrow.move_to(16.0, 14.0);
    arrow.line_to(44.0, 26.5);
    arrow.line_to(31.5, 31.2);
    arrow.line_to(26.8, 44.0);
    arrow.close();
    paint.set_color_rgba8(fg[0], fg[1], fg[2], 255);
    pix.fill_path(&arrow.finish()?, &paint, FillRule::Winding, tr, None);

    paint.set_color_rgba8(ac[0], ac[1], ac[2], 255);
    pix.fill_path(
        &PathBuilder::from_circle(42.0, 42.0, 3.6)?,
        &paint,
        FillRule::Winding,
        tr,
        None,
    );

    Some(pix)
}

/// Converts Logo A into a true 32-bit anti-aliased Win32 HICON (zero jaggedness, correct BGRA).
pub fn create_hicon(size: u32, cfg: &ThemeConfig) -> Result<HICON> {
    let pal = BrandPalette::resolve(cfg);
    let pix = logo_a_pixmap(size, &pal).context("绘制 Logo A 图标失败")?;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let mut bits = std::ptr::null_mut();
        let color_bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        ensure!(!bits.is_null(), "创建图标 DIB 失败");
        let dst = std::slice::from_raw_parts_mut(bits.cast::<u8>(), (size * size * 4) as usize);
        for (px_out, px_in) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pix.data().as_chunks::<4>().0)
        {
            let a = px_in[3];
            let (r, g, b) = if a > 0 && a < 255 {
                let inv = 255.0 / f32::from(a);
                (
                    (f32::from(px_in[0]) * inv).min(255.0) as u8,
                    (f32::from(px_in[1]) * inv).min(255.0) as u8,
                    (f32::from(px_in[2]) * inv).min(255.0) as u8,
                )
            } else {
                (px_in[0], px_in[1], px_in[2])
            };
            px_out[0] = b;
            px_out[1] = g;
            px_out[2] = r;
            px_out[3] = a;
        }
        let mask_bmp = CreateBitmap(size as i32, size as i32, 1, 1, None);
        let icon_info = ICONINFO {
            fIcon: true.into(),
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
            ..Default::default()
        };
        let icon = CreateIconIndirect(&icon_info);
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
        Ok(icon?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_all_presets_and_renders_logo_a() {
        for preset in ThemePreset::ALL {
            for dark in [true, false] {
                let pal = BrandPalette::for_preset(preset, dark);
                let pix = logo_a_pixmap(32, &pal).unwrap();
                assert_eq!(pix.width(), 32);
                assert_eq!(pix.height(), 32);
                // Center region has opaque pixels
                assert!(pix.data()[(16 * 32 + 16) * 4 + 3] > 200);
                // Corner outside rounded rect is transparent
                assert_eq!(pix.data()[3], 0);
            }
        }
    }
}
