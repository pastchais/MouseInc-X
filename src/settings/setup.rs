use super::*;
use anyhow::Context as _;
use config::{
    Action, DynamicMenuKind, RadialItem, ThemeAppearance, ThemePreset, legacy_import::LegacySuite,
};

#[derive(Clone, Copy, PartialEq)]
enum Pack {
    Back,
    Pointer,
    Volume,
    Everyday,
    Work,
    Design,
    Import,
}

impl Pack {
    fn practice(self) -> Option<practice::Kind> {
        match self {
            Self::Back => Some(practice::Kind::Gesture(0)),
            Self::Pointer => Some(practice::Kind::Pointer),
            Self::Volume => Some(practice::Kind::WheelEdge),
            _ => None,
        }
    }
}

pub(super) fn back_ready(gesture: &config::GestureConfig) -> bool {
    gesture.triggers.iter().any(|trigger| {
        trigger.enabled
            && trigger.button == crate::gesture::trigger::Button::Right
            && trigger.modifiers == 0
            && trigger.group.is_none()
    })
}

fn is_back_action(actions: &[Action]) -> bool {
    matches!(actions, [Action::SendKeys { keys }]
    if crate::actions::hotkey_parse::parse(keys)
        .is_ok_and(|chord| {
            (chord.key == 166 && chord.modifiers == 0)
                || (chord.key == 37 && chord.modifiers == 1)
        }))
}

fn prepare_back(gesture: &mut config::GestureConfig) -> Result<()> {
    use crate::gesture::edit;
    if let Some(index) = edit::binding_index(&gesture.global_rules, "LEFT") {
        let rule = &gesture.global_rules[index];
        ensure!(
            rule.valid && is_back_action(&rule.actions),
            "左划已自定义或停用，请在鼠标手势中选择后退动作"
        );
    } else {
        let back = config::common_gesture_rules()
            .into_iter()
            .find(|rule| rule.sign == "LEFT")
            .context("缺少默认后退动作")?;
        gesture.global_rules.push(back);
    }
    if !gesture
        .templates
        .iter()
        .any(|template| template.sign.eq_ignore_ascii_case("LEFT"))
    {
        let template = config::GestureConfig::default()
            .templates
            .into_iter()
            .find(|template| template.sign == "LEFT")
            .context("缺少默认左划模板")?;
        gesture.templates.push(template);
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SetupEffect {
    field: String,
    before: String,
    after: String,
}

pub struct Setup {
    original: Config,
    selection: Option<Pack>,
    presets: bool,
    edit_triggers: bool,
    pub calibrated: bool,
    report: Option<String>,
    effects: Vec<SetupEffect>,
}

pub(in crate::settings) fn immediate_trials(cfg: &Config) -> Vec<(practice::Kind, &'static str)> {
    [
        (
            ModuleId::PointerLocator,
            practice::Kind::Pointer,
            "立即试用指针定位",
        ),
        (
            ModuleId::RadialMenu,
            practice::Kind::Radial,
            "立即试用灵控圆盘",
        ),
        (
            ModuleId::MouseGesture,
            practice::Kind::Gesture(0),
            "立即试画手势",
        ),
    ]
    .into_iter()
    .filter_map(|(id, kind, label)| {
        (cfg.installed(id)
            && cfg.modules[&id]
            && (id != ModuleId::MouseGesture || !cfg.gesture.templates.is_empty()))
        .then_some((kind, label))
    })
    .collect()
}

impl Setup {
    pub fn new(cfg: &Config) -> Self {
        Self {
            original: cfg.clone(),
            selection: None,
            presets: false,
            edit_triggers: false,
            calibrated: false,
            report: None,
            effects: vec![],
        }
    }

    fn undo_calibration(&mut self, draft: &mut Config) {
        draft.pointer.fast_move_ratio = self.original.pointer.fast_move_ratio;
        draft.pointer.fast_move_enabled = self.original.pointer.fast_move_enabled;
        self.calibrated = false;
    }

    fn select(
        &mut self,
        current: &Config,
        pack: Pack,
        suite: Option<LegacySuite>,
    ) -> Result<Config> {
        use ModuleId::*;
        let mut next = self.original.clone();
        next.theme = current.theme.clone();
        next.pointer = current.pointer.clone();
        let mut report = None;
        if let Some(kind) = pack.practice() {
            next.require_installed(kind.module())?;
            next.set_enabled(kind.module(), true)?;
            if pack == Pack::Back {
                if self.selection == Some(Pack::Back) {
                    next.gesture.triggers.clone_from(&current.gesture.triggers);
                }
                prepare_back(&mut next.gesture)?;
            }
            if pack == Pack::Volume {
                let edge = &mut next.wheel_edge.left;
                let defaults = config::WheelEdgeConfig::default().left;
                if *edge == config::EdgeBinding::default() {
                    *edge = defaults;
                } else {
                    ensure!(
                        edge.up_actions == defaults.up_actions
                            && edge.down_actions == defaults.down_actions
                            && edge.press_actions == defaults.press_actions,
                        "左边缘已有自定义操作，未覆盖。请在边缘滚轮中选择音量调节"
                    );
                    edge.valid = true;
                }
            }
        } else if pack == Pack::Import {
            let suite = suite.ok_or_else(|| anyhow::anyhow!("未找到旧版配置"))?;
            report = Some(import_settings(&mut next, suite)?);
        } else {
            for id in ModuleId::builtins() {
                if !next.installed(id) {
                    continue;
                }
                let enabled = match id {
                    PointerLocator | RadialMenu => true,
                    MouseGesture | WheelEdge => pack == Pack::Work,
                    HotCorner | ClipboardTools => pack != Pack::Everyday,
                    _ => false,
                };
                next.set_enabled(id, enabled)?;
            }
            // 预置包与默认预载对齐：仅在用户清空全局规则时补回通用简易手势。
            if next.gesture.global_rules.is_empty() {
                for rule in config::common_gesture_rules() {
                    let has_template = next.gesture.templates.iter().any(|t| t.sign == rule.sign);
                    if has_template
                        || crate::gesture::edit::WHEEL_SIGNS.contains(&rule.sign.as_str())
                    {
                        next.gesture.global_rules.push(rule);
                    }
                }
            }
            // Only replace the factory wheel. Presets must not overwrite personalized slots.
            if next.installed(RadialMenu)
                && next.radial.pages == Config::default().radial.pages
                && pack != Pack::Everyday
            {
                let with_clipboard = next.installed(ClipboardTools);
                let items = &mut next.radial.pages[0].items;
                if pack == Pack::Work {
                    items[1] = config::launch("终端", "wt.exe");
                } else {
                    items[1] = config::item(
                        "撤销",
                        Action::SendKeys {
                            keys: "Ctrl+Z".into(),
                        },
                    );
                    items[3] = config::item(
                        "重做",
                        Action::SendKeys {
                            keys: "Ctrl+Shift+Z".into(),
                        },
                    );
                }
                if with_clipboard {
                    items[5] = RadialItem::DynamicSubMenu {
                        label: "剪贴板".into(),
                        kind: DynamicMenuKind::ClipboardHistory,
                    };
                }
            }
        }
        config::validate(&next)?;
        self.effects = config::diff::compute_diff(&self.original, &next)
            .into_iter()
            .map(|effect| SetupEffect {
                field: effect.field,
                before: effect.before,
                after: effect.after,
            })
            .collect();
        self.selection = Some(pack);
        self.edit_triggers = pack == Pack::Back && !back_ready(&next.gesture);
        self.report = report;
        Ok(next)
    }
}

pub fn import_settings(cfg: &mut Config, suite: LegacySuite) -> Result<String> {
    let report = suite.report;
    let mut next = cfg.clone();
    next.gesture = suite.gesture;
    next.gesture_packs.clear();
    let has_valid_rule = next
        .gesture
        .global_rules
        .iter()
        .chain(next.gesture.app_groups.iter().flat_map(|g| &g.rules))
        .any(|rule| rule.valid);
    if has_valid_rule && next.installed(ModuleId::MouseGesture) {
        next.set_enabled(ModuleId::MouseGesture, true)?;
    }
    next.hotkeys = suite.hotkeys;
    next.wheel_edge = suite.wheel_edge;
    next.hot_corner = suite.hot_corner;
    next.window_enhance = suite.window_enhance;
    next.fullscreen_pause.enabled = suite.fullscreen_pause_enabled;
    config::validate(&next)?;
    *cfg = next;
    let mut summary = format!(
        "{} 个模板 · {} 条全局规则 · {} 个应用组 · {} 条启用的应用规则 · {} 条热键",
        report.templates, report.global_rules, report.app_groups, report.app_rules, report.hotkeys
    );
    if !report.unsupported.is_empty() || report.unsupported_enhancements > 0 {
        summary.push_str(&format!(
            "\n已保留待适配动作 · 手势 {} 个，增强 {} 个",
            report.unsupported.len(),
            report.unsupported_enhancements
        ));
    }
    if !report.rejected_templates.is_empty() || report.rejected_hotkeys > 0 {
        summary.push_str(&format!(
            "\n未导入 · 模板 {} 个，热键 {} 条",
            report.rejected_templates.len(),
            report.rejected_hotkeys
        ));
    }
    Ok(summary)
}

impl Settings {
    pub fn open_setup(&mut self) -> Result<()> {
        ensure!(!self.reviewing, "请先完成变更检查");
        ensure!(self.save_error.is_none(), "请先完成当前设置的保存");
        self.validation()?;
        self.setup_completion_pending = false;
        self.show_setup_completion = false;
        self.setup = Some(Setup::new(&self.draft));
        self.pos = Position::default();
        self.clear_controls();
        self.query = None;
        self.removing = None;
        Ok(())
    }

    fn select_pack(&mut self, pack: Pack) -> Result<()> {
        let suite = if pack == Pack::Import {
            let path = self
                .legacy
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("未找到可迁移的配置"))?;
            Some(config::legacy_import::import_suite(path)?)
        } else {
            None
        };
        let next = self
            .setup
            .as_mut()
            .expect("起始页")
            .select(&self.draft, pack, suite)?;
        self.reset_editor(next);
        if let Some(kind) = pack.practice() {
            self.start_practice(kind)?;
        }
        Ok(())
    }

    pub fn leave_setup(&mut self, accept: bool) -> Result<()> {
        if self.busy {
            return Ok(());
        }
        let Some(setup) = self.setup.as_ref() else {
            return Ok(());
        };
        ensure!(
            !accept || setup.selection != Some(Pack::Back) || back_ready(&self.draft.gesture),
            "请先修复右键手势触发键"
        );
        self.setup_completion_pending = accept && setup.original.setup_pending;
        self.show_setup_completion = false;
        if setup.original.setup_pending {
            let mut cfg = if accept {
                self.draft.clone()
            } else {
                setup.original.clone()
            };
            cfg.setup_pending = false;
            config::validate(&cfg)?;
            if accept && self.needs_review() {
                self.setup = None;
                self.replace(cfg);
                self.open_review();
                return Ok(());
            }
            self.submit(Job::Save(Box::new(cfg)));
        } else {
            let original = setup.original.clone();
            if !accept {
                self.reset_editor(original.clone());
            }
            self.setup = None;
            self.go(0);
            if accept && self.draft != original {
                self.reset_baseline(original);
                self.changed();
            } else if self.dirty() {
                self.save_draft()?;
            }
        }
        Ok(())
    }

    pub fn setup_page(&mut self, setup: &Setup, cx: &mut Context<Self>) -> Div {
        let pal = BrandPalette::for_theme(&self.draft.theme, cx.theme().is_dark());
        let mut left = col().flex_1().gap_2().px_6().py_5().justify_center().child(
            row()
                .flex_wrap()
                .justify_between()
                .mb_2()
                .child(
                    heading(if setup.presets {
                        "选择起始配置"
                    } else {
                        "先试哪一项？"
                    })
                    .text_size(px(25.)),
                )
                .child(button(
                    cx,
                    "setup-mode",
                    if setup.presets {
                        "按目标试用"
                    } else {
                        "更多预设"
                    },
                    |settings| {
                        if let Some(wizard) = &mut settings.setup {
                            wizard.presets = !wizard.presets;
                        }
                        Ok(())
                    },
                )),
        );
        let choices = if setup.presets {
            [
                (Pack::Everyday, "日常使用", "指针定位、灵控圆盘", 2),
                (Pack::Work, "开发办公", "增加手势、屏幕边角和剪贴板", 5),
                (
                    Pack::Design,
                    "设计创作",
                    "保留画布右键，启用触发角和剪贴板",
                    4,
                ),
            ]
        } else {
            [
                (Pack::Back, "上网后退", "按住右键向左划", 4),
                (Pack::Pointer, "找到指针", "全屏快甩，自动校准", 2),
                (Pack::Volume, "调节音量", "在屏幕左边缘滚动滚轮", 5),
            ]
        };
        for (pack, title, desc, icon) in choices {
            if pack
                .practice()
                .is_some_and(|kind| !self.draft.installed(kind.module()))
            {
                continue;
            }
            let active = setup.selection == Some(pack);
            let outline = if active {
                cx.theme().primary
            } else {
                cx.theme().muted_foreground
            };
            let hover = cx.theme().accent;
            let content = if setup.presets {
                col()
                    .flex_1()
                    .gap_1()
                    .child(heading(title))
                    .child(note(desc, cx))
            } else {
                let cue = match pack {
                    Pack::Back => row().child(kbd("鼠标右键", cx)).child(
                        Icon::empty()
                            .data(icon!("M21 12H3m7-7-7 7 7 7"))
                            .size(px(20.)),
                    ),
                    Pack::Volume => row()
                        .child(
                            views::drag_tools::dock_marker(crate::drag_tools::Edge::Left, cx)
                                .id("setup-volume-edge")
                                .role(Role::Image)
                                .aria_label("左边缘"),
                        )
                        .child(kbd("滚轮", cx)),
                    _ => row().child(note("快甩校准", cx)),
                };
                row()
                    .flex_1()
                    .justify_between()
                    .child(heading(title))
                    .child(cue)
            };
            left = left.child(
                row()
                    .gap_4()
                    .px_4()
                    .py_3()
                    .min_h(px(68.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if active {
                        outline.opacity(0.65)
                    } else {
                        Hsla::transparent_black()
                    })
                    .when(active, |d| d.bg(cx.theme().sidebar_accent))
                    .id(title)
                    .aria_label(format!("{title}，{desc}"))
                    .cursor_pointer()
                    .when(!active, |d| d.hover(move |d| d.bg(hover)))
                    .child(
                        Icon::empty()
                            .data(if pack == Pack::Volume {
                                icon!(
                                    "M3 9h4l5-4v14l-5-4H3zM16 9a5 5 0 0 1 0 6M19 6a9 9 0 0 1 0 12"
                                )
                            } else {
                                nav_svg(icon)
                            })
                            .size(px(21.))
                            .text_color(outline),
                    )
                    .child(content)
                    .child(
                        div()
                            .size(px(17.))
                            .rounded_full()
                            .border_1()
                            .border_color(outline)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(active, |d| {
                                d.child(div().size(px(9.)).rounded_full().bg(outline))
                            }),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.busy {
                            return;
                        }
                        s.error.clear();
                        if let Err(error) = s.select_pack(pack) {
                            s.error = format!("{error:#}");
                        }
                        cx.notify();
                    })),
            );
        }
        if self.legacy.is_some() {
            left = left.child(
                row()
                    .mt_2()
                    .pt_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(button(
                        cx,
                        "setup-import",
                        if setup.selection == Some(Pack::Import) {
                            "已选择 MouseInc 2.13.4"
                        } else {
                            "从 MouseInc 2.13.4 迁移"
                        },
                        |s| s.select_pack(Pack::Import),
                    )),
            );
        }
        if let Some(report) = &setup.report {
            left = left.child(note(report.clone(), cx));
        }
        if setup.selection.is_some() && setup.effects.is_empty() {
            left = left.child(
                card(cx)
                    .child(heading("预设影响"))
                    .child(note("与当前配置一致", cx)),
            );
        } else if !setup.effects.is_empty() {
            let mut effects = col().gap_2().child(heading(format!(
                "预设影响 · {} 项变化",
                setup.effects.len()
            )));
            for effect in &setup.effects {
                effects = effects.child(
                    row()
                        .justify_between()
                        .gap_3()
                        .py_1()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(heading(effect.field.clone()).min_w_0())
                        .child(note(format!("{} → {}", effect.before, effect.after), cx)),
                );
            }
            left = left.child(card(cx).child(effects));
        }
        if self.legacy_running && self.draft.needs_listener(ModuleId::MouseGesture) {
            left = left.child(
                note("原版正在运行，请先暂停原版手势以避免冲突。", cx).text_color(rgb(0xd99834)),
            );
        }
        let goal = setup.selection.and_then(Pack::practice);
        let calibrate = self.draft.installed(ModuleId::PointerLocator)
            && (setup.presets || goal == Some(practice::Kind::Pointer));
        if calibrate {
            let mut calibration = col()
                .mt_2()
                .pt_3()
                .gap_1()
                .border_t_1()
                .border_color(cx.theme().border);
            if setup.calibrated {
                calibration = calibration
                    .child(heading(format!(
                        "快甩阈值已校准 · {:.0}% → {:.0}% 屏宽",
                        setup.original.pointer.fast_move_ratio * 100.,
                        self.draft.pointer.fast_move_ratio * 100.
                    )))
                    .child(
                        row()
                            .child(button(cx, "setup-retry", "重新校准", |s| {
                                s.start_practice(practice::Kind::Pointer)
                            }))
                            .child(link_btn(cx, "setup-undo", "撤销校准", |s| {
                                if let Some(setup) = &mut s.setup {
                                    setup.undo_calibration(&mut s.draft);
                                }
                                Ok(())
                            })),
                    );
            } else {
                calibration = calibration.child(heading("快甩定位"));
            }
            left = left.child(calibration);
        }
        let mut right = col()
            .flex_1()
            .items_center()
            .justify_center()
            .py_6()
            .bg(cx.theme().sidebar)
            .border_l_1()
            .border_color(cx.theme().border);
        if let Some(kind) = goal {
            let id = kind.module();
            let (icon, hint) = match kind {
                practice::Kind::Pointer => (2, "快甩鼠标，找到指针"),
                practice::Kind::WheelEdge => (5, "贴着屏幕左侧滚动，试调音量"),
                _ => (4, "按住鼠标右键向左划，再松开"),
            };
            right = right
                .px_4()
                .gap_3()
                .child(
                    Icon::empty()
                        .data(nav_svg(icon))
                        .size(px(52.))
                        .text_color(cx.theme().primary),
                )
                .child(heading(id.label()).text_size(px(22.)))
                .child(note(hint, cx))
                .child(button(
                    cx,
                    "setup-practice",
                    "再试一次",
                    move |settings| {
                        ensure!(
                            kind != practice::Kind::Gesture(0)
                                || back_ready(&settings.draft.gesture),
                            "请启用无修饰键的鼠标右键，并选择按应用切换"
                        );
                        settings.start_practice(kind)
                    },
                ));
            if kind == practice::Kind::Gesture(0) {
                right = right.child(button(cx, "setup-triggers", "调整触发键", |settings| {
                    if let Some(wizard) = &mut settings.setup {
                        wizard.edit_triggers = !wizard.edit_triggers;
                    }
                    Ok(())
                }));
                if setup.edit_triggers {
                    right = right.child(self.trigger_editor(0, cx));
                }
            }
        } else if self.draft.installed(ModuleId::RadialMenu) {
            let page = self.draft.radial.pages[0].clone();
            let count = self.draft.radial.pages.len();
            let wheel = self.wheel(&page, false, count, 0, cx);
            right = right.child(wheel).child(
                row()
                    .child(keycaps(&self.draft.radial.hotkey, cx))
                    .child(practice_button(cx, practice::Kind::Radial)),
            );
        } else {
            right = right
                .child(logo_badge(pal, 56.))
                .child(note("灵控圆盘未添加", cx));
        }
        let mut themes = segment_group(cx);
        for preset in ThemePreset::ALL {
            let label = preset.label();
            themes = themes.child(segment(
                cx,
                label,
                label,
                preset == self.draft.theme.preset,
                move |s| {
                    s.draft.theme.preset = preset;
                    Ok(())
                },
            ));
        }
        let mut foot = row()
            .px_5()
            .py_4()
            .flex_shrink_0()
            .flex_wrap()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(themes)
            .child(button(
                cx,
                "setup-light",
                self.draft.theme.appearance.label(),
                |s| {
                    s.draft.theme.appearance = match s.draft.theme.appearance {
                        ThemeAppearance::System => ThemeAppearance::Dark,
                        ThemeAppearance::Dark => ThemeAppearance::Light,
                        ThemeAppearance::Light => ThemeAppearance::System,
                    };
                    Ok(())
                },
            ))
            .child(div().flex_1());
        let first = setup.original.setup_pending;
        foot = foot.child(link_btn(
            cx,
            "setup-back",
            if first { "保留原配置" } else { "取消" },
            |s| s.leave_setup(false),
        ));
        if calibrate && !setup.calibrated {
            if setup.selection.is_some() {
                foot = foot.child(link_btn(
                    cx,
                    "setup-skip",
                    if first {
                        "跳过校准并完成"
                    } else {
                        "应用更改"
                    },
                    |s| s.leave_setup(true),
                ));
            }
            foot = foot.child(
                button(cx, "setup-calibrate", "自动校准快甩", |s| {
                    s.start_practice(practice::Kind::Pointer)
                })
                .primary(),
            );
        } else if setup.selection.is_some() {
            foot = foot.child(
                button(
                    cx,
                    "setup-apply",
                    if first {
                        "完成设置"
                    } else {
                        "应用更改"
                    },
                    |s| s.leave_setup(true),
                )
                .primary(),
            );
        }
        col()
            .gap_0()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .id("setup-scroll")
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .min_h_full()
                            .max_w(px(1120.))
                            .mx_auto()
                            .child(left)
                            .child(right),
                    ),
            )
            .when_some(
                self.status
                    .compatibility_error
                    .as_ref()
                    .or_else(|| (!self.error.is_empty()).then_some(&self.error)),
                |d, message| {
                    d.child(
                        note(message.clone(), cx)
                            .px_5()
                            .text_color(cx.theme().danger),
                    )
                },
            )
            .child(foot)
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, ModuleId, Pack, Result, Setup, config, immediate_trials, import_settings};
    use crate::settings::practice;

    #[test]
    fn goal_selection_enables_only_requested_module_and_protects_custom_keys() -> Result<()> {
        let mut cfg = Config::default();
        cfg.set_enabled(ModuleId::PointerLocator, false)?;
        cfg.set_enabled(ModuleId::Hotkeys, true)?;
        for pack in [Pack::Back, Pack::Volume, Pack::Pointer] {
            let mut setup = Setup::new(&cfg);
            let next = setup.select(&cfg, pack, None)?;
            let mut expected = cfg.clone();
            expected.set_enabled(pack.practice().unwrap().module(), true)?;
            assert!(next == expected);
            assert!(setup.original == cfg);
        }
        cfg.gesture.global_rules[0].valid = false;
        cfg.wheel_edge.left.up_actions.clear();
        cfg.set_installed(ModuleId::PointerLocator, false)?;
        let mut setup = Setup::new(&cfg);
        for pack in [Pack::Back, Pack::Volume, Pack::Pointer] {
            assert!(setup.select(&cfg, pack, None).is_err());
            assert!(setup.selection.is_none());
            assert!(setup.original == cfg);
        }
        Ok(())
    }

    #[test]
    fn goal_restores_only_missing_back_rule_and_can_repair_trigger() -> Result<()> {
        let mut cfg = Config::default();
        cfg.gesture.global_rules.clear();
        cfg.gesture.templates.clear();
        cfg.gesture.triggers[0].enabled = false;
        let mut setup = Setup::new(&cfg);
        let mut next = setup.select(&cfg, Pack::Back, None)?;
        assert!(setup.edit_triggers);
        assert_eq!(next.gesture.global_rules.len(), 1);
        assert_eq!(next.gesture.templates.len(), 1);
        next.gesture.triggers[0].enabled = true;
        let ready = setup.select(&next, Pack::Back, None)?;
        assert!(super::back_ready(&ready.gesture));
        assert!(!setup.edit_triggers);
        Ok(())
    }

    #[test]
    fn preset_effects_match_the_actual_config_difference() -> Result<()> {
        let cfg = Config::default();
        let mut setup = Setup::new(&cfg);
        assert!(setup.selection.is_none());
        let everyday = setup.select(&cfg, Pack::Everyday, None)?;
        assert!(setup.effects.is_empty());

        let work = setup.select(&everyday, Pack::Work, None)?;
        let expected = config::diff::compute_diff(&cfg, &work)
            .into_iter()
            .map(|effect| (effect.field, effect.before, effect.after))
            .collect::<Vec<_>>();
        let actual = setup
            .effects
            .iter()
            .map(|effect| {
                (
                    effect.field.clone(),
                    effect.before.clone(),
                    effect.after.clone(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
        assert!(
            actual
                .iter()
                .any(|(field, _, _)| field.contains("鼠标手势"))
        );
        assert!(
            actual
                .iter()
                .any(|(field, _, _)| field.contains("灵控主盘"))
        );
        Ok(())
    }

    #[test]
    fn preset_effects_do_not_readd_modules_or_replace_custom_radial_pages() -> Result<()> {
        let mut cfg = Config::default();
        cfg.set_installed(ModuleId::ClipboardTools, false)?;
        cfg.radial.pages[0].items[1] = config::launch("自定义", "calc.exe");
        let mut setup = Setup::new(&cfg);
        let work = setup.select(&cfg, Pack::Work, None)?;
        assert!(!work.installed(ModuleId::ClipboardTools));
        assert!(work.radial == cfg.radial);
        assert!(setup.effects.iter().all(
            |effect| !effect.field.contains("剪贴板历史") && !effect.field.contains("灵控主盘")
        ));
        Ok(())
    }

    #[test]
    fn setup_trial_actions_only_include_globally_enabled_practice_modules() -> Result<()> {
        let mut cfg = Config::default();
        assert_eq!(
            immediate_trials(&cfg)
                .into_iter()
                .map(|(kind, _)| kind)
                .collect::<Vec<_>>(),
            [practice::Kind::Pointer, practice::Kind::Radial]
        );
        cfg.set_enabled(ModuleId::RadialMenu, false)?;
        cfg.set_enabled(ModuleId::MouseGesture, true)?;
        assert_eq!(
            immediate_trials(&cfg)
                .into_iter()
                .map(|(kind, _)| kind)
                .collect::<Vec<_>>(),
            [practice::Kind::Pointer, practice::Kind::Gesture(0)]
        );
        cfg.set_installed(ModuleId::PointerLocator, false)?;
        assert_eq!(
            immediate_trials(&cfg)
                .into_iter()
                .map(|(kind, _)| kind)
                .collect::<Vec<_>>(),
            [practice::Kind::Gesture(0)]
        );
        Ok(())
    }

    #[test]
    fn undo_calibration_restores_the_previous_switch_and_keeps_the_pack() -> Result<()> {
        let mut cfg = Config::default();
        cfg.pointer.fast_move_enabled = false;
        let mut setup = Setup::new(&cfg);
        let mut draft = setup.select(&cfg, Pack::Work, None)?;
        draft.pointer.fast_move_enabled = true;
        draft.pointer.fast_move_ratio = 0.35;
        setup.calibrated = true;
        setup.undo_calibration(&mut draft);
        assert!(!setup.calibrated);
        assert!(!draft.pointer.fast_move_enabled);
        assert_eq!(draft.pointer.fast_move_ratio, cfg.pointer.fast_move_ratio);
        assert!(draft.modules[&ModuleId::MouseGesture]);
        Ok(())
    }

    #[test]
    fn switching_packs_keeps_calibration_and_custom_slots_without_reviving_modules() -> Result<()> {
        let mut cfg = Config::default();
        cfg.gesture.global_rules.clear();
        cfg.set_installed(ModuleId::ClipboardTools, false)?;
        cfg.radial.pages[0].items[1] = config::launch("自定义", "calc.exe");
        let mut wizard = Setup::new(&cfg);
        let mut work = wizard.select(&cfg, Pack::Work, None)?;
        assert_eq!(work.gesture.global_rules.len(), 9);
        assert_eq!(work.gesture.global_rules, config::common_gesture_rules());
        assert!(!work.needs_listener(ModuleId::ClipboardTools));
        assert!(work.radial == cfg.radial);
        work.pointer.fast_move_ratio = 0.32;
        let design = wizard.select(&work, Pack::Design, None)?;
        assert!(!design.modules[&ModuleId::MouseGesture]);
        assert_eq!(design.gesture.global_rules, config::common_gesture_rules());
        assert_eq!(design.pointer.fast_move_ratio, 0.32);
        assert!(wizard.select(&design, Pack::Import, None).is_err());
        assert!(wizard.selection == Some(Pack::Design));
        Ok(())
    }

    #[test]
    fn presets_never_overwrite_existing_global_rules() -> Result<()> {
        let mut cfg = Config::default();
        cfg.gesture.global_rules.truncate(1);
        let expected = cfg.gesture.global_rules.clone();
        let mut wizard = Setup::new(&cfg);
        for pack in [Pack::Everyday, Pack::Work, Pack::Design] {
            let next = wizard.select(&cfg, pack, None)?;
            assert_eq!(next.gesture.global_rules, expected);
        }
        Ok(())
    }

    #[test]
    fn legacy_import_enables_mouse_gesture_only_with_valid_rules() -> Result<()> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mx-setup-import-{}-{stamp}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{
            "Gestures":[{"Sign":"UP","Data":[0,0,0,100]}],
            "MatchGlobal":[{"Sign":"UP","Name":"旧版最大化","Valid":true,"Actions":[["Window","Maximize"]]}]
        }"#
            .as_bytes(),
        )?;
        let suite = config::legacy_import::import_suite(&path);
        std::fs::remove_file(&path)?;
        let suite = suite?;
        assert_eq!(suite.gesture.global_rules.len(), 1);
        assert!(suite.gesture.global_rules[0].valid);
        let mut cfg = Config::default();
        assert!(!cfg.modules[&ModuleId::MouseGesture]);
        import_settings(&mut cfg, suite)?;
        assert!(cfg.modules[&ModuleId::MouseGesture]);
        assert_eq!(cfg.gesture.global_rules.len(), 1);
        Ok(())
    }
}
