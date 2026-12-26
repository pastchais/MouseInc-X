use super::gesture::{MODIFIERS, MOUSE_BUTTONS, mouse_button_label};
use super::*;
use crate::{
    gesture::{
        diagnosis::{self, GestureRoute, Report},
        trigger::{self, Button as Mouse},
    },
    mouse_hook::BeforeGesture,
};

pub(in crate::settings) struct InputCheck {
    button: Mouse,
    modifiers: u8,
    pub(in crate::settings) cached: Option<(String, Report)>,
}

impl Settings {
    pub(in crate::settings) fn open_diagnosis(&mut self, side: Option<Mouse>) {
        self.controls.input_check = Some(InputCheck {
            button: side.unwrap_or(Mouse::Right),
            modifiers: if side.is_some() { 0 } else { trigger::ALT },
            cached: None,
        });
        self.page_scroll.set_offset(Point::default());
    }

    pub(super) fn diagnosis_button(&self, side: Option<Mouse>, cx: &Context<Self>) -> Button {
        let open = self.controls.input_check.is_some();
        button(
            cx,
            "inspect-input",
            if open { "收起诊断" } else { "查绑定" },
            move |settings| {
                if open {
                    settings.controls.input_check = None;
                } else {
                    settings.open_diagnosis(side);
                }
                Ok(())
            },
        )
    }

    pub(super) fn input_diagnosis(
        &mut self,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        self.controls.input_check.as_ref()?;
        let (field, name) = self.new_name("目标进程，如 chrome.exe", win, cx);
        let check = self.controls.input_check.as_mut()?;
        let mut buttons = segment_group(cx);
        for mouse in MOUSE_BUTTONS {
            buttons = buttons.child(segment(
                cx,
                format!("probe-{mouse:?}"),
                mouse_button_label(mouse),
                mouse == check.button,
                move |settings| {
                    if let Some(check) = &mut settings.controls.input_check {
                        check.button = mouse;
                        check.cached = None;
                    }
                    Ok(())
                },
            ));
        }
        let mut keys = row().flex_wrap().child(buttons);
        for (flag, label) in MODIFIERS {
            keys = keys.child(pill_chip(
                cx,
                format!("probe-{flag}"),
                label,
                check.modifiers & flag != 0,
                move |settings| {
                    if let Some(check) = &mut settings.controls.input_check {
                        check.modifiers ^= flag;
                        check.cached = None;
                    }
                    Ok(())
                },
            ));
        }
        let mut panel = card(cx)
            .gap_2()
            .child(row().child(heading("按键诊断")).child(field))
            .child(keys);
        let input = if name.is_empty() && self.view == 4 {
            self.trial_app.as_deref().unwrap_or("")
        } else {
            &name
        };
        let Some(app) = search::process_key(input) else {
            return Some(if input.is_empty() {
                panel
            } else {
                panel.child(note("请输入以 .exe 结尾的进程名", cx).text_color(cx.theme().danger))
            });
        };
        if check.cached.as_ref().is_none_or(|(name, _)| *name != app) {
            let report = diagnosis::inspect(&self.draft, &app, check.button, check.modifiers);
            check.cached = Some((app, report));
        }
        let (app, report) = self.controls.input_check.as_ref()?.cached.as_ref()?;
        if report.invalid_side {
            panel = panel.child(
                note(
                    "草稿冲突，尚未生效：为手势加修饰键，或停用同侧键的热键。",
                    cx,
                )
                .text_color(cx.theme().danger),
            );
        }
        let fallback = match &report.gesture {
            GestureRoute::Blocked(reason) => format!("手势不可用 · {reason}"),
            GestureRoute::Unbound => "未绑定此手势组合".into(),
            GestureRoute::Empty => "没有可执行的手势规则".into(),
            GestureRoute::Active { group, wheel_only } => {
                let kind = if *wheel_only {
                    "仅右键滚轮"
                } else {
                    "鼠标手势"
                };
                format!("{kind} · {}", group.as_deref().unwrap_or("按应用匹配"))
            }
        };
        let mut actions = row().flex_wrap();
        let verdict = match report.first {
            Some(BeforeGesture::Window) => {
                actions = actions.child(button(
                    cx,
                    "probe-resize",
                    "调整窗口增强",
                    |settings| {
                        settings.go(5);
                        settings.select_enhancement(3);
                        Ok(())
                    },
                ));
                format!("可缩放窗口由窗口增强优先接收，否则：{fallback}")
            }
            Some(BeforeGesture::Side) => {
                for &(index, shortcut) in &report.sides {
                    let rule = &self.draft.hotkeys.rules[index];
                    actions = actions.child(button(
                        cx,
                        format!("probe-hotkey-{index}"),
                        format!("{} · {}", shortcut.label(), rule.name),
                        move |settings| {
                            settings.go(5);
                            settings.select_enhancement(0);
                            settings.enhance_item = index;
                            Ok(())
                        },
                    ));
                }
                if report.invalid_side {
                    "侧键热键与手势争用同一次按压".into()
                } else {
                    "全局热键接收侧键按压".into()
                }
            }
            None if matches!(report.gesture, GestureRoute::Active { .. }) => fallback,
            None => format!("未被窗口、侧键或手势接收 · {fallback}"),
        };
        if !report.sides.is_empty() && report.first.is_none() {
            panel = panel.child(note(
                format!(
                    "侧键热键：{}",
                    app_rules::rule_status(self.draft.module_policy(ModuleId::Hotkeys, app))
                ),
                cx,
            ));
        }
        if let Some(fix) = self.gesture_fix(app, cx) {
            actions = actions.child(fix);
        }
        if self.draft.installed(ModuleId::MouseGesture) {
            actions = actions.child(button(
                cx,
                "probe-trigger",
                "调整手势触发键",
                |settings| {
                    settings.go(4);
                    settings.gesture_triggers_open = true;
                    Ok(())
                },
            ));
        }
        let target = app.clone();
        let existing = app_rules::profile_name(&self.draft, app).is_some();
        actions = actions.child(link_btn(
            cx,
            "probe-policy",
            if existing {
                "应用规则"
            } else {
                "添加应用规则"
            },
            move |settings| {
                ensure!(
                    !existing || app_rules::profile_name(&settings.draft, &target).is_some(),
                    "应用规则已删除"
                );
                settings.correct_policy(&target)
            },
        ));
        let state = if !self.status.online {
            "核心离线"
        } else if self.status.paused {
            "核心已暂停"
        } else {
            "按配置推演"
        };
        Some(
            panel
                .child(heading(format!("{app} · {verdict}")).text_size(px(14.)))
                .child(note(format!("{state} · 权限、全屏与窗口状态待实测"), cx))
                .child(actions),
        )
    }
}
