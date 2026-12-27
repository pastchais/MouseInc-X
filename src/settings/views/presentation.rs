use super::*;
use crate::presentation::{
    Shortcut,
    echo::{EchoFont, EchoPosition, EchoStyle, KeyboardScope, trial::Trial},
};
use anyhow::Context as _;
use component::{Disableable, checkbox::Checkbox};
use std::{cell::Cell, collections::BTreeSet, rc::Rc, sync::Arc};

const ACCENT: &str = "键帽强调色";

fn position_ratios(position: EchoPosition) -> (u16, u16) {
    match position {
        EchoPosition::TopCenter => (500, 0),
        EchoPosition::BottomCenter => (500, 1000),
        EchoPosition::BottomLeft => (0, 1000),
        EchoPosition::BottomRight => (1000, 1000),
        EchoPosition::Free { x, y } => (x, y),
    }
}

fn position_title(position: EchoPosition) -> &'static str {
    match position {
        EchoPosition::TopCenter => "顶部居中",
        EchoPosition::BottomCenter => "底部居中",
        EchoPosition::BottomLeft => "左下角",
        EchoPosition::BottomRight => "右下角",
        EchoPosition::Free { .. } => "自定义位置",
    }
}

pub(super) fn position_label(position: EchoPosition) -> String {
    if let EchoPosition::Free { x, y } = position {
        return format!(
            "键帽位置：水平 {:.1}% · 垂直 {:.1}%",
            f32::from(x) / 10.,
            f32::from(y) / 10.
        );
    }
    format!("键帽位置：{}", position_title(position))
}

pub(super) fn echo_marker(position: EchoPosition, cx: &App) -> Div {
    let (horizontal, vertical) = position_ratios(position);
    screen_marker(
        f32::from(horizontal) / 1000.,
        f32::from(vertical) / 1000.,
        cx,
    )
}

fn desktop_preview_available(status: &Status, busy: bool) -> bool {
    status.online && status.compatibility_error.is_none() && !status.paused && !busy
}

// 预览帧只取决于回显配置、快捷键集合、主题、聚焦状态、缩放与动画 token；
// 无关 hover 或静止重绘命中缓存，不再重建 GPU 纹理。
#[derive(Clone, PartialEq)]
struct PreviewKey {
    echo: crate::presentation::echo::EchoConfig,
    demo_shortcuts: BTreeSet<Shortcut>,
    theme: ThemeConfig,
    light_theme: bool,
    dark: bool,
    sample: bool,
    scale: u32,
    token: u64,
}

struct PreviewCache {
    key: PreviewKey,
    width: f32,
    height: f32,
    opacity: f32,
}

#[derive(Default)]
pub(crate) struct Preview {
    focus: Option<FocusHandle>,
    subscriptions: Option<[Subscription; 2]>,
    timer: Option<Task<()>>,
    trial: Trial,
    image: Option<Arc<RenderImage>>,
    cache: Option<PreviewCache>,
    token: u64,
}

impl Preview {
    pub(crate) fn focused(&self, win: &Window) -> bool {
        win.is_window_active()
            && self
                .focus
                .as_ref()
                .is_some_and(|focus| focus.is_focused(win))
    }

    pub(crate) fn stop(&mut self) {
        self.focus = None;
        self.subscriptions = None;
        self.trial = Trial::default();
        self.timer = None;
        self.cache = None;
        self.bump();
    }

    pub(in crate::settings) fn drop_image(&mut self, win: &mut Window) {
        if let Some(image) = self.image.take()
            && let Err(error) = win.drop_image(image)
        {
            eprintln!("释放键帽预览图片失败 {error:#}");
        }
    }

    fn bump(&mut self) {
        self.token = self.token.wrapping_add(1);
    }

    fn clear(&mut self, win: &mut Window) {
        self.timer = None;
        self.trial.clear();
        self.cache = None;
        self.bump();
        self.drop_image(win);
    }

    fn picture(
        &mut self,
        cfg: &Config,
        win: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Result<Div> {
        let sample = !self.focused(win);
        let scale = win.scale_factor();
        let key = PreviewKey {
            echo: cfg.live_echo.clone(),
            demo_shortcuts: cfg.demo_shortcuts.clone(),
            theme: cfg.theme.clone(),
            light_theme: cfg.radial.light_theme,
            dark: cx.theme().is_dark(),
            sample,
            scale: scale.to_bits(),
            token: self.token,
        };
        if self.cache.as_ref().is_none_or(|cache| cache.key != key) {
            self.timer = None;
            self.drop_image(win);
            self.cache = None;
            let frame = self.trial.render(cfg, sample, scale)?;
            if let Some(delay) = frame.as_ref().and_then(|frame| frame.next) {
                self.timer = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = this.update(cx, |s, cx| {
                        s.echo_preview.bump();
                        cx.notify();
                    });
                }));
            }
            if let Some(frame) = frame {
                let (width, height) = (frame.pixels.width(), frame.pixels.height());
                let mut bytes = frame.pixels.take();
                for pixel in bytes.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
                let rgba = image::RgbaImage::from_raw(width, height, bytes)
                    .context("键帽预览图片大小异常")?;
                self.image = Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])));
                self.cache = Some(PreviewCache {
                    key,
                    width: width as f32 / scale,
                    height: height as f32 / scale,
                    opacity: frame.opacity,
                });
            } else {
                self.cache = Some(PreviewCache {
                    key,
                    width: 0.,
                    height: 0.,
                    opacity: 0.,
                });
            }
        }
        let Some(cache) = &self.cache else {
            return Ok(note("等待符合筛选条件的快捷键", cx));
        };
        let (width, height, opacity) = (cache.width, cache.height, cache.opacity);
        let Some(image) = self.image.clone() else {
            return Ok(note("等待符合筛选条件的快捷键", cx));
        };
        Ok(div().w(px(width)).h(px(height)).opacity(opacity).child(
            canvas(
                |_, _, _| (),
                move |bounds, _, win, _| {
                    if let Err(error) =
                        win.paint_image(bounds, bounds, Corners::default(), image, 0, false)
                    {
                        eprintln!("绘制键帽预览失败 {error:#}");
                    }
                },
            )
            .size_full(),
        ))
    }
}

impl Settings {
    pub fn presentation(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let options = self.draft.live_echo.clone();
        let modules = settings_group(cx)
            .child(self.echo_switch(
                cx,
                "echo-keyboard",
                "键盘键帽",
                options.keyboard,
                |s, on| s.draft.live_echo.keyboard = on,
            ))
            .child(
                self.echo_switch(cx, "echo-mouse", "鼠标提示", options.mouse, |s, on| {
                    s.draft.live_echo.mouse = on
                })
                .border_t_1(),
            )
            .child(
                self.echo_switch(
                    cx,
                    "echo-actions",
                    "手势与动作名称",
                    options.actions,
                    |s, on| s.draft.live_echo.actions = on,
                )
                .border_t_1(),
            );
        let protected = self.draft.recording_privacy.is_some();
        let trial = if protected {
            self.echo_preview.stop();
            self.echo_preview.drop_image(win);
            div()
        } else {
            self.echo_trial(win, cx)
        };
        let preview_available = desktop_preview_available(&self.status, self.busy);
        let preview_hint = if self.status.paused {
            "常驻核心已暂停"
        } else if !self.status.online || self.status.compatibility_error.is_some() {
            "常驻核心不可用"
        } else {
            "正在同步设置"
        };
        let preview = card(cx)
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(heading("桌面试用"))
                    .child(
                        button(cx, "echo-preview", "在桌面预览", |s| {
                            s.demo(Request::TriggerEchoPreview)
                        })
                        .primary()
                        .disabled(!preview_available),
                    ),
            )
            .when(!preview_available, |d| d.child(note(preview_hint, cx)))
            .child(trial);
        let mut content = col()
            .gap_4()
            .child(modules)
            .when(!protected, |panel| panel.child(preview))
            .child(row().child(disclosure(
                cx,
                "echo-advanced",
                "更多设置",
                self.echo_advanced,
                |s| {
                    s.echo_advanced = !s.echo_advanced;
                    Ok(())
                },
            )));

        if self.echo_advanced {
            let mut scopes = segment_group(cx);
            for (id, title, scope) in [
                ("echo-custom", "自定义筛选", KeyboardScope::Custom),
                ("echo-demo", "快捷键演示", KeyboardScope::Demo),
            ] {
                scopes = scopes.child(segment(cx, id, title, options.scope == scope, move |s| {
                    s.draft.live_echo.scope = scope;
                    Ok(())
                }));
            }
            let selected = &self.draft.demo_shortcuts;
            let selection_count = selected.len();
            let mut shortcuts = row().flex_wrap().gap_2();
            for shortcut in Shortcut::ALL {
                shortcuts = shortcuts.child(
                    div().w(px(196.)).child(
                        Checkbox::new(SharedString::from(format!("demo-{}", shortcut.keys())))
                            .label(format!("{}  {}", shortcut.keys(), shortcut.label()))
                            .checked(selected.contains(&shortcut))
                            .disabled(self.busy)
                            .on_change(cx.listener(move |s, on: &bool, _, cx| {
                                if *on {
                                    s.draft.demo_shortcuts.insert(shortcut);
                                } else {
                                    s.draft.demo_shortcuts.remove(&shortcut);
                                }
                                s.changed();
                                cx.notify();
                            })),
                    ),
                );
            }
            let mut styles = segment_group(cx).flex_wrap();
            for (id, title, style) in [
                ("echo-raised", "立体", EchoStyle::Raised),
                ("echo-compact", "紧凑", EchoStyle::Compact),
                ("echo-contrast", "高对比", EchoStyle::Contrast),
            ] {
                styles = styles.child(segment(cx, id, title, options.style == style, move |s| {
                    s.draft.live_echo.style = style;
                    Ok(())
                }));
            }
            let mut fonts = segment_group(cx).flex_wrap();
            for (id, title, font) in [
                ("echo-system", "系统", EchoFont::System),
                ("echo-segoe", "Segoe UI", EchoFont::SegoeUi),
                ("echo-consolas", "Consolas", EchoFont::Consolas),
            ] {
                fonts = fonts.child(segment(cx, id, title, options.font == font, move |s| {
                    s.draft.live_echo.font = font;
                    Ok(())
                }));
            }
            let accent = self.input(ACCENT, options.accent.clone(), win, cx, |s, value| {
                s.draft.live_echo.accent = value;
            });
            let mut colors = row().gap_2().flex_wrap();
            for (id, value) in [
                ("blue", 0x3b82f6),
                ("green", 0x10b981),
                ("orange", 0xf97316),
                ("pink", 0xec4899),
                ("purple", 0x8b5cf6),
            ] {
                let selected = options.accent_rgb().is_ok_and(|color| color == Some(value));
                colors = colors.child(
                    div()
                        .id(SharedString::from(format!("echo-accent-{id}")))
                        .size(px(25.))
                        .rounded_md()
                        .cursor_pointer()
                        .border_2()
                        .border_color(if selected {
                            cx.theme().foreground
                        } else {
                            cx.theme().background
                        })
                        .bg(rgb(value))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if !s.busy {
                                s.draft.live_echo.accent = format!("#{value:06X}");
                                s.controls.inputs.remove(ACCENT);
                                s.changed();
                                cx.notify();
                            }
                        })),
                );
            }
            colors = colors.child(div().w(px(124.)).child(accent)).child(button(
                cx,
                "echo-theme-color",
                "跟随主题",
                |s| {
                    s.draft.live_echo.accent.clear();
                    s.controls.inputs.remove(ACCENT);
                    Ok(())
                },
            ));
            let defaults = crate::presentation::echo::EchoConfig::default();
            let size = self.slider_with_reset(
                "键帽大小",
                f32::from(options.size),
                (70., 160., 5.),
                f32::from(defaults.size),
                cx,
                |cfg, v| {
                    cfg.live_echo.size = v.round() as u16;
                },
            );
            let opacity = self.slider_with_reset(
                "回显不透明度",
                f32::from(options.opacity),
                (20., 100., 5.),
                f32::from(defaults.opacity),
                cx,
                |cfg, v| {
                    cfg.live_echo.opacity = v.round() as u8;
                },
            );
            let hold = self.slider_with_reset(
                "键帽停留时间",
                f32::from(options.hold_ms),
                (150., 3000., 50.),
                f32::from(defaults.hold_ms),
                cx,
                |cfg, value| cfg.live_echo.hold_ms = value.round() as u16,
            );
            content = content
                .child(
                    card(cx)
                        .child(
                            row()
                                .flex_wrap()
                                .child(heading("显示范围"))
                                .child(div().flex_1())
                                .when(!protected, |line| line.child(scopes))
                                .when(protected, |line| line.child("录屏保护中"))
                                .child(link_btn(
                                    cx,
                                    "presentation-app-rules",
                                    "按应用设置 ›",
                                    |s| {
                                        s.go(3);
                                        Ok(())
                                    },
                                )),
                        )
                        .when(protected || options.scope == KeyboardScope::Custom, |d| {
                            d.child(shortcuts)
                                .child(note(format!("已选 {selection_count} 项"), cx))
                        }),
                )
                .child(
                    card(cx)
                        .child(
                            row()
                                .flex_wrap()
                                .justify_between()
                                .child(heading("键帽试按与外观")),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .justify_between()
                                .child("样式")
                                .child(styles),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .justify_between()
                                .child("字体")
                                .child(fonts),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .justify_between()
                                .child("强调色")
                                .child(colors),
                        )
                        .child(
                            row()
                                .justify_between()
                                .child("大小")
                                .child(note(format!("{}%", options.size), cx)),
                        )
                        .child(size)
                        .child(
                            row()
                                .justify_between()
                                .child("不透明度")
                                .child(note(format!("{}%", options.opacity), cx)),
                        )
                        .child(opacity)
                        .child(
                            row()
                                .justify_between()
                                .child("松开后停留")
                                .child(note(format!("{} ms", options.hold_ms), cx)),
                        )
                        .child(hold)
                        .child(self.echo_switch(
                            cx,
                            "echo-reduce-motion",
                            "减少动效",
                            options.reduce_motion,
                            |s, on| s.draft.live_echo.reduce_motion = on,
                        )),
                )
                .child(self.echo_position(cx));
        }
        content
    }

    fn echo_trial(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let preview = &mut self.echo_preview;
        let focus = preview
            .focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        if preview.subscriptions.is_none() {
            preview.subscriptions = Some([
                cx.on_blur(&focus, win, |s, win, cx| {
                    s.echo_preview.clear(win);
                    cx.notify();
                }),
                cx.observe_window_activation(win, |s, win, cx| {
                    if !win.is_window_active()
                        && s.echo_preview
                            .focus
                            .as_ref()
                            .is_some_and(|f| f.is_focused(win))
                    {
                        s.echo_preview.clear(win);
                        win.focus(&s.focus, cx);
                        cx.notify();
                    }
                }),
            ]);
        }
        let focused = preview.focused(win);
        let picture = match preview.picture(&self.draft, win, cx) {
            Ok(picture) => picture,
            Err(err) => note(format!("预览失败，{err:#}"), cx),
        };
        let hint = if focused {
            "试按中 · Esc 退出"
        } else {
            "点击试按"
        };
        let trial = div()
            .id("echo-trial")
            .track_focus(&focus)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .h(px(122.))
            .cursor_pointer()
            .overflow_hidden()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(if focused {
                cx.theme().primary
            } else {
                cx.theme().border
            })
            .bg(cx.theme().background)
            .child(
                div()
                    .h(px(82.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(picture),
            )
            .child(note(hint, cx))
            .on_click(cx.listener(move |_, _, win, cx| {
                win.focus(&focus, cx);
                cx.notify();
            }))
            .on_mouse_down_out(cx.listener(|s, _, win, cx| {
                if s.echo_preview.focused(win) {
                    s.echo_preview.clear(win);
                    win.focus(&s.focus, cx);
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|s, event: &KeyDownEvent, win, cx| {
                if !s.echo_preview.focused(win) {
                    return;
                }
                cx.stop_propagation();
                win.prevent_default();
                if event.keystroke.key == "escape" {
                    s.echo_preview.clear(win);
                    win.focus(&s.focus, cx);
                    cx.notify();
                } else if event.prefer_character_input {
                    s.echo_preview.clear(win);
                    cx.notify();
                } else if s
                    .echo_preview
                    .trial
                    .key(&s.draft, &event.keystroke, true, event.is_held)
                {
                    s.echo_preview.bump();
                    cx.notify();
                }
            }))
            .on_key_up(cx.listener(|s, event: &KeyUpEvent, win, cx| {
                if s.echo_preview.focused(win) {
                    cx.stop_propagation();
                    if s.echo_preview
                        .trial
                        .key(&s.draft, &event.keystroke, false, false)
                    {
                        s.echo_preview.bump();
                        cx.notify();
                    }
                }
            }))
            .on_modifiers_changed(cx.listener(|s, event: &ModifiersChangedEvent, win, cx| {
                if s.echo_preview.focused(win)
                    && s.echo_preview
                        .trial
                        .modifiers(&event.modifiers, Instant::now())
                {
                    s.echo_preview.bump();
                    cx.notify();
                }
            }));
        div().child(trial)
    }

    fn move_echo(&mut self, point: Point<Pixels>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let position = drag_position(f32::from(point.x), f32::from(point.y));
        if self.draft.live_echo.position != position {
            self.preview_edit("键帽位置", |cfg| cfg.live_echo.position = position);
            cx.notify();
        }
    }

    fn echo_position(&self, cx: &Context<Self>) -> Div {
        let current = self.draft.live_echo.position;
        let mut positions = row().gap_1();
        for (id, position) in [
            ("echo-top", EchoPosition::TopCenter),
            ("echo-bottom", EchoPosition::BottomCenter),
            ("echo-left", EchoPosition::BottomLeft),
            ("echo-right", EchoPosition::BottomRight),
        ] {
            positions = positions.child(visual_choice(
                cx,
                id,
                position_title(position),
                current == position,
                echo_marker(position, cx),
                move |settings| {
                    settings.draft.live_echo.position = position;
                    Ok(())
                },
            ));
        }
        let (x, y) = position_ratios(current);
        let origin = Rc::new(Cell::new(Point::default()));
        let down = origin.clone();
        let moving = origin.clone();
        let map = drag_surface("echo-position-map", cx)
            .role(Role::Image)
            .aria_label(position_label(current))
            .relative()
            .cursor_pointer()
            .w(px(MAP_WIDTH))
            .h(px(MAP_HEIGHT))
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                canvas(
                    move |bounds, _, _| origin.set(bounds.origin),
                    |_, _, _, _| (),
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px((MAP_WIDTH - MARKER_WIDTH) * f32::from(x) / 1000.))
                    .top(px((MAP_HEIGHT - MARKER_HEIGHT) * f32::from(y) / 1000.))
                    .w(px(MARKER_WIDTH))
                    .h(px(MARKER_HEIGHT))
                    .flex()
                    .justify_center()
                    .items_center()
                    .rounded_md()
                    .bg(cx.theme().primary)
                    .text_color(cx.theme().primary_foreground)
                    .text_size(px(12.))
                    .child("Ctrl + S"),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    s.finish_slider();
                    s.controls.echo_drag = true;
                    s.move_echo(e.position - down.get(), cx);
                }),
            )
            .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                if s.controls.echo_drag && e.dragging() {
                    s.move_echo(e.position - moving.get(), cx);
                }
            }));
        card(cx)
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(heading("屏幕位置"))
                    .child(positions),
            )
            .child(
                row().flex_wrap().child(map).child(
                    col()
                        .when(matches!(current, EchoPosition::Free { .. }), |d| {
                            d.child(note(
                                format!(
                                    "水平 {:.1}% · 垂直 {:.1}%",
                                    f32::from(x) / 10.,
                                    f32::from(y) / 10.
                                ),
                                cx,
                            ))
                        })
                        .child(button(
                            cx,
                            "echo-place-preview",
                            "在桌面查看位置",
                            |s| s.demo(Request::TriggerEchoPreview),
                        )),
                ),
            )
    }

    fn echo_switch(
        &self,
        cx: &Context<Self>,
        id: &'static str,
        label: &'static str,
        on: bool,
        edit: impl Fn(&mut Self, bool) + 'static,
    ) -> Div {
        settings_row(cx)
            .child(label)
            .child(toggle(cx, id, label, on, edit).disabled(self.busy))
    }
}

const MAP_WIDTH: f32 = 312.;
const MAP_HEIGHT: f32 = 176.;
const MARKER_WIDTH: f32 = 66.;
const MARKER_HEIGHT: f32 = 24.;

fn drag_position(x: f32, y: f32) -> EchoPosition {
    let ratio = |pos: f32, length: f32, marker: f32| {
        ((pos - marker / 2.) * 1000. / (length - marker))
            .round()
            .clamp(0., 1000.) as u16
    };
    EchoPosition::Free {
        x: ratio(x, MAP_WIDTH, MARKER_WIDTH),
        y: ratio(y, MAP_HEIGHT, MARKER_HEIGHT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn desktop_preview_requires_a_ready_unpaused_core() {
        let mut status = Status::default();
        assert!(!desktop_preview_available(&status, false));

        status.online = true;
        assert!(desktop_preview_available(&status, false));
        assert!(!desktop_preview_available(&status, true));

        status.paused = true;
        assert!(!desktop_preview_available(&status, false));
        status.paused = false;
        status.compatibility_error = Some("旧版本".into());
        assert!(!desktop_preview_available(&status, false));
    }

    #[::core::prelude::v1::test]
    fn keyboard_drag_clamps_to_visible_area() {
        assert_eq!(
            drag_position(-15., 500.),
            EchoPosition::Free { x: 0, y: 1000 }
        );
        assert_eq!(
            drag_position(MAP_WIDTH / 2., MAP_HEIGHT / 2.),
            EchoPosition::Free { x: 500, y: 500 }
        );
    }
}
