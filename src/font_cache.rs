use ab_glyph::{Font, FontRef, GlyphId, PxScale, point};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use tiny_skia::{Color, Pixmap};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
        PAGE_READONLY, UnmapViewOfFile,
    },
};

const GLYPH_CACHE_LIMIT: usize = 2 * 1024 * 1024;

static NEXT_FONT_ID: AtomicU64 = AtomicU64::new(1);
static FONT_FILES: OnceLock<Mutex<HashMap<PathBuf, Weak<MappedFont>>>> = OnceLock::new();
static GLYPH_CACHE: OnceLock<Mutex<GlyphCache>> = OnceLock::new();

struct MappedFont {
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
    id: u64,
}

unsafe impl Send for MappedFont {}
unsafe impl Sync for MappedFont {}

impl Drop for MappedFont {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
        }
    }
}

#[derive(Clone)]
pub(crate) struct FontFile {
    mapped: Arc<MappedFont>,
}

impl FontFile {
    pub(crate) fn open(path: PathBuf) -> Result<Self> {
        let path = std::fs::canonicalize(path).context("解析字体路径失败")?;
        let files = FONT_FILES.get_or_init(|| Mutex::new(HashMap::new()));
        let mut files = files
            .lock()
            .map_err(|_| anyhow::anyhow!("字体映射缓存锁已损坏"))?;
        if let Some(mapped) = files.get(&path).and_then(Weak::upgrade) {
            return Ok(Self { mapped });
        }
        files.retain(|_, mapped| mapped.strong_count() != 0);
        let mapped = Arc::new(map_font(&path)?);
        files.insert(path, Arc::downgrade(&mapped));
        Ok(Self { mapped })
    }

    pub(crate) fn load_system() -> Result<Self> {
        let dir = PathBuf::from(std::env::var_os("WINDIR").context("WINDIR")?).join("Fonts");
        for name in [
            "msyh.ttc",
            "msyh.ttf",
            "simhei.ttf",
            "simsun.ttc",
            "msjh.ttc",
        ] {
            let Ok(font) = Self::open(dir.join(name)) else {
                continue;
            };
            if font.face().is_ok_and(|face| face.glyph_id('手').0 != 0) {
                return Ok(font);
            }
        }
        anyhow::bail!("未找到可用的系统中文字体")
    }

    pub(crate) fn face(&self) -> Result<FontRef<'_>> {
        let data = unsafe {
            std::slice::from_raw_parts(self.mapped.view.Value.cast::<u8>(), self.mapped.len)
        };
        Ok(FontRef::try_from_slice_and_index(data, 0)?)
    }

    pub(crate) fn id(&self) -> u64 {
        self.mapped.id
    }
}

fn map_font(path: &Path) -> Result<MappedFont> {
    let file = File::open(path)?;
    let len = file.metadata()?.len() as usize;
    ensure!(len > 0 && len <= isize::MAX as usize, "无效字体大小");
    unsafe {
        let mapping = CreateFileMappingW(
            HANDLE(file.as_raw_handle()),
            None,
            PAGE_READONLY,
            0,
            0,
            None,
        )?;
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, len);
        let _ = CloseHandle(mapping);
        ensure!(!view.Value.is_null(), "无法映射字体文件");
        Ok(MappedFont {
            view,
            len,
            id: NEXT_FONT_ID.fetch_add(1, Ordering::Relaxed),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct GlyphKey {
    font_id: u64,
    glyph_id: u16,
    px_tenths: u32,
}

struct GlyphBitmap {
    min_x: i32,
    min_y: i32,
    width: usize,
    height: usize,
    coverage: Vec<u8>,
}

#[derive(Default)]
struct GlyphCache {
    entries: HashMap<GlyphKey, Arc<GlyphBitmap>>,
    lru: VecDeque<GlyphKey>,
    bytes: usize,
}

fn blend_source_over(dst: &mut [u8; 4], rgb: [u8; 4], cov: u8) {
    let sa = (f32::from(cov) / 255.0) * (f32::from(rgb[3]) / 255.0);
    if sa == 0.0 {
        return;
    }
    let inverse_sa = 1.0 - sa;
    let da = f32::from(dst[3]) / 255.0;
    let out_alpha = sa + da * inverse_sa;
    for channel in 0..3 {
        let source = f32::from(rgb[channel]) / 255.0 * sa;
        let destination = f32::from(dst[channel]) / 255.0 * inverse_sa;
        dst[channel] = ((source + destination) * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
}

impl GlyphCache {
    fn get_or_insert(
        &mut self,
        key: GlyphKey,
        create: impl FnOnce() -> GlyphBitmap,
    ) -> Arc<GlyphBitmap> {
        if let Some(bitmap) = self.entries.get(&key).cloned() {
            self.lru.retain(|entry| *entry != key);
            self.lru.push_back(key);
            return bitmap;
        }
        let bitmap = Arc::new(create());
        let size = bitmap.coverage.len();
        if size == 0 || size > GLYPH_CACHE_LIMIT {
            return bitmap;
        }
        while self.bytes + size > GLYPH_CACHE_LIMIT {
            let Some(oldest) = self.lru.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(removed.coverage.len());
            }
        }
        self.bytes += size;
        self.lru.push_back(key);
        self.entries.insert(key, Arc::clone(&bitmap));
        bitmap
    }
}

pub(crate) fn draw_glyph(
    font_id: u64,
    face: &FontRef<'_>,
    pixmap: &mut Pixmap,
    glyph_id: GlyphId,
    scale: PxScale,
    position: (f32, f32),
    color: Color,
) {
    let key = GlyphKey {
        font_id,
        glyph_id: glyph_id.0,
        px_tenths: (scale.x * 10.0).round().max(1.0) as u32,
    };
    let bitmap = {
        let cache = GLYPH_CACHE.get_or_init(|| Mutex::new(GlyphCache::default()));
        let mut cache = cache.lock().expect("字形缓存锁已损坏");
        cache.get_or_insert(key, || create_bitmap(face, glyph_id, scale))
    };
    let origin_x = position.0.floor() as i32 + bitmap.min_x;
    let origin_y = position.1.floor() as i32 + bitmap.min_y;
    let rgb = color.to_color_u8();
    let stride = pixmap.width() as usize;
    let pixmap_height = pixmap.height() as i32;
    let pixels = pixmap.data_mut();
    for glyph_y in 0..bitmap.height {
        let y = origin_y + glyph_y as i32;
        if y < 0 || y >= pixmap_height {
            continue;
        }
        for glyph_x in 0..bitmap.width {
            let x = origin_x + glyph_x as i32;
            if x < 0 || x >= stride as i32 {
                continue;
            }
            let cov = bitmap.coverage[glyph_y * bitmap.width + glyph_x];
            if cov == 0 {
                continue;
            }
            let index = (y as usize * stride + x as usize) * 4;
            let mut dst = pixels[index..index + 4].try_into().unwrap();
            blend_source_over(
                &mut dst,
                [rgb.red(), rgb.green(), rgb.blue(), rgb.alpha()],
                cov,
            );
            pixels[index..index + 4].copy_from_slice(&dst);
        }
    }
}

fn create_bitmap(face: &FontRef<'_>, glyph_id: GlyphId, scale: PxScale) -> GlyphBitmap {
    let glyph = glyph_id.with_scale_and_position(scale, point(0.0, 0.0));
    let Some(outline) = face.outline_glyph(glyph) else {
        return GlyphBitmap {
            min_x: 0,
            min_y: 0,
            width: 0,
            height: 0,
            coverage: Vec::new(),
        };
    };
    let bounds = outline.px_bounds();
    let width = bounds.width().ceil().max(0.0) as usize;
    let height = bounds.height().ceil().max(0.0) as usize;
    let mut coverage = vec![0; width.saturating_mul(height)];
    outline.draw(|x, y, value| {
        let index = y as usize * width + x as usize;
        if let Some(pixel) = coverage.get_mut(index) {
            *pixel = (value * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    });
    GlyphBitmap {
        min_x: bounds.min.x as i32,
        min_y: bounds.min.y as i32,
        width,
        height,
        coverage,
    }
}

pub(crate) fn clear_glyph_cache() {
    if let Some(cache) = GLYPH_CACHE.get() {
        let mut cache = cache.lock().expect("字形缓存锁已损坏");
        *cache = GlyphCache::default();
    }
}

pub(crate) fn glyph_cache_bytes() -> usize {
    GLYPH_CACHE
        .get()
        .map_or(0, |cache| cache.lock().expect("字形缓存锁已损坏").bytes)
}

pub(crate) fn live_mapping_count() -> usize {
    FONT_FILES.get().map_or(0, |files| {
        files
            .lock()
            .expect("字体映射缓存锁已损坏")
            .values()
            .filter(|mapped| mapped.strong_count() != 0)
            .count()
    })
}

#[cfg(test)]
mod tests {
    use super::blend_source_over;

    #[test]
    fn blends_half_alpha_glyph_color_with_premultiplied_source_over() {
        let mut pixel = [20, 40, 60, 255];
        blend_source_over(&mut pixel, [200, 100, 50, 128], 255);
        assert_eq!(pixel, [110, 70, 55, 255]);

        let mut translucent_pixel = [10, 20, 30, 128];
        blend_source_over(&mut translucent_pixel, [200, 100, 50, 128], 128);
        assert_eq!(translucent_pixel, [58, 40, 35, 160]);
    }
}
