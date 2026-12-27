use super::*;
use crate::enhance::window_enhance::SnapConfig;
use gpui_kit::component::Disableable;

const COLUMNS: &str = "分屏列宽";
const ROWS: &str = "分屏行高";

fn parts(text: &str) -> Option<Vec<u8>> {
    text.split([',', '，'])
        .map(|part| part.trim().parse().ok())
        .collect()
}

fn precise_layout(
    current: &SnapConfig,
    edits: &HashMap<&'static str, String>,
) -> Result<SnapConfig> {
    let mut draft = current.clone();
    for (key, values) in [(COLUMNS, &mut draft.columns), (ROWS, &mut draft.rows)] {
        if let Some(text) = edits.get(key) {
            *values = parts(text).ok_or_else(|| anyhow::anyhow!("{key}需填写逗号分隔的整数"))?;
        }
    }
    draft.validate()?;
    Ok(draft)
}

fn display(parts: &[u8]) -> String {
    parts
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

const WIDTH: f32 = 352.;
const HEIGHT: f32 = 198.;

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    Columns,
    Rows,
}

impl Axis {
    fn key(self) -> &'static str {
        match self {
            Self::Columns => COLUMNS,
            Self::Rows => ROWS,
        }
    }

    fn coordinate(self, position: Point<Pixels>) -> f32 {
        match self {
            Self::Columns => f32::from(position.x) / WIDTH,
            Self::Rows => f32::from(position.y) / HEIGHT,
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::settings) struct DividerDrag {
    axis: Axis,
    index: usize,
    start: f32,
    original: [u8; 2],
    inherited: bool,
}

impl DividerDrag {
    fn resize(self, config: &mut SnapConfig, position: Point<Pixels>) {
        let parts = match self.axis {
            Axis::Columns => &mut config.columns,
            Axis::Rows => &mut config.rows,
        };
        let [first, second] = self.original;
        let total = first + second;
        let Some([left, right, ..]) = parts.get_mut(self.index..) else {
            return;
        };
        if left.checked_add(*right) != Some(total) {
            return;
        }
        let delta = (self.axis.coordinate(position) - self.start) * 100.;
        let size = (f32::from(first) + delta)
            .round()
            .clamp(10., f32::from(total - 10)) as u8;
        *left = size;
        *right = total - size;
    }
}

fn grid(columns: &[u8], rows: &[u8], miniature: bool, active: Option<Axis>, cx: &App) -> Div {
    let primary = cx.theme().primary;
    let mut grid = col().gap_0().size_full();
    let show_widths = rows.len() == 1 || active == Some(Axis::Columns);
    let show_heights = columns.len() == 1 || active == Some(Axis::Rows);
    for &height in rows {
        let mut strip = row().gap_0().w_full().h(relative(f32::from(height) / 100.));
        for &width in columns {
            let mut zone = row().size_full().justify_center().overflow_hidden();
            if miniature {
                zone = zone.rounded(px(1.)).bg(primary.opacity(0.72));
            } else {
                zone = zone
                    .rounded(px(5.))
                    .border_1()
                    .border_color(primary.opacity(0.43))
                    .bg(primary.opacity(0.12))
                    .text_color(cx.theme().sidebar_accent_foreground)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(if width < 15 || height < 15 { 11. } else { 15. }));
                if show_widths {
                    zone = zone.child(format!("{width}%"));
                } else if show_heights {
                    zone = zone.child(format!("{height}%"));
                }
            }
            strip = strip.child(
                div()
                    .h_full()
                    .w(relative(f32::from(width) / 100.))
                    .p(px(if miniature { 1. } else { 3. }))
                    .child(zone),
            );
        }
        grid = grid.child(strip);
    }
    grid
}

impl Settings {
    pub(in crate::settings) fn snap_field_error(&self) -> Option<String> {
        if !self.numbers.contains_key(COLUMNS) && !self.numbers.contains_key(ROWS) {
            return None;
        }
        precise_layout(self.snap(), &self.numbers)
            .err()
            .map(|error| error.to_string())
    }

    fn drag_divider(&mut self, drag: DividerDrag, position: Point<Pixels>, cx: &mut Context<Self>) {
        let mut next = self.snap().clone();
        drag.resize(&mut next, position);
        if next == *self.snap() {
            return;
        }
        let display = self.enhance_display.clone();
        self.preview_edit(drag.axis.key(), |cfg| {
            if drag.inherited && next == cfg.window_enhance.snap {
                displays::reset(cfg, &display, ModuleId::WindowEnhance);
            } else {
                *displays::snap_mut(cfg, &display) = next;
            }
        });
        cx.notify();
    }

    fn snap_canvas(&self, config: &SnapConfig, cx: &Context<Self>) -> Stateful<Div> {
        let moving = self.controls.snap_drag.map(|drag| drag.axis);
        let mut board = drag_surface("snap-layout", cx)
            .role(Role::Group)
            .aria_label("分屏布局")
            .relative()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .flex_shrink_0()
            .child(grid(&config.columns, &config.rows, false, moving, cx))
            .on_mouse_move(cx.listener(|settings, event: &MouseMoveEvent, _, cx| {
                if event.dragging()
                    && let Some(drag) = settings.controls.snap_drag
                {
                    settings.drag_divider(drag, event.position, cx);
                }
            }));

        for (axis, parts, cross) in [
            (Axis::Columns, &config.columns, &config.rows),
            (Axis::Rows, &config.rows, &config.columns),
        ] {
            let vertical = axis == Axis::Columns;
            let extent = if vertical { WIDTH } else { HEIGHT };
            let across = if vertical { HEIGHT } else { WIDTH };
            let widest = cross
                .iter()
                .enumerate()
                .max_by_key(|(_, size)| *size)
                .unwrap()
                .0;
            let middle =
                f32::from(cross[..widest].iter().sum::<u8>()) + f32::from(cross[widest]) / 2.;
            let handle_position = across * middle / 100. - 12.;
            let mut offset = 0;
            for (index, pair) in parts.windows(2).enumerate() {
                offset += pair[0];
                let position = extent * f32::from(offset) / 100. - 9.;
                let original = [pair[0], pair[1]];
                let active = self
                    .controls
                    .snap_drag
                    .is_some_and(|drag| drag.axis == axis && drag.index == index);
                let primary = cx.theme().primary;
                let handle = div()
                    .absolute()
                    .rounded_full()
                    .bg(primary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .rounded_full()
                            .bg(cx.theme().primary_foreground)
                            .w(px(if vertical { 2. } else { 12. }))
                            .h(px(if vertical { 12. } else { 2. })),
                    );
                let divider = div()
                    .id((axis.key(), index))
                    .role(Role::Splitter)
                    .aria_label(format!("{}分隔线 {}", axis.key(), index + 1))
                    .absolute()
                    .rounded(px(4.))
                    .when(active, |area| area.bg(primary.opacity(0.14)))
                    .hover(move |area| area.bg(primary.opacity(0.1)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |settings, event: &MouseDownEvent, _, cx| {
                            if settings.busy
                                || settings.numbers.contains_key(COLUMNS)
                                || settings.numbers.contains_key(ROWS)
                            {
                                return;
                            }
                            settings.finish_slider();
                            let inherited = !settings.enhance_display.is_empty()
                                && settings
                                    .draft
                                    .displays
                                    .get(&settings.enhance_display)
                                    .is_none_or(|options| options.snap.is_none());
                            settings.controls.snap_drag = Some(DividerDrag {
                                axis,
                                index,
                                start: axis.coordinate(event.position),
                                original,
                                inherited,
                            });
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    );
                board = board.child(if vertical {
                    divider
                        .top_0()
                        .left(px(position))
                        .w(px(18.))
                        .h_full()
                        .cursor_col_resize()
                        .child(
                            handle
                                .top(px(handle_position))
                                .left(px(4.))
                                .w(px(10.))
                                .h(px(24.)),
                        )
                } else {
                    divider
                        .left_0()
                        .top(px(position))
                        .h(px(18.))
                        .w_full()
                        .cursor_row_resize()
                        .child(
                            handle
                                .left(px(handle_position))
                                .top(px(4.))
                                .h(px(10.))
                                .w(px(24.)),
                        )
                });
            }
        }
        board
    }

    pub(super) fn snap_settings(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let config = self.snap().clone();
        let panel = card(cx)
            .gap_3()
            .child(
                row()
                    .justify_between()
                    .child(heading("拖动窗口吸附"))
                    .child(toggle(
                        cx,
                        "snap-enabled",
                        "拖动窗口吸附",
                        config.enabled,
                        |s, enabled| {
                            s.snap_mut().enabled = enabled;
                        },
                    )),
            )
            .child(self.display_selector(ModuleId::WindowEnhance, win, cx));
        if !config.enabled
            && !self.numbers.contains_key(COLUMNS)
            && !self.numbers.contains_key(ROWS)
        {
            return panel;
        }
        let mut presets = row().gap_1().flex_wrap();
        for (name, columns, rows) in [
            ("左右", vec![50, 50], vec![100]),
            ("上下", vec![100], vec![50, 50]),
            ("三列", vec![33, 34, 33], vec![100]),
            ("四格", vec![50, 50], vec![50, 50]),
            ("主副栏", vec![66, 34], vec![100]),
        ] {
            let miniature = screen_miniature(cx).child(grid(&columns, &rows, true, None, cx));
            presets = presets.child(
                visual_choice(
                    cx,
                    format!("snap-{name}"),
                    name,
                    config.columns == columns && config.rows == rows,
                    miniature,
                    move |settings| {
                        let snap = settings.snap_mut();
                        snap.columns.clone_from(&columns);
                        snap.rows.clone_from(&rows);
                        for key in [COLUMNS, ROWS] {
                            settings.controls.inputs.remove(key);
                            settings.numbers.remove(key);
                        }
                        Ok(())
                    },
                )
                .w(px(48.))
                .px(px(6.)),
            );
        }
        let valid = config.validate().is_ok();
        let editing = self.numbers.contains_key(COLUMNS) || self.numbers.contains_key(ROWS);
        let expanded = self.controls.snap_precision || editing || !valid;
        let layout = row().items_start().gap_4().flex_wrap().when(valid, |line| {
            line.child(
                self.snap_canvas(&config, cx)
                    .when(editing, |board| board.opacity(0.5)),
            )
        });
        let mut editor = col().flex_1().min_w(px(242.)).child(presets).child(
            row().child(
                disclosure(
                    cx,
                    "snap-precision",
                    "精确设置",
                    expanded,
                    move |settings| {
                        settings.controls.snap_precision = !expanded;
                        Ok(())
                    },
                )
                .disabled(editing || !valid),
            ),
        );
        if !expanded {
            return panel.child(layout.child(editor));
        }
        for (key, label, initial) in [
            (COLUMNS, "列宽 %", &config.columns),
            (ROWS, "行高 %", &config.rows),
        ] {
            let field = self.input(key, display(initial), win, cx, move |s, value| {
                s.numbers.insert(key, value);
                let Ok(snap) = precise_layout(s.snap(), &s.numbers) else {
                    return;
                };
                s.numbers.remove(COLUMNS);
                s.numbers.remove(ROWS);
                if snap != *s.snap() {
                    *s.snap_mut() = snap;
                }
            });
            editor = editor.child(
                row()
                    .child(note(label, cx))
                    .child(div().flex_1().min_w_0().child(field)),
            );
        }
        panel.child(layout.child(editor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn editing_both_axes_commits_only_a_valid_grid() {
        let initial = SnapConfig::default();
        let mut edits = HashMap::from([(COLUMNS, "100".to_owned())]);
        assert!(precise_layout(&initial, &edits).is_err());
        edits.insert(ROWS, "25， 35,40".to_owned());
        let next = precise_layout(&initial, &edits).unwrap();
        assert_eq!(next.columns, [100]);
        assert_eq!(next.rows, [25, 35, 40]);
        for invalid in ["9,91", "30,40", "20,", "5.5,94.5", "10,10,10,10,60"] {
            edits.insert(ROWS, invalid.to_owned());
            assert!(precise_layout(&initial, &edits).is_err());
        }
    }

    #[::core::prelude::v1::test]
    fn stale_divider_leaves_a_replaced_layout_unchanged() {
        let drag = DividerDrag {
            axis: Axis::Columns,
            index: 1,
            start: 0.67,
            original: [34, 33],
            inherited: false,
        };
        for columns in [vec![50, 50], vec![25, 50, 25]] {
            let mut config = SnapConfig {
                columns: columns.clone(),
                ..Default::default()
            };
            drag.resize(&mut config, point(px(WIDTH * 0.8), px(0.)));
            assert_eq!(config.columns, columns);
        }
    }

    #[::core::prelude::v1::test]
    fn divider_only_resizes_adjacent_zones_and_stops_at_ten_percent() {
        let mut config = SnapConfig {
            columns: vec![15, 25, 40, 20],
            rows: vec![50, 50],
            ..Default::default()
        };
        let drag = DividerDrag {
            axis: Axis::Columns,
            index: 1,
            start: 0.4,
            original: [25, 40],
            inherited: false,
        };
        for (position, expected) in [
            (1., [15, 55, 10, 20]),
            (0., [15, 10, 55, 20]),
            (0.4, [15, 25, 40, 20]),
        ] {
            drag.resize(&mut config, point(px(WIDTH * position), px(0.)));
            assert_eq!(config.columns, expected);
            assert_eq!(config.rows, [50, 50]);
            assert!(config.validate().is_ok());
        }
        let row = DividerDrag {
            axis: Axis::Rows,
            start: 0.5,
            index: 0,
            original: [50, 50],
            inherited: false,
        };
        row.resize(&mut config, point(px(0.), px(HEIGHT * 0.73)));
        assert_eq!(config.rows, [73, 27]);
        assert_eq!(config.columns, [15, 25, 40, 20]);
    }
}
