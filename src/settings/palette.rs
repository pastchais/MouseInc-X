use super::*;
use search::Target;

pub struct SearchPalette {
    field: Entity<InputState>,
    previous_focus: Option<FocusHandle>,
    index: search::Index,
    matches: Vec<usize>,
    selected: usize,
    scroll: UniformListScrollHandle,
}

impl SearchPalette {
    fn select(&mut self, index: usize) {
        self.selected = index.min(self.matches.len().saturating_sub(1));
        if !self.matches.is_empty() {
            self.scroll
                .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        }
    }
}

impl Settings {
    pub(super) fn jump(&mut self, target: Target, win: &mut Window, cx: &mut Context<Self>) {
        self.query = None;
        self.go(target.view());
        match target {
            Target::Page(_) => {}
            Target::Manage => self.managing = true,
            Target::Radial(pos) => self.pos = pos,
            Target::NewProfile => self.creating = true,
            Target::PointerAdvanced => self.advanced = true,
            Target::App(name) => self.app = name,
            Target::Gesture { scope, rule } => self.open_gesture_rule(scope, rule),
            Target::Trial => self.choose_template(None),
            Target::Template(index) => self.choose_template(Some(index)),
            Target::GestureAdvanced => self.gesture_advanced = true,
            Target::Enhancement { tab, item } => {
                self.select_enhancement(tab);
                self.enhance_item = item;
            }
            Target::Extension(index) => self.select_extension(index),
            Target::Json => self.json = true,
        }
        win.focus(&self.focus, cx);
        cx.notify();
    }

    fn close_search(&mut self, win: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = self.query.take() {
            win.focus(palette.previous_focus.as_ref().unwrap_or(&self.focus), cx);
            cx.notify();
        }
    }

    pub(super) fn search(&mut self, win: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = &self.query {
            palette.field.update(cx, |field, cx| field.focus(win, cx));
            return;
        }
        self.recording_hotkey = None;
        let field =
            cx.new(|cx| InputState::new(win, cx).placeholder("搜索设置、手势、快捷键或应用名"));
        let index = search::Index::new(&self.draft);
        self.query = Some(SearchPalette {
            field: field.clone(),
            previous_focus: win.focused(cx),
            matches: index.matches(""),
            selected: 0,
            index,
            scroll: UniformListScrollHandle::new(),
        });
        cx.subscribe_in(&field, win, |s, field, event: &InputEvent, win, cx| {
            let Some(p) = &mut s.query else { return };
            if &p.field != field {
                return;
            }
            match event {
                InputEvent::Change => {
                    p.matches = p.index.matches(&field.read(cx).value());
                    p.select(0);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(&i) = p.matches.get(p.selected) {
                        let target = p.index.entries[i].target.clone();
                        s.jump(target, win, cx);
                    }
                }
                _ => {}
            }
        })
        .detach();
        field.update(cx, |f, cx| f.focus(win, cx));
        cx.notify();
    }

    pub(super) fn palette_key(&mut self, key: &str, win: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.query else { return };
        match key {
            "escape" => self.close_search(win, cx),
            "up" => p.select(p.selected.saturating_sub(1)),
            "down" => p.select(p.selected + 1),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn palette(&self, p: &SearchPalette, cx: &Context<Self>) -> Div {
        const ROW_HEIGHT: f32 = 40.;
        let count = p.matches.len();
        let results = uniform_list(
            "search-results",
            count,
            cx.processor(|s, range: std::ops::Range<usize>, _, cx| {
                let Some(p) = &s.query else { return vec![] };
                range
                    .map(|i| {
                        let hit = &p.index.entries[p.matches[i]];
                        let target = hit.target.clone();
                        let view = target.view();
                        let hover = cx.theme().accent;
                        let selected = i == p.selected;
                        row()
                            .id(("result", i))
                            .h(px(ROW_HEIGHT))
                            .px_3()
                            .gap_3()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(selected, |d| d.bg(cx.theme().sidebar_accent))
                            .when(!selected, |d| d.hover(move |d| d.bg(hover)))
                            .child(Icon::empty().data(nav_svg(view)).size(px(17.)).text_color(
                                if selected {
                                    cx.theme().primary
                                } else {
                                    cx.theme().muted_foreground
                                },
                            ))
                            .child(div().flex_1().min_w_0().truncate().child(hit.title.clone()))
                            .when(hit.title != PAGES[view], |d| d.child(note(PAGES[view], cx)))
                            .on_click(cx.listener(move |s, _, w, c| s.jump(target.clone(), w, c)))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&p.scroll)
        .h(px(count.min(8) as f32 * ROW_HEIGHT))
        .w_full();
        let dialog = card(cx)
            .w(px(568.))
            .p_3()
            .gap_2()
            .bg(cx.theme().popover)
            .on_mouse_down_out(cx.listener(|s, _, w, c| s.close_search(w, c)))
            .child(
                row()
                    .child(div().flex_1().child(Input::new(&p.field)))
                    .child(
                        Button::new("close-search")
                            .compact()
                            .label("Esc")
                            .on_click(cx.listener(|s, _, w, c| s.close_search(w, c))),
                    ),
            )
            .when(count > 0, |d| d.child(results))
            .when(count == 0, |d| {
                d.child(note("没有匹配的设置。试试手势名称、快捷键或进程名。", cx).p_3())
            })
            .child(
                row()
                    .pt_2()
                    .px_1()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(note(
                        if p.field.read(cx).value().trim().is_empty() {
                            "快速前往".to_owned()
                        } else {
                            format!("{count} 个结果")
                        },
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(kbd("↑ ↓", cx))
                    .child(note("选择", cx))
                    .child(kbd("Enter", cx))
                    .child(note("打开", cx)),
            );
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x090e164d))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.))
            .child(dialog)
    }
}
