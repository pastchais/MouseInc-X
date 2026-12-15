use super::*;
use crate::{
    config::{Action, DynamicMenuKind, RadialItem, WindowOp},
    radial::layout,
};
use std::{cell::Cell, rc::Rc};

const HALF: f32 = 152.;

fn item_icon(item: &RadialItem) -> &'static [u8] {
    let window = module_icon(ModuleId::WindowEnhance);
    let settings = icon!(
        "M3 7h3m5 0h10M3 17h10m5 0h3M6 7a2.5 2.5 0 1 0 5 0 2.5 2.5 0 1 0-5 0M13 17a2.5 2.5 0 1 0 5 0 2.5 2.5 0 1 0-5 0"
    );
    let clipboard = module_icon(ModuleId::ClipboardTools);
    let action = match item {
        RadialItem::Action { action, .. } => action,
        RadialItem::Window { .. } => return window,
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

fn hit(center: Point<Pixels>, p: Point<Pixels>) -> Option<usize> {
    layout::hit((p.x - center.x).into(), (p.y - center.y).into(), false)
}

fn polar(center: Point<Pixels>, a: f32, r: f32) -> Point<Pixels> {
    center + point(px(a.cos() * r), px(a.sin() * r))
}

/// Rounded-corner annular petal matching the live desktop Radial Menu geometry.
fn build_petal_path(center: Point<Pixels>, index: usize, radius: f32, stroke: Option<f32>) -> Path {
    let half = (30. - layout::GAP / 2.).to_radians();
    let mid = layout::angle(index);
    let (start, end) = (mid - half, mid + half);
    let inner = layout::INNER + 3.;
    let mut path = match stroke {
        Some(width) => PathBuilder::stroke(px(width)),
        None => PathBuilder::fill(),
    };
    path.move_to(polar(center, start, inner + 7.));
    for (r, a0, a1, corner, sign) in [(radius, start, end, 11., 1.), (inner, end, start, 7., -1.)] {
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
    let steps = 40;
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

fn outer_rim_arc(center: Point<Pixels>, index: usize, radius: f32) -> Option<Path> {
    let mid = layout::angle(index);
    let span = 0.34;
    let mut arc = PathBuilder::stroke(px(2.6));
    let steps = 20;
    for i in 0..=steps {
        let a = (mid - span) + (span * 2.) * (i as f32 / steps as f32);
        let p = polar(center, a, radius - 1.5);
        if i == 0 {
            arc.move_to(p);
        } else {
            arc.line_to(p);
        }
    }
    arc.build().ok()
}

fn circle_path(center: Point<Pixels>, r: f32) -> Option<Path> {
    let mut p = PathBuilder::fill();
    let steps = 40;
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

impl Settings {
    pub fn wheel(&self, items: &[RadialItem], cx: &Context<Self>) -> Stateful<Div> {
        let selected = self.pos.slot;
        let hover = self.hover;
        let pal = if self.draft.theme.sync_overlays {
            BrandPalette::for_preset(self.draft.theme.preset, cx.theme().is_dark())
        } else {
            BrandPalette::radial(&self.draft)
        };
        let origin = Rc::new(Cell::new(Point::default()));
        let click = origin.clone();
        let drag = origin.clone();
        let movement = origin.clone();
        let paint = canvas(
            move |b, _, _| origin.set(b.center()),
            move |bounds, _, w, _| {
                let c = bounds.center();
                let ac: Hsla = rgb(pal.accent).into();
                let rest_fill = mix_rgb(pal.card, pal.fg, if pal.dark { 0.055 } else { 0.035 });
                let rest_border: Hsla = rgb(pal.border).into();
                for i in 0..6 {
                    let is_sel = selected == i;
                    let is_hov = hover == Some(i);
                    let radius = if is_sel {
                        layout::OUTER + layout::EXPAND
                    } else if is_hov {
                        layout::OUTER + layout::EXPAND * 0.55
                    } else {
                        layout::OUTER
                    };
                    let fill: Hsla = if is_sel {
                        mix_rgb(pal.card, pal.accent, if pal.dark { 0.20 } else { 0.13 })
                    } else if is_hov {
                        mix_rgb(pal.card, pal.accent, if pal.dark { 0.12 } else { 0.07 })
                    } else {
                        rest_fill
                    };
                    w.paint_path(build_petal_path(c, i, radius, None), fill);
                    let border_col = if is_sel {
                        ac.opacity(0.75)
                    } else if is_hov {
                        ac.opacity(0.45)
                    } else {
                        rest_border
                    };
                    w.paint_path(build_petal_path(c, i, radius, Some(1.1)), border_col);
                    if (is_sel || is_hov)
                        && let Some(rim) = outer_rim_arc(c, i, radius)
                    {
                        w.paint_path(rim, ac.opacity(if is_sel { 0.95 } else { 0.55 }));
                    }
                }
                if let Some(hub) = circle_path(c, layout::INNER - 1.) {
                    w.paint_path(hub, rgb(pal.bg));
                }
                if let Some(hub_rim) = circle_stroke_path(c, layout::INNER - 1., 1.1) {
                    w.paint_path(hub_rim, rest_border);
                }
                // Live compass indicator arc pointing toward selected/hovered slice
                let focus_idx = hover.unwrap_or(selected);
                if let Some(needle) = outer_rim_arc(c, focus_idx, layout::INNER + 0.5) {
                    w.paint_path(needle, ac);
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full();
        let mut wheel = div()
            .id("wheel")
            .relative()
            .size(px(HALF * 2.))
            .flex_shrink_0()
            .cursor_pointer()
            .child(paint)
            .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                if let Some(i) = hit(click.get(), e.position()) {
                    s.pos.slot = i;
                    if s.setup.is_none() {
                        s.clear_controls();
                        if e.click_count() == 2 {
                            s.enter();
                        }
                    }
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                let hover = hit(movement.get(), e.position);
                if s.hover != hover {
                    s.hover = hover;
                    cx.notify()
                }
            }))
            .on_hover(cx.listener(|s, on, _, cx| {
                if !on {
                    s.hover = None;
                    cx.notify()
                }
            }))
            .on_drop::<ExternalPaths>(cx.listener(move |s, paths: &ExternalPaths, w, cx| {
                if s.setup.is_some() {
                    return;
                }
                let Some(path) = paths.paths().first() else {
                    return;
                };
                let ext = path
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_lowercase();
                if !path.is_dir() && !matches!(ext.as_str(), "exe" | "lnk") {
                    s.error = "请拖入 .exe、.lnk 或文件夹".into();
                    cx.notify();
                    return;
                }
                if let Some(slot) = hit(drag.get(), w.mouse_position()) {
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
            let angle = layout::angle(i);
            let icon_color = if selected == i || hover == Some(i) {
                mix_rgb(pal.accent, pal.fg, if pal.dark { 0.34 } else { 0.44 })
            } else {
                mix_rgb(pal.fg, pal.card, 0.16)
            };
            wheel = wheel.child(
                col()
                    .absolute()
                    .gap_1()
                    .w(px(80.))
                    .items_center()
                    .left(px(HALF + angle.cos() * 93. - 40.))
                    .top(px(HALF + angle.sin() * 93. - 21.))
                    .text_color(rgb(pal.fg))
                    .child(
                        Icon::empty()
                            .data(item_icon(item))
                            .size(px(19.))
                            .text_color(icon_color),
                    )
                    .child(
                        div()
                            .max_w(px(78.))
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(item.label().to_owned()),
                    ),
            );
        }
        wheel.child(
            div()
                .absolute()
                .left(px(HALF - 19.))
                .top(px(HALF - 19.))
                .child(logo_badge(pal, 38.)),
        )
    }
}
