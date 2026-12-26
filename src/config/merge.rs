use super::Config;
use anyhow::{Result, bail, ensure};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub fn merge_changes(base: &Config, edited: &Config, current: &Config) -> Result<Config> {
    merge_config(base, edited, current, None)
}

#[cfg(any(feature = "settings-ui", test))]
pub fn resolve_changes(
    base: &Config,
    edited: &Config,
    current: &Config,
    prefer_local: bool,
) -> Result<Config> {
    merge_config(base, edited, current, Some(prefer_local))
}

pub(crate) fn normalized_snapshot(config: &Config) -> Result<Value> {
    let mut value = serde_json::to_value(config)?;
    if value.get("pet").is_none() {
        value["pet"] = serde_json::to_value(&config.pet)?;
    }
    if value.get("pet_library").is_none() {
        value["pet_library"] = serde_json::to_value(&config.pet_library)?;
    }
    for key in ["scenarios", "displays", "window_layouts", "layout_displays"] {
        if value.get(key).is_none() {
            value[key] = Value::Object(Default::default());
        }
    }
    Ok(value)
}

fn merge_config(
    base: &Config,
    edited: &Config,
    current: &Config,
    preference: Option<bool>,
) -> Result<Config> {
    if base == edited || current == edited {
        return Ok(current.clone());
    }
    if base == current {
        return Ok(edited.clone());
    }
    let merged = merge(
        "",
        Some(&normalized_snapshot(base)?),
        Some(&normalized_snapshot(edited)?),
        Some(&normalized_snapshot(current)?),
        preference,
    )?;
    Ok(serde_json::from_value(
        merged.ok_or_else(|| anyhow::anyhow!("无法合并配置"))?,
    )?)
}

fn merge(
    path: &str,
    base: Option<&Value>,
    edited: Option<&Value>,
    current: Option<&Value>,
    preference: Option<bool>,
) -> Result<Option<Value>> {
    if edited == base || edited == current {
        return Ok(current.cloned());
    }
    if current == base {
        return Ok(edited.cloned());
    }
    if !path.starts_with("layout_displays.")
        && let (Some(Value::Object(old)), Some(Value::Object(local)), Some(Value::Object(remote))) =
            (base, edited, current)
    {
        let mut result = remote.clone();
        for key in old.keys().chain(local.keys()).collect::<BTreeSet<_>>() {
            if old.get(key) == local.get(key) {
                continue;
            }
            let field = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            match merge(
                &field,
                old.get(key),
                local.get(key),
                remote.get(key),
                preference,
            )? {
                Some(value) => {
                    result.insert(key.clone(), value);
                }
                None => {
                    result.remove(key);
                }
            }
        }
        return Ok(Some(Value::Object(result)));
    }
    if matches!(path, "gesture.global_rules" | "gesture.templates")
        && let (Some(Value::Array(old)), Some(Value::Array(local)), Some(Value::Array(remote))) =
            (base, edited, current)
    {
        return merge_gestures(path, old, local, remote, preference).map(Some);
    }
    if let Some(local) = preference {
        return Ok(if local { edited } else { current }.cloned());
    }
    bail!("配置冲突 · {path} 已在其他入口修改，请选择保留的版本")
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct GestureKey {
    sign: String,
    occurrence: usize,
}

fn keyed(rows: &[Value]) -> Result<BTreeMap<GestureKey, &Value>> {
    let mut map = BTreeMap::new();
    let mut occurrences = BTreeMap::<&str, usize>::new();
    for row in rows {
        let sign = row["sign"].as_str().unwrap_or_default();
        ensure!(!sign.is_empty(), "手势标识为空，无法合并");
        let occurrence = occurrences.entry(sign).or_default();
        map.insert(
            GestureKey {
                sign: sign.to_owned(),
                occurrence: *occurrence,
            },
            row,
        );
        *occurrence += 1;
    }
    Ok(map)
}

fn ordered_keys(rows: &[Value]) -> Result<Vec<GestureKey>> {
    let mut occurrences = BTreeMap::<&str, usize>::new();
    rows.iter()
        .map(|row| {
            let sign = row["sign"].as_str().unwrap_or_default();
            ensure!(!sign.is_empty(), "手势标识为空，无法合并");
            let occurrence = occurrences.entry(sign).or_default();
            let key = GestureKey {
                sign: sign.to_owned(),
                occurrence: *occurrence,
            };
            *occurrence += 1;
            Ok(key)
        })
        .collect()
}

fn merge_gestures(
    path: &str,
    base: &[Value],
    edited: &[Value],
    current: &[Value],
    preference: Option<bool>,
) -> Result<Value> {
    let old = keyed(base)?;
    let local = keyed(edited)?;
    let remote = keyed(current)?;
    let previous = ordered_keys(base)?;
    let shared: BTreeSet<_> = previous
        .iter()
        .filter(|key| local.contains_key(*key) && remote.contains_key(*key))
        .cloned()
        .collect();
    let order = |rows: &[Value]| -> Result<Vec<GestureKey>> {
        Ok(ordered_keys(rows)?
            .into_iter()
            .filter(|key| shared.contains(key))
            .collect())
    };
    let previous = previous
        .into_iter()
        .filter(|key| shared.contains(key))
        .collect::<Vec<_>>();
    let ours = order(edited)?;
    let theirs = order(current)?;
    let order_conflict = ours != previous && theirs != previous && ours != theirs;
    ensure!(
        !order_conflict || preference.is_some(),
        "配置冲突 · {path} 的顺序已更改"
    );
    let local_order = if order_conflict {
        preference == Some(true)
    } else {
        ours != previous
    };
    let (primary, secondary) = if local_order {
        (edited, current)
    } else {
        (current, edited)
    };
    let primary_keys = ordered_keys(primary)?;
    let secondary_keys = ordered_keys(secondary)?;
    let mut merged = BTreeMap::new();
    for (key, _) in primary_keys
        .iter()
        .cloned()
        .zip(primary)
        .chain(secondary_keys.iter().cloned().zip(secondary))
    {
        if merged.contains_key(&key) {
            continue;
        }
        if let Some(value) = merge(
            &format!("{path}.{}.{}", key.sign, key.occurrence),
            old.get(&key).copied(),
            local.get(&key).copied(),
            remote.get(&key).copied(),
            preference,
        )? {
            merged.insert(key, value);
        }
    }
    let mut result: Vec<GestureKey> = primary_keys
        .into_iter()
        .filter(|key| merged.contains_key(key))
        .collect();
    for (index, key) in secondary_keys.iter().enumerate() {
        if result.contains(key) || !merged.contains_key(key) {
            continue;
        }
        let next = secondary_keys[index + 1..]
            .iter()
            .find_map(|next| result.iter().position(|existing| existing == next));
        let insertion = next.or_else(|| {
            secondary_keys[..index]
                .iter()
                .rev()
                .find_map(|previous| result.iter().position(|existing| existing == previous))
                .map(|previous| previous + 1)
        });
        if let Some(index) = insertion {
            result.insert(index, key.clone());
        } else {
            result.push(key.clone());
        }
    }
    Ok(Value::Array(
        result
            .into_iter()
            .filter_map(|key| merged.remove(&key))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ThemeAppearance, load, save, save_changes};

    #[test]
    fn display_combinations_merge_per_layout_but_never_per_monitor() -> Result<()> {
        let mut base = Config::default();
        let name = "写作.区";
        base.layout_displays
            .insert(name.into(), BTreeMap::from([("A".into(), "1".into())]));
        let mut local = base.clone();
        local
            .layout_displays
            .get_mut(name)
            .unwrap()
            .insert("B".into(), "2".into());
        let mut remote = base.clone();
        remote
            .layout_displays
            .insert("阅读".into(), base.layout_displays[name].clone());
        let merged = merge_changes(&base, &local, &remote)?;
        assert_eq!(merged.layout_displays[name], local.layout_displays[name]);
        assert!(merged.layout_displays.contains_key("阅读"));
        remote
            .layout_displays
            .get_mut(name)
            .unwrap()
            .insert("C".into(), "3".into());
        assert!(merge_changes(&base, &local, &remote).is_err());
        for prefer_local in [true, false] {
            let merged = resolve_changes(&base, &local, &remote, prefer_local)?;
            let expected = if prefer_local { &local } else { &remote };
            assert_eq!(merged.layout_displays[name], expected.layout_displays[name]);
            assert!(merged.layout_displays.contains_key("阅读"));
        }
        Ok(())
    }

    #[test]
    fn stale_edits_keep_other_fields_and_reject_same_field_conflicts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("MouseInc-X.json");
        let base = Config::default();
        save(&path, &base)?;
        let mut remote = base.clone();
        remote.theme.appearance = ThemeAppearance::Dark;
        remote.pet.scale_percent = 125;
        remote.gesture.global_rules[0].name = "保留外部名称".into();
        save_changes(&path, &base, &remote)?;
        let mut local = base.clone();
        local.pet.opacity_percent = 75;
        local.gesture.global_rules[1].name = "本地名称".into();
        let saved = save_changes(&path, &base, &local)?;
        assert_eq!(saved.pet.scale_percent, 125);
        assert_eq!(saved.pet.opacity_percent, 75);
        assert_eq!(saved.theme.appearance, ThemeAppearance::Dark);
        assert_eq!(saved.gesture.global_rules[0].name, "保留外部名称");
        assert_eq!(saved.gesture.global_rules[1].name, "本地名称");
        local.pet.scale_percent = 150;
        assert!(save_changes(&path, &base, &local).is_err());
        for (prefer_local, scale) in [(true, 150), (false, 125)] {
            let merged = super::super::resolve_changes(&base, &local, &remote, prefer_local)?;
            assert_eq!(merged.pet.scale_percent, scale);
            assert_eq!(merged.pet.opacity_percent, 75);
            assert_eq!(merged.theme.appearance, ThemeAppearance::Dark);
        }
        assert!(load(&path)? == saved);
        Ok(())
    }

    #[test]
    fn conflict_resolution_handles_disabled_rules_with_duplicate_signs() -> Result<()> {
        let mut base = Config::default();
        base.gesture.global_rules[0].valid = false;
        let mut duplicate = base.gesture.global_rules[0].clone();
        duplicate.name = "停用的重复手势".into();
        base.gesture.global_rules.push(duplicate);

        let mut local = base.clone();
        local.gesture.global_rules[0].name = "本地手势".into();
        let mut remote = base.clone();
        remote.gesture.global_rules[0].name = "外部手势".into();
        remote.theme.appearance = ThemeAppearance::Dark;

        let mut unrelated = base.clone();
        unrelated.gesture.global_rules[1].name = "更新停用规则".into();
        let merged = merge_changes(&base, &unrelated, &remote)?;
        assert_eq!(merged.gesture.global_rules[0].name, "外部手势");
        assert_eq!(merged.gesture.global_rules[1].name, "更新停用规则");

        assert!(merge_changes(&base, &local, &remote).is_err());
        for (prefer_local, name) in [(true, "本地手势"), (false, "外部手势")] {
            let resolved = super::super::resolve_changes(&base, &local, &remote, prefer_local)?;
            assert_eq!(resolved.gesture.global_rules[0].name, name);
            assert_eq!(
                resolved.gesture.global_rules[1],
                base.gesture.global_rules[1]
            );
            assert_eq!(resolved.theme.appearance, ThemeAppearance::Dark);
        }
        Ok(())
    }

    #[test]
    fn independent_rule_edits_keep_their_order_during_merge() -> Result<()> {
        let base = Config::default();
        let mut local = base.clone();
        local.gesture.global_rules.remove(1);
        let mut remote = base.clone();
        remote.gesture.global_rules[0].name = "外部名称".into();
        remote
            .gesture
            .global_rules
            .push(crate::config::GestureRule {
                sign: "LEFT-RIGHT".into(),
                name: "外部新增".into(),
                valid: false,
                actions: vec![],
            });

        let merged = merge_changes(&base, &local, &remote)?;
        let mut expected = remote;
        expected.gesture.global_rules.remove(1);
        assert_eq!(merged.gesture.global_rules, expected.gesture.global_rules);
        Ok(())
    }
}
