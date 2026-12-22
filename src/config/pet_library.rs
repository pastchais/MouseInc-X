use super::{Config, ModuleId, PetConfig, PetModel};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PetLibrary {
    pub custom_models: BTreeSet<String>,
    pub preferences: BTreeMap<String, PetConfig>,
    pub presets: BTreeMap<String, PetConfig>,
    pub selected: Option<String>,
    pub scenarios: BTreeMap<String, String>,
}

fn model_key(model: PetModel, path: &str) -> &str {
    if model == PetModel::Custom {
        path
    } else {
        model.id()
    }
}

fn check_model_path(path: &str) -> Result<()> {
    ensure!(
        std::path::Path::new(path).is_absolute() && !path.contains('\0'),
        "本地模型目录无效"
    );
    Ok(())
}

fn check_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && name.trim() == name && !name.chars().any(char::is_control),
        "请填写有效的桌宠预设名称"
    );
    Ok(())
}

impl PetLibrary {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub(super) fn validate(&self, config: &Config) -> Result<()> {
        for path in &self.custom_models {
            check_model_path(path)?;
        }
        for (key, options) in &self.preferences {
            ensure!(
                model_key(options.model, &options.custom_model) == key,
                "桌宠模型与偏好不匹配"
            );
        }
        for name in self.presets.keys() {
            check_name(name)?;
        }
        for options in self
            .presets
            .values()
            .chain(self.preferences.values())
            .chain([&config.pet])
        {
            options.validate()?;
            if options.model == PetModel::Custom {
                ensure!(
                    self.custom_models.contains(&options.custom_model),
                    "本地桌宠模型未添加"
                );
            }
        }
        if let Some(selected) = &self.selected {
            ensure!(
                self.presets.contains_key(selected),
                "找不到桌宠预设「{selected}」"
            );
        }
        for (scenario, preset) in &self.scenarios {
            ensure!(
                config
                    .scenarios
                    .get(scenario)
                    .is_some_and(|switches| switches.contains_key(&ModuleId::BongoCat))
                    && self.presets.contains_key(preset),
                "场景「{scenario}」的桌宠预设无效"
            );
        }
        Ok(())
    }
}

#[cfg(any(feature = "settings-ui", test))]
impl Config {
    fn activate_pet(&mut self, options: PetConfig) {
        let previous = std::mem::replace(&mut self.pet, options);
        let old_key = model_key(previous.model, &previous.custom_model);
        let new_key = model_key(self.pet.model, &self.pet.custom_model);
        if old_key != new_key {
            self.pet_library
                .preferences
                .insert(old_key.to_owned(), previous);
            self.pet_library.preferences.remove(new_key);
        }
    }

    pub fn switch_pet_model(&mut self, model: PetModel, path: &str) {
        let key = model_key(model, path);
        if model_key(self.pet.model, &self.pet.custom_model) == key {
            return;
        }
        let options = self
            .pet_library
            .preferences
            .get(key)
            .cloned()
            .unwrap_or_else(|| PetConfig {
                model,
                custom_model: path.to_owned(),
                ..self.pet.clone()
            });
        self.activate_pet(options);
    }

    pub fn relocate_pet_model(&mut self, old: &str, path: &str) -> Result<()> {
        check_model_path(path)?;
        let library = &mut self.pet_library;
        ensure!(library.custom_models.contains(old), "找不到原本地模型");
        ensure!(old != path, "请选择新的模型目录");
        ensure!(
            !library.custom_models.contains(path),
            "目标目录已添加，请选择其他模型目录"
        );
        library.custom_models.remove(old);
        library.custom_models.insert(path.to_owned());
        if let Some(mut options) = library.preferences.remove(old) {
            path.clone_into(&mut options.custom_model);
            library.preferences.insert(path.to_owned(), options);
        }
        for options in library.presets.values_mut().chain([&mut self.pet]) {
            if options.custom_model == old {
                path.clone_into(&mut options.custom_model);
            }
        }
        Ok(())
    }

    pub fn remove_pet_model(&mut self, path: &str) -> Result<()> {
        if let Some((name, _)) = self
            .pet_library
            .presets
            .iter()
            .find(|(_, pet)| pet.custom_model == path)
        {
            anyhow::bail!("预设「{name}」正在使用此模型，请先更换模型或删除该预设");
        }
        ensure!(
            self.pet_library.custom_models.contains(path),
            "找不到本地模型"
        );
        if self.pet.custom_model == path {
            self.switch_pet_model(PetModel::Standard, "");
        }
        self.pet_library.preferences.remove(path);
        self.pet_library.custom_models.remove(path);
        Ok(())
    }

    pub fn select_pet_preset(&mut self, name: &str) -> Result<()> {
        let options = self
            .pet_library
            .presets
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("找不到桌宠预设「{name}」"))?;
        self.activate_pet(options.clone());
        self.pet_library.selected = Some(name.to_owned());
        Ok(())
    }

    pub fn save_pet_preset(&mut self, name: &str, overwrite: bool) -> Result<()> {
        check_name(name)?;
        ensure!(
            overwrite == self.pet_library.presets.contains_key(name),
            "请检查预设名称是否重复或已删除"
        );
        self.pet.validate()?;
        self.pet_library
            .presets
            .insert(name.to_owned(), self.pet.clone());
        self.pet_library.selected = Some(name.to_owned());
        Ok(())
    }

    pub fn rename_pet_preset(&mut self, old: &str, name: &str) -> Result<()> {
        check_name(name)?;
        ensure!(
            !self.pet_library.presets.contains_key(name),
            "桌宠预设名称重复"
        );
        let options = self
            .pet_library
            .presets
            .remove(old)
            .ok_or_else(|| anyhow::anyhow!("预设已删除"))?;
        self.pet_library.presets.insert(name.to_owned(), options);
        if self.pet_library.selected.as_deref() == Some(old) {
            self.pet_library.selected = Some(name.to_owned());
        }
        for reference in self.pet_library.scenarios.values_mut() {
            if reference == old {
                name.clone_into(reference);
            }
        }
        Ok(())
    }

    pub fn delete_pet_preset(&mut self, name: &str, replacement: Option<&str>) -> Result<()> {
        if let Some(next) = replacement {
            ensure!(
                name != next && self.pet_library.presets.contains_key(next),
                "请选择其他预设"
            );
        }
        ensure!(
            self.pet_library.presets.remove(name).is_some(),
            "预设已删除"
        );
        if self.pet_library.selected.as_deref() == Some(name) {
            self.pet_library.selected = None;
        }
        self.pet_library.scenarios.retain(|_, reference| {
            if reference != name {
                return true;
            }
            if let Some(next) = replacement {
                next.clone_into(reference);
                return true;
            }
            false
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::validate;

    #[test]
    fn relocation_preserves_current_preferences_presets_and_scene_in_one_undo() -> Result<()> {
        let mut config = Config::default();
        config.set_installed(ModuleId::BongoCat, true)?;
        let old = "D:/旧目录/小猫";
        let new = "E:/模型/小猫";
        config.pet_library.custom_models.insert(old.into());
        config.switch_pet_model(PetModel::Custom, old);
        config.pet.scale_percent = 80;
        config.save_pet_preset("直播", false)?;
        config.pet.scale_percent = 120;
        config.save_pet_preset("工作", false)?;
        config.pet.scale_percent = 150;
        config
            .scenarios
            .insert("上班".into(), [(ModuleId::BongoCat, true)].into());
        config
            .pet_library
            .scenarios
            .insert("上班".into(), "工作".into());
        for active in [true, false] {
            if !active {
                config.switch_pet_model(PetModel::Keyboard, "");
            }
            let mut relocated = config.clone();
            relocated.relocate_pet_model(old, new)?;
            validate(&relocated)?;
            let library = &relocated.pet_library;
            assert_eq!(library.custom_models, [new.to_owned()].into());
            assert_eq!(library.selected.as_deref(), Some("工作"));
            assert_eq!(library.scenarios, config.pet_library.scenarios);
            assert_eq!(library.presets["直播"].custom_model, new);
            assert_eq!(library.presets["直播"].scale_percent, 80);
            assert_eq!(library.presets["工作"].custom_model, new);
            assert_eq!(library.presets["工作"].scale_percent, 120);
            assert!(!library.preferences.contains_key(old));
            if active {
                assert_eq!(relocated.pet.custom_model, new);
                assert_eq!(relocated.pet.scale_percent, 150);
            } else {
                assert_eq!(relocated.pet, config.pet);
                assert_eq!(library.preferences[new].custom_model, new);
                assert_eq!(library.preferences[new].scale_percent, 150);
            }
            let undone = crate::config::merge_changes(&relocated, &config, &relocated)?;
            assert!(undone == config);
        }
        Ok(())
    }

    #[test]
    fn relocation_rejects_invalid_and_duplicate_targets_without_mutation() {
        let mut config = Config::default();
        let old = "D:/猫";
        let other = "D:/狗";
        config.pet_library.custom_models = [old.to_owned(), other.to_owned()].into();
        config.switch_pet_model(PetModel::Custom, old);
        let original = config.clone();
        for target in ["", "relative", old, other] {
            assert!(config.relocate_pet_model(old, target).is_err());
            assert!(config == original);
        }
        assert!(config.relocate_pet_model("D:/不存在", "D:/新").is_err());
        assert!(config == original);
    }

    #[test]
    fn local_models_can_be_reassigned_and_removed_without_dangling_presets() -> Result<()> {
        let mut config = Config::default();
        let folder = tempfile::tempdir()?;
        let path = folder.path().to_str().unwrap();
        config.pet_library.custom_models.insert(path.into());
        config.switch_pet_model(PetModel::Custom, path);
        config.save_pet_preset("直播", false)?;
        let original = config.clone();
        assert!(config.remove_pet_model(path).is_err());
        assert!(config == original);
        config.switch_pet_model(PetModel::Keyboard, "");
        assert_eq!(config.pet_library.selected.as_deref(), Some("直播"));
        config.save_pet_preset("直播", true)?;
        config.switch_pet_model(PetModel::Custom, path);
        config.remove_pet_model(path)?;
        assert_eq!(config.pet.model, PetModel::Standard);
        assert!(config.pet_library.custom_models.is_empty());
        assert!(!config.pet_library.preferences.contains_key(path));
        assert!(folder.path().is_dir());
        assert!(config.remove_pet_model(path).is_err());
        validate(&config)
    }

    #[test]
    fn models_and_scenario_presets_round_trip_and_uninstall() -> Result<()> {
        let mut config = Config::default();
        config.set_installed(ModuleId::BongoCat, true)?;
        config.pet.show_all_pressed_keys = true;
        config.switch_pet_model(PetModel::Gamepad, "");
        config.pet.show_all_pressed_keys = false;
        config.save_pet_preset("手柄", false)?;
        config.switch_pet_model(PetModel::Standard, "");
        assert!(config.pet.show_all_pressed_keys);
        config.save_pet_preset("普通", false)?;
        config
            .scenarios
            .insert("直播".into(), [(ModuleId::BongoCat, true)].into());
        config
            .pet_library
            .scenarios
            .insert("直播".into(), "手柄".into());
        config.rename_pet_preset("手柄", "游戏")?;
        assert_eq!(config.pet_library.scenarios["直播"], "游戏");
        let mut restored: Config = serde_json::from_slice(&serde_json::to_vec(&config)?)?;
        validate(&restored)?;
        restored.select_pet_preset("游戏")?;
        assert!(!restored.pet.show_all_pressed_keys);
        restored.delete_pet_preset("游戏", Some("普通"))?;
        assert_eq!(restored.pet_library.scenarios["直播"], "普通");
        restored.set_installed(ModuleId::BongoCat, false)?;
        assert!(restored.pet_library.scenarios.is_empty());
        validate(&restored)
    }
}
