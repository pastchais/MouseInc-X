use super::*;
use crate::{
    config::{Action, DynamicMenuKind, Page, RadialItem, ThemePreset, WindowOp},
    radial::layout,
};
use anyhow::Context as _;
use std::{cell::Cell, rc::Rc};

fn item_icon(item: &RadialItem) -> &'static [u8] {
    let window = module_icon(ModuleId::WindowEnhance);
    let settings = icon!(
        "M3 7h3m5 0h10M3 17h10m5 0h3M6 7a2.5 2.5 0 1 0 5 0 2.5 2.5 0 1 0-5 0M13 17a2.5 2.5 0 1 0 5 0 2.5 2.5 0 1 0-5 0"
    );
    let clipboard = module_icon(ModuleId::ClipboardTools);
    let action = match item {
        RadialItem::Action { action, .. } => action,
        RadialItem::Window { .. } => return window,
        RadialItem::Clipboard { .. } => return clipboard,
        RadialItem::DynamicSubMenu { kind, .. } => {
            return match kind {
                DynamicMenuKind::ActiveWindows => window,
                DynamicMenuKind::ModuleToggles => settings,
                DynamicMenuKind::ClipboardHistory => clipboard,
            };
        }
        RadialItem::SubMenu { pages, .. } => {
            return match pages.first().and_then(|p| p.items.first()) {
                Some(RadialItem::DynamicSubMenu {
                    kind: DynamicMenuKind::ActiveWindows,
                    ..
                }) => window,
                Some(RadialItem::Action {
                    action: Action::ToggleModule { .. },
                    ..
                }) => settings,
                _ => icon!("M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z"),
            };
        }
    };
    match action {
        Action::WindowOp {
            op: WindowOp::ToggleTopMost,
        } => icon!("M14 3l7 7-3 1-4 4v4l-9-9h4l4-4zM9.5 14.5 3 21"),
        Action::WindowOp { .. } | Action::Switch { .. } => window,
        Action::SystemVolume { .. } => {
            icon!("M3 9h4l5-4v14l-5-4H3zM16 9a5 5 0 0 1 0 6M19 6a9 9 0 0 1 0 12")
        }
        Action::OpenUrl { url } if url.contains("%selection%") => {
            icon!("M3 10a7 7 0 1 0 14 0 7 7 0 1 0-14 0M15 15l6 6")
        }
        Action::OpenUrl { .. } => icon!("M14 3h7v7m0-7L10 14M9 5H4v15h15v-5"),
        Action::SendKeys { keys } => match keys.to_ascii_lowercase().as_str() {
            "win+shift+s" | "printscreen" => {
                icon!("M3 9V3h6m6 0h6v6M3 15v6h6m6 0h6v-6M7 9h10v6H7z")
            }
            "ctrl+c" => icon!("M9 9h12v12H9zM5 15H3V3h12v2"),
            "ctrl+v" => clipboard,
            "ctrl+z" => icon!("M4 9h11a6 6 0 0 1 0 12h-2M9 4 4 9l5 5"),
            "alt+left" => icon!("M20 12H4m7-7-7 7 7 7"),
            "alt+right" => icon!("M4 12h16m-7-7 7 7-7 7"),
            _ => module_icon(ModuleId::Hotkeys),
        },
        Action::LaunchOrSwitch { .. } => icon!("M3 5h7l2 3h9v12H3z"),
        Action::PasteSnippet { .. } => clipboard,
        Action::RunCommand { .. } => icon!("M4 6l6 6-6 6m9 0h7"),
        Action::Sequence { .. } => icon!("M9 6h12M9 12h12M9 18h12M3 6h1M3 12h1M3 18h1"),
        Action::Delay { .. } => icon!("M3 12a9 9 0 1 0 18 0 9 9 0 1 0-18 0M12 7v5l3 2"),
        Action::Internal { .. } | Action::ToggleModule { .. } => settings,
        Action::PostMessage { .. } => icon!("M3 4h18v13H9l-6 4z"),
        Action::LegacyUnsupported { .. } => icon!("M12 3 2 21h20zM12 10v4m0 3v.2"),
    }
}

fn hit(center: Point<Pixels>, p: Point<Pixels>, sectors: usize) -> Option<usize> {
    layout::hit(
        (p.x - center.x).into(),
        (p.y - center.y).into(),
        false,
        sectors,
    )
}

fn radius(center: Point<Pixels>, position: Point<Pixels>) -> f32 {
    let offset = position - center;
    f32::from(offset.x).hypot(f32::from(offset.y))
}

fn swap_pair(from: Option<usize>, to: Option<usize>, count: usize) -> Option<(usize, usize)> {
    from.zip(to)
        .filter(|&(start, end)| start != end && start < count && end < count)
}

fn polar(center: Point<Pixels>, a: f32, r: f32) -> Point<Pixels> {
    center + point(px(a.cos() * r), px(a.sin() * r))
}

fn validate_external_paths(paths: &[std::path::PathBuf]) -> Result<()> {
    ensure!(paths.len() == 1, "一次只能拖入一个 .exe、.lnk 或文件夹");
    let path = &paths[0];
    let metadata = path
        .metadata()
        .with_context(|| format!("无法读取拖入路径：{}", path.display()))?;
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    ensure!(
        metadata.is_dir()
            || extension.eq_ignore_ascii_case("exe")
            || extension.eq_ignore_ascii_case("lnk"),
        "请拖入 .exe、.lnk 或文件夹"
    );
    Ok(())
}

/// 与桌面浮层一致的固定半径圆角花瓣；选中只换材质，不改变外径。
fn build_petal_path(
    center: Point<Pixels>,
    index: usize,
    sectors: usize,
    stroke: Option<f32>,
) -> Path {
    let half = (180. / sectors as f32 - layout::GAP / 2.).to_radians();
    let mid = layout::angle(index, sectors);
    let (start, end) = (mid - half, mid + half);
    let inner = layout::INNER + 5.;
    let outer = layout::OUTER;
    let mut path = match stroke {
        Some(width) => PathBuilder::stroke(px(width)),
        None => PathBuilder::fill(),
    };
    path.move_to(polar(center, start, inner + 7.));
    for (r, a0, a1, corner, sign) in [(outer, start, end, 11., 1.), (inner, end, start, 7., -1.)] {
        let da = sign * corner / r;
        path.line_to(polar(center, a0, r - sign * corner));
        path.curve_to(polar(center, a0 + da, r), polar(center, a0, r));
        let steps = 28;
        for step in 1..=steps {
            let a = a0 + da + ((a1 - da) - (a0 + da)) * (step as f32 / steps as f32);
            path.line_to(polar(center, a, r));
        }
        path.curve_to(polar(center, a1, r - sign * corner), polar(center, a1, r));
    }
    path.close();
    path.build().expect("固定角度的圆角花瓣路径")
}

fn circle_stroke_path(center: Point<Pixels>, r: f32, width: f32) -> Option<Path> {
    let mut p = PathBuilder::stroke(px(width));
    let steps = 48;
    for i in 0..=steps {
        let a = i as f32 / steps as f32 * std::f32::consts::TAU;
        let pt = polar(center, a, r);
        if i == 0 {
            p.move_to(pt);
        } else {
            p.line_to(pt);
        }
    }
    p.close();
    p.build().ok()
}

fn needle_arc(center: Point<Pixels>, angle: f32, radius: f32, width: f32) -> Option<Path> {
    let span = 0.36;
    let mut arc = PathBuilder::stroke(px(width));
    let steps = 20;
    for i in 0..=steps {
        let a = (angle - span) + (span * 2.) * (i as f32 / steps as f32);
        let p = polar(center, a, radius);
        if i == 0 {
            arc.move_to(p);
        } else {
            arc.line_to(p);
        }
    }
    arc.build().ok()
}

fn tactile_ticks(center: Point<Pixels>) -> Option<Path> {
    let mut ticks = PathBuilder::stroke(px(1.));
    let radius = layout::CHASSIS + 5.;
    for i in 0..48 {
        let a = i as f32 / 48. * std::f32::consts::TAU;
        let inner = radius - if i % 4 == 0 { 2.6 } else { 1.4 };
        ticks.move_to(polar(center, a, inner));
        ticks.line_to(polar(center, a, radius));
    }
    ticks.build().ok()
}

fn circle_path(center: Point<Pixels>, r: f32) -> Option<Path> {
    let mut p = PathBuilder::fill();
    let steps = 48;
    for i in 0..=steps {
        let a = i as f32 / steps as f32 * std::f32::consts::TAU;
        let pt = polar(center, a, r);
        if i == 0 {
            p.move_to(pt);
        } else {
            p.line_to(pt);
        }
    }
    p.close();
    p.build().ok()
}

fn mix_rgb(base: u32, accent: u32, t: f32) -> Hsla {
    let ch = |c: u32, shift: u32| ((c >> shift) & 0xff) as f32;
    let lerp = |a: f32, b: f32| (a + (b - a) * t).round().clamp(0., 255.) as u32;
    let r = lerp(ch(base, 16), ch(accent, 16));
    let g = lerp(ch(base, 8), ch(accent, 8));
    let b = lerp(ch(base, 0), ch(accent, 0));
    rgb((r << 16) | (g << 8) | b).into()
}

fn rgba_rgb([r, g, b, _]: [u8; 4]) -> u32 {
    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

fn delta_angle(from: f32, to: f32) -> f32 {
    (to - from + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

impl Settings {
    pub(super) fn swap_sectors(&mut self, from: usize, to: usize) -> Result<()> {
        let page = self.pos.page;
        let items = &mut self.pages_mut()[page].items;
        ensure!(
            from < items.len() && to < items.len(),
            "扇区已变化，请重新选择"
        );
        items.swap(from, to);
        self.pos.slot = to;
        self.clear_controls();
        self.toast("已交换扇区");
        Ok(())
    }

    pub fn wheel(
        &mut self,
        page: &Page,
        nested: bool,
        page_count: usize,
        page_index: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut items = page.items.clone();
        let count = items.len();
        let sectors = layout::page_sectors(page);
        let hover = self.hover.filter(|&i| i < count);
        let pressed = self.controls.radial_press;
        let exchange = swap_pair(pressed, hover, count);
        let selected = if let Some((from, to)) = exchange {
            items.swap(from, to);
            to
        } else {
            self.pos.slot.min(sectors.saturating_sub(1))
        };
        let pal = if self.draft.theme.sync_overlays {
            BrandPalette::for_theme(&self.draft.theme, cx.theme().is_dark())
        } else {
            BrandPalette::radial(&self.draft)
        };
        let origin = Rc::new(Cell::new(Point::default()));
        let down = origin.clone();
        let release = origin.clone();
        let click = origin.clone();
        let drag = origin.clone();
        let movement = origin.clone();

        let target_angle = layout::angle(hover.unwrap_or(selected), sectors);
        let from_angle = self.radial_needle;
        let delta = delta_angle(from_angle, target_angle);
        let animate = delta.abs() > 0.002 && crate::theme::system_animations_enabled();
        self.radial_needle = target_angle;
        let needle = Rc::new(Cell::new(if animate { from_angle } else { target_angle }));
        let paint_needle = needle.clone();

        let chassis = rgba_rgb(pal.radial_base);
        let hub = rgba_rgb(pal.radial_center);
        let tile = rgba_rgb(pal.radial_tile_active);
        let rest_fill: Hsla = rgb(pal.card).into();
        let rest_border: Hsla = rgb(pal.border).into();
        let ac: Hsla = rgb(pal.accent).into();
        let tactile = pal.preset == ThemePreset::Tactile;

        let canvas_el = canvas(
            move |b, _, _| origin.set(b.center()),
            move |bounds, _, w, _| {
                let c = bounds.center();
                if let Some(disk) = circle_path(c, layout::CHASSIS) {
                    w.paint_path(disk, rgb(chassis));
                }
                if let Some(ring) = circle_stroke_path(c, layout::CHASSIS, 1.2) {
                    w.paint_path(ring, rest_border);
                }
                if tactile && let Some(ticks) = tactile_ticks(c) {
                    w.paint_path(ticks, rest_border.opacity(0.75));
                }
                for i in 0..sectors {
                    let is_sel = selected == i && i < count;
                    let is_hov = hover == Some(i) || pressed == Some(i);
                    let fill: Hsla = if is_sel {
                        rgb(tile).into()
                    } else if is_hov {
                        mix_rgb(chassis, tile, 0.62)
                    } else {
                        rest_fill
                    };
                    w.paint_path(build_petal_path(c, i, sectors, None), fill);
                    let border_col = if is_sel {
                        ac
                    } else if is_hov {
                        ac.opacity(0.72)
                    } else {
                        rest_border
                    };
                    w.paint_path(build_petal_path(c, i, sectors, Some(1.0)), border_col);
                }
                if let Some(hub_disk) = circle_path(c, layout::INNER - 2.) {
                    w.paint_path(hub_disk, rgb(hub));
                }
                if let Some(hub_rim) = circle_stroke_path(c, layout::INNER - 2., 1.1) {
                    w.paint_path(hub_rim, rest_border);
                }
                if let Some(needle) = needle_arc(c, paint_needle.get(), layout::INNER + 2.5, 3.0) {
                    w.paint_path(needle, ac);
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full();
        let paint: AnyElement = if animate {
            canvas_el
                .with_animation(
                    "radial-needle",
                    Animation::new(std::time::Duration::from_millis(160))
                        .with_easing(|t| 1. - (1. - t).powi(3)),
                    move |el, progress| {
                        needle.set(from_angle + delta * progress);
                        el
                    },
                )
                .into_any_element()
        } else {
            canvas_el.into_any_element()
        };

        let release_sector = move |settings: &mut Self,
                                   event: &MouseUpEvent,
                                   _: &mut Window,
                                   cx: &mut Context<Self>| {
            let Some(source) = settings.controls.radial_press.take() else {
                return;
            };
            let target = hit(release.get(), event.position, sectors).filter(|&index| index < count);
            settings.hover = target;
            if let Some((from, to)) = swap_pair(Some(source), target, count) {
                settings.run_control(|state| state.swap_sectors(from, to), cx);
            }
            cx.notify();
        };
        let half = layout::HALF;
        let mut wheel = div()
            .id("wheel")
            .relative()
            .size(px(half * 2.))
            .flex_shrink_0()
            .cursor(if pressed.is_some() {
                CursorStyle::ClosedHand
            } else if hover.is_some() && self.setup.is_none() {
                CursorStyle::OpenHand
            } else {
                CursorStyle::PointingHand
            })
            .child(
                div()
                    .id("wheel-bounds")
                    .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .child(paint)
                    .on_hover(cx.listener(|settings, inside, _, cx| {
                        if !inside {
                            settings.controls.radial_press = None;
                            settings.hover = None;
                            cx.notify();
                        }
                    })),
            )
            .on_scroll(cx.listener(move |s, e: &ScrollEvent, _, cx| {
                if s.setup.is_some() || s.controls.radial_press.is_some() {
                    return;
                }
                let dy = match e.delta {
                    ScrollDelta::Pixels(p) => f32::from(p.y),
                    ScrollDelta::Lines(p) => p.y * 24.,
                };
                if dy.abs() < 0.5 {
                    return;
                }
                s.radial_scroll += dy;
                if s.radial_scroll.abs() < 24. {
                    return;
                }
                let step = if s.radial_scroll > 0. { 1 } else { -1 };
                s.radial_scroll = 0.;
                let count = s.pages_mut().len();
                if count > 1 {
                    s.pos.page = (s.pos.page as i32 + step).rem_euclid(count as i32) as usize;
                    s.pos.slot = 0;
                    s.clear_controls();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |settings, event: &MouseDownEvent, _, cx| {
                    if settings.busy || settings.setup.is_some() {
                        return;
                    }
                    let slot =
                        hit(down.get(), event.position, sectors).filter(|&index| index < count);
                    settings.controls.radial_press = slot;
                    settings.hover = slot;
                    cx.notify();
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(release_sector.clone()))
            .on_mouse_up_out(MouseButton::Left, cx.listener(release_sector))
            .on_click(cx.listener(move |settings, event: &ClickEvent, _, cx| {
                if settings.busy {
                    return;
                }
                if nested && let ClickEvent::Mouse(mouse) = event {
                    let in_center = |position| radius(click.get(), position) <= layout::INNER;
                    if in_center(mouse.down.position) && in_center(event.position()) {
                        settings.leave_radial_page();
                        cx.notify();
                        return;
                    }
                }
                let Some(slot) = hit(click.get(), event.position(), sectors) else {
                    return;
                };
                if slot >= count
                    || matches!(event, ClickEvent::Mouse(mouse)
                    if hit(click.get(), mouse.down.position, sectors) != Some(slot))
                {
                    return;
                }
                settings.pos.slot = slot;
                if settings.setup.is_none() {
                    settings.clear_controls();
                    if event.click_count() == 2 {
                        settings.enter();
                    }
                }
                cx.notify();
            }))
            .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                if s.controls.radial_press.is_some()
                    && (!e.dragging() || radius(movement.get(), e.position) > layout::OUTER)
                {
                    s.controls.radial_press = None;
                    cx.notify();
                }
                let hover = hit(movement.get(), e.position, sectors).filter(|&i| i < count);
                if s.hover != hover {
                    s.hover = hover;
                    cx.notify()
                }
            }))
            .on_drop::<ExternalPaths>(cx.listener(move |s, paths: &ExternalPaths, w, cx| {
                if s.setup.is_some() {
                    return;
                }
                let dropped = paths.paths();
                if let Err(error) = validate_external_paths(dropped) {
                    s.error = format!("{error:#}");
                    cx.notify();
                    return;
                }
                let path = &dropped[0];
                if let Some(slot) = hit(drag.get(), w.mouse_position(), sectors) {
                    s.pos.slot = slot;
                }
                let label = path
                    .file_stem()
                    .or(path.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "快捷方式".into());
                *s.item_mut() = config::item(
                    &label,
                    Action::LaunchOrSwitch {
                        path: path.display().to_string(),
                        args: String::new(),
                        working_dir: String::new(),
                        admin: false,
                        switch_if_running: true,
                        toggle_minimize: false,
                        process_name: None,
                    },
                );
                s.clear_controls();
                s.changed();
                s.toast(format!("已绑定扇区 {} · {label}", s.pos.slot + 1));
                cx.notify();
            }));
        for (i, item) in items.iter().enumerate() {
            let angle = layout::angle(i, sectors);
            let highlighted = selected == i || hover == Some(i) || pressed == Some(i);
            let icon_color = if highlighted {
                pal.nav_active_fg
            } else {
                pal.muted
            };
            wheel = wheel.child(
                col()
                    .absolute()
                    .gap_1()
                    .w(px(80.))
                    .items_center()
                    .left(px(half + angle.cos() * 94. - 40.))
                    .top(px(half + angle.sin() * 94. - 28.))
                    .text_color(rgb(if highlighted {
                        pal.nav_active_fg
                    } else {
                        pal.fg
                    }))
                    .child(
                        Icon::empty()
                            .data(item_icon(item))
                            .size(px(19.))
                            .text_color(rgb(icon_color)),
                    )
                    .child(
                        div()
                            .max_w(px(78.))
                            .truncate()
                            .text_size(px(13.))
                            .when(highlighted, |label| label.font_weight(FontWeight::SEMIBOLD))
                            .child(item.label().to_owned()),
                    ),
            );
        }
        let center = if exchange.is_some() {
            div().child(
                Icon::empty()
                    .data(icon!("M3 8h17l-4-4M21 16H4l4 4"))
                    .size(px(24.))
                    .text_color(rgb(pal.accent)),
            )
        } else if let Some(item) = hover.and_then(|i| items.get(i)) {
            col()
                .gap_0()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .max_w(px(60.))
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(item.label().to_owned()),
                )
                .child(
                    div()
                        .max_w(px(60.))
                        .truncate()
                        .text_size(px(11.))
                        .text_color(rgb(pal.muted))
                        .child(layout::item_summary(item)),
                )
        } else if nested {
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .child("← 返回")
        } else {
            let count = page_count.clamp(1, 9);
            let mut dots = row().gap(px(3.5));
            for i in 0..count {
                dots = dots.child(div().size(px(3.6)).rounded_full().bg(
                    if i == page_index.min(count - 1) {
                        rgb(pal.accent)
                    } else {
                        rgb(pal.muted).opacity(0.35)
                    },
                ));
            }
            col()
                .gap_1()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .max_w(px(60.))
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(page.name.clone()),
                )
                .when(count > 1, |center| center.child(dots))
        };
        wheel.child(
            div()
                .absolute()
                .left(px(half - 38.))
                .top(px(half - 22.))
                .w(px(76.))
                .h(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(pal.fg))
                .child(center),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{swap_pair, validate_external_paths};
    use std::path::PathBuf;

    #[::core::prelude::v1::test]
    fn only_a_drop_on_a_different_occupied_sector_swaps() {
        for count in [4, 6, 8] {
            assert_eq!(
                swap_pair(Some(0), Some(count - 1), count),
                Some((0, count - 1))
            );
            assert_eq!(swap_pair(Some(1), Some(1), count), None);
            assert_eq!(swap_pair(Some(0), Some(count), count), None);
            assert_eq!(swap_pair(None, Some(2), count), None);
            assert_eq!(swap_pair(Some(2), None, count), None);
        }
    }

    #[test]
    fn external_drop_rejects_multiple_paths_before_binding() {
        let paths = [PathBuf::from("first.exe"), PathBuf::from("second.exe")];
        assert!(validate_external_paths(&paths).is_err());
    }

    #[test]
    fn external_drop_rejects_missing_and_unsupported_paths() {
        assert!(validate_external_paths(&[PathBuf::from("missing.exe")]).is_err());
        assert!(validate_external_paths(&[PathBuf::from("Cargo.toml")]).is_err());
    }

    #[test]
    fn external_drop_accepts_an_existing_executable() {
        let path = std::env::current_exe().unwrap();
        assert!(validate_external_paths(&[path]).is_ok());
    }
}
