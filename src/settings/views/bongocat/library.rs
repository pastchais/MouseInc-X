use super::*;
use crate::settings::views::{config_view, enhance};
use windows::{Win32::UI::WindowsAndMessaging::GetForegroundWindow, core::w};

const PRESET_NAME: &str = "预设名称";
const REPLACEMENT: &str = "替换场景引用";

#[derive(Clone)]
enum ModelPicker {
    File,
    Folder,
    Relocate(String),
}

impl Settings {
    fn model_picker_button(&self, id: String, picker: ModelPicker, cx: &Context<Self>) -> Button {
        let label = match picker {
            ModelPicker::File => "选择模型文件…",
            ModelPicker::Folder => "添加模型目录…",
            ModelPicker::Relocate(_) => "重新定位…",
        };
        Button::new(SharedString::from(id))
            .compact()
            .label(label)
            .disabled(self.busy || self.pet_ui.importing.is_some())
            .on_click(cx.listener(move |state, _, _, cx| {
                if let Err(error) = state.import_pet(picker.clone(), cx) {
                    state.error = format!("{error:#}");
                }
                cx.notify();
            }))
    }

    fn import_pet(&mut self, picker: ModelPicker, cx: &mut Context<Self>) -> Result<()> {
        let dialog_owner = unsafe { GetForegroundWindow().0 as isize };
        let original = match &picker {
            ModelPicker::Relocate(old) => Some(old.clone()),
            ModelPicker::File | ModelPicker::Folder => None,
        };
        self.error.clear();
        self.pet_ui.import_generation = self.pet_ui.import_generation.wrapping_add(1);
        let generation = self.pet_ui.import_generation;
        self.pet_ui.import_phase = Some(ImportPhase::Choosing);
        self.pet_ui.importing = Some(cx.spawn(async move |this, cx| {
            let picked = cx
                .background_spawn(async move {
                    let picked = match picker {
                        ModelPicker::File => enhance::choose_file(
                            w!("Live2D 模型\0*.model3.json\0\0"),
                            dialog_owner,
                        )?,
                        ModelPicker::Folder | ModelPicker::Relocate(_) => {
                            config_view::choose_folder(dialog_owner)?
                        }
                    };
                    let Some(path) = picked else {
                        return Ok(None);
                    };
                    Ok(Some(path))
                })
                .await;
            let result = match picked {
                Ok(Some(path)) => {
                    let active = this
                        .update(cx, |settings, cx| {
                            if settings.pet_ui.import_generation != generation {
                                return false;
                            }
                            settings.pet_ui.import_phase = Some(ImportPhase::Validating);
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if !active {
                        return;
                    }
                    cx.background_spawn(async move { bongocat::import_model(&path).map(Some) })
                        .await
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |settings, cx| {
                if settings.pet_ui.import_generation != generation {
                    return;
                }
                settings.pet_ui.importing = None;
                settings.pet_ui.import_phase = None;
                if settings.busy
                    || settings.view != search::BONGOCAT
                    || !settings.draft.installed(ModuleId::BongoCat)
                {
                    return;
                }
                let result = result.and_then(|path| {
                    let Some(path) = path else {
                        return Ok(());
                    };
                    settings.finish_slider();
                    if let Some(old) = &original {
                        let before = settings.draft.clone();
                        settings.draft.relocate_pet_model(old, &path)?;
                        settings.refresh_pet_controls();
                        settings.commit_replaced(before, "已重新定位桌宠模型");
                        return Ok(());
                    }
                    let added = settings
                        .draft
                        .pet_library
                        .custom_models
                        .insert(path.clone());
                    settings.draft.switch_pet_model(PetModel::Custom, &path);
                    settings.refresh_pet_controls();
                    settings.changed();
                    if added {
                        settings.toast("已添加并切换模型");
                    } else {
                        settings.toast("已切换到本地模型");
                    }
                    Ok(())
                });
                if let Err(error) = result {
                    let action = if original.is_some() {
                        "重新定位"
                    } else {
                        "添加"
                    };
                    settings.error = format!("{action}模型失败 · {error:#}");
                }
                cx.notify();
            });
        }));
        Ok(())
    }

    pub(super) fn pet_models(&self, cx: &Context<Self>) -> Div {
        let busy = self.pet_ui.importing.is_some();
        let mut tools = row()
            .flex_wrap()
            .child(heading("模型"))
            .child(div().flex_1());
        if busy {
            let status = match self.pet_ui.import_phase {
                Some(ImportPhase::Choosing) => "正在选择模型…",
                Some(ImportPhase::Validating) => "正在校验模型…",
                None => "正在处理模型…",
            };
            tools = tools.child(note(status, cx)).child(button(
                cx,
                "pet-import-cancel",
                "取消",
                |state| {
                    state.pet_ui.import_generation = state.pet_ui.import_generation.wrapping_add(1);
                    state.pet_ui.importing = None;
                    state.pet_ui.import_phase = None;
                    Ok(())
                },
            ));
        } else {
            tools = tools
                .child(self.model_picker_button("pet-import-false".into(), ModelPicker::File, cx))
                .child(self.model_picker_button("pet-import-true".into(), ModelPicker::Folder, cx));
        }
        let mut body = col()
            .child(tools)
            .child(model_choices(self.draft.pet.model, cx));
        if !self.draft.pet_library.custom_models.is_empty() {
            let mut group = settings_group(cx);
            for (index, path) in self.draft.pet_library.custom_models.iter().enumerate() {
                let active = self.draft.pet.model == PetModel::Custom
                    && self.draft.pet.custom_model == *path;
                let choice = path.clone();
                let mut line = settings_row(cx)
                    .when(index > 0, |line| line.border_t_1())
                    .child(div().flex_1().min_w_0().truncate().child(path.clone()));
                if self.pet_ui.removing_model.as_ref() == Some(path) {
                    line = line
                        .child(
                            button(cx, "pet-keep-model", "取消", |state| {
                                state.pet_ui.removing_model = None;
                                Ok(())
                            })
                            .accessibility_label(format!("取消移除模型 {path}")),
                        )
                        .child(
                            danger_btn(cx, "pet-remove-model", "确认移除", move |state| {
                                state.draft.remove_pet_model(&choice)?;
                                state.refresh_pet_controls();
                                Ok(())
                            })
                            .aria_label(format!("确认移除模型 {path}")),
                        );
                } else {
                    let removal = path.clone();
                    line = line
                        .child(
                            button(
                                cx,
                                format!("pet-select-{index}"),
                                if active { "使用中" } else { "使用" },
                                move |state| {
                                    state.draft.switch_pet_model(PetModel::Custom, &choice);
                                    state.refresh_pet_controls();
                                    Ok(())
                                },
                            )
                            .disabled(active),
                        )
                        .child(
                            self.model_picker_button(
                                format!("pet-relocate-{index}"),
                                ModelPicker::Relocate(path.clone()),
                                cx,
                            )
                            .ghost(),
                        )
                        .child(
                            button(cx, format!("pet-remove-{index}"), "移除", move |state| {
                                state.pet_ui.removing_model = Some(removal.clone());
                                Ok(())
                            })
                            .accessibility_label(format!("移除模型 {path}"))
                            .ghost(),
                        );
                }
                group = group.child(line);
            }
            body = body.child(group);
        }
        self.anchor_setting(Setting::PetModels, body, cx)
    }

    pub(super) fn pet_presets(&mut self, win: &mut Window, cx: &mut Context<Self>) -> Div {
        let (input, name) = self.new_name(PRESET_NAME, win, cx);
        let selected = self.draft.pet_library.selected.clone();
        let mut list = col()
            .id("pet-preset-list")
            .gap_1()
            .w(px(172.))
            .max_h(px(188.))
            .overflow_y_scroll()
            .flex_shrink_0();
        for (index, preset) in self.draft.pet_library.presets.keys().enumerate() {
            let key = preset.clone();
            let active = Some(preset) == selected.as_ref();
            list = list.child(
                segment(
                    cx,
                    format!("pet-preset-{index}"),
                    preset.clone(),
                    active,
                    move |state| {
                        state.draft.select_pet_preset(&key)?;
                        state.refresh_pet_controls();
                        Ok(())
                    },
                )
                .justify_start()
                .flex_shrink_0()
                .truncate(),
            );
        }
        let mut actions = row().flex_wrap().child(input);
        let new_name = name.clone();
        actions = actions.child(
            button(
                cx,
                "pet-save-preset",
                if selected.is_some() {
                    "另存为"
                } else {
                    "新建预设"
                },
                move |state| {
                    state.draft.save_pet_preset(&new_name, false)?;
                    state.refresh_pet_controls();
                    Ok(())
                },
            )
            .disabled(name.is_empty()),
        );
        let mut editor = col().flex_1().min_w_0().child(actions);
        if let Some(selected) = selected {
            let changed = self.draft.pet_library.presets.get(&selected) != Some(&self.draft.pet);
            let save = selected.clone();
            let rename = selected.clone();
            let rename_name = name.clone();
            let restore = selected.clone();
            editor = editor.child(
                row()
                    .flex_wrap()
                    .child(
                        button(cx, "pet-update-preset", "更新预设", move |state| {
                            state.draft.save_pet_preset(&save, true)
                        })
                        .disabled(!changed),
                    )
                    .child(
                        button(cx, "pet-revert-preset", "还原预设", move |state| {
                            state.draft.select_pet_preset(&restore)?;
                            state.refresh_pet_controls();
                            Ok(())
                        })
                        .disabled(!changed),
                    )
                    .child(
                        button(cx, "pet-rename-preset", "重命名", move |state| {
                            state.draft.rename_pet_preset(&rename, &rename_name)?;
                            state.refresh_pet_controls();
                            Ok(())
                        })
                        .ghost(),
                    )
                    .child(
                        danger_btn(cx, "pet-delete-preset", "删除", |state| {
                            state.pet_ui.deleting_preset = true;
                            state.pet_ui.replacement = None;
                            state.controls.selects.remove(REPLACEMENT);
                            Ok(())
                        })
                        .aria_label(format!("删除预设 {name}")),
                    ),
            );
            if self.pet_ui.deleting_preset {
                let references = self
                    .draft
                    .pet_library
                    .scenarios
                    .iter()
                    .filter(|(_, value)| **value == selected)
                    .map(|(key, _)| key.clone())
                    .collect::<Vec<_>>();
                if !references.is_empty() {
                    let names: Vec<_> = self
                        .draft
                        .pet_library
                        .presets
                        .keys()
                        .filter(|key| **key != selected)
                        .cloned()
                        .collect();
                    let mut choices = vec!["解除场景关联".to_owned()];
                    choices.extend(names.iter().map(|name| format!("改用「{name}」")));
                    let select =
                        self.select(REPLACEMENT, choices, 0, win, cx, move |state, index| {
                            state.pet_ui.replacement =
                                index.checked_sub(1).map(|item| names[item].clone());
                        });
                    editor = editor
                        .child(note(format!("影响场景 · {}", references.join("、")), cx))
                        .child(select);
                }
                editor = editor.child(
                    row()
                        .flex_wrap()
                        .child(
                            button(cx, "pet-delete-cancel", "取消", |state| {
                                state.pet_ui.deleting_preset = false;
                                Ok(())
                            })
                            .accessibility_label(format!("取消删除预设 {name}")),
                        )
                        .child(
                            danger_btn(
                                cx,
                                "pet-delete-confirm",
                                "确认删除预设",
                                move |state| {
                                    state.draft.delete_pet_preset(
                                        &selected,
                                        state.pet_ui.replacement.as_deref(),
                                    )?;
                                    state.refresh_pet_controls();
                                    Ok(())
                                },
                            )
                            .aria_label(format!("确认删除预设 {name}")),
                        ),
                );
            }
        }
        let body = if self.draft.pet_library.presets.is_empty() {
            card(cx).child(editor)
        } else {
            card(cx).child(row().items_start().gap_4().child(list).child(editor))
        };
        self.anchor_setting(Setting::PetPresets, section("预设", body), cx)
    }
}
