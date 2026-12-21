use crate::config::{Config, ThemeAppearance, ThemeConfig, ThemePreset};
use anyhow::{Context, Result, ensure};
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use tiny_skia::*;
use windows::{
    Win32::{
        Graphics::Gdi::*,
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::WindowsAndMessaging::{
            CreateIconIndirect, HICON, ICONINFO, SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
        },
    },
    core::{BOOL, w},
};

const SYSTEM_CACHE_TTL_MS: u64 = 1000;
static DARK_CACHE: AtomicU64 = AtomicU64::new(0);
static ANIM_CACHE: AtomicU64 = AtomicU64::new(0);

fn monotonic_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

fn cached_bool(slot: &AtomicU64, query: impl FnOnce() -> bool) -> bool {
    let now = monotonic_ms();
    let packed = slot.load(Ordering::Relaxed);
    let ts = packed >> 2;
    if packed & 2 != 0 && now.saturating_sub(ts) < SYSTEM_CACHE_TTL_MS {
        return packed & 1 != 0;
    }
    let val = query();
    slot.store((now << 2) | 2 | u64::from(val), Ordering::Relaxed);
    val
}

pub fn invalidate_system_cache() {
    DARK_CACHE.store(0, Ordering::Relaxed);
    ANIM_CACHE.store(0, Ordering::Relaxed);
}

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
    pub radial_tile_active: [u8; 4],
    pub radial_center: [u8; 4],
    pub radial_text: [u8; 4],
    pub radial_muted: [u8; 4],
    pub halo: [u8; 4],
}

/// 系统关闭“在 Windows 中显示动画”时，所有浮层直接落到终态，不调度过渡帧。
pub fn system_animations_enabled() -> bool {
    cached_bool(&ANIM_CACHE, || {
        let mut allowed = BOOL::default();
        unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&raw mut allowed).cast()),
                Default::default(),
            )
        }
        .is_ok()
            && allowed.as_bool()
    })
}

pub fn system_is_dark() -> bool {
    cached_bool(&DARK_CACHE, || {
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
    })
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
                bg: 0x0f1114,
                sidebar: 0x13161a,
                card: 0x16191e,
                popover: 0x1b1f25,
                input: 0x111317,
                border: 0x252a32,
                hover: 0x1d2229,
                fg: 0xedf0f2,
                muted: 0x9ba3ae,
                accent: 0x18b89b,
                accent_hover: 0x14a58a,
                accent_active: 0x10917a,
                accent_fg: 0x05231e,
                ok: 0x18b89b,
                nav_active_bg: 0x14302d,
                nav_active_fg: 0xf0fbf8,
                switch_off: 0x2d333d,
                radius: 8.0,
                logo_bg: 0x182026,
                logo_fg: 0xf3f6f7,
                radial_base: [19, 22, 27, 238],
                radial_border: [255, 255, 255, 34],
                radial_active: [24, 184, 155, 248],
                radial_tile_active: [21, 90, 81, 255],
                radial_center: [15, 17, 20, 248],
                radial_text: [237, 240, 242, 255],
                radial_muted: [155, 163, 174, 255],
                halo: [24, 184, 155, 255],
            },
            (ThemePreset::Graphite, false) => Self {
                preset,
                dark,
                bg: 0xf6f8f8,
                sidebar: 0xeef2f2,
                card: 0xffffff,
                popover: 0xffffff,
                input: 0xffffff,
                border: 0xdce2e3,
                hover: 0xe7eded,
                fg: 0x121719,
                muted: 0x505b60,
                accent: 0x0d8a72,
                accent_hover: 0x0a7662,
                accent_active: 0x086354,
                accent_fg: 0xffffff,
                ok: 0x0d8a72,
                nav_active_bg: 0xe0f1ee,
                nav_active_fg: 0x0a6a5a,
                switch_off: 0xcbd4d5,
                radius: 8.0,
                logo_bg: 0x102b27,
                logo_fg: 0xffffff,
                radial_base: [247, 250, 250, 244],
                radial_border: [18, 23, 25, 30],
                radial_active: [13, 138, 114, 248],
                radial_tile_active: [191, 223, 217, 255],
                radial_center: [232, 241, 240, 250],
                radial_text: [18, 23, 25, 255],
                radial_muted: [80, 91, 96, 255],
                halo: [13, 138, 114, 255],
            },
            (ThemePreset::Tactile, true) => Self {
                preset,
                dark,
                bg: 0x151412,
                sidebar: 0x191715,
                card: 0x1d1b18,
                popover: 0x25221e,
                input: 0x171513,
                border: 0x312e29,
                hover: 0x272420,
                fg: 0xf2efe9,
                muted: 0xa8a095,
                accent: 0xde7838,
                accent_hover: 0xc9682c,
                accent_active: 0xb25a24,
                accent_fg: 0x1d0d03,
                ok: 0x3fbf7f,
                nav_active_bg: 0x2d231b,
                nav_active_fg: 0xfff7ef,
                switch_off: 0x36322c,
                radius: 6.0,
                logo_bg: 0x24211d,
                logo_fg: 0xf5f2ec,
                radial_base: [27, 25, 22, 238],
                radial_border: [245, 240, 232, 36],
                radial_active: [222, 120, 56, 248],
                radial_tile_active: [109, 65, 36, 255],
                radial_center: [19, 18, 16, 248],
                radial_text: [242, 239, 233, 255],
                radial_muted: [168, 160, 149, 255],
                halo: [222, 120, 56, 255],
            },
            (ThemePreset::Tactile, false) => Self {
                preset,
                dark,
                bg: 0xf4f1ea,
                sidebar: 0xebe6dc,
                card: 0xfcfbf7,
                popover: 0xffffff,
                input: 0xffffff,
                border: 0xdad4c7,
                hover: 0xe5dfd3,
                fg: 0x1d1a17,
                muted: 0x625b51,
                accent: 0xc85a17,
                accent_hover: 0xb14f13,
                accent_active: 0x994410,
                accent_fg: 0xffffff,
                ok: 0x16a34a,
                nav_active_bg: 0xf6e3d4,
                nav_active_fg: 0x9a3f0f,
                switch_off: 0xd0c9bc,
                radius: 6.0,
                logo_bg: 0x2a2420,
                logo_fg: 0xfaf7f1,
                radial_base: [250, 248, 243, 244],
                radial_border: [28, 25, 23, 38],
                radial_active: [200, 90, 23, 248],
                radial_tile_active: [235, 201, 177, 255],
                radial_center: [239, 234, 224, 250],
                radial_text: [29, 26, 23, 255],
                radial_muted: [98, 91, 81, 255],
                halo: [200, 90, 23, 255],
            },
            (ThemePreset::Fluent, true) => Self {
                preset,
                dark,
                bg: 0x18191e,
                sidebar: 0x191b20,
                card: 0x202228,
                popover: 0x252830,
                input: 0x1b1d22,
                border: 0x32353f,
                hover: 0x2a2d35,
                fg: 0xf3f4f7,
                muted: 0xa4a9b6,
                accent: 0x7aa7e8,
                accent_hover: 0x6a97dc,
                accent_active: 0x5a87cc,
                accent_fg: 0x0c1a2e,
                ok: 0x7aa7e8,
                nav_active_bg: 0x262c38,
                nav_active_fg: 0xf4f7fc,
                switch_off: 0x3a3e49,
                radius: 10.0,
                logo_bg: 0x242a35,
                logo_fg: 0xf4f7fb,
                radial_base: [32, 34, 40, 238],
                radial_border: [255, 255, 255, 34],
                radial_active: [122, 167, 232, 248],
                radial_tile_active: [73, 94, 126, 255],
                radial_center: [23, 25, 29, 248],
                radial_text: [243, 244, 247, 255],
                radial_muted: [164, 169, 182, 255],
                halo: [122, 167, 232, 255],
            },
            (ThemePreset::Fluent, false) => Self {
                preset,
                dark,
                bg: 0xf4f5f8,
                sidebar: 0xedeff4,
                card: 0xffffff,
                popover: 0xffffff,
                input: 0xffffff,
                border: 0xdde0e8,
                hover: 0xe3e7ee,
                fg: 0x151820,
                muted: 0x555c6b,
                accent: 0x315eb8,
                accent_hover: 0x2950a0,
                accent_active: 0x214387,
                accent_fg: 0xffffff,
                ok: 0x315eb8,
                nav_active_bg: 0xe1e8f6,
                nav_active_fg: 0x274c98,
                switch_off: 0xcdd3df,
                radius: 10.0,
                logo_bg: 0x1c2740,
                logo_fg: 0xffffff,
                radial_base: [247, 249, 252, 244],
                radial_border: [15, 23, 42, 34],
                radial_active: [49, 94, 184, 248],
                radial_tile_active: [199, 212, 236, 255],
                radial_center: [232, 238, 247, 250],
                radial_text: [21, 24, 32, 255],
                radial_muted: [85, 92, 107, 255],
                halo: [49, 94, 184, 255],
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
    let pix = logo_a_pixmap(size, &pal).context("绘制托盘图标失败")?;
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
