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
    let snapshot = |config: &Config| -> Result<Value> {
        let mut value = serde_json::to_value(config)?;
        value["pet"] = serde_json::to_value(&config.pet)?;
        value["pet_library"] = serde_json::to_value(&config.pet_library)?;
        value["scenarios"] = serde_json::to_value(&config.scenarios)?;
        value["displays"] = serde_json::to_value(&config.displays)?;
        Ok(value)
    };
    let merged = merge(
        "",
        Some(&snapshot(base)?),
        Some(&snapshot(edited)?),
        Some(&snapshot(current)?),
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
    if let (Some(Value::Object(old)), Some(Value::Object(local)), Some(Value::Object(remote))) =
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

fn keyed(rows: &[Value]) -> Result<BTreeMap<&str, &Value>> {
    let mut map = BTreeMap::new();
    for row in rows {
        let sign = row["sign"].as_str().unwrap_or_default();
        ensure!(
            !sign.is_empty() && map.insert(sign, row).is_none(),
            "手势标识不唯一，无法合并"
        );
    }
    Ok(map)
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
    let order = |rows: &[Value]| {
        rows.iter()
            .filter_map(|row| {
                let sign = row["sign"].as_str()?;
                (old.contains_key(sign) && local.contains_key(sign) && remote.contains_key(sign))
                    .then(|| sign.to_owned())
            })
            .collect::<Vec<_>>()
    };
    let previous = order(base);
    let ours = order(edited);
    let theirs = order(current);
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
    let sequence = if local_order {
        edited.iter().chain(current)
    } else {
        current.iter().chain(edited)
    };
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    for row in sequence {
        let sign = row["sign"].as_str().unwrap_or_default();
        if seen.insert(sign)
            && let Some(value) = merge(
                &format!("{path}.{sign}"),
                old.get(sign).copied(),
                local.get(sign).copied(),
                remote.get(sign).copied(),
                preference,
            )?
        {
            rows.push(value);
        }
    }
    Ok(Value::Array(rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ThemeAppearance, load, save, save_changes};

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
}
