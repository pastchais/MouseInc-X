use super::*;
use crate::config::{Action, ThemeAppearance};
use component::{
    Disableable, IndexPath,
    select::{Select, SelectEvent, SelectState},
};

fn sync_dwm_dark_mode(dark: bool) {
    use windows::{
        Win32::{
            Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
            UI::WindowsAndMessaging::FindWindowW,
        },
        core::HSTRING,
    };
    if let Ok(hwnd) = unsafe { FindWindowW(None, &HSTRING::from(TITLE)) } {
        let enabled: i32 = i32::from(dark);
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const enabled).cast(),
                size_of::<i32>() as u32,
            );
        }
    }
}

pub fn format_keystroke(k: &Keystroke) -> Option<String> {
    let raw = k.key.trim().to_ascii_lowercase();
    if matches!(
        raw.as_str(),
        "" | "control" | "alt" | "shift" | "meta" | "super" | "platform" | "function" | "escape"
    ) {
        return None;
    }
    let key = match raw.as_str() {
        "space" | " " => "Space".to_owned(),
        "enter" | "return" => "Enter".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "tab" => "Tab".to_owned(),
        "delete" => "Delete".to_owned(),
        "insert" => "Insert".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pageup" => "PageUp".to_owned(),
        "pagedown" => "PageDown".to_owned(),
        "left" => "Left".to_owned(),
        "right" => "Right".to_owned(),
        "up" => "Up".to_owned(),
        "down" => "Down".to_owned(),
        s if s.starts_with('f') && s.len() >= 2 && s[1..].chars().all(|c| c.is_ascii_digit()) => {
            s.to_ascii_uppercase()
        }
        s if s.len() == 1 && s.chars().all(|c| c.is_ascii_alphanumeric()) => s.to_ascii_uppercase(),
        _ => return None,
    };
    let mut parts = Vec::new();
    if k.modifiers.control {
        parts.push("Ctrl");
    }
    if k.modifiers.alt {
        parts.push("Alt");
    }
    if k.modifiers.shift {
        parts.push("Shift");
    }
    if k.modifiers.platform {
        parts.push("Win");
    }
    let mut chord = parts.join("+");
    if !chord.is_empty() {
        chord.push('+');
    }
    chord.push_str(&key);
    crate::actions::hotkey_parse::parse(&chord).ok()?;
    Some(chord)
}

pub fn row() -> Div {
    div().flex().items_center().gap_2()
}
pub fn col() -> Div {
    div().flex().flex_col().gap_3().min_w_0()
}
pub fn card(cx: &App) -> Div {
    col()
        .p_4()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().muted)
        .flex_shrink_0()
}
pub fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(13.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}
pub fn kbd(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .px_2()
        .py(px(2.))
        .rounded(px(4.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background)
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}
pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(15.))
        .child(text.into())
}
pub fn module_switch(cx: &Context<Settings>, id: ModuleId, on: bool, commit: bool) -> Switch {
    Switch::new(SharedString::from(format!("module-{id:?}")))
        .checked(on)
        .on_change(cx.listener(move |s, next, _, cx| {
            if s.busy {
                return;
            }
            let save_now = commit && !s.dirty();
            match s.draft.set_enabled(id, *next) {
                Ok(()) => s.quick_commit(save_now),
                Err(e) => s.error = e.to_string(),
            }
            cx.notify();
        }))
}
pub fn practice_button(cx: &Context<Settings>, kind: practice::Kind) -> Button {
    let text = if kind == practice::Kind::Pointer {
        "自动校准"
    } else {
        "在桌面练习"
    };
    button(cx, format!("practice-{kind:?}"), text, move |s| {
        s.start_practice(kind)
    })
}
pub fn button(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    f: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Button {
    Button::new(id.into())
        .compact()
        .label(label.into())
        .on_click(cx.listener(move |s, _, _, cx| {
            if s.busy {
                return;
            }
            let previous = s.draft.clone();
            s.error.clear();
            if let Err(e) = f(s) {
                s.error = format!("{e:#}")
            } else if previous != s.draft {
                s.changed();
                if s.draft.theme != s.last_theme {
                    s.last_theme = s.draft.theme.clone();
                    apply_theme(&s.last_theme, cx);
                }
            }
            cx.notify();
        }))
}
pub fn toggle(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    on: bool,
    f: impl Fn(&mut Settings, bool) + 'static,
) -> Switch {
    Switch::new(id.into())
        .checked(on)
        .on_change(cx.listener(move |s, on, _, cx| {
            f(s, *on);
            s.changed();
            if s.draft.theme != s.last_theme {
                s.last_theme = s.draft.theme.clone();
                apply_theme(&s.last_theme, cx);
            }
            cx.notify()
        }))
}
pub fn quick_toggle(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    on: bool,
    f: impl Fn(&mut Settings, bool) + 'static,
) -> Switch {
    Switch::new(id.into())
        .checked(on)
        .on_change(cx.listener(move |s, on, _, cx| {
            let was_clean = !s.dirty();
            f(s, *on);
            if s.draft.theme != s.last_theme {
                s.last_theme = s.draft.theme.clone();
                apply_theme(&s.last_theme, cx);
            }
            s.quick_commit(was_clean);
            cx.notify()
        }))
}
pub fn segment_group(cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(cx.theme().radius)
        .bg(cx.theme().background)
        .border_1()
        .border_color(cx.theme().border)
}

pub fn segment_item(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    cx: &App,
) -> Stateful<Div> {
    let hover_bg = cx.theme().accent;
    let active_bg = cx.theme().sidebar_accent;
    let active_border = cx.theme().primary.opacity(0.5);
    let active_fg = cx.theme().primary;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let r = (f32::from(cx.theme().radius) - 2.0).max(4.0);
    div()
        .id(id.into())
        .h(px(26.))
        .px(px(10.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(r))
        .border_1()
        .border_color(if active {
            active_border
        } else {
            Hsla::transparent_black()
        })
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(if active { active_fg } else { muted })
        .when(active, |d| {
            d.bg(active_bg).font_weight(FontWeight::SEMIBOLD)
        })
        .when(!active, move |d| {
            d.hover(move |s| s.bg(hover_bg).text_color(fg))
        })
        .child(label.into())
}

pub fn segment(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    f: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Stateful<Div> {
    segment_item(id, label, active, cx).on_click(cx.listener(move |s, _, _, cx| {
        if s.busy {
            return;
        }
        let previous = s.draft.clone();
        s.error.clear();
        if let Err(e) = f(s) {
            s.error = format!("{e:#}")
        } else if previous != s.draft {
            s.changed();
            if s.draft.theme != s.last_theme {
                s.last_theme = s.draft.theme.clone();
                apply_theme(&s.last_theme, cx);
            }
        }
        cx.notify();
    }))
}

pub fn pill_chip(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    f: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Stateful<Div> {
    let hover_bg = cx.theme().accent;
    let active_bg = cx.theme().sidebar_accent;
    let primary = cx.theme().primary;
    let border = cx.theme().border;
    let card_bg = cx.theme().muted;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let r = (f32::from(cx.theme().radius) - 1.0).max(4.0);
    div()
        .id(id.into())
        .h(px(28.))
        .px(px(10.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(r))
        .border_1()
        .border_color(if active { primary } else { border })
        .bg(if active { active_bg } else { card_bg })
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(if active { primary } else { muted })
        .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
        .when(!active, move |d| {
            d.hover(move |s| s.bg(hover_bg).text_color(fg))
        })
        .child(label.into())
        .on_click(cx.listener(move |s, _, _, cx| {
            if s.busy {
                return;
            }
            let previous = s.draft.clone();
            s.error.clear();
            if let Err(e) = f(s) {
                s.error = format!("{e:#}")
            } else if previous != s.draft {
                s.changed();
                if s.draft.theme != s.last_theme {
                    s.last_theme = s.draft.theme.clone();
                    apply_theme(&s.last_theme, cx);
                }
            }
            cx.notify();
        }))
}

pub fn link_btn(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    f: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Stateful<Div> {
    let hover_bg = cx.theme().accent;
    let border = cx.theme().border;
    let primary = cx.theme().primary;
    let muted = cx.theme().muted_foreground;
    let r = (f32::from(cx.theme().radius) - 2.0).max(4.0);
    div()
        .id(id.into())
        .h(px(26.))
        .px(px(9.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(r))
        .border_1()
        .border_color(Hsla::transparent_black())
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(muted)
        .hover(move |s| s.bg(hover_bg).border_color(border).text_color(primary))
        .child(label.into())
        .on_click(cx.listener(move |s, _, _, cx| {
            if s.busy {
                return;
            }
            let previous = s.draft.clone();
            s.error.clear();
            if let Err(e) = f(s) {
                s.error = format!("{e:#}")
            } else if previous != s.draft {
                s.changed();
            }
            cx.notify();
        }))
}

pub fn tag_remove(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    f: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Stateful<Div> {
    let danger = cx.theme().danger;
    let danger_bg = cx.theme().danger.opacity(0.10);
    let border = cx.theme().border;
    let bg = cx.theme().background;
    let fg = cx.theme().foreground;
    let r = (f32::from(cx.theme().radius) - 2.0).max(4.0);
    div()
        .id(id.into())
        .h(px(26.))
        .px(px(9.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(r))
        .border_1()
        .border_color(border)
        .bg(bg)
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(fg)
        .hover(move |s| {
            s.bg(danger_bg)
                .border_color(danger.opacity(0.5))
                .text_color(danger)
        })
        .child(label.into())
        .on_click(cx.listener(move |s, _, _, cx| {
            if s.busy {
                return;
            }
            let previous = s.draft.clone();
            s.error.clear();
            if let Err(e) = f(s) {
                s.error = format!("{e:#}")
            } else if previous != s.draft {
                s.changed();
            }
            cx.notify();
        }))
}

pub fn danger_btn(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    f: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Stateful<Div> {
    let danger = cx.theme().danger;
    let danger_bg = cx.theme().danger.opacity(0.12);
    let muted = cx.theme().muted_foreground;
    let r = (f32::from(cx.theme().radius) - 2.0).max(4.0);
    div()
        .id(id.into())
        .h(px(26.))
        .px(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(r))
        .border_1()
        .border_color(Hsla::transparent_black())
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(muted)
        .hover(move |s| {
            s.bg(danger_bg)
                .border_color(danger.opacity(0.4))
                .text_color(danger)
        })
        .child(label.into())
        .on_click(cx.listener(move |s, _, _, cx| {
            if s.busy {
                return;
            }
            let previous = s.draft.clone();
            s.error.clear();
            if let Err(e) = f(s) {
                s.error = format!("{e:#}")
            } else if previous != s.draft {
                s.changed();
            }
            cx.notify();
        }))
}

/// Crisp vector Logo A (six-segment radial arcs + piercing cursor arrow) painted directly on GPUI canvas.
pub fn logo_badge(pal: BrandPalette, size_px: f32) -> Div {
    div()
        .size(px(size_px))
        .flex_shrink_0()
        .rounded(px(size_px * 0.24))
        .bg(rgb(pal.logo_bg))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let s = f32::from(bounds.size.width) / 64.0;
                    let o = bounds.origin;
                    let pt = |x: f32, y: f32| o + point(px(x * s), px(y * s));

                    let ac: Hsla = rgb(pal.accent).into();
                    for (start_deg, end_deg, alpha) in [
                        (-74.0f32, -17.0f32, 0.95f32),
                        (7.0, 58.0, 0.72),
                        (82.0, 132.0, 0.52),
                        (155.0, 205.0, 0.38),
                    ] {
                        let mut arc = PathBuilder::stroke(px((4.6 * s).max(1.2)));
                        let steps = 16;
                        for i in 0..=steps {
                            let deg = start_deg + (end_deg - start_deg) * (i as f32 / steps as f32);
                            let (sn, cs) = deg.to_radians().sin_cos();
                            let p = pt(32.0 + cs * 20.0, 32.0 + sn * 20.0);
                            if i == 0 {
                                arc.move_to(p);
                            } else {
                                arc.line_to(p);
                            }
                        }
                        if let Ok(path) = arc.build() {
                            window.paint_path(path, ac.opacity(alpha));
                        }
                    }

                    let mut arrow = PathBuilder::fill();
                    arrow.move_to(pt(16.0, 14.0));
                    arrow.line_to(pt(44.0, 26.5));
                    arrow.line_to(pt(31.5, 31.2));
                    arrow.line_to(pt(26.8, 44.0));
                    arrow.close();
                    if let Ok(path) = arrow.build() {
                        window.paint_path(path, rgb(pal.logo_fg));
                    }

                    let mut dot = PathBuilder::fill();
                    for i in 0..=16 {
                        let a = (i as f32 / 16.0) * std::f32::consts::TAU;
                        let p = pt(42.0 + a.cos() * 3.6, 42.0 + a.sin() * 3.6);
                        if i == 0 {
                            dot.move_to(p);
                        } else {
                            dot.line_to(p);
                        }
                    }
                    dot.close();
                    if let Ok(path) = dot.build() {
                        window.paint_path(path, rgb(pal.accent));
                    }
                },
            )
            .size_full(),
        )
}

pub fn module_icon(id: ModuleId) -> &'static [u8] {
    match id {
        ModuleId::PointerLocator => nav_svg(2),
        ModuleId::RadialMenu => nav_svg(1),
        ModuleId::MouseGesture => nav_svg(4),
        ModuleId::Hotkeys | ModuleId::Keycast => {
            icon!("M2 5h20v14H2zM6 10h.2M10 10h.2M14 10h.2M18 10h.2M8 15h8")
        }
        ModuleId::WheelEdge => icon!("M5 10a7 7 0 0 1 14 0v4a7 7 0 0 1-14 0zM12 7v4"),
        ModuleId::HotCorner => icon!("M3 9V3h6m6 0h6v6M3 15v6h6m6 0h6v-6M9 9l8 8m-6 0h6v-6"),
        ModuleId::WindowEnhance => icon!("M4 4h16v16H4zM4 9h16M9 9v11"),
        ModuleId::ClipboardTools => icon!("M8 5H5v16h14V5h-3M8 3h8v4H8zM9 12h6m-6 4h4"),
    }
}

pub fn nav_svg(view: usize) -> &'static [u8] {
    match view {
        9 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" fill="none"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/><path d="M14 6.5h7M17.5 3v7"/></svg>"#,
        8 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="13" rx="2"/><path d="M12 17v4M8 21h8M9 8l6 2-3 1-1 3z"/></svg>"#,
        0 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/></svg>"#,
        1 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="3"/></svg>"#,
        2 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4l7.07 17 2.51-7.39L21 11.07z"/></svg>"#,
        3 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 10h18"/></svg>"#,
        4 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 17c4-8 8 4 16-10"/></svg>"#,
        5 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M13 2L3 14h9l-1 8 10-12h-9z"/></svg>"#,
        7 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="8" width="16" height="11" rx="2"/><path d="M12 4v4"/><circle cx="9" cy="13.5" r="1"/><circle cx="15" cy="13.5" r="1"/></svg>"#,
        _ => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="6" x2="20" y2="6"/><line x1="4" y1="12" x2="20" y2="12"/><line x1="4" y1="18" x2="20" y2="18"/><circle cx="9" cy="6" r="2"/><circle cx="15" cy="12" r="2"/><circle cx="11" cy="18" r="2"/></svg>"#,
    }
}

impl Settings {
    pub fn hotkey_recorder_btn(
        &self,
        id: impl Into<SharedString>,
        target: HotkeyTarget,
        cx: &Context<Self>,
    ) -> Button {
        let active = self.recording_hotkey == Some(target);
        let btn = Button::new(id.into())
            .compact()
            .label(if active {
                "请按下组合键… (Esc 取消)"
            } else {
                "按键录制"
            })
            .on_click(cx.listener(move |s, _, w, c| {
                if s.recording_hotkey == Some(target) {
                    s.recording_hotkey = None;
                } else {
                    s.recording_hotkey = Some(target);
                    w.focus(&s.focus, c);
                }
                c.notify();
            }));
        if active { btn.primary() } else { btn }
    }

    pub fn input(
        &mut self,
        key: &'static str,
        value: impl Into<String>,
        win: &mut Window,
        cx: &mut Context<Self>,
        edit: impl Fn(&mut Self, String) + 'static,
    ) -> Input {
        let state = self.controls.inputs.entry(key).or_insert_with(|| {
            let initial = self
                .numbers
                .get(key)
                .cloned()
                .unwrap_or_else(|| value.into());
            let field = cx.new(|cx| {
                InputState::new(win, cx)
                    .placeholder(key)
                    .default_value(initial)
            });
            cx.subscribe(&field, move |s, field, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    edit(s, field.read(cx).value().to_string());
                    s.changed();
                    cx.notify();
                }
            })
            .detach();
            field
        });
        Input::new(state)
    }
    pub fn select(
        &mut self,
        key: &'static str,
        values: Vec<String>,
        index: usize,
        win: &mut Window,
        cx: &mut Context<Self>,
        edit: impl Fn(&mut Self, usize) + 'static,
    ) -> Select<Vec<String>> {
        let state = self.controls.selects.entry(key).or_insert_with(|| {
            let field =
                cx.new(|cx| SelectState::new(values.clone(), Some(IndexPath::new(index)), win, cx));
            cx.subscribe(
                &field,
                move |s, _, SelectEvent::Confirm(value): &SelectEvent<Vec<String>>, cx| {
                    if let Some(i) = values.iter().position(|v| Some(v) == value.as_ref()) {
                        let before = s.draft.clone();
                        edit(s, i);
                        if before != s.draft {
                            s.changed()
                        };
                        cx.notify();
                    }
                },
            )
            .detach();
            field
        });
        Select::new(state)
    }
    pub fn new_name(
        &mut self,
        key: &'static str,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Div, String) {
        let field = self.controls.inputs.entry(key).or_insert_with(|| {
            let field = cx.new(|cx| InputState::new(win, cx).placeholder(key));
            cx.subscribe(&field, |_, _, _: &InputEvent, cx| cx.notify())
                .detach();
            field
        });
        (
            div().flex_1().min_w_0().child(Input::new(field)),
            field.read(cx).value().trim().to_owned(),
        )
    }
    fn nav_button(&self, view: usize, pal: &BrandPalette, cx: &Context<Self>) -> Stateful<Div> {
        let active = self.view == view;
        let hover_bg = rgb(pal.hover);
        let icon_color = if active {
            rgb(pal.accent)
        } else {
            rgb(pal.muted)
        };
        div()
            .id(("nav", view))
            .relative()
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px((pal.radius - 2.0).max(4.0)))
            .cursor_pointer()
            .text_size(px(14.))
            .text_color(if active {
                rgb(pal.nav_active_fg)
            } else {
                rgb(pal.muted)
            })
            .when(active, |d| {
                d.bg(rgb(pal.nav_active_bg))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .hover(move |d| d.bg(hover_bg))
            .when(active, |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(7.))
                        .bottom(px(7.))
                        .w(px(3.))
                        .rounded(px(2.))
                        .bg(rgb(pal.accent)),
                )
            })
            .child(
                Icon::empty()
                    .data(nav_svg(view))
                    .size(px(17.))
                    .text_color(icon_color),
            )
            .child(PAGES[view])
            .on_click(cx.listener(move |s, _, w, c| s.jump(search::Target::Page(view), w, c)))
    }

    fn apply_recorded_hotkey(&mut self, target: HotkeyTarget, chord: String) {
        match target {
            HotkeyTarget::Radial => {
                self.draft.radial.hotkey = chord.clone();
                self.controls.inputs.remove("呼出快捷键");
            }
            HotkeyTarget::GlobalRule(idx) => {
                if let Some(rule) = self.draft.hotkeys.rules.get_mut(idx) {
                    rule.keys = chord.clone();
                }
                self.controls.inputs.remove("热键组合");
            }
            HotkeyTarget::ActionSendKeys => {
                if let Action::SendKeys { keys } = self.action_mut() {
                    *keys = chord.clone();
                }
                self.controls.inputs.remove("如 Ctrl+Shift+C");
            }
        }
        self.recording_hotkey = None;
        self.changed();
        self.toast(format!("已录制快捷键：{chord}"));
    }
}

impl Render for Settings {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = BrandPalette::for_preset(self.draft.theme.preset, cx.theme().is_dark());
        if !search::page_available(&self.draft, self.view, None) {
            self.go(0);
        }
        if self.view != 4 || self.setup.is_some() {
            self.stop_gesture_preview(w, cx);
        }
        if self.title_dark != Some(pal.dark) {
            self.title_dark = Some(pal.dark);
            sync_dwm_dark_mode(pal.dark);
        }

        let status = if !self.status.online {
            "离线编辑"
        } else if self.status.paused {
            "已暂停"
        } else {
            "运行中"
        };

        let titlebar = TitleBar::new().child(
            row()
                .flex_1()
                .justify_between()
                .pr_2()
                .child(
                    row().gap_2().child(logo_badge(pal, 18.)).child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("MouseInc-X"),
                    ),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            div()
                                .size(px(6.5))
                                .rounded_full()
                                .bg(if status == "运行中" {
                                    rgb(pal.ok)
                                } else {
                                    rgb(0xe8aa42)
                                }),
                        )
                        .child(note(status, cx)),
                ),
        );

        let frame = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family(cx.theme().font_family.clone())
            .text_size(px(14.))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .child(titlebar);
        if let Some(setup) = &self.setup {
            return frame
                .capture_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
                    if e.keystroke.key == "escape" && !s.busy && !s.saved.setup_pending {
                        if let Err(err) = s.leave_setup(false) {
                            s.error = err.to_string();
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(self.setup_page(setup, cx));
        }
        let mut nav = col()
            .gap_1()
            .w(px(196.))
            .flex_shrink_0()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().border)
            .px_3()
            .py_3()
            .child(
                div()
                    .id("search-trigger")
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(10.))
                    .py(px(6.))
                    .mb_2()
                    .rounded(px((pal.radius - 2.0).max(4.0)))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(rgb(pal.input))
                    .cursor_pointer()
                    .hover(move |d| d.bg(rgb(pal.hover)))
                    .child(
                        row()
                            .gap_2()
                            .child(
                                Icon::empty()
                                    .data(icon!("M17 17l5 5M18 10a8 8 0 1 1-16 0 8 8 0 0 1 16 0"))
                                    .size(px(15.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(note("搜索设置", cx)),
                    )
                    .child(kbd("Ctrl K", cx))
                    .on_click(cx.listener(|s, _, w, c| s.search(w, c))),
            )
            .child(self.nav_button(0, &pal, cx))
            .child(self.nav_button(8, &pal, cx));
        nav = nav.child(div().my_1().h(px(1.)).bg(cx.theme().border));
        for view in [2, 1, 4, 5] {
            if search::page_available(&self.draft, view, None) {
                nav = nav.child(self.nav_button(view, &pal, cx));
            }
        }
        nav = nav
            .child(self.nav_button(3, &pal, cx))
            .child(self.nav_button(9, &pal, cx))
            .child(div().my_1().h(px(1.)).bg(cx.theme().border))
            .child(self.nav_button(7, &pal, cx))
            .child(self.nav_button(6, &pal, cx));

        let mut appearance = segment_group(cx);
        for mode in ThemeAppearance::ALL {
            let label = if mode == ThemeAppearance::System {
                "自动"
            } else {
                mode.label()
            };
            appearance = appearance.child(
                segment_item(
                    format!("appearance-{mode:?}"),
                    label,
                    self.draft.theme.appearance == mode,
                    cx,
                )
                .flex_1()
                .px_1()
                .on_click(cx.listener(move |s, _, _, cx| {
                    if s.busy || s.draft.theme.appearance == mode {
                        return;
                    }
                    let clean = !s.dirty();
                    s.draft.theme.appearance = mode;
                    s.last_theme = s.draft.theme.clone();
                    apply_theme(&s.last_theme, cx);
                    s.quick_commit(clean);
                    cx.notify();
                })),
            );
        }
        nav = nav.child(div().flex_1()).child(appearance);
        let mut top = row()
            .h(px(64.))
            .px_6()
            .border_b_1()
            .border_color(cx.theme().border)
            .flex_shrink_0()
            .child(heading(PAGES[self.view]).text_size(px(22.)))
            .child(div().flex_1());
        if self.status.online {
            top = top.child(button(
                cx,
                "pause",
                if self.status.paused {
                    "恢复核心"
                } else {
                    "暂停核心"
                },
                |s| {
                    s.submit(Job::Pause(!s.status.paused));
                    Ok(())
                },
            ))
        } else {
            top = top.child(
                button(cx, "start", "启动常驻核心", |s| {
                    use std::os::windows::process::CommandExt;
                    use windows::Win32::System::Threading::{
                        CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
                    };
                    std::process::Command::new(std::env::current_exe()?)
                        .arg("--config")
                        .arg(&s.path)
                        .creation_flags((CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW).0)
                        .spawn()?;
                    Ok(())
                })
                .primary(),
            )
        }
        let body = match self.view {
            1 => self.radial(w, cx),
            2 => self.pointer(w, cx),
            3 => self.rules(w, cx),
            4 => self.gesture(w, cx),
            5 => self.enhance(w, cx),
            6 => self.config_view(w, cx),
            7 => self.agent_view(cx),
            8 => self.practice_page(cx),
            9 => self.extensions(w, cx),
            _ => self.overview(cx),
        };
        let mut main = col().gap_0().flex_1().min_h_0().child(top);
        main = main.child(
            div()
                .id(("body", self.view))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_6()
                .py_5()
                .child(div().w_full().max_w(px(960.)).mx_auto().child(body)),
        );
        let dirty = self.dirty();
        let invalid = if dirty { self.validation().err() } else { None };
        let error = invalid
            .as_ref()
            .map(|e| format!("{e:#}"))
            .or_else(|| (!self.error.is_empty()).then(|| self.error.clone()))
            .or(self.status.hotkey_error.clone());
        if let Some(error) = error {
            main = main.child(
                div()
                    .px_6()
                    .py_1()
                    .text_size(px(12.5))
                    .text_color(cx.theme().danger)
                    .child(error),
            )
        }
        if dirty {
            let count = self.changes().len() + self.numbers.len();
            let save_label = if self.status.online && !self.status.paused {
                "保存并生效"
            } else {
                "保存设置"
            };
            main = main.child(
                row()
                    .mx_5()
                    .mb_3()
                    .px_4()
                    .py(px(9.))
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.))
                            .child(format!("{count} 项未保存")),
                    )
                    .child(note(
                        if self.busy {
                            "处理中…"
                        } else if self.preview && !self.status.paused {
                            "预览中"
                        } else {
                            "草稿"
                        },
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(link_btn(cx, "diff", "查看差异", |s| {
                        s.go(6);
                        Ok(())
                    }))
                    .child(button(cx, "cancel", "放弃更改", |s| {
                        s.submit(Job::Cancel);
                        Ok(())
                    }))
                    .child(
                        Button::new("save")
                            .compact()
                            .label(save_label)
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Err(error) = s.save_draft() {
                                    s.error = format!("{error:#}");
                                }
                                cx.notify();
                            }))
                            .primary()
                            .disabled(invalid.is_some() || self.busy),
                    )
                    .with_animation(
                        "draft-bar",
                        Animation::new(Duration::from_millis(140)),
                        |bar, t| bar.opacity(t),
                    ),
            );
        }

        let toast_el = self.toast.as_ref().map(|(msg, since)| {
            let ms = since.elapsed().as_millis() as f32;
            let opacity = if ms > 2550.0 {
                (1.0 - (ms - 2550.0) / 450.0).clamp(0.0, 1.0)
            } else {
                1.0
            };
            div()
                .absolute()
                .right_5()
                .bottom(px(if dirty { 64. } else { 18. }))
                .max_w(px(440.))
                .overflow_hidden()
                .px(px(14.))
                .py(px(9.))
                .rounded(cx.theme().radius)
                .bg(cx.theme().popover)
                .border_1()
                .border_color(cx.theme().primary)
                .opacity(opacity)
                .child(
                    row()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .size(px(7.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(rgb(pal.ok)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .child(msg.clone()),
                        ),
                )
        });

        frame
            .capture_key_down(cx.listener(|s, e: &KeyDownEvent, w, c| {
                if let Some(target) = s.recording_hotkey {
                    if e.keystroke.key == "escape" {
                        s.recording_hotkey = None;
                        c.stop_propagation();
                        c.notify();
                        return;
                    }
                    if let Some(chord) = format_keystroke(&e.keystroke) {
                        s.apply_recorded_hotkey(target, chord);
                        c.stop_propagation();
                        c.notify();
                    }
                    return;
                }
                if e.keystroke.modifiers.control && e.keystroke.key == "k" {
                    s.search(w, c);
                    c.stop_propagation();
                    return;
                }
                if s.query.is_some() {
                    s.palette_key(&e.keystroke.key, w, c);
                    return;
                }
                if e.keystroke.modifiers.control && e.keystroke.key == "s" {
                    if let Err(error) = s.save_draft() {
                        s.error = format!("{error:#}");
                    }
                    c.stop_propagation();
                    c.notify()
                }
            }))
            .child(div().flex_1().min_h_0().flex().child(nav).child(main))
            .when_some(toast_el, |d, t| d.child(t))
            .when_some(self.query.as_ref(), |d, q| d.child(self.palette(q, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn formats_recorded_keystrokes_cleanly() {
        let mut ks = Keystroke::default();
        ks.modifiers.alt = true;
        ks.key = "space".into();
        assert_eq!(format_keystroke(&ks).as_deref(), Some("Alt+Space"));

        let mut ks2 = Keystroke::default();
        ks2.modifiers.control = true;
        ks2.modifiers.shift = true;
        ks2.key = "k".into();
        assert_eq!(format_keystroke(&ks2).as_deref(), Some("Ctrl+Shift+K"));

        // Bare modifier or escape returns None
        let esc = Keystroke {
            key: "escape".into(),
            ..Default::default()
        };
        assert_eq!(format_keystroke(&esc), None);
    }
}
