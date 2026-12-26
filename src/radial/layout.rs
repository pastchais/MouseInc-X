use crate::config::{Action, DynamicMenuKind, Mode, Page, RadialItem};
pub const INNER: f32 = 36.;
pub const OUTER: f32 = 140.;
/// 连续底盘外缘；花瓣固定嵌在 OUTER 内，不随选中状态改变半径。
pub const CHASSIS: f32 = 145.;
pub const HALF: f32 = 170.;
pub const GAP: f32 = 2.6;

#[derive(Default)]
pub struct Wheel {
    residual: i32,
    previous: Option<(i16, u32, bool)>,
}
impl Wheel {
    pub fn push(&mut self, delta: i16, time: u32, raw: bool) -> i32 {
        // A single notch can generate both WM_INPUT and WM_MOUSEWHEEL.
        if self.previous == Some((delta, time, !raw)) {
            self.previous = None;
            return 0;
        }
        self.previous = Some((delta, time, raw));
        self.residual += delta as i32;
        let steps = self.residual / 120;
        self.residual %= 120;
        steps
    }
}

pub fn page_sectors(page: &Page) -> usize {
    match page.sectors {
        4 => 4,
        8 => 8,
        _ => 6,
    }
}

pub fn angle(i: usize, sectors: usize) -> f32 {
    (i as f32 * 360. / sectors as f32 - 90.).to_radians()
}

pub fn hit(dx: f32, dy: f32, flick: bool, sectors: usize) -> Option<usize> {
    let radius = dx.hypot(dy);
    if radius <= INNER || (!flick && radius > OUTER) {
        return None;
    }
    let step = 360. / sectors as f32;
    let degrees = (dy.atan2(dx).to_degrees() + 90. + step / 2.).rem_euclid(360.);
    if !flick && (degrees % step - step / 2.).abs() > step / 2. - GAP / 2. {
        return None;
    }
    Some((degrees / step) as usize % sectors)
}

pub fn flick_release_candidate(
    previous: Option<usize>,
    current: Option<usize>,
    dx: f32,
    dy: f32,
    sectors: usize,
) -> Option<usize> {
    let radius = dx.hypot(dy);
    let Some(previous) = previous else {
        return (radius > INNER + 6.0).then_some(current).flatten();
    };
    if current.is_none() && radius <= INNER + 14.0 {
        return Some(previous);
    }
    let current = current?;
    if current == previous {
        return Some(current);
    }
    let step = 360.0 / sectors as f32;
    let degrees = (dy.atan2(dx).to_degrees() + 90.0 + step / 2.0).rem_euclid(360.0);
    let within_sector = degrees % step;
    if within_sector.min(step - within_sector) <= 6.0 {
        Some(previous)
    } else {
        Some(current)
    }
}
pub fn clamp(pos: i32, low: i32, high: i32, scale: f32) -> i32 {
    let margin = ((HALF + 12.) * scale).ceil() as i32;
    if high - low < 2 * margin {
        return low + (high - low) / 2;
    }
    pos.clamp(low + margin, high - margin)
}

pub fn item_summary(item: &RadialItem) -> String {
    match item {
        RadialItem::Window { .. } => "切换窗口".into(),
        RadialItem::Clipboard { .. } => "粘贴片段".into(),
        RadialItem::SubMenu { .. } => "子圆盘".into(),
        RadialItem::DynamicSubMenu { kind, .. } => match kind {
            DynamicMenuKind::ActiveWindows => "活跃窗口".into(),
            DynamicMenuKind::ModuleToggles => "模块开关".into(),
            DynamicMenuKind::ClipboardHistory => "剪贴板历史".into(),
        },
        RadialItem::Action { disabled: true, .. } => "动作已停用".into(),
        RadialItem::Action { action, .. } => match action {
            Action::SendKeys { keys } => keys.clone(),
            Action::SystemVolume { op } => op.label().into(),
            Action::LaunchOrSwitch { path, .. } => std::path::Path::new(path)
                .file_stem()
                .map(|n| format!("启动 {}", n.to_string_lossy()))
                .unwrap_or_else(|| "启动程序".into()),
            Action::OpenUrl { url } if url.contains("%selection%") => "划词搜索".into(),
            Action::OpenUrl { .. } => "打开链接".into(),
            Action::PasteSnippet { .. } => "粘贴片段".into(),
            Action::WindowOp { op } => op.label().into(),
            Action::ToggleModule { module } => format!("切换 {}", module.label()),
            Action::RunCommand { .. } => "运行命令".into(),
            Action::Internal { command } => command.label().into(),
            Action::PostMessage { .. } => "发送消息".into(),
            Action::LegacyUnsupported { .. } => "旧版动作".into(),
            Action::Sequence { steps } => format!("{} 步动作", steps.len()),
            Action::Delay { ms } => format!("等待 {ms}ms"),
            Action::Switch { .. } => "切换窗口".into(),
        },
    }
}

#[derive(Debug, PartialEq)]
pub enum Release {
    Tap,
    Cancel,
    Select(usize),
}
pub fn release(mode: Mode, hover: Option<usize>) -> Release {
    match (mode, hover) {
        (Mode::TapAndClick, _) => Release::Tap,
        (_, Some(index)) => Release::Select(index),
        (Mode::HoldAndFlick, None) => Release::Cancel,
        _ => Release::Tap,
    }
}
pub struct Navigation {
    pub pages: Vec<Page>,
    pub index: usize,
    parents: Vec<(Vec<Page>, usize)>,
}
impl Navigation {
    pub fn new(pages: Vec<Page>) -> Self {
        Self {
            pages,
            index: 0,
            parents: vec![],
        }
    }
    pub fn nested(&self) -> bool {
        !self.parents.is_empty()
    }
    pub fn page(&self) -> &Page {
        &self.pages[self.index]
    }
    pub fn enter(&mut self, pages: Vec<Page>) {
        self.parents
            .push((std::mem::replace(&mut self.pages, pages), self.index));
        self.index = 0;
    }
    pub fn back(&mut self) {
        if let Some((pages, index)) = self.parents.pop() {
            self.pages = pages;
            self.index = index;
        }
    }
    pub fn wheel(&mut self, delta: i32) {
        self.index = (self.index as i32 - delta).rem_euclid(self.pages.len() as i32) as usize;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wheel_combines_partial_notches_and_ignores_duplicate_delivery() {
        let mut wheel = Wheel::default();
        assert_eq!(wheel.push(60, 1, true), 0);
        assert_eq!(wheel.push(60, 1, false), 0);
        assert_eq!(wheel.push(60, 2, false), 1);
        assert_eq!(wheel.push(60, 2, true), 0);
        assert_eq!(wheel.push(-240, 3, true), -2);
    }
    #[test]
    fn sector_angles_and_infinite_radius_cover_4_6_8() {
        for sectors in [4, 6, 8] {
            for i in 0..sectors {
                let (y, x) = angle(i, sectors).sin_cos();
                assert_eq!(hit(x * 100000., y * 100000., true, sectors), Some(i));
                assert_eq!(hit(x * 80., y * 80., false, sectors), Some(i));
            }
        }
        assert_eq!(hit(0., -37., true, 6), Some(0));
        assert_eq!(hit(100., 0., true, 6), Some(2));
        assert_eq!(hit(100., 0., false, 4), Some(1));
    }
    #[test]
    fn center_and_blank_cancel() {
        assert_eq!(hit(36., 0., true, 6), None);
        assert_eq!(hit(0., 200., false, 6), None);
        assert_eq!(hit(90., 0., false, 6), None);
    }
    #[test]
    fn negative_monitor_and_dpi() {
        assert_eq!(clamp(-1900, -1920, 0, 1.5), -1647);
        assert_eq!(clamp(-1, -1920, 0, 2.), -364);
        assert_eq!(clamp(10, 0, 300, 1.), 150);
    }
    #[test]
    fn release_modes() {
        assert_eq!(release(Mode::Auto, None), Release::Tap);
        assert_eq!(release(Mode::Auto, Some(1)), Release::Select(1));
        assert_eq!(release(Mode::HoldAndFlick, None), Release::Cancel);
        assert_eq!(release(Mode::TapAndClick, Some(1)), Release::Tap);
    }

    #[test]
    fn flick_release_keeps_a_stable_sector_through_center_and_edge_bounce() {
        let near_center = INNER + 10.0;
        assert_eq!(
            flick_release_candidate(Some(2), None, near_center, 0.0, 6),
            Some(2)
        );
        let boundary = (-60.0f32).to_radians();
        assert_eq!(
            flick_release_candidate(
                Some(0),
                Some(1),
                100.0 * boundary.cos(),
                100.0 * boundary.sin(),
                6,
            ),
            Some(0)
        );
        assert_eq!(
            flick_release_candidate(Some(0), Some(1), 100.0, -100.0, 6),
            Some(1)
        );
    }
    #[test]
    fn navigation_restores_page() {
        let mut nav = Navigation::new(crate::config::Config::default().radial.pages);
        nav.wheel(1);
        assert_eq!(nav.index, 1);
        nav.enter(vec![nav.page().clone()]);
        assert!(nav.nested());
        nav.back();
        assert_eq!(nav.index, 1);
        assert!(!nav.nested());
    }
}
