use anyhow::{Context, Result, ensure};
use std::cell::RefCell;
use tiny_skia::Pixmap;
use windows::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

const MAX_DIB_DIM: i32 = 16384;
const LARGE_BUFFER_BYTES: usize = 256 * 1024;

pub struct Dib {
    pub dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    len: usize,
    width: i32,
    height: i32,
}
impl Dib {
    pub fn new(w: i32, h: i32) -> Result<Self> {
        ensure!(
            w > 0 && h > 0 && w <= MAX_DIB_DIM && h <= MAX_DIB_DIM,
            "无效 DIB 尺寸"
        );
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biBitCount: 32,
                biPlanes: 1,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let mut data = std::ptr::null_mut();
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut data, None, 0)?;
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                let _ = DeleteObject(bitmap.into());
                anyhow::bail!("CreateCompatibleDC");
            }
            let old = SelectObject(dc, bitmap.into());
            if old.is_invalid() {
                let _ = DeleteDC(dc);
                let _ = DeleteObject(bitmap.into());
                anyhow::bail!("SelectObject");
            }
            Ok(Self {
                dc,
                bitmap,
                old,
                bits: data.cast(),
                len: (w as usize) * (h as usize) * 4,
                width: w,
                height: h,
            })
        }
    }
    pub fn pixels(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len) }
    }
    fn copy_pixmap(&mut self, pix: &Pixmap, w: usize, h: usize) {
        let cap_w = self.width as usize;
        let dst_all = self.pixels();
        let src_all = pix.data();
        if w == cap_w && pix.width() as usize == w {
            let byte_len = w * h * 4;
            copy_rgba_to_bgra(&mut dst_all[..byte_len], &src_all[..byte_len]);
            return;
        }
        let src_stride = pix.width() as usize * 4;
        let copy_bytes = w * 4;
        let dst_stride = cap_w * 4;
        for row in 0..h {
            let dst_row = &mut dst_all[row * dst_stride..row * dst_stride + copy_bytes];
            let src_row = &src_all[row * src_stride..row * src_stride + copy_bytes];
            copy_rgba_to_bgra(dst_row, src_row);
        }
    }
}

pub(crate) fn copy_rgba_to_bgra(destination: &mut [u8], source: &[u8]) {
    let (source_blocks, source_tail) = source.as_chunks::<16>();
    let (destination_blocks, destination_tail) = destination.as_chunks_mut::<16>();
    for (source, destination) in source_blocks.iter().zip(destination_blocks) {
        destination[0] = source[2];
        destination[1] = source[1];
        destination[2] = source[0];
        destination[3] = source[3];
        destination[4] = source[6];
        destination[5] = source[5];
        destination[6] = source[4];
        destination[7] = source[7];
        destination[8] = source[10];
        destination[9] = source[9];
        destination[10] = source[8];
        destination[11] = source[11];
        destination[12] = source[14];
        destination[13] = source[13];
        destination[14] = source[12];
        destination[15] = source[15];
    }
    for (source, destination) in source_tail
        .as_chunks::<4>()
        .0
        .iter()
        .zip(destination_tail.as_chunks_mut::<4>().0)
    {
        destination.copy_from_slice(&[source[2], source[1], source[0], source[3]]);
    }
}
impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

#[derive(Default)]
struct OverlayBuffer {
    dib: Option<Dib>,
    content: SIZE,
    direct: bool,
    grow_step: i32,
}

impl OverlayBuffer {
    fn with_grow_step(grow_step: i32) -> Self {
        Self {
            dib: None,
            content: SIZE::default(),
            direct: false,
            grow_step,
        }
    }

    fn ensure_capacity(&mut self, req: SIZE) -> Result<&mut Dib> {
        let needs_alloc = self
            .dib
            .as_ref()
            .is_none_or(|dib| dib.width < req.cx || dib.height < req.cy);
        if needs_alloc {
            let (alloc_w, alloc_h) = if self.grow_step > 1 {
                let step = self.grow_step;
                let prev_w = self.dib.as_ref().map_or(0, |d| d.width);
                let prev_h = self.dib.as_ref().map_or(0, |d| d.height);
                let round_up = |v: i32| ((v + step - 1) / step * step).min(MAX_DIB_DIM);
                (round_up(req.cx.max(prev_w)), round_up(req.cy.max(prev_h)))
            } else {
                (req.cx, req.cy)
            };
            self.dib = Some(Dib::new(alloc_w, alloc_h)?);
        }
        Ok(self.dib.as_mut().unwrap())
    }
}

pub struct Overlay(pub HWND, RefCell<OverlayBuffer>);

pub(crate) fn raise_topmost(window: HWND) -> Result<()> {
    unsafe {
        SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )?;
    }
    Ok(())
}

impl Overlay {
    pub(crate) fn raise_topmost(&self) -> Result<()> {
        raise_topmost(self.0)
    }

    #[cfg(feature = "settings-ui")]
    pub(crate) fn interactive() -> Result<Self> {
        let flags = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        Ok(Self(
            crate::app::window(flags)?,
            RefCell::new(OverlayBuffer::default()),
        ))
    }
    pub fn new(transparent: bool) -> Result<Self> {
        let mut flags = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if transparent {
            flags |= WS_EX_TRANSPARENT;
        }
        Ok(Self(
            crate::app::window(flags)?,
            RefCell::new(OverlayBuffer::default()),
        ))
    }
    /// 按需扩容复用 DIB（如手势轨迹每帧增长），消除高频 CreateDIBSection 分配。
    pub(crate) fn new_reusable(transparent: bool, grow_step: i32) -> Result<Self> {
        let mut flags = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if transparent {
            flags |= WS_EX_TRANSPARENT;
        }
        Ok(Self(
            crate::app::window(flags)?,
            RefCell::new(OverlayBuffer::with_grow_step(grow_step)),
        ))
    }
    /// 使用自定义窗口过程创建的分层 HWND 包装成 Overlay。
    pub(crate) fn with_hwnd(hwnd: HWND) -> Self {
        Self(hwnd, RefCell::new(OverlayBuffer::default()))
    }
    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.0, SW_HIDE);
        }
        let mut buffer = self.1.borrow_mut();
        buffer.direct = false;
        if buffer
            .dib
            .as_ref()
            .is_some_and(|dib| dib.len >= LARGE_BUFFER_BYTES)
        {
            buffer.dib = None;
            buffer.content = SIZE::default();
        }
    }
    pub fn release_buffer(&self) {
        let mut buffer = self.1.borrow_mut();
        buffer.dib = None;
        buffer.direct = false;
        buffer.content = SIZE::default();
    }
    pub(crate) fn paint_bgra<T>(
        &self,
        size: SIZE,
        paint: impl FnOnce(tiny_skia::PixmapMut<'_>, bool) -> Result<T>,
    ) -> Result<T> {
        let mut buffer = self.1.borrow_mut();
        let resized = buffer
            .dib
            .as_ref()
            .is_none_or(|dib| dib.width != size.cx || dib.height != size.cy);
        let reset = resized || !buffer.direct;
        buffer.direct = false;
        buffer.content = SIZE::default();
        if resized {
            buffer.dib = Some(Dib::new(size.cx, size.cy)?);
        }
        let dib = buffer.dib.as_mut().context("缺少分层位图")?;
        let target = tiny_skia::PixmapMut::from_bytes(dib.pixels(), size.cx as u32, size.cy as u32)
            .context("无法映射分层位图")?;
        let result = paint(target, reset)?;
        buffer.content = size;
        buffer.direct = true;
        Ok(result)
    }

    pub(crate) fn alpha_at(&self, column: u32, row: u32) -> Option<u8> {
        let mut buffer = self.1.borrow_mut();
        if column >= buffer.content.cx as u32 || row >= buffer.content.cy as u32 {
            return None;
        }
        let dib = buffer.dib.as_mut()?;
        let offset = (row as usize * dib.width as usize + column as usize) * 4 + 3;
        dib.pixels().get(offset).copied()
    }

    pub fn allocated_bytes(&self) -> usize {
        self.1.borrow().dib.as_ref().map_or(0, |dib| dib.len)
    }
    /// 将 Pixmap 像素上传至内部 DIB（按需扩容复用），不提交屏幕更新。
    pub fn upload(&self, pix: &Pixmap) -> Result<()> {
        self.upload_region(pix, pix.width(), pix.height())
    }
    pub(crate) fn upload_region(&self, pix: &Pixmap, width: u32, height: u32) -> Result<()> {
        ensure!(
            width > 0 && height > 0 && width <= pix.width() && height <= pix.height(),
            "无效叠层上传区域"
        );
        let size = SIZE {
            cx: width as i32,
            cy: height as i32,
        };
        let mut buffer = self.1.borrow_mut();
        let dib = buffer.ensure_capacity(size)?;
        dib.copy_pixmap(pix, width as usize, height as usize);
        buffer.direct = false;
        buffer.content = size;
        Ok(())
    }
    /// 仅更新分层窗口位置与全局不透明度，零像素拷贝与重绘。
    pub fn present(&self, x: i32, y: i32, alpha: u8) -> Result<()> {
        self.present_region(x, y, alpha, None)
    }

    pub(crate) fn present_region(
        &self,
        x: i32,
        y: i32,
        alpha: u8,
        dirty: Option<RECT>,
    ) -> Result<()> {
        let buffer = self.1.borrow();
        let Some(dib) = buffer.dib.as_ref() else {
            return Ok(());
        };
        let size = buffer.content;
        if size.cx <= 0 || size.cy <= 0 {
            return Ok(());
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
            BlendFlags: 0,
        };
        unsafe {
            let destination = POINT { x, y };
            let source = POINT::default();
            if let Some(rect) = dirty {
                ensure!(
                    rect.left >= 0
                        && rect.top >= 0
                        && rect.right <= size.cx
                        && rect.bottom <= size.cy
                        && rect.left < rect.right
                        && rect.top < rect.bottom,
                    "无效分层窗口更新范围"
                );
                let update = UPDATELAYEREDWINDOWINFO {
                    cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                    pptDst: &destination,
                    psize: &size,
                    hdcSrc: dib.dc,
                    pptSrc: &source,
                    pblend: &blend,
                    dwFlags: ULW_ALPHA,
                    prcDirty: &rect,
                    ..Default::default()
                };
                UpdateLayeredWindowIndirect(self.0, &update)
                    .ok()
                    .context("局部更新分层窗口")?;
            } else {
                UpdateLayeredWindow(
                    self.0,
                    None,
                    Some(&destination),
                    Some(&size),
                    Some(dib.dc),
                    Some(&source),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )?;
            }
            raise_topmost(self.0)?;
            if !IsWindowVisible(self.0).as_bool() {
                let _ = ShowWindow(self.0, SW_SHOWNOACTIVATE);
            }
        }
        Ok(())
    }
    pub fn show(&self, pix: &Pixmap, x: i32, y: i32, alpha: u8) -> Result<()> {
        self.upload(pix)?;
        self.present(x, y, alpha)
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
