use super::*;
use crate::config::{Action, GestureConfig};
use crate::gesture::{edit, recognizer, resolver};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

const CANVAS_W: f32 = 304.0;
const CANVAS_H: f32 = 196.0;

// 常驻手势用逻辑距离判断起笔，之后每隔 3 个物理像素采样一次。
pub(super) fn accepts_sample(count: usize, distance_px: f32, start_dp: u32, scale: f32) -> bool {
    let threshold = if count == 1 {
        (start_dp as f32 * scale.max(1.)).max(3.)
    } else {
        3.
    };
    count < 2048 && distance_px >= threshold
}

#[derive(Default)]
pub(super) struct Trial {
    candidates: Vec<recognizer::MatchCandidate>,
    selected: usize,
    threshold: f32,
    too_short: bool,
}

impl Trial {
    pub(super) fn summary(
        &self,
        cfg: &Config,
        app: &str,
        resolved: Option<&resolver::ResolvedRule>,
    ) -> String {
        let blocked = if app.is_empty() {
            (!cfg.modules[&ModuleId::MouseGesture]).then_some("全局开关已关闭")
        } else {
            resolver::blocked_reason(cfg, app)
        };
        if self.too_short {
            return blocked.map(str::to_owned).unwrap_or_else(|| {
                format!("移动距离不足 · 起笔 {} dp", cfg.gesture.start_distance)
            });
        }
        let Some(hit) = self.matched() else {
            return blocked.unwrap_or("未匹配模板").into();
        };
        let sign = recognized_sign(&hit.sign);
        if let Some(reason) = blocked {
            return format!("{sign} · {reason}");
        }
        let Some(rule) = resolved else {
            return format!("{sign} · 当前应用没有对应动作");
        };
        format!(
            "{sign} · {} · {} · {}",
            rule.rule.name,
            rule.source,
            binding_actions(&rule.rule.actions)
        )
    }

    pub(super) fn evaluate(cfg: &GestureConfig, points: &[[f32; 2]]) -> Self {
        let Some(origin) = points.first() else {
            return Self::default();
        };
        // GPUI 使用逻辑像素，起始距离按常驻手势的规则取相对起点的位移。
        let Some(start) = points
            .iter()
            .position(|p| (p[0] - origin[0]).hypot(p[1] - origin[1]) >= cfg.start_distance as f32)
        else {
            return Self {
                too_short: true,
                ..Default::default()
            };
        };
        // 按下到首次越过阈值之间的微小抖动不会进入常驻识别器。
        let mut filtered;
        let stroke = if start == 1 {
            points
        } else {
            // 用户可能在试画后调高起始距离，需要重新判定起笔位置。
            filtered = Vec::with_capacity(points.len() - start + 1);
            filtered.push(*origin);
            filtered.extend_from_slice(&points[start..]);
            &filtered
        };
        Self {
            candidates: recognizer::recognize(stroke, &cfg.templates),
            selected: 0,
            threshold: recognizer::threshold(cfg.sensitive),
            too_short: false,
        }
    }

    pub(super) fn matched(&self) -> Option<&recognizer::MatchCandidate> {
        self.candidates
            .get(self.selected)
            .filter(|c| c.score >= self.threshold)
    }

    pub(super) fn select_binding<'a>(
        &mut self,
        rules: &'a BTreeMap<String, resolver::ResolvedRule>,
    ) -> Option<&'a resolver::ResolvedRule> {
        self.selected = self
            .candidates
            .iter()
            .take_while(|candidate| candidate.score >= self.threshold)
            .position(|candidate| resolver::has_bound_rule(rules, &candidate.sign))
            .unwrap_or(0);
        self.matched()
            .and_then(|candidate| resolver::get_rule(rules, &candidate.sign))
    }
}

fn recognized_sign(sign: &str) -> String {
    let direction = crate::presentation::Source::direction_label(sign);
    format!("手势 {}", direction.as_deref().unwrap_or(sign))
}

fn binding_actions(actions: &[Action]) -> String {
    match actions {
        [] => "尚未添加动作".into(),
        [only] => Settings::action_summary(only),
        [first, ..] => format!(
            "{} 等 {} 个动作",
            Settings::action_summary(first),
            actions.len()
        ),
    }
}

fn validate_trial_hit(cfg: &Config, app: &str, expected: &resolver::ResolvedRule) -> Result<()> {
    let rules = resolver::resolve(cfg, Some(app));
    let current = resolver::get_rule(&rules, &expected.rule.sign);
    ensure!(current == Some(expected), "规则已变更，请重新确认试画结果");
    Ok(())
}

fn add_trial_stroke(
    gesture: &mut GestureConfig,
    app: &str,
    points: &[[f32; 2]],
) -> Result<(usize, usize)> {
    let mut next = gesture.clone();
    let key = search::process_key(app).ok_or_else(|| anyhow::anyhow!("请先选择有效的应用进程"))?;
    let scope = schemes::dedicated_group(&mut next, &key) + 1;
    let signs = edit::signs(&next);
    let mut suffix = 1;
    let sign = loop {
        let sign = format!("自定义 {suffix}");
        if !signs
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&sign))
            && edit::reference_count(&next, &sign) == 0
        {
            break sign;
        }
        suffix += 1;
    };
    edit::save_template(&mut next, None, &sign, points)?;
    let index = edit::new_rule(&mut next, scope, Some(&sign))?;
    *gesture = next;
    Ok((scope, index))
}

pub(super) fn preview_surface(cx: &App) -> Div {
    let grid = cx.theme().border;
    div().relative().bg(cx.theme().sidebar.opacity(0.7)).child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let mut dots = PathBuilder::stroke(px(1.5));
                for top in (8..f32::from(bounds.size.height) as usize).step_by(16) {
                    for left in (8..f32::from(bounds.size.width) as usize).step_by(16) {
                        let start = bounds.origin + point(px(left as f32), px(top as f32));
                        dots.move_to(start);
                        dots.line_to(start + point(px(0.), px(1.5)));
                    }
                }
                if let Ok(path) = dots.build() {
                    window.paint_path(path, grid);
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full(),
    )
}

fn trace_geometry(points: &[[f32; 2]], compact: bool) -> Vec<[f32; 2]> {
    let Some(&first) = points.first() else {
        return Vec::new();
    };
    let (mut low, mut high) = (first, first);
    for sample in points {
        for axis in 0..2 {
            low[axis] = low[axis].min(sample[axis]);
            high[axis] = high[axis].max(sample[axis]);
        }
    }
    let diameter = if compact { 22. } else { 84. };
    let scale = diameter / (high[0] - low[0]).max(high[1] - low[1]).max(1.);
    points
        .iter()
        .map(|sample| {
            [
                (sample[0] - (low[0] + high[0]) / 2.) * scale,
                (sample[1] - (low[1] + high[1]) / 2.) * scale,
            ]
        })
        .collect()
}

fn partial_trace(points: &[[f32; 2]], progress: f32) -> Vec<[f32; 2]> {
    if points.len() < 2 || progress <= 0. {
        return Vec::new();
    }
    if progress >= 1. {
        return points.to_vec();
    }
    let length = |a: &[f32; 2], b: &[f32; 2]| (b[0] - a[0]).hypot(b[1] - a[1]);
    let total: f32 = points
        .windows(2)
        .map(|pair| length(&pair[0], &pair[1]))
        .sum();
    if total <= f32::EPSILON {
        return points.to_vec();
    }
    let mut remaining = total * progress;
    let mut partial = vec![points[0]];
    for pair in points.windows(2) {
        let segment = length(&pair[0], &pair[1]);
        if remaining >= segment {
            partial.push(pair[1]);
            remaining -= segment;
        } else {
            if segment > 0. {
                let ratio = remaining / segment;
                partial.push([
                    pair[0][0] + (pair[1][0] - pair[0][0]) * ratio,
                    pair[0][1] + (pair[1][1] - pair[0][1]) * ratio,
                ]);
            }
            break;
        }
    }
    partial
}

pub(super) fn trace_preview(points: &[[f32; 2]], compact: bool, cx: &App) -> Div {
    let surface = div().size_full();
    let centered = trace_geometry(points, compact);
    if centered.len() < 2 {
        return surface;
    }
    let color = cx.theme().primary;
    surface.child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                paint_stroke(window, bounds.center(), &centered, compact, color);
            },
        )
        .size_full(),
    )
}

/// 纯矢量渐进轨迹：循环描出归一化路径，不生成多帧位图或显存纹理，任意 DPI 清晰。
pub(super) fn trace_preview_animated(points: &[[f32; 2]], compact: bool, cx: &App) -> Div {
    if cx.reduce_motion() || !crate::theme::system_animations_enabled() {
        return trace_preview(points, compact, cx);
    }
    let centered = trace_geometry(points, compact);
    if centered.len() < 2 {
        return trace_preview(points, compact, cx);
    }
    let color = cx.theme().primary;
    let progress = Rc::new(Cell::new(0.0f32));
    let update = progress.clone();
    let path = Rc::new(centered);
    let id = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        compact.hash(&mut hasher);
        for sample in path.iter() {
            sample[0].to_bits().hash(&mut hasher);
            sample[1].to_bits().hash(&mut hasher);
        }
        ("gesture-trace", hasher.finish())
    };
    div().size_full().child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let partial = partial_trace(&path, progress.get());
                if partial.len() >= 2 {
                    paint_stroke(window, bounds.center(), &partial, compact, color);
                }
            },
        )
        .size_full()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(1100))
                .repeat()
                .with_max_fps(60.)
                .with_easing(|t| 1. - (1. - t).powi(2)),
            move |el, value| {
                update.set(value);
                el
            },
        ),
    )
}

fn paint_stroke(
    window: &mut Window,
    origin: Point<Pixels>,
    points: &[[f32; 2]],
    compact: bool,
    color: Hsla,
) {
    let width = if compact { 2. } else { 3.2 };
    if let Some(path) = stroke_path(origin, points, width) {
        window.paint_path(path, color);
    }
    if !compact
        && let Some(first) = points.first()
        && let Some(dot) = dot_path(origin + point(px(first[0]), px(first[1])), 4.)
    {
        window.paint_path(dot, color);
    }
    if let Some(arrow) = arrow_path(origin, points, compact) {
        window.paint_path(arrow, color);
    }
}

fn stroke_path(origin: Point<Pixels>, pts: &[[f32; 2]], width: f32) -> Option<Path> {
    if pts.len() < 2 {
        return None;
    }
    let mut b = PathBuilder::stroke(px(width));
    b.move_to(origin + point(px(pts[0][0]), px(pts[0][1])));
    for p in &pts[1..] {
        b.line_to(origin + point(px(p[0]), px(p[1])));
    }
    b.build().ok()
}

fn dot_path(center: Point<Pixels>, r: f32) -> Option<Path> {
    let mut b = PathBuilder::fill();
    for i in 0..=16 {
        let a = i as f32 * std::f32::consts::TAU / 16.0;
        let pt = center + point(px(a.cos() * r), px(a.sin() * r));
        if i == 0 {
            b.move_to(pt);
        } else {
            b.line_to(pt);
        }
    }
    b.close();
    b.build().ok()
}

fn arrow_path(origin: Point<Pixels>, pts: &[[f32; 2]], compact: bool) -> Option<Path> {
    let tip = *pts.last()?;
    let prev = pts
        .iter()
        .rev()
        .skip(1)
        .find(|p| (tip[0] - p[0]).hypot(tip[1] - p[1]) >= 4.0)?;
    let angle = (tip[1] - prev[1]).atan2(tip[0] - prev[0]);
    let len = if compact { 7. } else { 11. };
    let spread = 35.0f32.to_radians();
    let mut b = PathBuilder::stroke(px(if compact { 2. } else { 2.8 }));
    b.move_to(
        origin
            + point(
                px(tip[0] - len * (angle - spread).cos()),
                px(tip[1] - len * (angle - spread).sin()),
            ),
    );
    b.line_to(origin + point(px(tip[0]), px(tip[1])));
    b.line_to(
        origin
            + point(
                px(tip[0] - len * (angle + spread).cos()),
                px(tip[1] - len * (angle + spread).sin()),
            ),
    );
    b.build().ok()
}

impl Settings {
    pub(super) fn offer_app_gesture(
        &mut self,
        app: &str,
        scope: usize,
        index: usize,
    ) -> Result<()> {
        let configured = resolver::configured(&self.draft, app);
        let hit = configured
            .into_values()
            .find(|rule| rule.scope == scope && rule.index == index)
            .ok_or_else(|| anyhow::anyhow!("此规则未对 {app} 生效，请重新选择"))?;
        self.prepare_trial(app)?;
        self.gesture_groups_open = false;
        self.gesture_choice = Some((app.to_owned(), hit));
        Ok(())
    }

    pub(super) fn app_rule_actions(
        &self,
        app: &str,
        rule: &resolver::ResolvedRule,
        cx: &Context<Self>,
    ) -> Div {
        let shared = rule.scope == 0
            || self.draft.gesture.app_groups[rule.scope - 1]
                .match_apps
                .len()
                > 1;
        let mut actions = row().flex_wrap().gap_2();
        if shared {
            let target = app.to_owned();
            let matched = rule.clone();
            actions = actions.child(
                button(cx, "trial-isolate", "只改此应用", move |settings| {
                    settings.edit_isolated_rule(&target, &matched)
                })
                .primary(),
            );
        }
        let label = if rule.scope == 0 {
            "编辑全局规则"
        } else if shared {
            "编辑共享规则"
        } else {
            "编辑此应用规则"
        };
        let target = app.to_owned();
        let matched = rule.clone();
        actions = actions.child(button(cx, "trial-edit", label, move |settings| {
            let configured = resolver::configured(&settings.draft, &target);
            ensure!(
                resolver::get_rule(&configured, &matched.rule.sign) == Some(&matched),
                "当前绑定已变化，请重新选择"
            );
            settings.go(4);
            settings.gesture_groups_open = false;
            settings.open_gesture_rule(matched.scope, Some(matched.index));
            Ok(())
        }));
        if !shared {
            let target = app.to_owned();
            let matched = rule.clone();
            actions = actions.child(button(
                cx,
                "trial-disable-rule",
                "停用此规则",
                move |settings| {
                    validate_trial_hit(&settings.draft, &target, &matched)?;
                    edit::update_binding(
                        &mut settings.draft.gesture,
                        matched.scope,
                        matched.index,
                        &matched.rule.sign,
                        false,
                    )?;
                    settings.toast("规则已停用");
                    Ok(())
                },
            ));
        }
        actions
    }

    fn app_result(
        &self,
        app: &str,
        trial: &Trial,
        resolved: Option<&resolver::ResolvedRule>,
        cx: &Context<Self>,
    ) -> Div {
        let cfg = &self.draft;
        let mut panel = col().gap_1();
        let summary = trial.summary(cfg, app, resolved);
        if self.dirty() && !self.gesture_points.is_empty() {
            let mut saved = Trial::evaluate(&self.saved.gesture, &self.gesture_points);
            let rules = resolver::resolve(&self.saved, Some(app));
            let old = saved.select_binding(&rules);
            panel = panel
                .child(heading(format!("保存后预计 · {summary}")))
                .child(note(
                    format!("已保存 · {}", saved.summary(&self.saved, app, old)),
                    cx,
                ));
        } else {
            panel = panel.child(heading(summary));
        }
        if let Some(fix) = self.gesture_fix(app, cx) {
            let target = app.to_owned();
            panel = panel.child(row().flex_wrap().child(fix).child(link_btn(
                cx,
                "trial-policy",
                "查看应用开关",
                move |settings| settings.correct_policy(&target),
            )));
        }
        if self.gesture_points.is_empty() {
            return panel;
        }
        if trial.too_short {
            return panel.child(link_btn(
                cx,
                "trial-distance",
                "展开起始距离设置",
                |s| {
                    s.gesture_advanced = true;
                    Ok(())
                },
            ));
        }
        let Some(hit) = trial.matched() else {
            let target = app.to_owned();
            return panel.child(
                button(
                    cx,
                    "trial-new-gesture",
                    "用这条轨迹新建手势",
                    move |s| {
                        let (scope, index) =
                            add_trial_stroke(&mut s.draft.gesture, &target, &s.gesture_points)?;
                        s.open_gesture_rule(scope, Some(index));
                        s.toast("手势已创建，添加动作后可启用");
                        Ok(())
                    },
                )
                .primary(),
            );
        };
        let sign = hit.sign.clone();
        let links = if let Some(rule) = resolved {
            self.app_rule_actions(app, rule, cx)
        } else {
            let target = app.to_owned();
            row().flex_wrap().child(button(
                cx,
                "trial-override",
                "用这条轨迹新建手势",
                move |s| {
                    let scope = schemes::dedicated_group(&mut s.draft.gesture, &target) + 1;
                    s.bind_gesture(scope, Some(&sign))
                },
            ))
        };
        panel = panel.child(links.child(link_btn(
            cx,
            "trial-details",
            if self.trial_details {
                "收起详情"
            } else {
                "查看详情"
            },
            |s| {
                s.trial_details = !s.trial_details;
                Ok(())
            },
        )));
        if self.trial_details {
            let mut order = Vec::new();
            let mut global = true;
            for group in cfg
                .gesture
                .app_groups
                .iter()
                .filter(|g| g.match_apps.iter().any(|a| a.eq_ignore_ascii_case(app)))
            {
                order.push(group.name.as_str());
                global &= !group.ignore_global;
            }
            if global {
                order.push("全局");
            }
            panel = panel.child(note(
                format!(
                    "{} · {:.1}% · {}",
                    hit.sign,
                    hit.score * 100.,
                    order.join(" → ")
                ),
                cx,
            ));
            if !global {
                panel = panel.child(note("当前应用组忽略全局规则", cx));
            }
            if let Some(rule) = resolved {
                for (label, names) in [
                    ("覆盖", &rule.overridden),
                    ("同组重复", &rule.same_scope_conflicts),
                ] {
                    if !names.is_empty() {
                        panel = panel.child(note(format!("{label} · {}", names.join("、")), cx));
                    }
                }
            }
        }
        panel
    }

    fn trial_result(
        &self,
        scope: usize,
        trial: &Trial,
        resolved: Option<&resolver::ResolvedRule>,
        cx: &Context<Self>,
    ) -> Div {
        let gesture = &self.draft.gesture;
        if trial.too_short {
            return note(format!("轨迹过短 · 至少 {} dp", gesture.start_distance), cx);
        }
        let Some(hit) = trial.matched() else {
            let Some(nearest) = trial.candidates.first() else {
                return note("未匹配模板", cx);
            };
            return note(
                format!(
                    "最接近 {}（{:.1}%），未达到 {:.1}% 的识别门槛",
                    nearest.sign,
                    nearest.score * 100.,
                    trial.threshold * 100.
                ),
                cx,
            );
        };
        let sign = hit.sign.clone();
        let local = edit::rules(gesture, scope);
        let existing = edit::binding_index(local, &sign).map(|i| &local[i]);
        let inherited = scope > 0 && resolved.is_some_and(|r| r.scope == 0);
        let action = match (existing, inherited, scope) {
            (Some(_), _, 0) => "编辑全局规则",
            (Some(_), _, _) => "编辑本组规则",
            (None, true, _) => "在本组覆盖",
            (None, false, 0) => "绑定全局动作",
            (None, false, _) => "绑定本组动作",
        };
        let mut result = col().gap_1().child(
            row()
                .flex_wrap()
                .child(heading(sign.clone()))
                .child(note(format!("{:.0}%", hit.score * 100.), cx))
                .child(div().flex_1())
                .child(
                    button(cx, "trial-bind", action, move |s| {
                        s.bind_gesture(scope, Some(&sign))
                    })
                    .primary(),
                ),
        );
        if let Some(r) = resolved {
            let summary = binding_actions(&r.rule.actions);
            result = result
                .child(format!("{} · {}", r.rule.name, summary))
                .child(note(
                    if inherited && existing.is_some_and(|rule| !rule.valid) {
                        "本组规则已停用，继承全局规则".to_owned()
                    } else if !r.overridden.is_empty() {
                        format!("{} · 覆盖{}", r.source, r.overridden.join("、"))
                    } else {
                        format!("规则来源 · {}", r.source)
                    },
                    cx,
                ));
        } else {
            let reason = if existing.is_some_and(|rule| !rule.valid) {
                "此规则已停用，编辑后可重新启用"
            } else if scope > 0
                && gesture.app_groups[scope - 1].ignore_global
                && gesture
                    .global_rules
                    .iter()
                    .any(|rule| rule.valid && rule.sign.eq_ignore_ascii_case(&hit.sign))
            {
                "本组忽略全局规则，可单独绑定动作"
            } else {
                "已识别模板，还没有绑定动作"
            };
            result = result.child(note(reason, cx));
        }
        result
    }

    fn finish_stroke(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.gesture_drawing {
            crate::diagnostics::record(crate::diagnostics::Event::GestureTrial);
            self.gesture_drawing = false;
            self.recording_preview = self.gesture_points.len() >= 2;
            cx.notify();
        }
    }
    pub(super) fn trial_board(&self, trial: &Trial, cx: &Context<Self>) -> Div {
        let points = &self.gesture_points;
        let selected = self.gesture_template;
        let current = selected
            .and_then(|i| self.draft.gesture.templates.get(i))
            .map(|t| t.sign.clone());

        let stroke_color: Hsla = if self.gesture_drawing || trial.matched().is_some() {
            cx.theme().primary
        } else {
            cx.theme().muted_foreground
        };
        let origin = Rc::new(Cell::new(Point::default()));
        let down_origin = origin.clone();
        let rdown_origin = origin.clone();
        let move_origin = origin.clone();
        let paint_points = points.clone();

        let paint = canvas(
            move |b, _, _| origin.set(b.origin),
            move |bounds, _, w, _| {
                paint_stroke(w, bounds.origin, &paint_points, false, stroke_color);
            },
        )
        .absolute()
        .inset_0()
        .size_full();

        let local_of = |orig: Point<Pixels>, pos: Point<Pixels>| -> [f32; 2] {
            let x: f32 = (pos.x - orig.x).into();
            let y: f32 = (pos.y - orig.y).into();
            [x.clamp(0.0, CANVAS_W), y.clamp(0.0, CANVAS_H)]
        };

        let template = selected
            .and_then(|index| self.draft.gesture.templates.get(index))
            .filter(|_| points.is_empty() && self.trial_app.is_none());
        let board = preview_surface(cx)
            .id("gesture-draw-pad")
            .w(px(CANVAS_W))
            .h(px(CANVAS_H))
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .child(paint)
            .when_some(template, |surface, template| {
                surface.child(trace_preview(&template.points, false, cx))
            })
            .when(points.is_empty() && template.is_none(), |d| {
                d.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            note(
                                if selected.is_some() {
                                    "按住左键重绘"
                                } else {
                                    "按住左键试画"
                                },
                                cx,
                            )
                            .px_2()
                            .py_1()
                            .bg(cx.theme().background),
                        ),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    s.gesture_drawing = true;
                    s.recording_preview = false;
                    s.gesture_points.clear();
                    s.gesture_points
                        .push(local_of(down_origin.get(), e.position));
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    s.gesture_drawing = true;
                    s.recording_preview = false;
                    s.gesture_points.clear();
                    s.gesture_points
                        .push(local_of(rdown_origin.get(), e.position));
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, win, cx| {
                if !s.gesture_drawing {
                    return;
                }
                let pt = local_of(move_origin.get(), e.position);
                let Some(last) = s.gesture_points.last() else {
                    return;
                };
                let scale = win.scale_factor();
                let dx = ((pt[0] - last[0]) * scale).round();
                let dy = ((pt[1] - last[1]) * scale).round();
                if accepts_sample(
                    s.gesture_points.len(),
                    dx.hypot(dy),
                    s.draft.gesture.start_distance,
                    scale,
                ) {
                    s.gesture_points.push(pt);
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_stroke))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::finish_stroke))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_stroke))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::finish_stroke));

        let mut title = row()
            .flex_wrap()
            .justify_between()
            .child(heading(match &current {
                Some(sign) => format!("编辑模板 · {sign}"),
                None => "试画手势".into(),
            }));
        if !points.is_empty() {
            title = title.child(
                Button::new("clear-gesture-pad")
                    .compact()
                    .label("清空试画")
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.gesture_drawing = false;
                        s.gesture_points.clear();
                        s.recording_preview = false;
                        cx.notify();
                    })),
            );
        }
        col().gap_2().child(title).child(board.mx_auto())
    }

    pub(super) fn gesture_pad(
        &mut self,
        selected_scope: usize,
        trial: &Trial,
        resolved: Option<&resolver::ResolvedRule>,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut panel = self.trial_board(trial, cx);
        let points = &self.gesture_points;
        if let Some((scope, index, sign)) = self.controls.repair_template.clone() {
            let count = edit::reference_count(&self.draft.gesture, &sign);
            let impact = edit::reference_scope(&self.draft.gesture, &sign);
            return panel
                .child(heading(format!("补画模板 · {sign}")))
                .child(note(format!("共 {count} 条规则 · {impact}"), cx))
                .child(
                    row()
                        .flex_wrap()
                        .child(button(cx, "cancel-repair", "取消", move |settings| {
                            settings.open_gesture_rule(scope, Some(index));
                            Ok(())
                        }))
                        .child(
                            button(
                                cx,
                                "save-repair",
                                format!("修复 {count} 条规则"),
                                move |settings| {
                                    edit::repair_template(
                                        &mut settings.draft.gesture,
                                        scope,
                                        index,
                                        &sign,
                                        &settings.gesture_points,
                                    )?;
                                    settings.open_gesture_rule(scope, Some(index));
                                    settings.toast(format!("已补画「{sign}」"));
                                    Ok(())
                                },
                            )
                            .primary(),
                        ),
                );
        }
        let selected = self.gesture_template;
        let current = selected
            .and_then(|i| self.draft.gesture.templates.get(i))
            .map(|t| t.sign.clone());

        if let Some(app) = &self.trial_app {
            if !self.status.online {
                panel = panel.child(note("常驻核心离线", cx));
            } else if self.status.paused {
                panel = panel.child(note("常驻核心已暂停", cx));
            }
            if !self.gesture_drawing
                && (!points.is_empty() || resolver::blocked_reason(&self.draft, app).is_some())
            {
                return panel.child(self.app_result(app, trial, resolved, cx));
            }
            return panel;
        }

        if !points.is_empty() && !self.gesture_drawing {
            panel = panel.child(self.trial_result(selected_scope, trial, resolved, cx));
            let target = current
                .as_ref()
                .or_else(|| trial.matched().map(|m| &m.sign));
            if let Some(target) = target
                && let Some(similar) =
                    edit::similar_template(target, &trial.candidates, trial.threshold)
            {
                panel = panel.child(note(
                    format!(
                        "与「{}」相似度 {:.0}%，识别时可能混淆",
                        similar.sign,
                        similar.score * 100.
                    ),
                    cx,
                ));
            }
        }
        let field = self.controls.inputs.entry("模板名称").or_insert_with(|| {
            let field = cx.new(|cx| {
                InputState::new(win, cx)
                    .placeholder("模板名称")
                    .default_value(current.clone().unwrap_or_default())
            });
            cx.subscribe(&field, |_, _, _: &InputEvent, cx| cx.notify())
                .detach();
            field
        });
        let name = field.read(cx).value().trim().to_owned();
        let input = div().flex_1().min_w_0().child(Input::new(field));
        let label = if selected.is_some() {
            "更新模板"
        } else {
            "新增模板"
        };
        let save_template = button(cx, "save-gesture-template", label, move |s| {
            let index =
                edit::save_template(&mut s.draft.gesture, selected, &name, &s.gesture_points)?;
            s.choose_template(Some(index));
            s.toast(format!("已更新模板「{name}」"));
            Ok(())
        });
        panel = panel.child(
            row()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(input)
                .child(if trial.matched().is_some() {
                    save_template
                } else {
                    save_template.primary()
                }),
        );
        if let (Some(index), Some(sign)) = (selected, current) {
            let count = edit::reference_count(&self.draft.gesture, &sign);
            if count > 0 {
                let scope = edit::reference_scope(&self.draft.gesture, &sign);
                panel = panel.child(note(format!("{count} 条引用 · {scope}"), cx));
            }
            let local =
                edit::binding_index(edit::rules(&self.draft.gesture, selected_scope), &sign);
            let delete_label = format!("删除手势模板 {sign}");
            let mut actions = row();
            if let Some(i) = local {
                actions = actions.child(self.gesture_switch(selected_scope, i, cx));
            }
            panel = panel.child(
                actions
                    .child(button(
                        cx,
                        "template-binding",
                        if local.is_some() {
                            "编辑规则"
                        } else {
                            "绑定动作"
                        },
                        move |s| s.bind_gesture(selected_scope, Some(&sign)),
                    ))
                    .child(div().flex_1())
                    .child(
                        danger_btn(cx, "delete-gesture-template", "删除模板", move |s| {
                            edit::delete_template(&mut s.draft.gesture, index)?;
                            s.choose_template(None);
                            Ok(())
                        })
                        .aria_label(delete_label),
                    ),
            );
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::{
        GestureConfig, Trial, accepts_sample, add_trial_stroke, edit, partial_trace,
        trace_geometry, validate_trial_hit,
    };

    #[test]
    fn trial_prefers_the_best_bound_template_and_resets_between_apps() {
        use crate::config::{Config, GestureTemplate};
        use crate::gesture::resolver;
        let mut cfg = Config::default();
        let points = [[150., 20.], [5., 20.]];
        cfg.gesture.templates.insert(
            0,
            GestureTemplate {
                sign: "未绑定".into(),
                points: vec![[100., 0.], [0., 0.]],
            },
        );
        let left = cfg
            .gesture
            .global_rules
            .iter_mut()
            .find(|rule| rule.sign == "LEFT")
            .unwrap();
        left.sign = "left".into();
        let rules = resolver::resolve_scope(&cfg, 0);
        let mut trial = Trial::evaluate(&cfg.gesture, &points);
        assert_eq!(trial.matched().unwrap().sign, "未绑定");
        assert_eq!(trial.select_binding(&rules).unwrap().rule.sign, "left");
        assert_eq!(trial.matched().unwrap().sign, "LEFT");
        assert!(trial.select_binding(&Default::default()).is_none());
        assert_eq!(trial.matched().unwrap().sign, "未绑定");
    }

    #[test]
    fn same_stroke_follows_runtime_and_leaves_config_untouched() {
        use crate::{
            config::{Action, Config, GestureAppGroup, GestureRule},
            gesture::resolver,
            modules::ModuleId,
        };
        let points = [[120., 50.], [80., 50.], [10., 50.]];
        let mut cfg = Config::default();
        let id = ModuleId::MouseGesture;
        cfg.modules.insert(id, true);
        let rule = |name: &str| GestureRule {
            sign: "LEFT".into(),
            valid: true,
            name: name.into(),
            actions: vec![Action::SendKeys {
                keys: "Ctrl+W".into(),
            }],
        };
        cfg.gesture.global_rules = vec![rule("全局关闭")];
        cfg.gesture.app_groups = vec![
            GestureAppGroup {
                name: "浏览器".into(),
                match_apps: vec!["chrome.exe".into()],
                rules: vec![rule("首条"), rule("重复")],
                ignore_global: false,
            },
            GestureAppGroup {
                name: "浏览器".into(),
                match_apps: vec!["CHROME.EXE".into()],
                rules: vec![rule("次组")],
                ignore_global: false,
            },
        ];
        let check = |cfg: &Config, app: &str, expected: &str| {
            let before = cfg.clone();
            let trial = Trial::evaluate(&cfg.gesture, &points);
            let key = &trial.matched().unwrap().sign;
            assert_eq!(key, "LEFT");
            let runtime = resolver::resolve(cfg, Some(app));
            let summary = trial.summary(cfg, app, runtime.get(key));
            assert!(summary.contains("手势 ←"), "{summary}");
            assert!(summary.contains(expected), "{summary}");
            assert!(crate::config::diff::compute_diff(&before, cfg).is_empty());
        };
        let saved = cfg.clone();
        check(&cfg, "explorer.exe", "全局关闭");
        check(&cfg, "chrome.exe", "首条 · 浏览器 · 快捷键 Ctrl+W");
        let matched = resolver::resolve(&cfg, Some("chrome.exe"))["LEFT"].clone();
        assert_eq!((matched.scope, matched.index), (1, 0));
        assert_eq!(matched.same_scope_conflicts, ["重复"]);
        assert_eq!(matched.overridden, ["浏览器 · 次组", "全局 · 全局关闭"]);
        validate_trial_hit(&cfg, "chrome.exe", &matched).unwrap();
        edit::update_binding(
            &mut cfg.gesture,
            matched.scope,
            matched.index,
            "LEFT",
            false,
        )
        .unwrap();
        assert!(validate_trial_hit(&cfg, "chrome.exe", &matched).is_err());
        check(&cfg, "chrome.exe", "重复");
        cfg.gesture.app_groups[0].rules.clear();
        check(&cfg, "chrome.exe", "次组");
        cfg.gesture.app_groups[1].rules.clear();
        cfg.gesture.app_groups[0].ignore_global = true;
        check(&cfg, "chrome.exe", "没有对应动作");
        cfg.modules.insert(id, false);
        check(&cfg, "explorer.exe", "全局开关已关闭");
        cfg.app_profiles
            .entry("explorer.exe".into())
            .or_default()
            .modules
            .insert(id, true);
        check(&cfg, "explorer.exe", "全局关闭");
        cfg.gesture.excluded_apps.push("EXPLORER.EXE".into());
        check(&cfg, "explorer.exe", "已排除");
        check(&saved, "chrome.exe", "首条");
    }

    #[test]
    fn unmatched_stroke_creates_a_new_disabled_app_binding() -> anyhow::Result<()> {
        let mut gesture = GestureConfig::default();
        let stroke = [[0., 0.], [80., 30.], [10., 65.]];
        edit::save_template(&mut gesture, None, "自定义 1", &stroke)?;
        edit::new_rule(&mut gesture, 0, Some("自定义 2"))?;
        let before = gesture.clone();
        assert!(add_trial_stroke(&mut gesture, "chrome.exe", &[]).is_err());
        assert!(gesture == before);
        let (scope, index) = add_trial_stroke(&mut gesture, "chrome.exe", &stroke)?;
        let app_group = &gesture.app_groups[scope - 1];
        assert_eq!(app_group.match_apps, ["chrome.exe"]);
        let binding = &app_group.rules[index];
        assert_eq!(binding.sign, "自定义 3");
        assert!(!binding.valid);
        assert_eq!(gesture.templates.last().unwrap().points, stroke);
        Ok(())
    }

    #[test]
    fn gesture_samples_use_scaled_start_and_fixed_physical_steps() {
        assert!(!accepts_sample(1, 22., 15, 1.5));
        assert!(accepts_sample(1, 23., 15, 1.5));
        assert!(!accepts_sample(2, 2.99, 15, 1.5));
        assert!(accepts_sample(2, 3., 15, 2.));
        assert!(accepts_sample(2047, 3., 15, 2.));
        assert!(!accepts_sample(2048, 3., 15, 2.));
    }

    #[test]
    fn trial_skips_pre_trigger_jitter_and_accepts_the_start_boundary() {
        let cfg = GestureConfig {
            start_distance: 20,
            ..Default::default()
        };
        let points = [[0., 0.], [12., 9.], [-12., -9.], [0., -20.]];
        let short = Trial::evaluate(&cfg, &points[..3]);
        assert!(short.too_short);
        assert!(short.matched().is_none());
        let trial = Trial::evaluate(&cfg, &points);
        assert_eq!(trial.matched().unwrap().sign, "UP");
    }

    #[test]
    fn low_score_shows_a_nearest_candidate_without_binding_it() {
        let mut cfg = GestureConfig::default();
        cfg.templates.retain(|t| t.sign == "UP");
        let trial = Trial::evaluate(&cfg, &[[0., 0.], [0., 100.]]);
        assert_eq!(trial.candidates[0].sign, "UP");
        assert!(!trial.too_short);
        assert!(trial.matched().is_none());
    }

    #[test]
    fn vector_trace_reveals_geometry_progressively() {
        let raw = [[0., 0.], [20., 0.], [20., 20.]];
        let centered = trace_geometry(&raw, false);
        assert_eq!(centered.len(), 3);
        let max_extent = centered
            .iter()
            .map(|p| p[0].abs().max(p[1].abs()))
            .fold(0.0f32, f32::max);
        assert!((max_extent - 42.0).abs() < 0.01, "归一化放大到 84dp 直径");
        assert!(partial_trace(&centered, 0.0).is_empty());
        assert_eq!(partial_trace(&centered, 1.0), centered);
        let half = partial_trace(&centered, 0.5);
        assert_eq!(half.last().unwrap(), &centered[1]);
        let three_quarters = partial_trace(&centered, 0.75);
        let tip = *three_quarters.last().unwrap();
        assert!((tip[0] - 42.0).abs() < 0.01 && tip[1].abs() < 0.01);
        assert!(trace_geometry(&[], false).is_empty());
    }
}
