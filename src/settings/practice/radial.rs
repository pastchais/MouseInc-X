use super::*;
use crate::{
    actions::hotkey_parse,
    config::{Mode, RadialItem},
    pointer,
    radial::{
        layout::{self, Navigation, Release},
        render::{PageKey, Renderer, Scene},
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

#[derive(Clone, Copy)]
enum Trigger {
    Hotkey,
    Space,
}

impl Trigger {
    fn released(self, chord: &hotkey_parse::Chord) -> bool {
        match self {
            Self::Hotkey => !pointer::down(chord.key) || !chord.modifier_keys().all(pointer::down),
            Self::Space => !pointer::down(VK_SPACE.0),
        }
    }
}

fn prompt(mode: Mode) -> &'static str {
    match mode {
        Mode::Auto => "按住划选 · 松开选择",
        Mode::HoldAndFlick => "按住划选 · 原地松开取消",
        Mode::TapAndClick => "点击扇区",
    }
}

struct Practice {
    renderer: Renderer,
    palette: BrandPalette,
    nav: Navigation,
    scene: Scene,
    frame: Pixmap,
}

impl Practice {
    fn new(cfg: &Config, unit: f32) -> Result<Self> {
        ensure!(!cfg.radial.pages.is_empty(), "当前圆盘没有页面");
        let renderer = Renderer::new()?;
        let palette = BrandPalette::radial(cfg);
        let nav = Navigation::new(cfg.radial.pages.clone());
        let scene = renderer.build(&PageKey::new(&nav, unit, palette))?;
        let frame = scene.rest_frame.clone();
        Ok(Self {
            renderer,
            palette,
            nav,
            scene,
            frame,
        })
    }

    fn rebuild(&mut self, unit: f32) -> Result<()> {
        self.scene = self
            .renderer
            .build(&PageKey::new(&self.nav, unit, self.palette))?;
        self.frame = self.scene.rest_frame.clone();
        Ok(())
    }

    fn show_rest(&self, overlay: &Overlay, center: POINT) -> Result<()> {
        let half = self.scene.rest_frame.width() as i32 / 2;
        overlay.show(
            &self.scene.rest_frame,
            center.x - half,
            center.y - half,
            255,
        )
    }

    fn repaint(
        &mut self,
        overlay: &Overlay,
        center: POINT,
        hover: Option<usize>,
        dx: f32,
        dy: f32,
    ) -> Result<()> {
        let mut levels = [0.; 8];
        if let Some(index) = hover
            && index < levels.len()
        {
            levels[index] = 1.;
        }
        self.scene
            .paint(&mut self.frame, &levels, hover, hover.map(|_| dy.atan2(dx)));
        let half = self.frame.width() as i32 / 2;
        overlay.show(&self.frame, center.x - half, center.y - half, 255)
    }

    /// 返回 true 表示进入二级子盘后继续停留，false 表示演练结束并关闭圆盘。
    fn select(
        &mut self,
        desktop: &Desktop,
        cfg: &Config,
        index: usize,
        overlay: &Overlay,
        center: POINT,
    ) -> Result<bool> {
        let Some(item) = self.nav.page().items.get(index).cloned() else {
            overlay.hide();
            return Ok(false);
        };
        let label = item.label().to_owned();
        let pages = match item {
            RadialItem::Action { .. }
            | RadialItem::Window { .. }
            | RadialItem::Clipboard { .. } => {
                overlay.hide();
                desktop.status(&format!("练习选中 · {label}"))?;
                return Ok(false);
            }
            RadialItem::SubMenu { pages, .. } => pages,
            RadialItem::DynamicSubMenu { kind, .. } => {
                match crate::actions::dynamic(kind, cfg, &[], false) {
                    Ok(pages) => pages,
                    Err(error) => {
                        desktop.status(&format!("子圆盘不可用 · {error}"))?;
                        return Ok(true);
                    }
                }
            }
        };
        self.nav.enter(pages);
        self.rebuild(desktop.unit)?;
        self.show_rest(overlay, center)?;
        Ok(true)
    }
}

fn hit(
    nav: &Navigation,
    center: POINT,
    open_cursor: POINT,
    holding: bool,
    pt: POINT,
    unit: f32,
) -> (Option<usize>, f32, f32) {
    let base = if holding { open_cursor } else { center };
    let dx = (pt.x - base.x) as f32 / unit;
    let dy = (pt.y - base.y) as f32 / unit;
    let sectors = layout::page_sectors(nav.page());
    let hit = layout::hit(dx, dy, holding, sectors).filter(|&i| i < nav.page().items.len());
    (hit, dx, dy)
}

pub(super) fn run(desktop: &mut Desktop, cfg: &Config) -> Result<()> {
    let radial = &cfg.radial;
    let chord = hotkey_parse::parse(&radial.hotkey)?;
    let mut practice = Practice::new(cfg, desktop.unit)?;
    let wheel = Overlay::new(true)?;
    let screen = desktop.screen;
    let unit = desktop.unit;
    let closed_prompt = format!("按 {} 或空格呼出圆盘", radial.hotkey);
    desktop.status(&closed_prompt)?;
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
    let mut origin: Option<POINT> = None;
    let mut center = POINT::default();
    let mut holding = false;
    let mut trigger: Option<Trigger> = None;
    let mut hover = None;
    let mut wheel_state = layout::Wheel::default();
    while let Some(msg) = desktop.next()? {
        let pt = msg.pt;
        if origin.is_none() {
            let space = key_pressed(&msg) == Some(VK_SPACE.0);
            if msg.message != WM_HOTKEY && !space {
                continue;
            }
            let open = if msg.message == WM_HOTKEY {
                pt
            } else {
                context::cursor_pos()?
            };
            center = POINT {
                x: layout::clamp(open.x, screen.left, screen.right, unit),
                y: layout::clamp(open.y, screen.top, screen.bottom, unit),
            };
            origin = Some(open);
            trigger = Some(if msg.message == WM_HOTKEY {
                Trigger::Hotkey
            } else {
                Trigger::Space
            });
            holding = radial.mode != Mode::TapAndClick;
            hover = None;
            wheel_state = layout::Wheel::default();
            practice.show_rest(&wheel, center)?;
            desktop.status(prompt(radial.mode))?;
            continue;
        }
        if matches!(msg.message, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
            let delta = (msg.wParam.0 >> 16) as i16;
            let steps = wheel_state.push(delta, msg.time, true);
            if steps != 0 {
                practice.nav.wheel(steps);
                practice.rebuild(unit)?;
                holding = false;
                trigger = None;
                hover = None;
                practice.show_rest(&wheel, center)?;
            }
            continue;
        }
        if msg.message == WM_RBUTTONUP {
            if practice.nav.nested() {
                practice.nav.back();
                practice.rebuild(unit)?;
                holding = false;
                trigger = None;
                hover = None;
                wheel_state = layout::Wheel::default();
                practice.show_rest(&wheel, center)?;
            } else {
                wheel.hide();
                origin = None;
                holding = false;
                trigger = None;
                hover = None;
                desktop.status(&closed_prompt)?;
            }
            continue;
        }
        if let Some(vk) = key_pressed(&msg) {
            let index = match vk {
                49..=56 => Some((vk - 49) as usize),
                97..=104 => Some((vk - 97) as usize),
                _ => None,
            };
            if let Some(index) = index {
                if practice.select(desktop, cfg, index, &wheel, center)? {
                    holding = false;
                    trigger = None;
                    hover = None;
                    wheel_state = layout::Wheel::default();
                } else {
                    origin = None;
                    holding = false;
                    trigger = None;
                    hover = None;
                }
                continue;
            }
        }
        if holding && trigger.is_some_and(|trigger| trigger.released(&chord)) {
            match layout::release(radial.mode, hover) {
                Release::Tap => {
                    holding = false;
                    trigger = None;
                    desktop.status("点击扇区")?;
                }
                Release::Cancel => {
                    wheel.hide();
                    origin = None;
                    holding = false;
                    trigger = None;
                    hover = None;
                    desktop.status(&closed_prompt)?;
                }
                Release::Select(index) => {
                    if practice.select(desktop, cfg, index, &wheel, center)? {
                        holding = false;
                        trigger = None;
                        hover = None;
                        wheel_state = layout::Wheel::default();
                    } else {
                        origin = None;
                        holding = false;
                        trigger = None;
                        hover = None;
                    }
                }
            }
            continue;
        }
        if msg.message == WM_LBUTTONUP {
            let open = origin.unwrap_or(center);
            let (selected, _, _) = hit(&practice.nav, center, open, holding, pt, unit);
            if let Some(index) = selected {
                if practice.select(desktop, cfg, index, &wheel, center)? {
                    holding = false;
                    trigger = None;
                    hover = None;
                    wheel_state = layout::Wheel::default();
                } else {
                    origin = None;
                    holding = false;
                    trigger = None;
                    hover = None;
                }
            } else if practice.nav.nested()
                && ((pt.x - center.x) as f32).hypot((pt.y - center.y) as f32) / unit
                    <= layout::INNER
            {
                practice.nav.back();
                practice.rebuild(unit)?;
                holding = false;
                trigger = None;
                hover = None;
                wheel_state = layout::Wheel::default();
                practice.show_rest(&wheel, center)?;
            } else {
                wheel.hide();
                origin = None;
                holding = false;
                trigger = None;
                hover = None;
                desktop.status(&closed_prompt)?;
            }
            continue;
        }
        let open = origin.unwrap_or(center);
        let (next_hover, dx, dy) = hit(&practice.nav, center, open, holding, pt, unit);
        if next_hover != hover {
            hover = next_hover;
            practice.repaint(&wheel, center, hover, dx, dy)?;
        }
    }
    Ok(())
}
