use super::*;
use crate::{
    actions::hotkey_parse,
    config::Mode,
    pointer,
    radial::{
        layout::{self, Release},
        render::{PageKey, Renderer},
    },
    theme::BrandPalette,
};

struct PracticeKey(HWND);
impl Drop for PracticeKey {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterHotKey(Some(self.0), 1);
        }
    }
}

fn label(mode: Mode) -> &'static str {
    match mode {
        Mode::Auto => "按住划选，轻按后点击",
        Mode::HoldAndFlick => "按住划选，原地松开取消",
        Mode::TapAndClick => "松开快捷键后点击扇区",
    }
}

pub(super) fn run(desktop: &mut Desktop, cfg: &Config) -> Result<()> {
    let radial = &cfg.radial;
    let chord = hotkey_parse::parse(&radial.hotkey)?;
    let page = radial.pages.first().context("当前圆盘没有页面")?;
    ensure!(page.items.len() == 6, "当前圆盘需要六个扇区");
    let key = PageKey::first(&radial.pages, desktop.unit, BrandPalette::radial(cfg));
    let scene = Renderer::new()?.build(&key)?;
    let mut frame = scene.rest_frame.clone();
    let wheel = Overlay::new(true)?;
    let screen = desktop.screen;
    let half = frame.width() as i32 / 2;
    let hint = format!("{}  ·  当前屏练习  ·  Esc 退出", radial.hotkey);
    desktop.hint(label(radial.mode), &hint)?;
    // The core relinquishes this chord for the lifetime of the practice session.
    unsafe {
        RegisterHotKey(
            Some(desktop.input.0),
            1,
            HOT_KEY_MODIFIERS(chord.modifiers) | MOD_NOREPEAT,
            chord.key as u32,
        )
        .with_context(|| format!("无法使用练习快捷键 {}", radial.hotkey))?;
    }
    let _registration = PracticeKey(desktop.input.0);
    let mut origin = None;
    let mut center = POINT::default();
    let mut holding = false;
    let mut hover = None;
    while let Some(msg) = desktop.next()? {
        if msg.message == WM_HOTKEY && contains(screen, msg.pt) {
            origin = Some(msg.pt);
            center = POINT {
                x: layout::clamp(msg.pt.x, screen.left, screen.right, desktop.unit),
                y: layout::clamp(msg.pt.y, screen.top, screen.bottom, desktop.unit),
            };
            holding = radial.mode != Mode::TapAndClick;
            hover = None;
            desktop.hint(label(radial.mode), &hint)?;
            wheel.show(&scene.rest_frame, center.x - half, center.y - half, 255)?;
            continue;
        }
        let Some(start) = origin else { continue };
        if !contains(screen, msg.pt) || msg.message == WM_RBUTTONUP {
            origin = None;
            wheel.hide();
            desktop.hint("已取消，可重新呼出", &hint)?;
            continue;
        }
        let click = msg.message == WM_LBUTTONUP;
        let flick = holding && !click;
        let base = if flick { start } else { center };
        let dx = (msg.pt.x - base.x) as f32 / desktop.unit;
        let dy = (msg.pt.y - base.y) as f32 / desktop.unit;
        let hit = layout::hit(dx, dy, flick);
        let released =
            holding && (!pointer::down(chord.key) || !chord.modifier_keys().all(pointer::down));
        if click || released {
            let result = if click {
                hit.map_or(Release::Cancel, Release::Select)
            } else {
                layout::release(radial.mode, hit)
            };
            if result == Release::Tap {
                holding = false;
                desktop.hint("点击一个扇区", &hint)?;
                continue;
            }
            wheel.hide();
            origin = None;
            if let Release::Select(index) = result {
                desktop.hint(&format!("练习选中 · {}", page.items[index].label()), &hint)?;
            } else {
                desktop.hint("已取消，可重新呼出", &hint)?;
            }
            continue;
        }
        if hover != hit {
            hover = hit;
            let mut levels = [0.; 6];
            if let Some(index) = hit {
                levels[index] = 1.;
            }
            scene.paint(&mut frame, &levels, hit, hit.map(|_| dy.atan2(dx)));
            wheel.show(&frame, center.x - half, center.y - half, 255)?;
        }
    }
    Ok(())
}
