use crate::radial::overlay::Dib;
use anyhow::{Context, Result, ensure};
use std::collections::VecDeque;
use tiny_skia::Pixmap;
use windows::Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*};

pub fn current() -> Result<CURSORINFO> {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetCursorInfo(&mut info)? };
    Ok(info)
}
struct Bitmaps(ICONINFO);
impl Drop for Bitmaps {
    fn drop(&mut self) {
        for bmp in [self.0.hbmColor, self.0.hbmMask] {
            if !bmp.is_invalid() {
                unsafe {
                    let _ = DeleteObject(bmp.into());
                }
            }
        }
    }
}
pub struct Image {
    pub pix: Pixmap,
    pub x: f32,
    pub y: f32,
}
pub fn capture(icon: HICON) -> Result<Image> {
    let mut info = Bitmaps(ICONINFO::default());
    unsafe { GetIconInfo(icon, &mut info.0)? };
    let mono = info.0.hbmColor.is_invalid();
    let bmp = if mono {
        info.0.hbmMask
    } else {
        info.0.hbmColor
    };
    let mut desc = BITMAP::default();
    ensure!(
        unsafe {
            GetObjectW(
                bmp.into(),
                size_of::<BITMAP>() as i32,
                Some((&raw mut desc).cast()),
            )
        } != 0,
        "GetObjectW"
    );
    let w = desc.bmWidth;
    let h = if mono {
        desc.bmHeight / 2
    } else {
        desc.bmHeight
    };
    let mut dib = Dib::new(w, h)?;
    // Black gives premultiplied color. White minus black gives transparency,
    // except for legacy XOR-invert pixels where the difference is negative.
    let mut draw = |color: u8| -> Result<Vec<u8>> {
        dib.pixels().fill(color);
        unsafe {
            DrawIconEx(dib.dc, 0, 0, icon, w, h, 0, None, DI_NORMAL)?;
            let _ = GdiFlush();
        }
        Ok(dib.pixels().to_vec())
    };
    let black = draw(0)?;
    let white = draw(255)?;
    let mut pix = Pixmap::new(w as u32, h as u32).context("光标尺寸")?;
    let mut inverted = vec![];
    for (i, rgba) in pix.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let b = &black[i * 4..];
        let a = &white[i * 4..];
        if a[0] < b[0] || a[1] < b[1] || a[2] < b[2] {
            inverted.push(i);
            rgba.copy_from_slice(&[16, 20, 28, 255]);
            continue;
        }
        let alpha = 255 - (a[1] - b[1]);
        rgba.copy_from_slice(&[b[2].min(alpha), b[1].min(alpha), b[0].min(alpha), alpha]);
    }
    for i in inverted {
        let x = i as i32 % w;
        let y = i as i32 / w;
        for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
            if (0..w).contains(&nx) && (0..h).contains(&ny) {
                let k = ((ny * w + nx) * 4) as usize;
                if pix.data()[k + 3] == 0 {
                    pix.data_mut()[k..k + 4].fill(255);
                }
            }
        }
    }
    Ok(Image {
        pix,
        x: info.0.xHotspot as f32,
        y: info.0.yHotspot as f32,
    })
}
#[derive(Default)]
pub struct Cache(VecDeque<((usize, u32), Image)>);
impl Cache {
    pub fn get(&mut self, cursor: HCURSOR, dpi: u32) -> Result<&Image> {
        let cursor = if cursor.is_invalid() {
            unsafe { LoadCursorW(None, IDC_ARROW)? }
        } else {
            cursor
        };
        let key = (cursor.0 as usize, dpi);
        if self.0.front().is_some_and(|entry| entry.0 == key) {
            return Ok(&self.0[0].1);
        }
        let entry = if let Some(i) = self.0.iter().position(|e| e.0 == key) {
            self.0.remove(i).unwrap()
        } else {
            let captured = capture(HICON(cursor.0)).or_else(|_| {
                let arrow = unsafe { LoadCursorW(None, IDC_ARROW)? };
                capture(HICON(arrow.0))
            })?;
            (key, captured)
        };
        self.0.push_front(entry);
        self.0.truncate(32);
        Ok(&self.0[0].1)
    }
}
