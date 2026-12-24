use super::*;
use crate::enhance::window_enhance::SnapConfig;

const COLUMNS: &str = "分屏列宽";
const ROWS: &str = "分屏行高";

fn parts(text: &str) -> Option<Vec<u8>> {
    text.split([',', '，'])
        .map(|part| part.trim().parse().ok())
        .collect()
}

fn display(parts: &[u8]) -> String {
    parts
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn preview(config: &SnapConfig, cx: &App) -> Div {
    let mut grid = col().gap_0().w(px(168.)).h(px(96.));
    for &height in &config.rows {
        let mut strip = row().gap_0().h(px(0.96 * f32::from(height)));
        for &width in &config.columns {
            strip = strip.child(
                div()
                    .p(px(1.5))
                    .h_full()
                    .w(px(1.68 * f32::from(width)))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(3.))
                            .border_1()
                            .border_color(cx.theme().primary.opacity(0.55))
                            .bg(cx.theme().primary.opacity(0.16)),
                    ),
            );
        }
        grid = grid.child(strip);
    }
    grid
}

impl Settings {
    pub(super) fn snap_settings(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let config = self.snap().clone();
        let mut panel = card(cx)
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
        let mut presets = row().flex_wrap();
        for (name, columns, rows) in [
            ("左右", vec![50, 50], vec![100]),
            ("上下", vec![100], vec![50, 50]),
            ("三列", vec![33, 34, 33], vec![100]),
            ("四格", vec![50, 50], vec![50, 50]),
            ("主副栏", vec![66, 34], vec![100]),
        ] {
            presets = presets.child(pill_chip(
                cx,
                format!("snap-{name}"),
                name,
                config.columns == columns && config.rows == rows,
                move |s| {
                    let snap = s.snap_mut();
                    snap.columns.clone_from(&columns);
                    snap.rows.clone_from(&rows);
                    for key in [COLUMNS, ROWS] {
                        s.controls.inputs.remove(key);
                        s.numbers.remove(key);
                    }
                    Ok(())
                },
            ));
        }
        let mut editor = col().gap_2().flex_1().min_w_0().child(presets);
        for (key, label, initial) in [
            (COLUMNS, "列宽 %", &config.columns),
            (ROWS, "行高 %", &config.rows),
        ] {
            let field = self.input(key, display(initial), win, cx, move |s, value| {
                let Some(values) = parts(&value) else {
                    s.numbers.insert(key, value);
                    return;
                };
                let mut snap = s.snap().clone();
                if key == COLUMNS {
                    snap.columns = values;
                } else {
                    snap.rows = values;
                }
                if snap.validate().is_err() {
                    s.numbers.insert(key, value);
                    return;
                }
                s.numbers.remove(key);
                *s.snap_mut() = snap;
            });
            editor = editor.child(
                row()
                    .child(note(label, cx))
                    .child(div().flex_1().min_w_0().child(field)),
            );
        }
        let layout = row().flex_wrap().gap_4().child(editor);
        if config.validate().is_ok() {
            panel = panel.child(layout.child(preview(&config, cx)));
        } else {
            panel = panel.child(layout);
        }
        panel
    }
}
