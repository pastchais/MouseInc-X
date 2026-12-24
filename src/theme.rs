use crate::config::{AccentColor, Config, ThemeAppearance, ThemeConfig, ThemePreset};
use anyhow::{Context, Result, ensure};
#[cfg(feature = "settings-ui")]
use std::sync::Mutex;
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
    pub surface_1: u32,
    pub surface_2: u32,
    pub surface_3: u32,
    pub sidebar_mica_alpha: f32,
    pub titlebar_mica_alpha: f32,
    pub card_highlight: [u8; 4],
    pub overlay_radius: f32,
    pub motion_fast_ms: u64,
    pub motion_ms: u64,
}

#[cfg(feature = "settings-ui")]
static ACTIVE_PALETTE: Mutex<Option<BrandPalette>> = Mutex::new(None);

/// 记录当前生效调色板，供不持有 Settings 的通用控件读取深色高光等 token。
#[cfg(feature = "settings-ui")]
pub fn set_active_palette(palette: BrandPalette) {
    if let Ok(mut active) = ACTIVE_PALETTE.lock() {
        *active = Some(palette);
    }
}

#[cfg(feature = "settings-ui")]
pub fn active_palette() -> Option<BrandPalette> {
    ACTIVE_PALETTE.lock().ok().and_then(|active| *active)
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

impl AccentColor {
    #[cfg(feature = "settings-ui")]
    pub const ALL: [Self; 8] = [
        Self::Blue,
        Self::Violet,
        Self::Purple,
        Self::Rose,
        Self::Orange,
        Self::Green,
        Self::Cyan,
        Self::Slate,
    ];

    #[cfg(any(feature = "settings-ui", test))]
    pub fn label(self) -> &'static str {
        match self {
            Self::Blue => "蓝色",
            Self::Violet => "蓝紫色",
            Self::Purple => "紫色",
            Self::Rose => "玫红色",
            Self::Orange => "橙色",
            Self::Green => "绿色",
            Self::Cyan => "青色",
            Self::Slate => "石板灰",
        }
    }

    pub fn rgb(self, dark: bool) -> u32 {
        let (light, night) = match self {
            Self::Blue => (0x3467d6, 0x83aaff),
            Self::Violet => (0x7052c8, 0xb59aff),
            Self::Purple => (0x9944a1, 0xe59def),
            Self::Rose => (0xbf395e, 0xff98ae),
            Self::Orange => (0xb05211, 0xffac6c),
            Self::Green => (0x087b68, 0x56d5b8),
            Self::Cyan => (0x087592, 0x70cbe7),
            Self::Slate => (0x53637d, 0xb2bfd4),
        };
        if dark { night } else { light }
    }
}

fn mix(base: u32, tint: u32, percent: u32) -> u32 {
    let channel = |shift: u32| {
        let from = (base >> shift) & 255;
        let to = (tint >> shift) & 255;
        ((from * (100 - percent) + to * percent) / 100) << shift
    };
    channel(16) | channel(8) | channel(0)
}

impl BrandPalette {
    pub fn for_preset(preset: ThemePreset, dark: bool) -> Self {
        match (preset, dark) {
            (ThemePreset::Graphite, true) => Self {
                preset,
                dark,
                bg: 0x1d2225,
                sidebar: 0x171b1e,
                card: 0x23292c,
                popover: 0x1b1f25,
                input: 0x111317,
                border: 0x343f43,
                hover: 0x2b3337,
                fg: 0xedf0f2,
                muted: 0xa3abb6,
                accent: 0x18b89b,
                accent_hover: 0x14a58a,
                accent_active: 0x10917a,
                accent_fg: 0x05231e,
                ok: 0x18b89b,
                nav_active_bg: 0x163632,
                nav_active_fg: 0xf0fbf8,
                switch_off: 0x333b47,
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
                surface_1: 0x1d2225,
                surface_2: 0x23292c,
                surface_3: 0x2a3236,
                sidebar_mica_alpha: 0.72,
                titlebar_mica_alpha: 0.60,
                card_highlight: [255, 255, 255, 22],
                overlay_radius: 12.0,
                motion_fast_ms: 120,
                motion_ms: 180,
            },
            (ThemePreset::Graphite, false) => Self {
                preset,
                dark,
                bg: 0xffffff,
                sidebar: 0xf4f8f7,
                card: 0xffffff,
                popover: 0xffffff,
                input: 0xffffff,
                border: 0xd6dedf,
                hover: 0xe2eaea,
                fg: 0x121719,
                muted: 0x4a565b,
                accent: 0x0b7f69,
                accent_hover: 0x096d5a,
                accent_active: 0x085c4d,
                accent_fg: 0xffffff,
                ok: 0x0b7f69,
                nav_active_bg: 0xdcf0ec,
                nav_active_fg: 0x0a6a5a,
                switch_off: 0xc3cdcf,
                radius: 8.0,
                logo_bg: 0x102b27,
                logo_fg: 0xffffff,
                radial_base: [247, 250, 250, 244],
                radial_border: [18, 23, 25, 30],
                radial_active: [11, 127, 105, 248],
                radial_tile_active: [191, 223, 217, 255],
                radial_center: [232, 241, 240, 250],
                radial_text: [18, 23, 25, 255],
                radial_muted: [80, 91, 96, 255],
                halo: [11, 127, 105, 255],
                surface_1: 0xffffff,
                surface_2: 0xffffff,
                surface_3: 0xf7fafa,
                sidebar_mica_alpha: 0.80,
                titlebar_mica_alpha: 0.68,
                card_highlight: [255, 255, 255, 0],
                overlay_radius: 12.0,
                motion_fast_ms: 120,
                motion_ms: 180,
            },
            (ThemePreset::Tactile, true) => Self {
                preset,
                dark,
                bg: 0x22201d,
                sidebar: 0x1b1916,
                card: 0x292621,
                popover: 0x25221e,
                input: 0x171513,
                border: 0x3a3630,
                hover: 0x2c2824,
                fg: 0xf2efe9,
                muted: 0xb0a89c,
                accent: 0xde7838,
                accent_hover: 0xc9682c,
                accent_active: 0xb25a24,
                accent_fg: 0x1d0d03,
                ok: 0x3fbf7f,
                nav_active_bg: 0x32271e,
                nav_active_fg: 0xfff7ef,
                switch_off: 0x3d3832,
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
                surface_1: 0x22201d,
                surface_2: 0x292621,
                surface_3: 0x312d28,
                sidebar_mica_alpha: 0.74,
                titlebar_mica_alpha: 0.62,
                card_highlight: [255, 255, 255, 20],
                overlay_radius: 10.0,
                motion_fast_ms: 130,
                motion_ms: 190,
            },
            (ThemePreset::Tactile, false) => Self {
                preset,
                dark,
                bg: 0xfffdf8,
                sidebar: 0xf6f3ed,
                card: 0xfcfbf7,
                popover: 0xffffff,
                input: 0xffffff,
                border: 0xd3ccbe,
                hover: 0xe0d9cb,
                fg: 0x1d1a17,
                muted: 0x5b544a,
                accent: 0xbc5315,
                accent_hover: 0xa94a12,
                accent_active: 0x933f0e,
                accent_fg: 0xffffff,
                ok: 0x0f7a37,
                nav_active_bg: 0xf5e0cf,
                nav_active_fg: 0x9a3f0f,
                switch_off: 0xc7bfb1,
                radius: 6.0,
                logo_bg: 0x2a2420,
                logo_fg: 0xfaf7f1,
                radial_base: [250, 248, 243, 244],
                radial_border: [28, 25, 23, 38],
                radial_active: [188, 83, 21, 248],
                radial_tile_active: [235, 201, 177, 255],
                radial_center: [239, 234, 224, 250],
                radial_text: [29, 26, 23, 255],
                radial_muted: [98, 91, 81, 255],
                halo: [188, 83, 21, 255],
                surface_1: 0xfffdf8,
                surface_2: 0xfcfbf7,
                surface_3: 0xf7f3ec,
                sidebar_mica_alpha: 0.82,
                titlebar_mica_alpha: 0.70,
                card_highlight: [255, 255, 255, 0],
                overlay_radius: 10.0,
                motion_fast_ms: 130,
                motion_ms: 190,
            },
            (ThemePreset::Fluent, true) => Self {
                preset,
                dark,
                bg: 0x202329,
                sidebar: 0x191c22,
                card: 0x262a32,
                popover: 0x2b3039,
                input: 0x262a32,
                border: 0x393f4b,
                hover: 0x303641,
                fg: 0xe7edf7,
                muted: 0x9ba8bc,
                accent: AccentColor::Blue.rgb(true),
                accent_hover: 0x96b7ff,
                accent_active: 0x7398ed,
                accent_fg: 0x0c1a2e,
                ok: 0x55c997,
                nav_active_bg: 0x293b59,
                nav_active_fg: 0xa6c5ff,
                switch_off: 0x454c59,
                radius: 7.0,
                logo_bg: 0x293c60,
                logo_fg: 0xf4f7fb,
                radial_base: [32, 34, 40, 238],
                radial_border: [255, 255, 255, 34],
                radial_active: [131, 170, 255, 248],
                radial_tile_active: [73, 94, 126, 255],
                radial_center: [23, 25, 29, 248],
                radial_text: [243, 244, 247, 255],
                radial_muted: [164, 169, 182, 255],
                halo: [131, 170, 255, 255],
                surface_1: 0x202329,
                surface_2: 0x262a32,
                surface_3: 0x2e333d,
                sidebar_mica_alpha: 0.68,
                titlebar_mica_alpha: 0.55,
                card_highlight: [255, 255, 255, 22],
                overlay_radius: 11.0,
                motion_fast_ms: 100,
                motion_ms: 160,
            },
            (ThemePreset::Fluent, false) => Self {
                preset,
                dark,
                bg: 0xffffff,
                sidebar: 0xf5f7fa,
                card: 0xffffff,
                popover: 0xffffff,
                input: 0xffffff,
                border: 0xdfe5ee,
                hover: 0xe9eef6,
                fg: 0x202c40,
                muted: 0x607088,
                accent: AccentColor::Blue.rgb(false),
                accent_hover: 0x2b5dc5,
                accent_active: 0x214da7,
                accent_fg: 0xffffff,
                ok: 0x22835d,
                nav_active_bg: 0xe0eafd,
                nav_active_fg: 0x2859ba,
                switch_off: 0xcad3e0,
                radius: 7.0,
                logo_bg: 0x192946,
                logo_fg: 0xffffff,
                radial_base: [247, 249, 252, 244],
                radial_border: [15, 23, 42, 34],
                radial_active: [52, 103, 214, 248],
                radial_tile_active: [199, 212, 236, 255],
                radial_center: [232, 238, 247, 250],
                radial_text: [21, 24, 32, 255],
                radial_muted: [85, 92, 107, 255],
                halo: [52, 103, 214, 255],
                surface_1: 0xffffff,
                surface_2: 0xffffff,
                surface_3: 0xf3f6fb,
                sidebar_mica_alpha: 0.76,
                titlebar_mica_alpha: 0.64,
                card_highlight: [255, 255, 255, 0],
                overlay_radius: 11.0,
                motion_fast_ms: 100,
                motion_ms: 160,
            },
        }
    }

    pub fn for_theme(cfg: &ThemeConfig, dark: bool) -> Self {
        let mut palette = Self::for_preset(cfg.preset, dark);
        let Some(choice) = cfg.accent_color else {
            return palette;
        };
        let accent = choice.rgb(dark);
        if palette.accent == accent {
            return palette;
        }
        let [red, green, blue] = hex_rgb(accent);
        palette.accent = accent;
        palette.accent_hover = mix(accent, if dark { 0xffffff } else { 0 }, 9);
        palette.accent_active = mix(accent, 0, 16);
        palette.nav_active_bg = mix(palette.sidebar, accent, if dark { 23 } else { 12 });
        palette.nav_active_fg = mix(accent, palette.fg, 16);
        palette.halo = [red, green, blue, 255];
        palette.radial_active = [red, green, blue, 248];
        let [red, green, blue] = hex_rgb(mix(palette.bg, accent, if dark { 40 } else { 23 }));
        palette.radial_tile_active = [red, green, blue, 255];
        palette
    }

    pub fn pointer_halo(&self, cfg: &crate::config::PointerConfig) -> [u8; 4] {
        let Some(choice) = cfg.halo_color else {
            return self.halo;
        };
        let [red, green, blue] = hex_rgb(choice.rgb(self.dark));
        [red, green, blue, 255]
    }

    pub fn resolve(cfg: &ThemeConfig) -> Self {
        Self::for_theme(cfg, is_dark(cfg))
    }

    pub fn radial(cfg: &Config) -> Self {
        let dark = if cfg.theme.sync_overlays {
            is_dark(&cfg.theme)
        } else {
            !cfg.radial.light_theme
        };
        Self::for_theme(&cfg.theme, dark)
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
    fn custom_colors_are_optional_and_pointer_overrides_stay_local() -> Result<()> {
        let mut cfg = Config::default();
        let original = serde_json::to_value(&cfg)?;
        assert!(original["theme"].get("accent_color").is_none());
        assert!(original["pointer"].get("halo_color").is_none());
        cfg = serde_json::from_value(original)?;
        for dark in [false, true] {
            let mut theme = ThemeConfig::default();
            let default = BrandPalette::for_theme(&theme, dark);
            theme.accent_color = Some(AccentColor::Blue);
            let blue = BrandPalette::for_theme(&theme, dark);
            assert_eq!(blue.radial_tile_active, default.radial_tile_active);
            theme.preset = ThemePreset::Graphite;
            theme.accent_color = Some(AccentColor::Rose);
            let palette = BrandPalette::for_theme(&theme, dark);
            assert_eq!(palette.accent, AccentColor::Rose.rgb(dark));
            assert_eq!(palette.pointer_halo(&cfg.pointer), palette.halo);
            cfg.pointer.halo_color = Some(AccentColor::Green);
            assert_eq!(
                palette.pointer_halo(&cfg.pointer)[..3],
                hex_rgb(AccentColor::Green.rgb(dark))
            );
            assert_eq!(palette.halo[..3], hex_rgb(palette.accent));
            let restored: ThemeConfig = serde_json::from_value(serde_json::to_value(&theme)?)?;
            assert_eq!(restored, theme);
            cfg.pointer.halo_color = None;
        }
        Ok(())
    }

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

    fn luminance(hex: u32) -> f64 {
        let [r, g, b] = hex_rgb(hex);
        let channel = |value: u8| {
            let v = f64::from(value) / 255.0;
            if v <= 0.039_28 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
    }

    fn contrast(fg: u32, bg: u32) -> f64 {
        let (a, b) = (luminance(fg), luminance(bg));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn preset_palettes_meet_wcag_contrast_floors() {
        for preset in ThemePreset::ALL {
            for dark in [false, true] {
                let p = BrandPalette::for_preset(preset, dark);
                let label = format!("{preset:?} dark={dark}");
                for (name, ratio) in [
                    ("fg/bg", contrast(p.fg, p.bg)),
                    ("fg/sidebar", contrast(p.fg, p.sidebar)),
                    ("fg/card", contrast(p.fg, p.card)),
                ] {
                    assert!(ratio >= 7.0, "{label} {name} {ratio:.2} < 7.0");
                }
                for (name, ratio) in [
                    ("muted/bg", contrast(p.muted, p.bg)),
                    ("muted/sidebar", contrast(p.muted, p.sidebar)),
                    ("muted/card", contrast(p.muted, p.card)),
                    ("nav_active", contrast(p.nav_active_fg, p.nav_active_bg)),
                    ("accent_fg/accent", contrast(p.accent_fg, p.accent)),
                    ("accent/bg", contrast(p.accent, p.bg)),
                    ("ok/bg", contrast(p.ok, p.bg)),
                ] {
                    assert!(ratio >= 4.5, "{label} {name} {ratio:.2} < 4.5");
                }
                assert!(p.surface_1 != 0 && p.surface_2 != 0 && p.surface_3 != 0);
                assert!((0.0..=1.0).contains(&p.sidebar_mica_alpha));
                assert!((0.0..=1.0).contains(&p.titlebar_mica_alpha));
                assert!(p.sidebar_mica_alpha > p.titlebar_mica_alpha);
                if dark {
                    assert!(p.card_highlight[3] > 0 && p.card_highlight[3] <= 32);
                } else {
                    assert_eq!(p.card_highlight[3], 0);
                }
                assert!(p.overlay_radius >= p.radius);
                assert!(p.motion_ms > p.motion_fast_ms && p.motion_fast_ms > 0);
            }
        }
    }

    #[test]
    fn accent_overrides_keep_readable_contrast() {
        let choices = [
            AccentColor::Blue,
            AccentColor::Violet,
            AccentColor::Purple,
            AccentColor::Rose,
            AccentColor::Orange,
            AccentColor::Green,
            AccentColor::Cyan,
            AccentColor::Slate,
        ];
        for preset in ThemePreset::ALL {
            for dark in [false, true] {
                for choice in choices {
                    let theme = ThemeConfig {
                        preset,
                        accent_color: Some(choice),
                        ..ThemeConfig::default()
                    };
                    let p = BrandPalette::for_theme(&theme, dark);
                    let ratio = contrast(p.accent_fg, p.accent);
                    assert!(
                        ratio >= 4.5,
                        "{preset:?} {choice:?} dark={dark} accent contrast {ratio:.2}"
                    );
                    let nav = contrast(p.nav_active_fg, p.nav_active_bg);
                    assert!(
                        nav >= 4.5,
                        "{preset:?} {choice:?} dark={dark} nav contrast {nav:.2}"
                    );
                }
            }
        }
    }
}
