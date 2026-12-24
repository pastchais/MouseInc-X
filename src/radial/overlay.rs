use anyhow::{Result, ensure};
use std::cell::RefCell;
use tiny_skia::Pixmap;
use windows::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

const MAX_DIB_DIM: i32 = 16384;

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
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.len)
        }
    }
    fn copy_pixmap(&mut self, pix: &Pixmap) {
        let w = pix.width() as usize;
        let h = pix.height() as usize;
        let cap_w = self.width as usize;
        let dst_all = self.pixels();
        let src_all = pix.data();
        if w == cap_w {
            let byte_len = w * h * 4;
            for (out, src) in dst_all[..byte_len]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_all.as_chunks::<4>().0)
            {
                out.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
            }
            return;
        }
        let src_stride = w * 4;
        let dst_stride = cap_w * 4;
        for row in 0..h {
            let dst_row = &mut dst_all[row * dst_stride..row * dst_stride + src_stride];
            let src_row = &src_all[row * src_stride..(row + 1) * src_stride];
            for (out, src) in dst_row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_row.as_chunks::<4>().0)
            {
                out.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
            }
        }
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
    grow_step: i32,
}

impl OverlayBuffer {
    fn with_grow_step(grow_step: i32) -> Self {
        Self {
            dib: None,
            content: SIZE::default(),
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
    }
    /// 将 Pixmap 像素上传至内部 DIB（按需扩容复用），不提交屏幕更新。
    pub fn upload(&self, pix: &Pixmap) -> Result<()> {
        let size = SIZE {
            cx: pix.width() as i32,
            cy: pix.height() as i32,
        };
        let mut buffer = self.1.borrow_mut();
        let dib = buffer.ensure_capacity(size)?;
        dib.copy_pixmap(pix);
        buffer.content = size;
        Ok(())
    }
    /// 仅更新分层窗口位置与全局不透明度，零像素拷贝与重绘。
    pub fn present(&self, x: i32, y: i32, alpha: u8) -> Result<()> {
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
            UpdateLayeredWindow(
                self.0,
                None,
                Some(&POINT { x, y }),
                Some(&size),
                Some(dib.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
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
