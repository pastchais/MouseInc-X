use super::*;
use crate::config::{GestureAppGroup, GestureConfig};

pub(super) fn process_key(name: &str) -> Option<String> {
    let name = name.trim().to_lowercase();
    (name.len() > 4
        && name.ends_with(".exe")
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']))
    .then_some(name)
}

fn process_names(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut names: Vec<_> = names.filter_map(|name| process_key(&name)).collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn open_profile(cfg: &mut Config, name: &str) -> Result<String> {
    let Some(key) = process_key(name) else {
        bail!("请填写进程文件名，如 chrome.exe");
    };
    if let Some(existing) = cfg
        .app_profiles
        .keys()
        .find(|k| k.eq_ignore_ascii_case(&key))
    {
        return Ok(existing.clone());
    }
    cfg.app_profiles.insert(key.clone(), Default::default());
    Ok(key)
}

fn gesture_scope(gesture: &GestureConfig, app: &str) -> Option<usize> {
    gesture
        .app_groups
        .iter()
        .position(|group| {
            group
                .match_apps
                .iter()
                .any(|name| name.eq_ignore_ascii_case(app))
        })
        .map(|index| index + 1)
}

pub(in crate::settings) fn ensure_gesture_scope(
    gesture: &mut GestureConfig,
    app: &str,
) -> Result<usize> {
    if let Some(scope) = gesture_scope(gesture, app) {
        return Ok(scope);
    }
    let key = process_key(app).ok_or_else(|| anyhow::anyhow!("请先选择有效的应用进程"))?;
    let mut name = key.clone();
    let mut suffix = 2;
    while gesture
        .app_groups
        .iter()
        .any(|group| group.name.eq_ignore_ascii_case(&name))
    {
        name = format!("{key} ({suffix})");
        suffix += 1;
    }
    gesture.app_groups.push(GestureAppGroup {
        name,
        match_apps: vec![key],
        ignore_global: false,
        rules: vec![],
    });
    Ok(gesture.app_groups.len())
}

fn rule_status(cfg: &Config, app: &str, id: ModuleId) -> &'static str {
    let exclusions: &[String] = match id {
        ModuleId::PointerLocator => &cfg.pointer.excluded_apps,
        ModuleId::MouseGesture => &cfg.gesture.excluded_apps,
        ModuleId::Hotkeys => &cfg.hotkeys.excluded_apps,
        ModuleId::WheelEdge => &cfg.wheel_edge.excluded_apps,
        ModuleId::HotCorner => &cfg.hot_corner.excluded_apps,
        ModuleId::WindowEnhance => &cfg.window_enhance.excluded_apps,
        ModuleId::ClipboardTools => &cfg.clipboard.excluded_apps,
        ModuleId::RadialMenu | ModuleId::Keycast => &[],
    };
    if exclusions.iter().any(|name| name.eq_ignore_ascii_case(app)) {
        return "关闭 · 已列入此模块的排除名单";
    }
    let enabled = cfg.enabled_for(id, app);
    let overridden = cfg
        .app_profiles
        .get(app)
        .is_some_and(|p| p.modules.contains_key(&id));
    match (enabled, overridden) {
        (true, true) => "开启 · 应用规则",
        (false, true) => "关闭 · 应用规则",
        (true, false) => "开启 · 跟随全局",
        (false, false) => "关闭 · 跟随全局",
    }
}

impl Settings {
    pub(super) fn begin_trial(&mut self, name: &str) -> Result<()> {
        self.draft.require_installed(ModuleId::MouseGesture)?;
        let Some(name) = process_key(name) else {
            bail!("请输入有效的进程名，如 chrome.exe")
        };
        self.trial_app = Some(name);
        self.go(4);
        self.choose_template(None);
        self.recording_preview = self.gesture_points.len() >= 2;
        Ok(())
    }

    pub(in crate::settings) fn correct_policy(&mut self, name: &str) -> Result<()> {
        self.choose_app(name)?;
        self.go(3);
        Ok(())
    }

    fn choose_app(&mut self, name: &str) -> Result<()> {
        self.app = open_profile(&mut self.draft, name)?;
        self.clear_controls();
        Ok(())
    }

    fn app_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let (field, name) = self.new_name("进程名，如 chrome.exe", w, cx);
        let scanning = self.controls.scan_apps.is_some();
        let expanded = scanning || self.running_apps.is_some();
        let scan = Button::new("scan-apps")
            .compact()
            .label(if expanded {
                "收起运行列表"
            } else {
                "从运行中选择"
            })
            .on_click(cx.listener(|s, _, _, cx| {
                if s.controls.scan_apps.take().is_some() || s.running_apps.take().is_some() {
                    cx.notify();
                    return;
                }
                s.error.clear();
                s.controls.scan_apps = Some(cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_spawn(async {
                            crate::actions::background::list_windows().map(|windows| {
                                process_names(windows.into_iter().map(|window| window.process_name))
                            })
                        })
                        .await;
                    let _ = this.update(cx, |s, cx| {
                        s.controls.scan_apps = None;
                        match result {
                            Ok(names) => s.running_apps = Some(names),
                            Err(e) => s.error = format!("读取运行中的应用失败 · {e:#}"),
                        }
                        cx.notify();
                    });
                }));
                cx.notify();
            }));
        let trial_name = name.clone();
        let picker = col().gap_2().child(
            row()
                .flex_wrap()
                .child(scan)
                .child(field)
                .child(button(cx, "new-rule", "添加或打开", move |s| {
                    s.choose_app(&name)
                }))
                .when(self.draft.installed(ModuleId::MouseGesture), |r| {
                    r.child(button(cx, "trial-process", "试画手势", move |s| {
                        let target = if trial_name.is_empty() {
                            s.app.clone()
                        } else {
                            trial_name.clone()
                        };
                        s.begin_trial(&target)
                    }))
                }),
        );
        if scanning {
            return picker.child(note("正在读取可见窗口的进程名…", cx));
        }
        if self.running_apps.as_ref().is_some_and(Vec::is_empty) {
            return picker.child(note("未找到可选应用，请手动输入进程名。", cx));
        }
        let mut list = row()
            .flex_wrap()
            .gap_1()
            .id(if expanded {
                "running-apps"
            } else {
                "saved-apps"
            })
            .max_h(px(126.))
            .overflow_y_scroll();
        if let Some(names) = &self.running_apps {
            for name in names {
                let key = name.clone();
                let target = key.clone();
                list = list
                    .child(
                        pill_chip(
                            cx,
                            format!("running-{name}"),
                            name.clone(),
                            name.eq_ignore_ascii_case(&self.app),
                            move |s| s.choose_app(&key),
                        )
                        .max_w_full()
                        .truncate(),
                    )
                    .when(self.draft.installed(ModuleId::MouseGesture), |d| {
                        d.child(link_btn(
                            cx,
                            format!("trial-running-{name}"),
                            "试画",
                            move |s| s.begin_trial(&target),
                        ))
                    });
            }
        } else if self.draft.app_profiles.is_empty() {
            return picker;
        } else {
            for name in self.draft.app_profiles.keys() {
                let key = name.clone();
                list = list.child(
                    pill_chip(
                        cx,
                        format!("app-{name}"),
                        name.clone(),
                        name == &self.app,
                        move |s| {
                            s.app = key.clone();
                            s.clear_controls();
                            Ok(())
                        },
                    )
                    .max_w_full()
                    .truncate(),
                );
            }
        }
        picker.child(list)
    }

    pub fn rules(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let body = col().child(self.app_picker(w, cx));
        let Some(policy) = self.draft.app_profiles.get(&self.app).cloned() else {
            return body.child(note("选择应用后，可单独设置模块开关和灵控圆盘。", cx));
        };
        let mut right = card(cx).gap_2().child(
            row()
                .justify_between()
                .child(heading(self.app.clone()).min_w_0().truncate())
                .child(danger_btn(cx, "delete-rule", "删除此规则", |s| {
                    s.draft.app_profiles.remove(&s.app);
                    s.app = s
                        .draft
                        .app_profiles
                        .keys()
                        .next()
                        .cloned()
                        .unwrap_or_default();
                    s.clear_controls();
                    Ok(())
                })),
        );
        let mut profiles = vec!["跟随全局默认".to_owned()];
        profiles.extend(self.draft.radial.profiles.keys().cloned());
        let index = profiles
            .iter()
            .position(|id| Some(id) == policy.profile_id.as_ref())
            .unwrap_or(0);
        if self.draft.installed(ModuleId::RadialMenu) {
            right = right.child(
                row()
                    .child(note("灵控圆盘配置", cx))
                    .child(div().flex_1().min_w_0().child(self.select(
                        "rule-profile",
                        profiles.clone(),
                        index,
                        w,
                        cx,
                        move |s, i| {
                            if let Some(rule) = s.draft.app_profiles.get_mut(&s.app) {
                                rule.profile_id = (i > 0).then(|| profiles[i].clone());
                            }
                        },
                    )))
                    .child(link_btn(cx, "edit-bound-radial", "编辑圆盘 ›", |s| {
                        let profile = s.draft.app_profiles[&s.app].profile_id.clone();
                        s.go(1);
                        s.pos = Position {
                            profile,
                            ..Default::default()
                        };
                        Ok(())
                    })),
            );
        }
        for id in ModuleId::AVAILABLE
            .into_iter()
            .filter(|&id| self.draft.installed(id))
        {
            let mut seg = segment_group(cx);
            for (value, title) in [
                (None, "跟随全局"),
                (Some(true), "强制开启"),
                (Some(false), "强制关闭"),
            ] {
                seg = seg.child(segment(
                    cx,
                    format!("{id:?}-{title}"),
                    title,
                    policy.modules.get(&id).copied() == value,
                    move |s| {
                        if let Some(rule) = s.draft.app_profiles.get_mut(&s.app) {
                            match value {
                                Some(on) => rule.modules.insert(id, on),
                                None => rule.modules.remove(&id),
                            };
                        }
                        Ok(())
                    },
                ));
            }
            let line = row()
                .flex_wrap()
                .justify_between()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    col()
                        .gap_0()
                        .child(id.label())
                        .child(note(rule_status(&self.draft, &self.app, id), cx)),
                )
                .when(id == ModuleId::MouseGesture, |d| {
                    let exists = gesture_scope(&self.draft.gesture, &self.app).is_some();
                    d.child(link_btn(cx, "trial-selected", "试画手势", |s| {
                        s.begin_trial(&s.app.clone())
                    }))
                    .child(link_btn(
                        cx,
                        "open-app-gestures",
                        if exists {
                            "编辑手势组 ›"
                        } else {
                            "新建手势组"
                        },
                        |s| {
                            let scope = ensure_gesture_scope(&mut s.draft.gesture, &s.app)?;
                            s.trial_app = None;
                            s.go(4);
                            s.open_gesture_rule(scope, None);
                            s.choose_template(None);
                            Ok(())
                        },
                    ))
                })
                .child(seg.flex_shrink_0());
            right = right.child(line);
        }
        body.child(right)
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, ModuleId, ensure_gesture_scope, open_profile, process_names, rule_status};

    #[test]
    fn app_gestures_reuse_membership_and_never_overwrite_same_named_groups() {
        let mut cfg = Config::default();
        let original = cfg.app_profiles.clone();
        let gesture = &mut cfg.gesture;
        assert_eq!(ensure_gesture_scope(gesture, "msedge.exe").unwrap(), 1);
        assert!(!gesture.app_groups[0].ignore_global);
        assert_eq!(ensure_gesture_scope(gesture, "MSEDGE.EXE").unwrap(), 1);
        gesture.app_groups[0].match_apps = vec!["other.exe".into()];
        assert_eq!(ensure_gesture_scope(gesture, "msedge.exe").unwrap(), 2);
        assert_eq!(gesture.app_groups[0].match_apps, ["other.exe"]);
        assert_ne!(gesture.app_groups[0].name, gesture.app_groups[1].name);
        assert!(cfg.app_profiles == original);
    }

    #[test]
    fn app_picker_filters_duplicates_and_preserves_existing_policy() {
        let names = process_names(
            [
                "",
                "Editor.EXE",
                "editor.exe",
                "b.exe",
                "C:\\bad.exe",
                ".exe",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        assert_eq!(names, ["b.exe", "editor.exe"]);
        let mut cfg = Config::default();
        let id = ModuleId::ClipboardTools;
        cfg.app_profiles
            .entry("Editor.EXE".into())
            .or_default()
            .modules
            .insert(id, true);
        let before = cfg.app_profiles.clone();
        let key = open_profile(&mut cfg, " editor.exe ").unwrap();
        assert_eq!(key, "Editor.EXE");
        assert!(cfg.app_profiles == before);
        assert_eq!(rule_status(&cfg, &key, id), "开启 · 应用规则");
        cfg.clipboard.excluded_apps.push("EDITOR.EXE".into());
        assert_eq!(rule_status(&cfg, &key, id), "关闭 · 已列入此模块的排除名单");
    }
}
