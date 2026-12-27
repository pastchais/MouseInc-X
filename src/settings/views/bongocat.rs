use super::*;
mod library;
use crate::bongocat::{self, PetCommand};
use config::{PetConfig, PetInteractionKey, PetModel, PetPosition, PetRandomBehavior};
use gpui_kit::component::Disableable;
use search::Setting;
use std::sync::{Arc, LazyLock};

const MODELS: [PetModel; 3] = [PetModel::Standard, PetModel::Keyboard, PetModel::Gamepad];
static COVERS: LazyLock<[Arc<Image>; 3]> = LazyLock::new(|| {
    MODELS.map(|model| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            crate::bongocat::cover(model).to_vec(),
        ))
    })
});

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImportPhase {
    Choosing,
    Validating,
}

fn model_choices(selected: PetModel, cx: &Context<Settings>) -> Div {
    let mut choices = row().gap_3();
    let primary = cx.theme().primary;
    for (index, model) in MODELS.into_iter().enumerate() {
        let active = model == selected;
        let choice = col()
            .id(SharedString::from(format!("pet-{}", model.id())))
            .flex_1()
            .items_center()
            .gap_1()
            .py_3()
            .rounded(px(10.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().muted)
            .cursor_pointer()
            .hover(move |style| style.border_color(primary))
            .when(active, |item| {
                item.border_color(primary)
                    .bg(cx.theme().sidebar_accent)
                    .text_color(cx.theme().sidebar_accent_foreground)
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .child(
                img(COVERS[index].clone())
                    .w_full()
                    .h(px(88.))
                    .object_fit(ObjectFit::Contain),
            )
            .child(model.label())
            .on_click(cx.listener(move |settings, _, _, cx| {
                if !settings.busy && settings.draft.pet.model != model {
                    settings.error.clear();
                    settings.draft.switch_pet_model(model, "");
                    settings.refresh_pet_controls();
                    settings.changed();
                    cx.notify();
                }
            }));
        choices = choices.child(choice);
    }
    choices
}

fn setting_switch(
    cx: &Context<Settings>,
    label: &'static str,
    checked: bool,
    edit: fn(&mut config::PetConfig, bool),
) -> Div {
    settings_row(cx).border_t_1().child(label).child(toggle(
        cx,
        label,
        label,
        checked,
        move |settings, enabled| {
            edit(&mut settings.draft.pet, enabled);
        },
    ))
}

#[derive(Default)]
pub(crate) struct PetUiState {
    monitors: Option<Result<Vec<(String, String)>>>,
    behaviors: Option<Result<BehaviorChoices>>,
    loading: Option<Task<()>>,
    model: Option<(PetModel, String)>,
    importing: Option<Task<()>>,
    import_phase: Option<ImportPhase>,
    import_generation: u64,
    removing_model: Option<String>,
    deleting_preset: bool,
    replacement: Option<String>,
}

type BehaviorChoices = (Vec<String>, Vec<(String, usize)>);

impl PetUiState {
    pub(crate) fn reset(&mut self) {
        let import_generation = self.import_generation.wrapping_add(1);
        *self = Self::default();
        self.import_generation = import_generation;
    }
}

struct PetNumber {
    label: &'static str,
    value: u32,
    default: u32,
    range: std::ops::RangeInclusive<u32>,
    unit: &'static str,
    edit: fn(&mut Config, f32),
}

impl Settings {
    fn refresh_pet_controls(&mut self) {
        self.clear_controls();
        self.pet_ui.reset();
    }

    fn pet_number(&mut self, number: PetNumber, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let PetNumber {
            label,
            value,
            default,
            range,
            unit,
            edit,
        } = number;
        let slider = self.slider_with_reset(
            label,
            value as f32,
            (*range.start() as f32, *range.end() as f32, 1.),
            default as f32,
            cx,
            edit,
        );
        let input = self.number_input(label, value, range, win, cx, move |state, amount| {
            edit(&mut state.draft, amount as f32);
        });
        settings_row(cx)
            .border_t_1()
            .child(div().w(px(104.)).child(label))
            .child(div().flex_1().min_w_0().child(slider))
            .child(div().w(px(72.)).child(input))
            .child(div().w(px(30.)).child(unit))
            .child(
                button(cx, format!("pet-reset-{label}"), "还原", move |settings| {
                    edit(&mut settings.draft, default as f32);
                    settings.controls.inputs.remove(label);
                    settings.controls.sliders.remove(label);
                    settings.numbers.remove(label);
                    Ok(())
                })
                .ghost()
                .disabled(value == default && !self.numbers.contains_key(label))
                .accessibility_label(format!("还原{label}")),
            )
    }

    fn pet_placement(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        const MONITOR: &str = "桌宠显示器";
        let options = self.draft.pet.clone();
        let mut monitors = vec![(String::new(), "跟随主屏".to_owned())];
        let mut group = settings_group(cx);
        match self.pet_ui.monitors.get_or_insert_with(bongocat::monitors) {
            Ok(available) => monitors.extend(available.iter().cloned()),
            Err(error) => group = group.child(note(format!("显示器读取失败 · {error}"), cx)),
        }
        let index = monitors
            .iter()
            .position(|(id, _)| *id == options.monitor)
            .unwrap_or_else(|| {
                monitors.push((options.monitor.clone(), "已断开 · 暂用主屏".into()));
                monitors.len() - 1
            });
        let labels = monitors.iter().map(|(_, name)| name.clone()).collect();
        let select = self.select(MONITOR, labels, index, win, cx, move |state, choice| {
            state.draft.pet.monitor.clone_from(&monitors[choice].0);
        });
        group = group.child(
            settings_row(cx).flex_wrap().child("显示器").child(
                row()
                    .flex_wrap()
                    .child(div().w(px(180.)).child(select))
                    .child(
                        button(cx, "pet-refresh-monitor", "刷新", |settings| {
                            settings.pet_ui.monitors = None;
                            settings.controls.selects.remove(MONITOR);
                            Ok(())
                        })
                        .ghost(),
                    )
                    .child(button(cx, "pet-recenter", "回到屏内", |settings| {
                        if settings.draft.pet.position == PetPosition::Center
                            && settings.draft.pet.monitor.is_empty()
                            && settings.status.running.contains(&ModuleId::BongoCat)
                        {
                            return settings.pet_command(PetCommand::Recenter);
                        }
                        settings.draft.pet.position = PetPosition::Center;
                        settings.draft.pet.monitor.clear();
                        settings.controls.selects.remove(MONITOR);
                        Ok(())
                    })),
            ),
        );
        let mut positions = row().gap_1().flex_wrap();
        for (position, label) in [
            (PetPosition::TopLeft, "左上"),
            (PetPosition::TopRight, "右上"),
            (PetPosition::Center, "居中"),
            (PetPosition::BottomLeft, "左下"),
            (PetPosition::BottomRight, "右下"),
            (PetPosition::Free, "自由位置"),
        ] {
            let (horizontal, vertical) = position.percentages(&options);
            let marker =
                screen_marker(f32::from(horizontal) / 100., f32::from(vertical) / 100., cx);
            let choice = row()
                .child(marker)
                .when(position == PetPosition::Free, |choice| choice.child(label));
            positions = positions.child(visual_choice(
                cx,
                format!("pet-position-{position:?}"),
                label,
                options.position == position,
                choice,
                move |settings| {
                    settings.draft.pet.position = position;
                    Ok(())
                },
            ));
        }
        group = group.child(
            settings_row(cx)
                .border_t_1()
                .flex_wrap()
                .child("停靠位置")
                .child(positions),
        );
        if options.position == PetPosition::Free {
            for number in [
                PetNumber {
                    label: "水平位置",
                    value: options.x_percent.into(),
                    default: 50,
                    range: 0..=100,
                    unit: "%",
                    edit: |cfg, value| cfg.pet.x_percent = value.round() as u8,
                },
                PetNumber {
                    label: "垂直位置",
                    value: options.y_percent.into(),
                    default: 50,
                    range: 0..=100,
                    unit: "%",
                    edit: |cfg, value| cfg.pet.y_percent = value.round() as u8,
                },
            ] {
                group = group.child(self.pet_number(number, win, cx));
            }
        }
        self.anchor_setting(Setting::PetPlacement, section("位置", group), cx)
    }

    fn pet_display(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let options = &self.draft.pet;
        let defaults = PetConfig::default();
        let numbers = [
            PetNumber {
                label: "桌宠大小",
                value: options.scale_percent.into(),
                default: defaults.scale_percent.into(),
                range: 25..=400,
                unit: "%",
                edit: |cfg, value| cfg.pet.scale_percent = value.round() as u16,
            },
            PetNumber {
                label: "不透明度",
                value: options.opacity_percent.into(),
                default: defaults.opacity_percent.into(),
                range: 1..=100,
                unit: "%",
                edit: |cfg, value| cfg.pet.opacity_percent = value.round() as u8,
            },
            PetNumber {
                label: "帧率上限",
                value: options.maximum_fps.into(),
                default: defaults.maximum_fps.into(),
                range: 15..=240,
                unit: "FPS",
                edit: |cfg, value| cfg.pet.maximum_fps = value.round() as u16,
            },
        ];
        let mut group = settings_group(cx);
        for number in numbers {
            group = group.child(self.pet_number(number, win, cx));
        }
        group = group.child(setting_switch(
            cx,
            "水平镜像",
            self.draft.pet.mirror,
            |pet, on| pet.mirror = on,
        ));
        self.anchor_setting(Setting::PetDisplay, section("显示", group), cx)
    }

    fn pet_input(&self, cx: &Context<Self>) -> Div {
        let options = &self.draft.pet;
        let mut group = settings_group(cx);
        if options.model != PetModel::Gamepad {
            group = group.child(setting_switch(
                cx,
                "键盘响应",
                options.keyboard,
                |pet, on| pet.keyboard = on,
            ));
        }
        if matches!(options.model, PetModel::Gamepad | PetModel::Custom) {
            group = group.child(setting_switch(
                cx,
                "手柄响应",
                options.gamepad,
                |pet, on| pet.gamepad = on,
            ));
        }
        group = group
            .child(setting_switch(
                cx,
                "显示所有按键",
                options.show_all_pressed_keys,
                |pet, on| pet.show_all_pressed_keys = on,
            ))
            .child(setting_switch(
                cx,
                "跟随指针",
                options.pointer,
                |pet, on| pet.pointer = on,
            ));
        if options.pointer {
            group = group
                .child(setting_switch(
                    cx,
                    "反转水平跟随",
                    options.mirror_pointer_x,
                    |pet, on| pet.mirror_pointer_x = on,
                ))
                .child(setting_switch(
                    cx,
                    "反转垂直跟随",
                    options.mirror_pointer_y,
                    |pet, on| pet.mirror_pointer_y = on,
                ));
        }
        self.anchor_setting(Setting::PetInput, section("互动", group), cx)
    }

    fn pet_window(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        use PetInteractionKey::*;
        let options = self.draft.pet.clone();
        let mut group = settings_group(cx)
            .child(setting_switch(
                cx,
                "窗口置顶",
                options.always_on_top,
                |pet, on| pet.always_on_top = on,
            ))
            .child(setting_switch(
                cx,
                "鼠标穿透",
                options.click_through,
                |pet, on| pet.click_through = on,
            ))
            .child(setting_switch(
                cx,
                "悬停时隐藏",
                options.hide_on_pointer_hover,
                |pet, on| pet.hide_on_pointer_hover = on,
            ));
        if options.hide_on_pointer_hover {
            group = group.child(self.pet_number(
                PetNumber {
                    label: "悬停延迟",
                    value: options.hover_delay_seconds,
                    default: 0,
                    range: 0..=60,
                    unit: "秒",
                    edit: |cfg, value| cfg.pet.hover_delay_seconds = value.round() as u32,
                },
                win,
                cx,
            ));
        }
        let keys = [
            (None, "关闭"),
            (LeftShift, "左 Shift"),
            (RightShift, "右 Shift"),
            (LeftCtrl, "左 Ctrl"),
            (RightCtrl, "右 Ctrl"),
            (LeftAlt, "左 Alt"),
            (RightAlt, "右 Alt"),
        ];
        let labels = keys.iter().map(|(_, label)| (*label).to_string()).collect();
        let selected = keys
            .iter()
            .position(|(key, _)| *key == options.interaction_key)
            .unwrap_or_default();
        let select = self.select(
            "桌宠临时交互键",
            labels,
            selected,
            win,
            cx,
            move |state, index| {
                state.draft.pet.interaction_key = keys[index].0;
            },
        );
        group = group.child(
            settings_row(cx)
                .border_t_1()
                .child("临时交互键")
                .child(div().w(px(188.)).child(select)),
        );
        use crate::gesture::trigger;
        let modifier = match options.interaction_key {
            LeftShift | RightShift => trigger::SHIFT,
            LeftCtrl | RightCtrl => trigger::CTRL,
            LeftAlt | RightAlt => trigger::ALT,
            None => 0,
        };
        if modifier == trigger::ALT
            && self.draft.window_enhance.alt_resize
            && self.draft.needs_listener(ModuleId::WindowEnhance)
        {
            group = group.child(note("Alt + 右键会优先缩放窗口，建议改用 Shift 或 Ctrl", cx));
        } else if modifier != 0
            && self.draft.needs_listener(ModuleId::MouseGesture)
            && self.draft.gesture.triggers.iter().any(|binding| {
                binding.enabled
                    && binding.button == trigger::Button::Right
                    && binding.modifiers == modifier
            })
        {
            group = group.child(note("此键配合右键已用于鼠标手势，建议更换临时交互键", cx));
        }
        let fullscreen = &self.draft.fullscreen_pause;
        group = group
            .child(
                settings_row(cx).border_t_1().child("全屏时隐藏桌宠").child(
                    toggle(
                        cx,
                        "pet-fullscreen",
                        "全屏时隐藏桌宠",
                        fullscreen.hide_bongocat,
                        |settings, on| settings.draft.fullscreen_pause.hide_bongocat = on,
                    )
                    .disabled(!fullscreen.enabled),
                ),
            )
            .child(setting_switch(
                cx,
                "空闲时隐藏",
                options.hide_on_idle,
                |pet, on| pet.hide_on_idle = on,
            ));
        if options.hide_on_idle {
            group = group.child(self.pet_number(
                PetNumber {
                    label: "空闲时间",
                    value: options.hide_on_idle_delay_seconds,
                    default: PetConfig::default().hide_on_idle_delay_seconds,
                    range: 0..=600,
                    unit: "秒",
                    edit: |cfg, value| cfg.pet.hide_on_idle_delay_seconds = value.round() as u32,
                },
                win,
                cx,
            ));
        }
        self.anchor_setting(Setting::PetWindow, section("窗口", group), cx)
    }

    fn pet_behaviors(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let options = self.draft.pet.clone();
        let key = (options.model, options.custom_model.clone());
        if self.pet_ui.model.as_ref() != Some(&key) {
            self.pet_ui.model = Some(key.clone());
            self.pet_ui.loading = None;
            self.pet_ui.behaviors = None;
            if options.model == PetModel::Custom {
                let current = options.clone();
                self.pet_ui.loading = Some(cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_spawn(async move { bongocat::behaviors(&current) })
                        .await;
                    let _ = this.update(cx, |settings, cx| {
                        if settings.pet_ui.model.as_ref() == Some(&key) {
                            settings.pet_ui.behaviors = Some(result);
                            settings.pet_ui.loading = None;
                            cx.notify();
                        }
                    });
                }));
            } else {
                self.pet_ui.behaviors = Some(bongocat::behaviors(&options));
            }
        }
        let mut group = settings_group(cx);
        let running = self.status.running.contains(&ModuleId::BongoCat);
        match &self.pet_ui.behaviors {
            Some(Ok((expressions, motions))) => {
                for (label, commands) in [
                    (
                        "表情",
                        expressions
                            .iter()
                            .map(|name| (name.clone(), PetCommand::Expression(name.clone())))
                            .collect::<Vec<_>>(),
                    ),
                    (
                        "动作",
                        motions
                            .iter()
                            .map(|(group, index)| {
                                (
                                    format!("{group} · {}", index + 1),
                                    PetCommand::Motion {
                                        group: group.clone(),
                                        index: *index,
                                    },
                                )
                            })
                            .collect(),
                    ),
                ] {
                    if commands.is_empty() {
                        continue;
                    }
                    let mut buttons = row().flex_wrap().min_w_0();
                    for (index, (name, command)) in commands.into_iter().enumerate() {
                        buttons = buttons.child(
                            button(
                                cx,
                                format!("pet-play-{label}-{index}"),
                                name.clone(),
                                move |state| state.pet_command(command.clone()),
                            )
                            .disabled(!running)
                            .accessibility_label(format!("试播{label} {name}")),
                        );
                    }
                    group = group.child(
                        settings_row(cx)
                            .border_t_1()
                            .flex_wrap()
                            .child(label)
                            .child(buttons),
                    );
                }
            }
            Some(Err(error)) => {
                group = group.child(
                    settings_row(cx)
                        .child(note(format!("读取模型失败 · {error:#}"), cx))
                        .child(button(cx, "pet-reload-model", "重新读取", |state| {
                            state.pet_ui.model = None;
                            Ok(())
                        })),
                )
            }
            None => group = group.child(note("正在读取模型…", cx)),
        }
        let mut choices = segment_group(cx).flex_wrap();
        for (mode, label) in [
            (PetRandomBehavior::Off, "关闭"),
            (PetRandomBehavior::Expressions, "表情"),
            (PetRandomBehavior::Motions, "动作"),
            (PetRandomBehavior::Both, "表情和动作"),
        ] {
            choices = choices.child(segment(
                cx,
                format!("pet-random-{mode:?}"),
                label,
                mode == options.random_behavior,
                move |state| {
                    state.draft.pet.random_behavior = mode;
                    Ok(())
                },
            ));
        }
        group = group.child(
            settings_row(cx)
                .border_t_1()
                .flex_wrap()
                .child("随机表现")
                .child(choices),
        );
        if options.random_behavior != PetRandomBehavior::Off {
            group = group.child(self.pet_number(
                PetNumber {
                    label: "随机间隔",
                    value: options.random_interval_seconds,
                    default: PetConfig::default().random_interval_seconds,
                    range: 1..=3600,
                    unit: "秒",
                    edit: |cfg, value| cfg.pet.random_interval_seconds = value.round() as u32,
                },
                win,
                cx,
            ));
        }
        group = group.child(setting_switch(
            cx,
            "动作音效",
            options.motion_sound,
            |pet, on| pet.motion_sound = on,
        ));
        self.anchor_setting(Setting::PetBehaviors, section("表情与动作", group), cx)
    }

    pub fn bongocat_view(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut page = col().gap_5().pb_8();
        if self.draft.modules[&ModuleId::BongoCat] {
            let message = if !self.status.online {
                Some("请在左下角启动常驻核心")
            } else if !self.status.supports_changes {
                Some("请从托盘退出旧版常驻核心，再启动新版 MouseInc-X")
            } else if let Some(error) = &self.status.pet_error {
                Some(error.as_str())
            } else if self.status.running.contains(&ModuleId::BongoCat) {
                None
            } else {
                Some(self.status.pause_label().unwrap_or("桌宠启动中…"))
            };
            if let Some(message) = message {
                let mut status = row().child(note(message.to_owned(), cx).flex_1().min_w_0());
                if self.status.pet_error.is_some() {
                    status = status.child(button(cx, "retry-pet", "重试", |state| {
                        state.pet_ui.model = None;
                        state.pet_command(PetCommand::Retry)
                    }));
                }
                page = page.child(status);
            }
        }
        page.child(self.pet_models(cx))
            .child(self.pet_presets(win, cx))
            .child(self.pet_display(win, cx))
            .child(self.pet_placement(win, cx))
            .child(self.pet_input(cx))
            .child(self.pet_window(win, cx))
            .child(self.pet_behaviors(win, cx))
    }
}
