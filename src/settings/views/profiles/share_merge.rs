use super::*;
use crate::config::{GestureAppGroup, GestureRule};
use gpui_kit::component::Disableable;
use std::collections::{BTreeSet, VecDeque};

const PAGE_SIZE: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Decision {
    Skip,
    Apply,
    Copy,
}

enum Item {
    GestureOptions,
    Template(usize),
    Group(usize),
    Rule(Option<usize>, usize),
    Pack(usize),
    RadialOptions,
    Page(Option<String>, usize),
    Keycap(&'static str),
    Extension(usize),
    Unchanged,
}

struct Entry {
    item: Item,
    label: String,
    local: Option<usize>,
    commands: usize,
    decision: Decision,
}

impl Entry {
    fn can_copy(&self) -> bool {
        self.local.is_some()
            && matches!(
                self.item,
                Item::Template(_) | Item::Rule(..) | Item::Page(..) | Item::Extension(_)
            )
    }

    fn section(&self) -> usize {
        if matches!(self.item, Item::Unchanged) {
            2
        } else {
            usize::from(self.local.is_some())
        }
    }
}

#[derive(Default)]
struct Entries(Vec<Entry>);

impl Entries {
    fn add(&mut self, item: Item, label: String, local: Option<usize>, commands: usize) {
        self.0.push(Entry {
            item,
            label,
            local,
            commands,
            decision: Decision::Skip,
        });
    }

    fn option(&mut self, item: Item, label: &str, changed: bool) {
        self.add(
            if changed { item } else { Item::Unchanged },
            label.to_owned(),
            Some(0),
            0,
        );
    }

    fn compare<T: PartialEq>(
        &mut self,
        local: &[T],
        incoming: &[T],
        key: impl Fn(&T) -> String,
        label: impl Fn(&T) -> String,
        item: impl Fn(usize, &T) -> (Item, usize),
    ) {
        let mut positions = BTreeMap::<String, VecDeque<usize>>::new();
        for (index, value) in local.iter().enumerate() {
            positions.entry(key(value)).or_default().push_back(index);
        }
        for (index, value) in incoming.iter().enumerate() {
            let existing = positions.get_mut(&key(value)).and_then(VecDeque::pop_front);
            let (kind, commands) = if existing.is_some_and(|old| local[old] == *value) {
                (Item::Unchanged, 0)
            } else {
                item(index, value)
            };
            self.add(kind, label(value), existing, commands);
        }
        for index in positions.into_values().flatten() {
            self.add(Item::Unchanged, label(&local[index]), Some(index), 0);
        }
    }

    fn rules(
        &mut self,
        group: Option<usize>,
        name: &str,
        local: &[GestureRule],
        source: &[GestureRule],
    ) {
        self.compare(
            local,
            source,
            |rule| rule.sign.to_ascii_lowercase(),
            |rule| format!("{name} · {} · {}", rule.name, rule.sign),
            |index, rule| (Item::Rule(group, index), command_count(&rule.actions)),
        );
    }

    fn gestures(&mut self, local: &Config, source: &Config) -> Vec<Option<usize>> {
        let old = &local.gesture;
        let new = &source.gesture;
        let mut options = old.clone();
        apply_gesture_options(&mut options, new);
        self.option(
            Item::GestureOptions,
            "触发键、识别与外观、排除名单",
            options != *old,
        );
        self.compare(
            &old.templates,
            &new.templates,
            |template| template.sign.to_ascii_lowercase(),
            |template| format!("模板 · {}", template.sign),
            |index, _| (Item::Template(index), 0),
        );
        self.rules(None, "全局", &old.global_rules, &new.global_rules);
        let mut groups = BTreeMap::<String, VecDeque<usize>>::new();
        for (index, group) in old.app_groups.iter().enumerate() {
            groups
                .entry(group.name.to_lowercase())
                .or_default()
                .push_back(index);
        }
        let mut destinations = Vec::with_capacity(new.app_groups.len());
        for (index, group) in new.app_groups.iter().enumerate() {
            let position = groups
                .get_mut(&group.name.to_lowercase())
                .and_then(VecDeque::pop_front);
            destinations.push(position);
            let current = position.map(|old_index| &old.app_groups[old_index]);
            let same = current.is_some_and(|existing| {
                existing.match_apps == group.match_apps
                    && existing.ignore_global == group.ignore_global
            });
            self.add(
                if same {
                    Item::Unchanged
                } else {
                    Item::Group(index)
                },
                format!("应用组 · {} · {}", group.name, group.match_apps.join("、")),
                position,
                0,
            );
            self.rules(
                Some(index),
                &group.name,
                current.map_or(&[], |existing| existing.rules.as_slice()),
                &group.rules,
            );
        }
        for position in groups.into_values().flatten() {
            let group = &old.app_groups[position];
            self.add(
                Item::Unchanged,
                format!("应用组 · {}", group.name),
                Some(position),
                0,
            );
            self.rules(None, &group.name, &group.rules, &[]);
        }
        self.compare(
            &local.gesture_packs,
            &source.gesture_packs,
            |pack| format!("{}:{}", pack.app.to_lowercase(), pack.pack.label()),
            |pack| format!("手势包 · {} · {}", pack.app, pack.pack.label()),
            |index, pack| {
                let commands = pack
                    .entries
                    .iter()
                    .map(|entry| {
                        command_count(&entry.installed.actions)
                            + entry
                                .previous
                                .as_ref()
                                .map_or(0, |rule| command_count(&rule.actions))
                    })
                    .sum();
                (Item::Pack(index), commands)
            },
        );
        destinations
    }

    fn pages(&mut self, profile: Option<&String>, local: &[Page], source: &[Page]) {
        self.compare(
            local,
            source,
            |page| page.name.trim().to_lowercase(),
            |page| {
                format!(
                    "{} · {}",
                    profile.map_or("默认圆盘", String::as_str),
                    page.name
                )
            },
            |index, page| {
                (
                    Item::Page(profile.cloned(), index),
                    radial_commands(std::slice::from_ref(page)),
                )
            },
        );
    }

    fn radial(&mut self, old: &RadialConfig, new: &RadialConfig) {
        self.option(
            Item::RadialOptions,
            "圆盘快捷键、模式与主题",
            old.hotkey != new.hotkey || old.mode != new.mode || old.light_theme != new.light_theme,
        );
        self.pages(None, &old.pages, &new.pages);
        for (name, pages) in &new.profiles {
            self.pages(
                Some(name),
                old.profiles.get(name).map_or(&[], Vec::as_slice),
                pages,
            );
        }
        for (name, pages) in &old.profiles {
            if !new.profiles.contains_key(name) {
                self.pages(Some(name), pages, &[]);
            }
        }
    }
}

fn apply_gesture_options(target: &mut GestureConfig, source: &GestureConfig) {
    let templates = std::mem::take(&mut target.templates);
    let global_rules = std::mem::take(&mut target.global_rules);
    let app_groups = std::mem::take(&mut target.app_groups);
    *target = GestureConfig {
        templates,
        global_rules,
        app_groups,
        ..source.clone()
    };
}

fn put<T>(items: &mut Vec<T>, index: Option<usize>, value: T) {
    if let Some(index) = index {
        items[index] = value;
    } else {
        items.push(value);
    }
}

fn limit_pack_ownership(
    pack: &mut GesturePackInstall,
    local: &Config,
    next: &Config,
    selected_rules: &BTreeSet<(usize, usize)>,
) -> Result<()> {
    let previous = local
        .gesture_packs
        .iter()
        .find(|old| old.app.eq_ignore_ascii_case(&pack.app) && old.pack == pack.pack);
    let mut created_group = None;
    pack.entries.retain_mut(|entry| {
        let mut matches = next
            .gesture
            .app_groups
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                group
                    .match_apps
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&pack.app))
            })
            .flat_map(|(group, value)| {
                value
                    .rules
                    .iter()
                    .enumerate()
                    .map(move |(index, rule)| (group, index, rule))
            })
            .filter(|(_, _, rule)| rule.sign.eq_ignore_ascii_case(&entry.installed.sign));
        let Some((group, index, rule)) = matches.next() else {
            return false;
        };
        if matches.next().is_some() || *rule != entry.installed {
            return false;
        }
        let old = previous.and_then(|install| {
            install.entries.iter().find(|old| {
                old.installed
                    .sign
                    .eq_ignore_ascii_case(&entry.installed.sign)
            })
        });
        if !selected_rules.contains(&(group, index)) {
            if let Some(old) = old.filter(|old| old.installed == entry.installed) {
                entry.clone_from(old);
                return true;
            }
            return false;
        }
        let original = local.gesture.app_groups.get(group);
        let target = &next.gesture.app_groups[group];
        if original.is_none() && target.match_apps.len() == 1 && !target.ignore_global {
            created_group = Some(target.name.clone());
        }
        entry.previous = original.and_then(|group| group.rules.get(index)).cloned();
        if let Some(old) = old.filter(|old| Some(&old.installed) == entry.previous.as_ref()) {
            entry.previous.clone_from(&old.previous);
            entry.created_template.clone_from(&old.created_template);
        } else if let Some(template) = &entry.created_template
            && (template.sign != entry.installed.sign
                || local
                    .gesture
                    .templates
                    .iter()
                    .any(|item| item.sign.eq_ignore_ascii_case(&template.sign))
                || !next.gesture.templates.contains(template))
        {
            entry.created_template = None;
        }
        true
    });
    ensure!(
        !pack.entries.is_empty(),
        "请同时选择「{}」中要管理的应用规则",
        pack.pack.label()
    );
    pack.created_group =
        created_group.or_else(|| previous.and_then(|old| old.created_group.clone()));
    Ok(())
}

pub(in crate::settings) struct ImportPlan {
    category: Category,
    pub(super) replacement: Config,
    pub(super) commands: usize,
    entries: Vec<Entry>,
    groups: Vec<Option<usize>>,
    section: usize,
    counts: [usize; 3],
    page: usize,
}

impl ImportPlan {
    pub(super) fn new(category: Category, local: &Config, mut replacement: Config) -> Result<Self> {
        let mut entries = Entries::default();
        let mut groups = Vec::new();
        match category {
            Category::Gestures => groups = entries.gestures(local, &replacement),
            Category::Radial => entries.radial(&local.radial, &replacement.radial),
            Category::Extensions => entries.compare(
                &local.extensions,
                &replacement.extensions,
                |extension| extension.name.trim().to_lowercase(),
                |extension| extension.name.clone(),
                |index, extension| (Item::Extension(index), command_count(&extension.actions)),
            ),
            Category::Keycaps => {
                let old = serde_json::to_value(KeycapStyle::from(&local.live_echo))?;
                let new = serde_json::to_value(KeycapStyle::from(&replacement.live_echo))?;
                for (key, label) in [
                    ("position", "显示位置"),
                    ("style", "键帽样式"),
                    ("font", "字体"),
                    ("accent", "强调色"),
                    ("hold_ms", "停留时间"),
                    ("size", "键帽大小"),
                    ("opacity", "不透明度"),
                    ("reduce_motion", "减少动态效果"),
                ] {
                    entries.option(Item::Keycap(key), label, old[key] != new[key]);
                }
            }
        }
        let commands = category.protect_import(local, &mut replacement)?;
        let entries = entries.0;
        let mut counts = [0usize; 3];
        for entry in &entries {
            counts[entry.section()] += 1;
        }
        let section = counts.iter().position(|&count| count > 0).unwrap_or(2);
        Ok(Self {
            category,
            replacement,
            commands,
            entries,
            groups,
            section,
            counts,
            page: 0,
        })
    }

    fn merge(&self, local: &Config) -> Result<(Config, usize)> {
        let mut next = local.clone();
        let source = &self.replacement;
        let mut commands = 0;
        let mut signs = BTreeMap::new();
        let mut groups = self.groups.clone();
        let mut selected_rules = BTreeSet::new();
        let selected = self
            .entries
            .iter()
            .filter(|entry| entry.decision != Decision::Skip);
        for entry in selected {
            let copy = entry.decision == Decision::Copy;
            ensure!(!copy || entry.can_copy(), "此项无法保留两份");
            let index = if copy { None } else { entry.local };
            commands += entry.commands;
            match &entry.item {
                Item::GestureOptions => apply_gesture_options(&mut next.gesture, &source.gesture),
                Item::Template(incoming) => {
                    let mut template = source.gesture.templates[*incoming].clone();
                    let templates = &mut next.gesture.templates;
                    if copy {
                        let renamed = schemes::unique_name(&template.sign, |name| {
                            templates
                                .iter()
                                .any(|old| old.sign.eq_ignore_ascii_case(name))
                                || source
                                    .gesture
                                    .templates
                                    .iter()
                                    .any(|new| new.sign.eq_ignore_ascii_case(name))
                        });
                        signs.insert(template.sign.to_ascii_lowercase(), renamed.clone());
                        template.sign = renamed;
                    }
                    put(templates, index, template);
                }
                Item::Group(incoming) => {
                    let group = &source.gesture.app_groups[*incoming];
                    if let Some(index) = index {
                        let target = &mut next.gesture.app_groups[index];
                        target.match_apps.clone_from(&group.match_apps);
                        target.ignore_global = group.ignore_global;
                    } else {
                        groups[*incoming] = Some(next.gesture.app_groups.len());
                        next.gesture.app_groups.push(GestureAppGroup {
                            name: group.name.clone(),
                            match_apps: group.match_apps.clone(),
                            ignore_global: group.ignore_global,
                            rules: Vec::new(),
                        });
                    }
                }
                Item::Rule(scope, incoming) => {
                    let (mut rule, target) = if let Some(group) = scope {
                        let from = &source.gesture.app_groups[*group];
                        let position = groups[*group]
                            .with_context(|| format!("请先选择应用组「{}」", from.name))?;
                        let to = &mut next.gesture.app_groups[position];
                        if !copy {
                            selected_rules.insert((position, index.unwrap_or(to.rules.len())));
                        }
                        (from.rules[*incoming].clone(), &mut to.rules)
                    } else {
                        (
                            source.gesture.global_rules[*incoming].clone(),
                            &mut next.gesture.global_rules,
                        )
                    };
                    if let Some(sign) = signs.get(&rule.sign.to_ascii_lowercase()) {
                        rule.sign.clone_from(sign);
                    }
                    if copy {
                        rule.name =
                            schemes::unique_name(&format!("{} · 副本", rule.name), |name| {
                                target.iter().any(|old| old.name == name)
                            });
                        rule.valid = false;
                    }
                    ensure!(
                        !rule.valid
                            || crate::gesture::edit::wheel_index(&rule.sign).is_some()
                            || next
                                .gesture
                                .templates
                                .iter()
                                .any(|template| template.sign.eq_ignore_ascii_case(&rule.sign)),
                        "请同时选择手势模板「{}」",
                        rule.sign
                    );
                    put(target, index, rule);
                }
                Item::Pack(incoming) => {
                    let mut pack = source.gesture_packs[*incoming].clone();
                    for entry in &mut pack.entries {
                        for rule in
                            std::iter::once(&mut entry.installed).chain(entry.previous.as_mut())
                        {
                            if let Some(sign) = signs.get(&rule.sign.to_ascii_lowercase()) {
                                rule.sign.clone_from(sign);
                            }
                        }
                        if let Some(template) = &mut entry.created_template
                            && let Some(sign) = signs.get(&template.sign.to_ascii_lowercase())
                        {
                            template.sign.clone_from(sign);
                        }
                    }
                    limit_pack_ownership(&mut pack, local, &next, &selected_rules)?;
                    put(&mut next.gesture_packs, index, pack);
                }
                Item::RadialOptions => {
                    next.radial.hotkey.clone_from(&source.radial.hotkey);
                    next.radial.mode = source.radial.mode;
                    next.radial.light_theme = source.radial.light_theme;
                }
                Item::Page(profile, incoming) => {
                    let (from, to) = if let Some(profile) = profile {
                        (
                            &source.radial.profiles[profile],
                            next.radial.profiles.entry(profile.clone()).or_default(),
                        )
                    } else {
                        (&source.radial.pages, &mut next.radial.pages)
                    };
                    let mut page = from[*incoming].clone();
                    if copy {
                        page.name = schemes::unique_name(&page.name, |name| {
                            to.iter()
                                .chain(from)
                                .any(|old| old.name.eq_ignore_ascii_case(name))
                        });
                    }
                    put(to, index, page);
                }
                Item::Keycap(key) => {
                    let mut options = serde_json::to_value(&next.live_echo)?;
                    options[*key] = serde_json::to_value(&source.live_echo)?[*key].take();
                    next.live_echo = serde_json::from_value(options)?;
                }
                Item::Extension(incoming) => {
                    let mut extension = source.extensions[*incoming].clone();
                    if copy {
                        extension.name = schemes::unique_name(&extension.name, |name| {
                            next.extensions
                                .iter()
                                .chain(&source.extensions)
                                .any(|old| old.name.trim().to_lowercase() == name.to_lowercase())
                        });
                    }
                    put(&mut next.extensions, index, extension);
                }
                Item::Unchanged => bail!("保留项不可修改"),
            }
        }
        config::validate(&next).context("所选内容与本机配置不兼容")?;
        Ok((next, commands))
    }
}

impl Settings {
    fn share_choice(&mut self) -> Result<&mut ImportPlan> {
        self.import_plan
            .as_deref_mut()
            .context("配置已变化，请重新导入")
    }

    fn apply_import(&mut self, replace_all: bool, dialog: Dialog<'_, '_>) -> Result<()> {
        let plan = self.import_plan.as_deref().context("请重新选择功能包")?;
        let category = plan.category;
        let (next, commands) = if replace_all {
            (plan.replacement.clone(), plan.commands)
        } else {
            plan.merge(&self.draft)?
        };
        let mut notice = String::new();
        if replace_all {
            notice.push_str("将整类替换，本地独有内容也可能被移除。");
        }
        if commands > 0 {
            notice.push_str(&format!(
                "含 {commands} 项外部操作，可启动程序、打开链接、执行命令或发送窗口消息。相关动作将停用，请核对后再启用。"
            ));
        }
        let title = if replace_all {
            "整类替换"
        } else {
            "合并所选"
        };
        self.confirm_batch(
            dialog,
            &format!("{title}「{}」", category.name()),
            next,
            &notice,
            move |settings, next| {
                settings.replace_batch(next, format!("已导入「{}」", category.name()));
                Ok(())
            },
        )
    }

    pub(in crate::settings) fn import_panel(&self, plan: &ImportPlan, cx: &Context<Self>) -> Div {
        let mut tabs = segment_group(cx);
        for (index, title) in ["新增", "冲突", "保留"].into_iter().enumerate() {
            tabs = tabs.child(segment(
                cx,
                format!("merge-section-{index}"),
                format!("{title} {}", plan.counts[index]),
                plan.section == index,
                move |settings| {
                    let preview = settings.share_choice()?;
                    preview.section = index;
                    preview.page = 0;
                    Ok(())
                },
            ));
        }
        let selected = plan
            .entries
            .iter()
            .filter(|item| item.decision != Decision::Skip)
            .count();
        let mut panel = col()
            .gap_3()
            .child(
                row()
                    .flex_wrap()
                    .child(heading(format!("导入 · {}", plan.category.name())))
                    .child(div().flex_1())
                    .child(button(cx, "cancel-share", "取消", |settings| {
                        settings.import_plan = None;
                        Ok(())
                    }))
                    .child(
                        dialog_button(
                            cx,
                            "merge-selected",
                            format!("合并所选 · {selected}"),
                            |settings, dialog| settings.apply_import(false, dialog),
                        )
                        .primary()
                        .disabled(selected == 0),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(tabs)
                    .child(div().flex_1())
                    .when(plan.section == 0 && plan.counts[0] > 0, |line| {
                        line.child(link_btn(cx, "merge-additions", "全选新增", |settings| {
                            for entry in &mut settings.share_choice()?.entries {
                                if entry.section() == 0 {
                                    entry.decision = Decision::Apply;
                                }
                            }
                            Ok(())
                        }))
                    })
                    .when(selected > 0, |line| {
                        line.child(link_btn(cx, "merge-none", "全部跳过", |settings| {
                            for entry in &mut settings.share_choice()?.entries {
                                entry.decision = Decision::Skip;
                            }
                            Ok(())
                        }))
                    }),
            );
        let mut rows = settings_group(cx);
        let page_count = plan.counts[plan.section].div_ceil(PAGE_SIZE);
        if page_count == 0 {
            rows = rows.child(settings_row(cx).child("暂无条目"));
        }
        for (offset, (index, entry)) in plan
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.section() == plan.section)
            .skip(plan.page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .enumerate()
        {
            let mut description = col().flex_1().min_w_0().gap_1().child(entry.label.clone());
            if entry.commands > 0 {
                description = description.child(
                    note(format!("{} 项外部操作 · 导入后停用", entry.commands), cx)
                        .text_color(cx.theme().danger),
                );
            }
            let mut line = settings_row(cx)
                .when(offset > 0, |line| line.border_t_1())
                .flex_wrap()
                .child(description);
            if plan.section != 2 {
                let mut decisions = segment_group(cx);
                for (choice, title) in [
                    (Decision::Skip, "跳过"),
                    (
                        Decision::Apply,
                        if entry.local.is_some() {
                            "替换"
                        } else {
                            "添加"
                        },
                    ),
                    (
                        Decision::Copy,
                        if matches!(entry.item, Item::Rule(..)) {
                            "保留两份 · 副本停用"
                        } else {
                            "保留两份"
                        },
                    ),
                ] {
                    if choice == Decision::Copy && !entry.can_copy() {
                        continue;
                    }
                    decisions = decisions.child(segment(
                        cx,
                        format!("merge-{index}-{title}"),
                        title,
                        entry.decision == choice,
                        move |settings| {
                            let entry = settings
                                .share_choice()?
                                .entries
                                .get_mut(index)
                                .context("条目已变化")?;
                            entry.decision = choice;
                            Ok(())
                        },
                    ));
                }
                line = line.child(decisions);
            }
            rows = rows.child(line);
        }
        panel = panel.child(rows);
        if page_count > 1 {
            panel = panel.child(
                row()
                    .justify_center()
                    .when(plan.page > 0, |line| {
                        line.child(button(cx, "merge-prev", "上一页", |settings| {
                            let preview = settings.share_choice()?;
                            preview.page = preview.page.saturating_sub(1);
                            Ok(())
                        }))
                    })
                    .child(format!("{} / {page_count}", plan.page + 1))
                    .when(plan.page + 1 < page_count, |line| {
                        line.child(button(cx, "merge-next", "下一页", |settings| {
                            settings.share_choice()?.page += 1;
                            Ok(())
                        }))
                    }),
            );
        }
        panel.child(
            row().justify_end().child(
                dialog_button(
                    cx,
                    "replace-category",
                    "整类替换…",
                    |settings, dialog| settings.apply_import(true, dialog),
                )
                .ghost(),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(category: Category, local: &Config, source: &Config) -> Result<ImportPlan> {
        category.import(local, &category.export(source)?)
    }

    #[::core::prelude::v1::test]
    fn selective_merge_skips_unselected_and_disables_external_actions() -> Result<()> {
        let mut local = Config::default();
        let extension = |name: &str| Extension {
            name: name.into(),
            enabled: true,
            actions: vec![Action::PasteSnippet { text: name.into() }],
        };
        local.extensions = vec![extension("本地"), extension("冲突")];
        let mut source = Config::default();
        let mut conflict = extension("冲突");
        conflict.actions = vec![Action::Sequence {
            steps: vec![Action::RunCommand {
                command: "tool.exe".into(),
                hidden: false,
            }],
        }];
        source.extensions = vec![conflict, extension("新增"), extension("跳过")];
        let mut plan = plan(Category::Extensions, &local, &source)?;
        assert_eq!(plan.counts, [2, 1, 1]);
        assert!(plan.merge(&local)?.0 == local);
        plan.entries[0].decision = Decision::Copy;
        plan.entries[1].decision = Decision::Apply;
        let (merged, commands) = plan.merge(&local)?;
        assert_eq!(commands, 1);
        assert_eq!(merged.extensions.len(), 4);
        assert_eq!(&merged.extensions[..2], &local.extensions);
        assert_eq!(merged.extensions[2].name, "冲突 (2)");
        assert!(!merged.extensions[2].enabled);
        assert_eq!(merged.extensions[3], source.extensions[1]);
        let mut expected = local.clone();
        expected.extensions = merged.extensions.clone();
        assert!(merged == expected);
        plan.entries[0].decision = Decision::Apply;
        let (replaced, _) = plan.merge(&local)?;
        assert!(!replaced.extensions[1].enabled);
        assert_eq!(replaced.extensions[0], local.extensions[0]);
        assert_eq!(plan.replacement.extensions.len(), 3);
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn scoped_gestures_preserve_local_membership_and_duplicate_as_disabled() -> Result<()> {
        let mut local = Config::default();
        let original = local.gesture.global_rules[0].clone();
        local.gesture.app_groups.push(GestureAppGroup {
            name: "浏览器".into(),
            match_apps: vec!["msedge.exe".into()],
            ignore_global: false,
            rules: vec![original.clone()],
        });
        let mut source = local.clone();
        let group = &mut source.gesture.app_groups[0];
        group.match_apps = vec!["chrome.exe".into()];
        group.ignore_global = true;
        group.rules[0].name = "新操作".into();
        group.rules[0].actions = vec![Action::RunCommand {
            command: "tool.exe".into(),
            hidden: true,
        }];
        let mut plan = plan(Category::Gestures, &local, &source)?;
        let rule = plan
            .entries
            .iter_mut()
            .find(|item| matches!(item.item, Item::Rule(Some(0), 0)))
            .unwrap();
        rule.decision = Decision::Copy;
        let (merged, commands) = plan.merge(&local)?;
        assert_eq!(commands, 1);
        let group = &merged.gesture.app_groups[0];
        assert_eq!(group.match_apps, ["msedge.exe"]);
        assert!(!group.ignore_global);
        assert_eq!(group.rules[0], original);
        assert!(!group.rules[1].valid);
        assert!(merged.gesture.global_rules == local.gesture.global_rules);
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn selective_pack_cannot_claim_an_unselected_local_binding() -> Result<()> {
        use crate::config::{GesturePack, GesturePackEntry};
        let mut local = Config::default();
        let installed = local.gesture.global_rules[0].clone();
        local.gesture.app_groups = vec![GestureAppGroup {
            name: "本地".into(),
            match_apps: vec!["editor.exe".into()],
            ignore_global: false,
            rules: vec![installed.clone()],
        }];
        let mut source = local.clone();
        source.gesture_packs.push(GesturePackInstall {
            app: "editor.exe".into(),
            pack: GesturePack::Code,
            enabled: true,
            created_group: Some("本地".into()),
            entries: vec![GesturePackEntry {
                installed,
                previous: None,
                created_template: None,
            }],
        });
        let mut preview = plan(Category::Gestures, &local, &source)?;
        for entry in &mut preview.entries {
            if matches!(entry.item, Item::Pack(_)) {
                entry.decision = Decision::Apply;
            }
        }
        assert!(preview.merge(&local).is_err());
        source.gesture.app_groups[0].rules[0].name = "新版".into();
        source.gesture_packs[0].entries[0].installed =
            source.gesture.app_groups[0].rules[0].clone();
        let mut preview = plan(Category::Gestures, &local, &source)?;
        for entry in &mut preview.entries {
            if matches!(entry.item, Item::Rule(Some(0), 0) | Item::Pack(_)) {
                entry.decision = Decision::Apply;
            }
        }
        let (mut merged, _) = preview.merge(&local)?;
        assert_eq!(merged.gesture.app_groups[0].rules[0].name, "新版");
        assert!(merged.gesture_packs[0].created_group.is_none());
        schemes::manage(&mut merged, "editor.exe", GesturePack::Code, None)?;
        assert!(merged == local);
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn identical_external_actions_are_kept_instead_of_false_conflicts() -> Result<()> {
        let mut local = Config::default();
        let command = Action::RunCommand {
            command: "local.exe".into(),
            hidden: false,
        };
        local.gesture.global_rules[0].actions = vec![command.clone()];
        local.radial.pages[0].items[0] = config::item("本机", command.clone());
        local.extensions = vec![Extension {
            name: "本机".into(),
            enabled: true,
            actions: vec![command],
        }];
        for category in [Category::Gestures, Category::Radial, Category::Extensions] {
            let preview = plan(category, &local, &local)?;
            assert_eq!(preview.counts[0], 0);
            assert_eq!(preview.counts[1], 0, "{category:?}");
            assert!(preview.commands > 0);
            assert!(preview.merge(&local)?.0 == local);
        }
        Ok(())
    }

    #[::core::prelude::v1::test]
    fn radial_copy_and_keycap_field_keep_local_settings() -> Result<()> {
        let local = Config::default();
        let mut source = local.clone();
        source.radial.pages[0].items[0] = config::item(
            "新动作",
            Action::OpenUrl {
                url: "https://example.org".into(),
            },
        );
        source.live_echo.size = 128;
        source.live_echo.opacity = 70;
        source.live_echo.mouse = true;
        let mut radial = plan(Category::Radial, &local, &source)?;
        radial
            .entries
            .iter_mut()
            .find(|entry| matches!(entry.item, Item::Page(None, 0)))
            .unwrap()
            .decision = Decision::Copy;
        let (result, commands) = radial.merge(&local)?;
        assert!(commands > 0);
        assert!(result.radial.pages.starts_with(&local.radial.pages));
        let copy = result.radial.pages.last().unwrap();
        assert_ne!(copy.name, source.radial.pages[0].name);
        assert!(copy.items == radial.replacement.radial.pages[0].items);
        let first = serde_json::to_value(&copy.items[0])?;
        assert_eq!(first["disabled"], true);
        assert_eq!(first["action"]["url"], "https://example.org");
        assert!(result.radial.profiles == local.radial.profiles);
        let mut style = plan(Category::Keycaps, &local, &source)?;
        style
            .entries
            .iter_mut()
            .find(|entry| matches!(entry.item, Item::Keycap("size")))
            .unwrap()
            .decision = Decision::Apply;
        let mut expected = local.clone();
        expected.live_echo.size = 128;
        assert!(style.merge(&local)?.0 == expected);
        Ok(())
    }
}
