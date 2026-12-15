use anyhow::{Result, ensure};
use tiny_skia::Pixmap;
use windows::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

pub struct Dib {
    pub dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    len: usize,
}
impl Dib {
    pub fn new(w: i32, h: i32) -> Result<Self> {
        ensure!(w > 0 && h > 0 && w <= 8192 && h <= 8192, "无效 DIB 尺寸");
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
                len: (w * h * 4) as usize,
            })
        }
    }
    pub fn pixels(&mut self) -> &mut [u8] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.len)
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

pub struct Overlay(pub HWND, std::cell::RefCell<Option<(SIZE, Dib)>>);
impl Overlay {
    #[cfg(feature = "settings-ui")]
    pub(crate) fn interactive() -> Result<Self> {
        let flags = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        Ok(Self(crate::app::window(flags)?, Default::default()))
    }
    pub fn new(transparent: bool) -> Result<Self> {
        let mut flags = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if transparent {
            flags |= WS_EX_TRANSPARENT;
        }
        Ok(Self(crate::app::window(flags)?, Default::default()))
    }
    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.0, SW_HIDE);
        }
    }
    pub fn show(&self, pix: &Pixmap, x: i32, y: i32, alpha: u8) -> Result<()> {
        let size = SIZE {
            cx: pix.width() as i32,
            cy: pix.height() as i32,
        };
        let mut buffer = self.1.borrow_mut();
        if buffer.as_ref().is_none_or(|(old, _)| *old != size) {
            *buffer = Some((size, Dib::new(size.cx, size.cy)?));
        }
        let (_, dib) = buffer.as_mut().unwrap();
        for (out, src) in dib
            .pixels()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pix.data().as_chunks::<4>().0)
        {
            out.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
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
            if !IsWindowVisible(self.0).as_bool() {
                let _ = ShowWindow(self.0, SW_SHOWNOACTIVATE);
            }
        }
        Ok(())
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
