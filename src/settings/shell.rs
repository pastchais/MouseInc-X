use super::*;
use crate::config::{AccentColor, Action};
use component::{
    IndexPath, Selectable,
    select::{Select, SelectEvent, SelectState},
};
use gpui_kit::component::WindowExt as _;

const SIDEBAR_WIDTH: f32 = 192.;
const CONTENT_WIDTH: f32 = 928.;

pub(super) fn window_hwnd(win: &Window) -> Option<windows::Win32::Foundation::HWND> {
    let handle = HasWindowHandle::window_handle(win).ok()?;
    let RawWindowHandle::Win32(window) = handle.as_raw() else {
        return None;
    };
    Some(windows::Win32::Foundation::HWND(window.hwnd.get() as *mut _))
}

fn system_transparency_enabled() -> bool {
    use windows::{
        Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        core::w,
    };
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    }
    .is_ok()
        && value == 1
}

// 返回是否启用 DWM Mica；不支持或系统关闭透明效果时调用方回退不透明实底。
fn sync_dwm_dark_mode(win: &Window, dark: bool, preset: crate::config::ThemePreset) -> bool {
    use crate::config::ThemePreset;
    use windows::Win32::Graphics::Dwm::{
        DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TABBEDWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        DwmSetWindowAttribute,
    };
    let Some(hwnd) = window_hwnd(win) else {
        return false;
    };
    let enabled: i32 = i32::from(dark);
    let corner = DWMWCP_ROUND;
    let backdrop = if preset == ThemePreset::Fluent {
        DWMSBT_TABBEDWINDOW
    } else {
        DWMSBT_MAINWINDOW
    };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const enabled).cast(),
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            size_of_val(&corner) as u32,
        );
    }
    let mica = system_transparency_enabled()
        && unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const backdrop).cast(),
                size_of_val(&backdrop) as u32,
            )
        }
        .is_ok();
    if !mica {
        let none = DWMSBT_NONE;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const none).cast(),
                size_of_val(&none) as u32,
            );
        }
    }
    mica
}

pub(super) fn overlay_radius(cx: &App) -> f32 {
    crate::theme::active_palette()
        .map(|pal| pal.overlay_radius)
        .unwrap_or(f32::from(cx.theme().radius) + 2.)
}

pub(super) fn overlay_shadow(cx: &App, strong: bool) -> Vec<BoxShadow> {
    let alpha = match (cx.theme().is_dark(), strong) {
        (true, true) => 0.55,
        (true, false) => 0.40,
        (false, true) => 0.22,
        (false, false) => 0.14,
    };
    let y = if strong { 14. } else { 10. };
    let blur = if strong { 36. } else { 24. };
    vec![
        BoxShadow::new(px(0.), px(y), rgb(0x000000).opacity(alpha).into())
            .blur_radius(px(blur))
            .spread_radius(px(-4.)),
    ]
}

pub(super) fn overlay_motion(cx: &App, ms: u64) -> Option<Duration> {
    (crate::theme::system_animations_enabled() && !cx.reduce_motion())
        .then(|| Duration::from_millis(ms))
}

fn spawn_core(path: &std::path::Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use windows::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
    std::process::Command::new(std::env::current_exe()?)
        .arg("--config")
        .arg(path)
        .creation_flags((CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW).0)
        .spawn()?;
    Ok(())
}

#[derive(Clone, Copy)]
enum CoreAction {
    Start,
    Resume,
    Pause,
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
    settings_group(cx).p(px(16.)).gap_3()
}
pub fn settings_group(cx: &App) -> Div {
    let surface = crate::theme::active_palette()
        .map(|pal| color(pal.surface_2))
        .unwrap_or_else(|| cx.theme().muted);
    let mut group = col()
        .gap_0()
        .relative()
        .rounded(cx.theme().radius_lg)
        .border_1()
        .border_color(cx.theme().border)
        .bg(surface)
        .flex_shrink_0();
    if let Some(pal) = crate::theme::active_palette()
        && pal.card_highlight[3] > 0
    {
        group = group.child(
            div()
                .absolute()
                .top_0()
                .left(px(10.))
                .right(px(10.))
                .h(px(1.))
                .bg(rgba(u32::from_be_bytes(pal.card_highlight))),
        );
    }
    group
}
pub fn settings_row(cx: &App) -> Div {
    row()
        .justify_between()
        .min_w_0()
        .min_h(px(46.))
        .px(px(16.))
        .py(px(5.))
        .gap(px(12.))
        .border_color(cx.theme().border.opacity(0.65))
}
pub fn section(title: impl Into<SharedString>, body: Div) -> Div {
    col().gap_2().child(heading(title)).child(body)
}

pub fn color_choices(
    cx: &Context<Settings>,
    key: &'static str,
    selected: Option<AccentColor>,
    change: fn(&mut Config, Option<AccentColor>),
) -> Div {
    let dark = cx.theme().is_dark();
    let mut choices = row().gap(px(8.)).flex_wrap();
    for choice in AccentColor::ALL {
        let active = selected == Some(choice);
        let shade = rgb(choice.rgb(dark));
        let swatch = row()
            .id(SharedString::from(format!("{key}-{choice:?}")))
            .aria_label(choice.label())
            .size(px(34.))
            .justify_center()
            .cursor_pointer()
            .rounded_full()
            .border_2()
            .border_color(Hsla::transparent_black())
            .when(active, |swatch| swatch.border_color(shade))
            .hover(move |style| style.border_color(shade))
            .child(
                row()
                    .size(px(24.))
                    .rounded_full()
                    .bg(shade)
                    .justify_center()
                    .when(active, |dot| {
                        dot.child(
                            Icon::empty()
                                .data(icon!("M5 12l5 5L19 7"))
                                .size(px(16.))
                                .text_color(cx.theme().primary_foreground),
                        )
                    }),
            )
            .on_click(cx.listener(move |settings, _, _, cx| {
                if !settings.busy && !active {
                    change(&mut settings.draft, Some(choice));
                    settings.changed();
                    settings.sync_theme(cx);
                    cx.notify();
                }
            }));
        choices = choices.child(swatch);
    }
    choices.child(
        button(cx, format!("{key}-auto"), "跟随主题", move |settings| {
            change(&mut settings.draft, None);
            Ok(())
        })
        .ghost()
        .selected(selected.is_none()),
    )
}
pub fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(13.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}
pub fn kbd(text: impl Into<SharedString>, cx: &App) -> Div {
    let surface = crate::theme::active_palette()
        .map(|pal| color(pal.surface_3))
        .unwrap_or_else(|| cx.theme().background);
    div()
        .px_2()
        .py(px(2.))
        .rounded(px(4.))
        .border_1()
        .border_b_2()
        .border_color(cx.theme().border)
        .bg(surface)
        .font_family(cx.theme().mono_font_family.clone())
        .font_features(tabular_digits())
        .text_size(px(12.))
        .text_color(cx.theme().foreground)
        .child(text.into())
}
pub fn compact_key(text: impl Into<SharedString>, cx: &App) -> Div {
    kbd(text, cx).px(px(5.)).py(px(1.)).text_size(px(11.))
}

pub fn keycaps(chord: &str, cx: &App) -> Div {
    if chord.split('+').any(|key| key.trim().is_empty()) {
        return kbd(chord.to_owned(), cx);
    }
    let mut keys = row().gap_1();
    for key in chord.split('+') {
        keys = keys.child(kbd(key.trim().to_owned(), cx));
    }
    keys
}

pub(super) fn drag_surface(id: &'static str, cx: &Context<Settings>) -> Stateful<Div> {
    let release =
        |settings: &mut Settings, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Settings>| {
            if settings.controls.snap_drag.is_some() || settings.controls.echo_drag {
                settings.finish_slider();
                cx.notify();
            }
        };
    let mut surface = div().id(id).capture_any_mouse_up(cx.listener(release));
    for button in MouseButton::all() {
        surface = surface.on_mouse_up_out(button, cx.listener(release));
    }
    surface
}

pub fn screen_miniature(cx: &App) -> Div {
    div()
        .relative()
        .flex_shrink_0()
        .w(px(34.))
        .h(px(22.))
        .rounded(px(4.))
        .border_1()
        .border_color(cx.theme().muted_foreground)
        .bg(cx.theme().background)
}

pub fn screen_marker(horizontal: f32, vertical: f32, cx: &App) -> Div {
    screen_miniature(cx).child(
        div()
            .absolute()
            .left(px(2. + 16. * horizontal))
            .top(px(2. + 10. * vertical))
            .w(px(12.))
            .h(px(6.))
            .rounded(px(2.))
            .bg(cx.theme().primary),
    )
}

pub fn visual_choice(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: &'static str,
    active: bool,
    preview: Div,
    edit: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Button {
    Button::new(id.into())
        .ghost()
        .compact()
        .h(px(40.))
        .px(px(10.))
        .accessibility_label(label)
        .tooltip(label)
        .toggled(active)
        .selected(active)
        .when(active, |button| {
            button
                .border_1()
                .border_color(cx.theme().primary)
                .bg(cx.theme().sidebar_accent)
        })
        .child(preview)
        .on_click(cx.listener(move |settings, _, _, cx| settings.run_control(&edit, cx)))
}

pub fn disclosure(
    cx: &Context<Settings>,
    id: &'static str,
    title: &'static str,
    expanded: bool,
    edit: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Button {
    let arrow = if expanded {
        icon!("M6 9l6 6 6-6")
    } else {
        icon!("M9 5l7 7-7 7")
    };
    button(cx, id, title, edit)
        .ghost()
        .aria_expanded(expanded)
        .icon(Icon::empty().data(arrow).size(px(14.)))
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(16.))
        .child(text.into())
}
pub fn module_switch(cx: &Context<Settings>, id: ModuleId, on: bool) -> Switch {
    let accessible_name = format!("全局开关：{}", id.label());
    Switch::new(SharedString::from(format!("module-{id:?}")))
        .checked(on)
        .accessibility_label(accessible_name)
        .on_change(cx.listener(move |s, next, _, cx| {
            if s.busy {
                return;
            }
            s.finish_slider();
            let guide_echo = *next
                && id == ModuleId::LiveEcho
                && s.draft.live_echo.keyboard
                && s.draft.live_echo.scope == crate::presentation::echo::KeyboardScope::Custom
                && s.draft.demo_shortcuts.is_empty();
            match s.draft.set_enabled(id, *next) {
                Ok(()) if guide_echo => {
                    // 首次开启需要直接展开演示快捷键选项，避免用户停在折叠状态继续等待键帽。
                    s.echo_advanced = true;
                    if s.view != search::PRESENTATION {
                        s.go(search::PRESENTATION);
                    }
                    s.changed();
                    s.toast("请选择「快捷键演示」，或勾选要显示的快捷键");
                }
                Ok(()) => s.changed(),
                Err(e) => s.error = e.to_string(),
            }
            cx.notify();
        }))
}
pub fn practice_button(cx: &Context<Settings>, kind: practice::Kind) -> Button {
    let text = match kind {
        practice::Kind::Pointer => "全屏快甩校准",
        practice::Kind::Radial => "全屏试手感",
        practice::Kind::WheelEdge | practice::Kind::HotCorner => "全屏边角实测",
        practice::Kind::Gesture(_) | practice::Kind::Window => "在桌面练习",
    };
    button(cx, format!("practice-{kind:?}"), text, move |s| {
        s.start_practice(kind)
    })
}
impl Settings {
    pub(super) fn run_control(
        &mut self,
        edit: impl FnOnce(&mut Settings) -> Result<()>,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.error.clear();
        self.finish_slider();
        if let Err(error) = edit(self) {
            self.error = format!("{error:#}");
        } else {
            if self.draft != self.undo_baseline {
                self.changed();
            }
            self.sync_theme(cx);
        }
        cx.notify();
    }
}

pub fn button(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    f: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Button {
    let label = label.into();
    Button::new(id.into())
        .compact()
        .label(label.clone())
        .accessibility_label(label)
        .on_click(cx.listener(move |s, _, _, cx| {
            s.run_control(&f, cx);
        }))
}
pub fn toggle(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
    f: impl Fn(&mut Settings, bool) + 'static,
) -> Switch {
    Switch::new(id.into())
        .checked(on)
        .accessibility_label(label.into())
        .on_change(cx.listener(move |s, on, _, cx| {
            s.finish_slider();
            f(s, *on);
            s.changed();
            if s.draft.theme != s.last_theme {
                s.last_theme = s.draft.theme.clone();
                apply_theme(&s.last_theme, cx);
            }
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
        .bg(cx.theme().sidebar)
        .border_1()
        .border_color(cx.theme().border)
}

pub fn tab_button(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    edit: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Button {
    button(cx, id, label, edit)
        .ghost()
        .toggled(active)
        .selected(active)
        .when(active, |item| {
            item.bg(cx.theme().sidebar_accent)
                .text_color(cx.theme().sidebar_accent_foreground)
                .font_weight(FontWeight::SEMIBOLD)
        })
}

pub fn segment_item(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    cx: &App,
) -> Stateful<Div> {
    let hover_bg = cx.theme().accent;
    let active_bg = cx.theme().sidebar_accent;
    let active_fg = cx.theme().sidebar_accent_foreground;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let r = (f32::from(cx.theme().radius) - 2.0).max(4.0);
    let label = label.into();
    div()
        .id(id.into())
        .aria_label(label.clone())
        .h(px(28.))
        .px(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(r))
        .cursor_pointer()
        .text_size(px(13.))
        .text_color(if active { active_fg } else { muted })
        .when(active, |d| {
            d.bg(active_bg).font_weight(FontWeight::SEMIBOLD)
        })
        .when(!active, move |d| {
            d.hover(move |s| s.bg(hover_bg).text_color(fg))
        })
        .child(label)
}

pub fn segment(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    f: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Stateful<Div> {
    segment_item(id, label, active, cx).on_click(cx.listener(move |s, _, _, cx| {
        s.run_control(&f, cx);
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
    let label = label.into();
    div()
        .id(id.into())
        .aria_label(label.clone())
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
        .text_size(px(13.))
        .text_color(if active { primary } else { muted })
        .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
        .when(!active, move |d| {
            d.hover(move |s| s.bg(hover_bg).text_color(fg))
        })
        .child(label)
        .on_click(cx.listener(move |s, _, _, cx| {
            s.run_control(&f, cx);
        }))
}

pub fn link_btn(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    f: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Stateful<Div> {
    let hover_bg = cx.theme().accent;
    let primary = cx.theme().primary;
    let r = (f32::from(cx.theme().radius) - 2.0).max(4.0);
    let label = label.into();
    div()
        .id(id.into())
        .aria_label(label.clone())
        .h(px(28.))
        .px(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(r))
        .cursor_pointer()
        .text_size(px(14.))
        .text_color(cx.theme().foreground)
        .hover(move |s| s.bg(hover_bg).text_color(primary))
        .child(label)
        .on_click(cx.listener(move |s, _, _, cx| {
            s.run_control(&f, cx);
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
    let label = label.into();
    div()
        .id(id.into())
        .aria_label(label.clone())
        .h(px(28.))
        .px(px(10.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(r))
        .border_1()
        .border_color(border)
        .bg(bg)
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(fg)
        .hover(move |s| {
            s.bg(danger_bg)
                .border_color(danger.opacity(0.5))
                .text_color(danger)
        })
        .child(label)
        .on_click(cx.listener(move |s, _, _, cx| {
            s.run_control(&f, cx);
        }))
}

pub fn danger_btn(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    f: impl Fn(&mut Settings) -> Result<()> + 'static,
) -> Stateful<Div> {
    danger_item(cx, id, label).on_click(cx.listener(move |s, _, _, cx| {
        s.run_control(&f, cx);
    }))
}

pub(super) fn danger_item(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let danger = cx.theme().danger;
    let danger_bg = cx.theme().danger.opacity(0.12);
    let muted = cx.theme().muted_foreground;
    let r = (f32::from(cx.theme().radius) - 2.0).max(4.0);
    let label = label.into();
    div()
        .id(id.into())
        .aria_label(label.clone())
        .h(px(28.))
        .px(px(10.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(r))
        .border_1()
        .border_color(Hsla::transparent_black())
        .cursor_pointer()
        .text_size(px(13.))
        .text_color(muted)
        .hover(move |s| {
            s.bg(danger_bg)
                .border_color(danger.opacity(0.4))
                .text_color(danger)
        })
        .child(label)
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
    let navigation = search::module_navigation(id);
    match navigation.icon {
        search::ModuleIcon::Page => match navigation.route {
            search::ModuleRoute::Page(page) => nav_svg(page),
            search::ModuleRoute::Enhancement(_) => unreachable!("增强模块使用独立图标"),
        },
        search::ModuleIcon::Hotkeys => {
            icon!("M2 5h20v14H2zM6 10h.2M10 10h.2M14 10h.2M18 10h.2M8 15h8")
        }
        search::ModuleIcon::WheelEdge => icon!("M5 10a7 7 0 0 1 14 0v4a7 7 0 0 1-14 0zM12 7v4"),
        search::ModuleIcon::HotCorner => {
            icon!("M3 9V3h6m6 0h6v6M3 15v6h6m6 0h6v-6M9 9l8 8m-6 0h6v-6")
        }
        search::ModuleIcon::WindowEnhance => icon!("M4 4h16v16H4zM4 9h16M9 9v11"),
        search::ModuleIcon::ClipboardTools => icon!("M8 5H5v16h14V5h-3M8 3h8v4H8zM9 12h6m-6 4h4"),
    }
}

pub fn nav_svg(view: usize) -> &'static [u8] {
    match view {
        6 => icon!("M12 3a9 9 0 1 0 0 18 9 9 0 1 0 0-18M12 3v18m3-16v14m3-12v10"),
        search::SUPER_DRAG => icon!("M4 4l6 16 2-7 7-2zM15 4h5v5M20 4l-5 5"),
        search::SELECTION_BAR => icon!("M4 5h16M12 5v14M8 19h8M4 5v4M20 5v4"),
        search::BONGOCAT => icon!("M10 13l4-4M8 15l-1 1a3 3 0 0 1-4-4l4-4a3 3 0 0 1 4 0m2 0 1-1a3 3 0 0 1 4 4l-4 4a3 3 0 0 1-4 0"),
        search::PRESENTATION => icon!("M3 4h18v13H3zM8 21h8M12 17v4M10 8l5 2.5-5 2.5z"),
        search::ABOUT => icon!("M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM12 16v-5M12 8h.01"),
        9 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/><path d="M14 6.5h7M17.5 3v7"/></svg>"#,
        8 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="13" rx="2"/><path d="M12 17v4M8 21h8M9 8l6 2-3 1-1 3z"/></svg>"#,
        0 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/></svg>"#,
        1 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="3"/></svg>"#,
        2 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4l7.07 17 2.51-7.39L21 11.07z"/></svg>"#,
        3 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 10h18"/></svg>"#,
        4 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M4 17c4-8 8 4 16-10"/></svg>"#,
        5 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M13 2L3 14h9l-1 8 10-12h-9z"/></svg>"#,
        7 => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="8" width="16" height="11" rx="2"/><path d="M12 4v4"/><circle cx="9" cy="13.5" r="1"/><circle cx="15" cy="13.5" r="1"/></svg>"#,
        _ => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><line x1="4" y1="6" x2="20" y2="6"/><line x1="4" y1="12" x2="20" y2="12"/><line x1="4" y1="18" x2="20" y2="18"/><circle cx="9" cy="6" r="2"/><circle cx="15" cy="12" r="2"/><circle cx="11" cy="18" r="2"/></svg>"#,
    }
}

fn select_accessible_label(key: &str) -> String {
    match key {
        "action" => "动作类型".into(),
        "volume-op" => "音量操作".into(),
        "window" => "窗口操作".into(),
        "module" => "目标模块".into(),
        "internal" => "内置指令".into(),
        "rule-scenario" => "触发场景".into(),
        "rule-profile" => "应用场景预设".into(),
        "gesture-sign" => "手势轨迹".into(),
        "gesture-scope" => "手势作用域".into(),
        "profile" => "圆盘方案".into(),
        "dynamic" => "圆盘内容".into(),
        "scheme-source" => "应用".into(),
        "tray-pin" | "tray-pin-1" | "tray-pin-2" => "托盘置顶".into(),
        "tray-pin-first" => "托盘置顶 1".into(),
        "tray-pin-second" => "托盘置顶 2".into(),
        other => format!("选择 {other}"),
    }
}

fn parse_number<T: std::str::FromStr + PartialOrd>(
    text: &str,
    range: &std::ops::RangeInclusive<T>,
) -> Option<T> {
    text.trim()
        .parse::<T>()
        .ok()
        .filter(|value| range.contains(value))
}

fn can_handle_history_shortcut(_has_no_invalid_numeric_draft: bool, input_focused: bool) -> bool {
    !input_focused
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
                if s.controls.inputs.get(key) != Some(&field) {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        s.finish_slider();
                        edit(s, field.read(cx).value().to_string());
                        if !s.numbers.contains_key(key) {
                            s.changed();
                        }
                    }
                    InputEvent::Blur if s.numbers.contains_key(key) => {}
                    _ => return,
                }
                cx.notify();
            })
            .detach();
            field
        });
        Input::new(state)
    }
    pub fn number_input<T>(
        &mut self,
        key: &'static str,
        value: T,
        range: std::ops::RangeInclusive<T>,
        win: &mut Window,
        cx: &mut Context<Self>,
        edit: impl Fn(&mut Self, T) + 'static,
    ) -> Input
    where
        T: std::str::FromStr + std::fmt::Display + PartialOrd + 'static,
    {
        self.input(key, value.to_string(), win, cx, move |settings, text| {
            let Some(parsed) = parse_number(&text, &range) else {
                settings.numbers.insert(key, text);
                return;
            };
            settings.numbers.remove(key);
            settings.controls.sliders.remove(key);
            edit(settings, parsed);
        })
    }
    pub(super) fn existing_select(&self, key: &'static str) -> Option<Select<Vec<String>>> {
        self.controls
            .selects
            .get(key)
            .map(|state| Select::new(state).accessibility_label(select_accessible_label(key)))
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
                        s.finish_slider();
                        edit(s, i);
                        if s.undo_baseline != s.draft {
                            s.changed()
                        };
                        cx.notify();
                    }
                },
            )
            .detach();
            field
        });
        Select::new(state).accessibility_label(select_accessible_label(key))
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
    fn nav_active(&self, target: &search::Target) -> bool {
        let clipboard = self.view == 5 && self.enhance_tab == Some(4);
        let extension = matches!(self.view, 7 | 9)
            || clipboard
            || search::module_on_page(self.view)
                .is_some_and(|id| search::EXTENSION_NAV.contains(&id));
        match target {
            search::Target::Enhancement { tab, .. } => {
                self.view == 5 && self.enhance_tab == Some(*tab)
            }
            search::Target::Page(5) => self.view == 5 && !clipboard,
            search::Target::Page(9) => self.view == 9 || (extension && !self.extensions_nav_open),
            other => self.view == other.view(),
        }
    }

    fn nav_item(
        &self,
        label: &'static str,
        icon: &'static [u8],
        target: search::Target,
        pal: &BrandPalette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let active = self.nav_active(&target);
        let hover_bg = rgb(pal.hover);
        let mut item = row()
            .id(SharedString::from(format!("nav-{label}")))
            .aria_label(label)
            .relative()
            .flex_shrink_0()
            .gap(px(10.))
            .px(px(12.))
            .rounded(px(7.))
            .cursor_pointer()
            .text_size(px(14.))
            .text_color(cx.theme().sidebar_foreground)
            .when(active, |item| {
                item.bg(rgb(pal.nav_active_bg))
                    .text_color(rgb(pal.nav_active_fg))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top(relative(0.25))
                            .w(px(3.))
                            .h(relative(0.5))
                            .rounded(px(2.))
                            .bg(rgb(pal.accent)),
                    )
            })
            .when(!active, move |item| {
                item.hover(move |style| style.bg(hover_bg))
            })
            .child(
                Icon::empty()
                    .data(icon)
                    .size(px(18.))
                    .text_color(rgb(if active { pal.nav_active_fg } else { pal.muted })),
            )
            .child(div().flex_1().min_w_0().truncate().child(label));
        if target == search::Target::Page(9) {
            let arrow = if self.extensions_nav_open {
                icon!("M6 9l6 6 6-6")
            } else {
                icon!("M9 6l6 6-6 6")
            };
            item = item.pr(px(4.)).child(
                row()
                    .id("toggle-extensions-nav")
                    .aria_label(if self.extensions_nav_open {
                        "收起扩展"
                    } else {
                        "展开扩展"
                    })
                    .size(px(30.))
                    .justify_center()
                    .rounded(px(5.))
                    .hover(move |style| style.bg(rgb(pal.accent).opacity(0.10)))
                    .child(Icon::empty().data(arrow).size(px(15.)))
                    .on_click(cx.listener(|settings, _, _, cx| {
                        cx.stop_propagation();
                        settings.extensions_nav_open = !settings.extensions_nav_open;
                        cx.notify();
                    })),
            );
        } else if target == search::Target::Page(search::ABOUT)
            && self
                .maintenance
                .check
                .should_notify(&self.maintenance.options)
        {
            item = item.child(note("有更新", cx).text_color(cx.theme().primary));
        }
        item.on_click(cx.listener(move |settings, _, window, cx| {
            settings.jump(target.clone(), window, cx);
        }))
    }

    fn nav_button(&self, view: usize, pal: &BrandPalette, cx: &Context<Self>) -> Stateful<Div> {
        self.nav_item(
            PAGES[view],
            nav_svg(view),
            search::Target::Page(view),
            pal,
            cx,
        )
    }

    fn core_status(&self, pal: &BrandPalette, cx: &Context<Self>) -> Div {
        let (dot, label, action) = if self.status.compatibility_error.is_some() {
            (pal.muted, "核心不匹配", None)
        } else if self.starting_core.is_some() {
            (pal.muted, "启动中", None)
        } else if !self.status.online {
            (pal.muted, "未启动", Some(CoreAction::Start))
        } else if let Some(label) = self.status.pause_label() {
            (0xe5a033, label, Some(CoreAction::Resume))
        } else {
            (pal.ok, "运行中", Some(CoreAction::Pause))
        };
        let hover_bg = rgb(pal.hover);
        let was_open = self.pause_menu;
        row()
            .gap_0()
            .mx(px(5.))
            .mt(px(10.))
            .pt(px(10.))
            .pb(px(2.))
            .border_t_1()
            .border_color(cx.theme().border)
            .text_size(px(13.))
            .min_h(px(46.))
            .child(div().ml(px(5.)).size(px(8.)).rounded_full().bg(rgb(dot)))
            .child(div().ml(px(5.)).min_w_0().flex_1().truncate().child(label))
            .when_some(action, |status, action| {
                let (label, icon) = match action {
                    CoreAction::Pause => ("暂停", icon!("M8 5v14M16 5v14")),
                    CoreAction::Resume => ("恢复", icon!("M6 4l13 8-13 8z")),
                    CoreAction::Start => (
                        if self.core_issue.is_some() {
                            "重试"
                        } else {
                            "启动"
                        },
                        icon!("M6 4l13 8-13 8z"),
                    ),
                };
                let accessible = SharedString::from(format!("{label}常驻核心"));
                status.child(
                    row()
                        .id("core-status")
                        .aria_label(accessible)
                        .gap(px(4.))
                        .px(px(5.))
                        .h(px(32.))
                        .rounded(px(6.))
                        .text_color(cx.theme().muted_foreground)
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover_bg))
                        .child(Icon::empty().data(icon).size(px(15.)))
                        .child(label)
                        .on_click(cx.listener(move |settings, _, _, cx| {
                            settings.pause_menu = false;
                            match action {
                                CoreAction::Start => settings.start_core(),
                                CoreAction::Resume => settings.submit(Job::Pause(false)),
                                CoreAction::Pause => settings.submit(Job::Pause(true)),
                            }
                            cx.notify();
                        })),
                )
            })
            .when(
                self.status.ready() && self.status.temporary.is_some(),
                |status| {
                    status.child(
                        div()
                            .id("pause-options")
                            .aria_label("限时暂停与应用暂停")
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(22.))
                            .h(px(32.))
                            .flex_shrink_0()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(move |style| style.bg(hover_bg))
                            .text_color(cx.theme().muted_foreground)
                            .child(Icon::empty().data(icon!("M6 9l6 6 6-6")).size(px(15.)))
                            .on_click(cx.listener(move |settings, _, _, cx| {
                                settings.pause_menu = !was_open;
                                if settings.pause_menu {
                                    settings.pause_target =
                                        match settings.foreground_watch.pause_target() {
                                            Ok(target) => target,
                                            Err(error) => {
                                                settings.error =
                                                    format!("获取当前程序失败：{error:#}");
                                                None
                                            }
                                        };
                                }
                                cx.notify();
                            })),
                    )
                },
            )
    }

    fn pause_options(&self, status: &ipc::TemporaryStatus, cx: &Context<Self>) -> Div {
        use ipc::TemporaryPause;
        let option = |label: String, request: TemporaryPause| {
            link_btn(cx, format!("pause-{request:?}"), label, move |settings| {
                settings.pause_menu = false;
                settings.submit(Job::TemporaryPause(request));
                Ok(())
            })
            .justify_start()
            .truncate()
            .text_color(cx.theme().foreground)
        };
        let mut menu = card(cx)
            .absolute()
            .left(px(14.))
            .bottom(px(64.))
            .w(px(268.))
            .gap_1()
            .p_2()
            .bg(cx.theme().popover)
            .shadow(overlay_shadow(cx, true))
            .on_mouse_down_out(cx.listener(|settings, _, _, cx| {
                settings.pause_menu = false;
                cx.notify();
            }));
        if let Some(minutes) = status.minutes {
            menu = menu.child(option(
                format!("取消定时 · 剩余 {minutes} 分钟"),
                TemporaryPause::CancelTimer,
            ));
        }
        for minutes in [5, 15, 60] {
            menu = menu.child(option(
                format!("暂停 {minutes} 分钟"),
                TemporaryPause::Minutes(minutes),
            ));
        }
        if let Some(process) = &status.process {
            menu = menu.child(option(
                format!("取消应用暂停 · {process}"),
                TemporaryPause::CancelProcess,
            ));
        } else if let Some((stamp, name)) = &self.pause_target {
            menu = menu.child(option(
                format!("暂停 {name} 至退出"),
                TemporaryPause::UntilExit(*stamp),
            ));
        } else {
            menu = menu.child(note("未找到可暂停的前台程序", cx).px_1());
        }
        menu
    }

    fn page_heading(&self, cx: &Context<Self>) -> Div {
        let detail = self
            .enhance_tab
            .filter(|_| self.view == 5)
            .and_then(search::enhancement_module);
        let module = detail.or_else(|| search::module_on_page(self.view));
        let title = detail.map(ModuleId::label).unwrap_or(PAGES[self.view]);
        let mut header = row().h(px(36.)).flex_shrink_0();
        if detail.is_some() {
            header = header.child(link_btn(
                cx,
                "enhance-back",
                "‹ 效率增强",
                |settings| {
                    settings.go(5);
                    Ok(())
                },
            ));
        }
        header = header
            .child(heading(title).text_size(px(25.)))
            .child(div().flex_1());
        if let Some(id) = module {
            let enabled = self.draft.modules[&id];
            let hover_bg = cx.theme().accent;
            header = header
                .when(!enabled && self.draft.needs_listener(id), |line| {
                    line.child(
                        div()
                            .id("only-app-badge")
                            .aria_label("仅按应用，前往应用规则")
                            .h(px(24.))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(cx.theme().border)
                            .cursor_pointer()
                            .hover(move |style| style.bg(hover_bg))
                            .child(note("仅按应用", cx))
                            .on_click(cx.listener(move |settings, _, window, cx| {
                                settings.open_app_only_rule(id, window, cx);
                            })),
                    )
                })
                .child(module_switch(cx, id, enabled));
        } else if self.view == 0 {
            header = header.child(self.overview_filter(cx));
        } else if self.view == 6 && self.import_plan.is_none() && !self.reviewing {
            header = header.child(self.preference_tabs(cx));
        } else if self.view == 9 {
            header = header.child(self.extension_tabs(cx));
        }
        header
    }

    pub(super) fn start_core(&mut self) {
        if self.status.online || self.starting_core.is_some() {
            return;
        }
        self.core_issue = None;
        match spawn_core(&self.path) {
            Ok(()) => self.watch_core_start(),
            Err(error) => self.core_issue = Some(format!("常驻核心启动失败：{error:#}")),
        }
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
        let pal = BrandPalette::for_theme(&self.draft.theme, cx.theme().is_dark());
        crate::theme::set_active_palette(pal);
        self.release_transient_images(w, cx);
        if !search::page_available(&self.draft, self.view, None) {
            self.go(0);
        }
        if (self.view != 4 || self.setup.is_some()) && self.gesture_gif.is_some() {
            self.close_gesture_gif(w, cx);
        }
        if self.view != search::PRESENTATION
            || self.setup.is_some()
            || self.reviewing
            || self.scheme.is_some()
        {
            self.echo_preview.stop();
            self.echo_preview.drop_image(w);
        }
        let title_mode = (pal.dark, pal.preset);
        if self.title_dark != Some(title_mode) {
            self.title_dark = Some(title_mode);
            self.mica = sync_dwm_dark_mode(w, pal.dark, pal.preset);
        }
        let appearance = if !self.mica {
            WindowBackgroundAppearance::Opaque
        } else if pal.preset == crate::config::ThemePreset::Fluent {
            WindowBackgroundAppearance::MicaAltBackdrop
        } else {
            WindowBackgroundAppearance::MicaBackdrop
        };
        if self.appearance != Some(appearance) {
            self.appearance = Some(appearance);
            w.set_background_appearance(appearance);
        }

        let titlebar = TitleBar::new()
            .bg(if self.mica {
                rgb(pal.sidebar).opacity(pal.titlebar_mica_alpha)
            } else {
                rgb(pal.sidebar)
            })
            .child(
                row()
                    .flex_1()
                    .items_center()
                    .gap_2()
                    .pr_2()
                    .child(logo_badge(pal, 18.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("MouseInc-X"),
                    ),
            );

        let frame = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font(Font {
                family: cx.theme().font_family.clone(),
                features: tabular_digits(),
                fallbacks: Some(self.font_fallbacks.clone()),
                ..Default::default()
            })
            .text_size(px(14.))
            .when(!self.mica, |root| root.bg(cx.theme().background))
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .child(titlebar);
        if let Some(setup) = self.setup.take() {
            let page = self.setup_page(&setup, cx);
            self.setup = Some(setup);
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
                .child(page);
        }
        let search_trigger = div()
            .id("search-trigger")
            .aria_label("搜索设置")
            .flex()
            .items_center()
            .justify_between()
            .h(px(34.))
            .px(px(10.))
            .rounded(px(7.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(rgb(pal.input))
            .cursor_pointer()
            .hover(move |d| {
                d.bg(rgb(pal.hover))
                    .border_color(rgb(pal.accent).opacity(0.5))
            })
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
            .child(compact_key("Ctrl+K", cx))
            .on_click(cx.listener(|s, _, w, c| s.search(w, c)));

        let compact = w.viewport_size().height < px(700.);
        let item_height = if compact { 32. } else { 36. };
        let nav_button = |view| self.nav_button(view, &pal, cx).h(px(item_height));
        let mut nav_list = div()
            .id("nav-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(11.))
            .py(px(if compact { 1. } else { 2. }))
            .flex()
            .flex_col()
            .gap(px(if compact { 0. } else { 2. }));
        for view in [0, 2, 1, 4, 5] {
            if search::page_available(&self.draft, view, None) {
                nav_list = nav_list.child(nav_button(view));
            }
        }
        nav_list = nav_list
            .child(
                div()
                    .flex_shrink_0()
                    .mx(px(11.))
                    .my(px(if compact { 4. } else { 6. }))
                    .h(px(1.))
                    .bg(cx.theme().border),
            )
            .child(nav_button(3))
            .child(nav_button(9));
        if self.extensions_nav_open {
            let sub_item =
                |item: Stateful<Div>| item.pl(px(24.)).text_size(px(13.)).h(px(item_height - 4.));
            for item in search::extension_nav_items(&self.draft) {
                nav_list = nav_list.child(sub_item(self.nav_item(
                    item.id.label(),
                    module_icon(item.id),
                    item.target,
                    &pal,
                    cx,
                )));
            }
            nav_list = nav_list.child(sub_item(nav_button(7)));
        }
        let footer = col()
            .flex_shrink_0()
            .gap(px(2.))
            .px(px(11.))
            .py(px(if compact { 4. } else { 12. }))
            .child(nav_button(6))
            .child(nav_button(search::ABOUT))
            .child(self.core_status(&pal, cx));
        let nav = col()
            .gap_0()
            .w(px(SIDEBAR_WIDTH))
            .flex_shrink_0()
            .bg(if self.mica {
                rgb(pal.sidebar).opacity(pal.sidebar_mica_alpha)
            } else {
                rgb(pal.sidebar)
            })
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(13.))
                    .pt(px(if compact { 9. } else { 16. }))
                    .pb(px(if compact { 4. } else { 7. }))
                    .child(search_trigger),
            )
            .child(nav_list)
            .child(footer);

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
            search::BONGOCAT => self.bongocat_view(w, cx),
            search::PRESENTATION => self.presentation(w, cx),
            search::ABOUT => self.about(w, cx),
            search::SUPER_DRAG => self.drag_tools(ModuleId::SuperDrag, cx),
            search::SELECTION_BAR => self.drag_tools(ModuleId::SelectionBar, cx),
            _ => self.overview(w, cx),
        };
        let margin = ((f32::from(w.viewport_size().width) - 920.) / 12. + 20.).clamp(20., 48.);
        let review_page = self.reviewing && self.view == 6;
        let show_title = self.view != search::ABOUT && !review_page && self.scheme.is_none();
        let page = col()
            .w_full()
            .max_w(px(CONTENT_WIDTH))
            .mx_auto()
            .gap(px(if compact { 14. } else { 20. }))
            .when(self.reviewing && !review_page, |page| {
                page.child(row().child(link_btn(
                    cx,
                    "back-to-review",
                    "‹ 返回检查变更",
                    |settings| {
                        settings.open_review();
                        Ok(())
                    },
                )))
            })
            .when(show_title, |page| page.child(self.page_heading(cx)))
            .child(body);
        let scroll_id = if review_page {
            PAGES.len()
        } else if self.scheme.is_some() {
            PAGES.len() + 1
        } else if self.view == 5
            && let Some(tab) = self.enhance_tab
        {
            PAGES.len() + 2 + tab
        } else {
            self.view
        };
        let mut main = col()
            .gap_0()
            .flex_1()
            .min_h_0()
            .bg(rgb(pal.surface_1))
            .child(
                div()
                    .id(("body", scroll_id))
                    .track_scroll(&self.page_scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(margin))
                    .pt(px(if compact { 16. } else { 26. }))
                    .pb(px(48.))
                    .child(page),
            );
        let invalid = self.input_error();
        let error = invalid
            .clone()
            .or_else(|| self.save_error.clone())
            .or_else(|| (!self.error.is_empty()).then(|| self.error.clone()))
            .or(self.status.compatibility_error.clone())
            .or_else(|| self.core_issue.clone())
            .or(self.status.hotkey_error.clone());
        if let Some(error) = error {
            let danger = cx.theme().danger;
            let valid = invalid.is_none();
            let mut banner = row()
                .items_start()
                .flex_wrap()
                .gap_2()
                .px(px(12.))
                .py(px(8.))
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(danger.opacity(0.35))
                .bg(danger.opacity(0.10))
                .text_size(px(13.))
                .text_color(cx.theme().foreground)
                .child(
                    div()
                        .mt(px(6.))
                        .size(px(6.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(danger),
                )
                .child(div().flex_1().min_w_0().child(error));
            if self.conflict.is_some() && valid {
                banner = banner
                    .child(button(
                        cx,
                        "conflict-local",
                        "保留我的修改",
                        |settings| settings.resolve_conflict(true),
                    ))
                    .child(button(
                        cx,
                        "conflict-external",
                        "采用外部修改",
                        |settings| settings.resolve_conflict(false),
                    ));
            } else if self.save_error.is_some() && valid {
                banner = banner.child(button(cx, "retry-save", "重试保存", Self::save_draft));
            } else if self.status.compatibility_error.is_some() && valid && self.error.is_empty() {
                banner = banner.child(button(cx, "check-connection", "重新检测", |settings| {
                    settings.submit(Job::Poll(None));
                    Ok(())
                }));
            } else if valid && !self.error.is_empty() {
                banner = banner.child(
                    div()
                        .id("error-dismiss")
                        .aria_label("关闭错误提示")
                        .flex_shrink_0()
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .text_color(cx.theme().muted_foreground)
                        .hover(move |d| d.bg(danger.opacity(0.16)).text_color(danger))
                        .child("关闭")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.error.clear();
                            cx.notify();
                        })),
                );
            }
            if self.close_blocked {
                banner = banner.child(
                    Button::new("close-without-saving")
                        .compact()
                        .label("放弃更改并关闭")
                        .on_click(cx.listener(|_, _, window, _| window.remove_window())),
                );
            }
            main = main.child(
                div()
                    .flex_shrink_0()
                    .px(px(margin))
                    .py_3()
                    .child(div().max_w(px(CONTENT_WIDTH)).mx_auto().child(banner)),
            );
        }
        let toast_el = self.toast.as_ref().map(|toast| {
            let ms = toast.since.elapsed().as_millis() as f32;
            let opacity = if ms > 2550.0 {
                (1.0 - (ms - 2550.0) / 450.0).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let message = toast.message.clone();
            let can_undo = toast.undo;
            div()
                .max_w(px(440.))
                .overflow_hidden()
                .px(px(14.))
                .py(px(9.))
                .rounded(px(overlay_radius(cx)))
                .bg(cx.theme().popover)
                .border_1()
                .border_color(cx.theme().border)
                .shadow(overlay_shadow(cx, false))
                .id("toast")
                .aria_label(message.clone())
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
                        .child(div().flex_1().min_w_0().text_size(px(12.5)).child(message))
                        .when(can_undo, |d| {
                            d.child(
                                div()
                                    .id("toast-undo")
                                    .aria_label("撤销上一步修改")
                                    .flex_shrink_0()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(pal.accent))
                                    .hover(move |style| style.bg(rgb(pal.hover)))
                                    .child("撤销")
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        if s.undo(cx) {
                                            cx.notify();
                                        }
                                    })),
                            )
                        }),
                )
        });

        let gif_modal = self
            .gesture_gif
            .clone()
            .map(|source| self.gif_modal(source, w, cx));

        frame
            .when(
                self.controls.snap_drag.is_some() || self.controls.echo_drag,
                |frame| {
                    frame.on_mouse_move(cx.listener(|settings, event: &MouseMoveEvent, _, cx| {
                        if !event.dragging() {
                            settings.finish_slider();
                            cx.notify();
                        }
                    }))
                },
            )
            .capture_key_down(cx.listener(|s, e: &KeyDownEvent, w, c| {
                if s.echo_preview.focused(w) {
                    return;
                }
                if e.keystroke.key == "escape" && s.controls.radial_press.take().is_some() {
                    c.stop_propagation();
                    c.notify();
                    return;
                }
                if s.pause_menu && e.keystroke.key == "escape" {
                    s.pause_menu = false;
                    c.stop_propagation();
                    c.notify();
                    return;
                }
                if s.gesture_gif.is_some() && e.keystroke.key == "escape" {
                    s.close_gesture_gif(w, c);
                    c.stop_propagation();
                    return;
                }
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
                    s.palette_key(&e.keystroke, w, c);
                    return;
                }
                if e.keystroke.modifiers.control
                    && can_handle_history_shortcut(s.numbers.is_empty(), w.has_focused_input(c))
                {
                    let key = e.keystroke.key.as_str();
                    let shift = e.keystroke.modifiers.shift;
                    if key == "z" && !shift {
                        if s.undo(c) {
                            c.stop_propagation();
                            c.notify();
                        }
                        return;
                    }
                    if key == "y" || (key == "z" && shift) {
                        if s.redo(c) {
                            c.stop_propagation();
                            c.notify();
                        }
                        return;
                    }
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
            .when_some(
                self.status.temporary.as_ref().filter(|_| self.pause_menu),
                |frame, status| frame.child(self.pause_options(status, cx)),
            )
            .when_some(self.query.as_ref(), |d, q| d.child(self.palette(q, cx)))
            .when_some(gif_modal, |d, m| d.child(m))
            .when_some(toast_el, |frame, toast| {
                frame.child(
                    row()
                        .absolute()
                        .left(px(SIDEBAR_WIDTH))
                        .right_0()
                        .bottom(px(12.))
                        .justify_center()
                        .child(toast),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn numeric_edits_only_accept_values_inside_the_control_range() {
        for text in ["", " ", "-1", "0", "49", "2.5", "a"] {
            assert_eq!(parse_number(text, &(2_u32..=48)), None);
        }
        assert_eq!(parse_number(" 48 ", &(2_u32..=48)), Some(48));
        assert_eq!(parse_number("NaN", &(1.0_f32..=12.0)), None);
        assert_eq!(parse_number("2.5", &(1.0_f32..=12.0)), Some(2.5));
    }

    #[::core::prelude::v1::test]
    fn invalid_numeric_draft_does_not_block_history_after_blur() {
        assert!(can_handle_history_shortcut(false, false));
        assert!(!can_handle_history_shortcut(false, true));
    }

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
