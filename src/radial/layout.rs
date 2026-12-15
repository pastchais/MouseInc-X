use crate::config::{Mode, Page};
pub const INNER: f32 = 36.;
pub const OUTER: f32 = 140.;
pub const EXPAND: f32 = 7.;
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

pub fn angle(i: usize) -> f32 {
    (i as f32 * 60. - 90.).to_radians()
}
pub fn hit(dx: f32, dy: f32, flick: bool) -> Option<usize> {
    let radius = dx.hypot(dy);
    if radius <= INNER || (!flick && radius > OUTER + EXPAND) {
        return None;
    }
    let degrees = (dy.atan2(dx).to_degrees() + 120.).rem_euclid(360.);
    if !flick && (degrees % 60. - 30.).abs() > 30. - GAP / 2. {
        return None;
    }
    Some((degrees / 60.) as usize % 6)
}
pub fn clamp(pos: i32, low: i32, high: i32, scale: f32) -> i32 {
    let margin = ((HALF + 12.) * scale).ceil() as i32;
    if high - low < 2 * margin {
        return low + (high - low) / 2;
    }
    pos.clamp(low + margin, high - margin)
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
    fn six_angles_and_infinite_radius() {
        for i in 0..6 {
            let (y, x) = angle(i).sin_cos();
            assert_eq!(hit(x * 100000., y * 100000., true), Some(i));
        }
        assert_eq!(hit(0., -37., true), Some(0));
        assert_eq!(hit(100., 0., true), Some(2));
    }
    #[test]
    fn center_and_blank_cancel() {
        assert_eq!(hit(36., 0., true), None);
        assert_eq!(hit(0., 200., false), None);
        assert_eq!(hit(90., 0., false), None);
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
