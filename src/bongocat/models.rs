use crate::config::{PetConfig, PetModel};
use anyhow::{Context, Result, ensure};
use bongocat_model::{
    CommittedModel, InstalledModel, ModelId, ModelPackageLimits, PreparedModel, PresetModelCatalog,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

fn is_model_manifest_name(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".model3.json")
}

fn manifest(root: &Path) -> Result<PathBuf> {
    let mut path = None;
    for file in
        fs::read_dir(root).with_context(|| format!("无法读取桌宠目录 {}", root.display()))?
    {
        let file = file?;
        if is_model_manifest_name(&file.file_name().to_string_lossy()) {
            ensure!(path.is_none(), "桌宠目录中只能有一个 .model3.json 文件");
            path = Some(file.path());
        }
    }
    path.context("桌宠目录中缺少 .model3.json 文件")
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "桌宠模型资源必须是普通文件"
    );
    let limit = ModelPackageLimits::default().maximum_json_bytes;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "桌宠模型资源过大");
    serde_json::from_slice(&bytes).context("桌宠模型资源格式错误")
}

#[derive(Default)]
pub(super) struct AnimationTimes {
    pub motions: BTreeMap<String, Vec<Duration>>,
    pub fade: Duration,
}

impl AnimationTimes {
    pub fn read(model: &CommittedModel) -> Result<Self> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Motion {
            meta: Metadata,
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Metadata {
            duration: f32,
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Expression {
            fade_in_time: Option<f32>,
            fade_out_time: Option<f32>,
        }
        let resource = |file: &str| model.root().join(bongocat_model::path_from_reference(file));
        let mut times = Self::default();
        for group in &model.index().motion_groups {
            let mut durations = Vec::with_capacity(group.motions.len());
            for clip in &group.motions {
                let motion: Motion = read_json(&resource(&clip.file))?;
                durations.push(Duration::try_from_secs_f32(motion.meta.duration)?);
            }
            times.motions.insert(group.name.clone(), durations);
        }
        for item in &model.index().expressions {
            let expression: Expression = read_json(&resource(&item.file))?;
            for fade in [expression.fade_in_time, expression.fade_out_time] {
                times.fade = times
                    .fade
                    .max(Duration::try_from_secs_f32(fade.unwrap_or(1.0))?);
            }
        }
        Ok(times)
    }
}

fn unused_name(base: &str, used: &mut BTreeSet<String>) -> String {
    let mut number = 1;
    loop {
        let name = format!("{base} {number}");
        if used.insert(name.clone()) {
            return name;
        }
        number += 1;
    }
}

fn name_blank_behaviors(document: &mut Value) -> bool {
    let Some(files) = document.get_mut("FileReferences") else {
        return false;
    };
    let mut changed = false;
    if let Some(expressions) = files.get_mut("Expressions").and_then(Value::as_array_mut) {
        let mut used = expressions
            .iter()
            .filter_map(|item| item["Name"].as_str().map(str::to_owned))
            .collect();
        for expression in expressions {
            if expression["Name"]
                .as_str()
                .is_some_and(|name| name.trim().is_empty())
            {
                expression["Name"] = unused_name("表情", &mut used).into();
                changed = true;
            }
        }
    }
    if let Some(motions) = files.get_mut("Motions").and_then(Value::as_object_mut) {
        let mut used = motions.keys().cloned().collect();
        for (name, items) in std::mem::take(motions) {
            let name = if name.trim().is_empty() {
                changed = true;
                unused_name("动作", &mut used)
            } else {
                name
            };
            motions.insert(name, items);
        }
    }
    changed
}

fn copy_package(
    root: &Path,
    target: &Path,
    limits: &mut ModelPackageLimits,
    depth: usize,
) -> Result<()> {
    ensure!(depth <= limits.maximum_directory_depth, "桌宠目录层级过深");
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
            "桌宠兼容副本不支持目录链接或符号链接"
        );
        let dest = target.join(entry.file_name());
        if meta.is_dir() {
            fs::create_dir(&dest)?;
            copy_package(&entry.path(), &dest, limits, depth + 1)?;
        } else {
            ensure!(
                meta.is_file()
                    && meta.len() <= limits.maximum_file_bytes
                    && meta.len() <= limits.maximum_package_bytes
                    && limits.maximum_file_count > 0,
                "桌宠模型文件超出限制"
            );
            limits.maximum_package_bytes -= meta.len();
            limits.maximum_file_count -= 1;
            if !is_model_manifest_name(&entry.file_name().to_string_lossy()) {
                fs::copy(entry.path(), dest)?;
            }
        }
    }
    Ok(())
}

fn local(root: &Path) -> Result<(CommittedModel, Option<TempDir>)> {
    let path = manifest(root)?;
    let mut document = read_json(&path)?;
    let limits = ModelPackageLimits::default();
    let copy = if name_blank_behaviors(&mut document) {
        let directory = tempfile::Builder::new()
            .prefix("mouseinc-model-")
            .tempdir()?;
        ensure!(
            !directory
                .path()
                .canonicalize()?
                .starts_with(root.canonicalize()?),
            "请选择独立的桌宠模型文件夹"
        );
        let mut budget = limits;
        copy_package(root, directory.path(), &mut budget, 0)?;
        let file = path.file_name().context("桌宠模型入口无效")?;
        fs::write(directory.path().join(file), serde_json::to_vec(&document)?)?;
        Some(directory)
    } else {
        None
    };
    let package = copy.as_ref().map_or(root, TempDir::path);
    let model = PreparedModel::prepare(ModelId::parse("custom")?, package, limits)
        .context("桌宠模型校验失败")?;
    Ok((InstalledModel::from_prepared(model).into(), copy))
}

pub(super) fn load(root: &Path, options: &PetConfig) -> Result<(CommittedModel, Option<TempDir>)> {
    if options.model == PetModel::Custom {
        return local(Path::new(&options.custom_model));
    }
    let catalog = PresetModelCatalog::open(root, ModelPackageLimits::default())
        .context("无法打开 BongoCat 模型目录")?;
    let id = options.model.id();
    let model = catalog
        .load(&ModelId::parse(id)?)
        .with_context(|| format!("无法加载 BongoCat 模型 {id}"))?;
    Ok((model, None))
}

#[cfg(any(feature = "settings-ui", test))]
pub(crate) fn import_model(path: &Path) -> Result<String> {
    let path = std::path::absolute(path)?;
    let folder = if path.is_file() {
        ensure!(
            path.file_name()
                .is_some_and(|name| is_model_manifest_name(&name.to_string_lossy())),
            "请选择 .model3.json 文件或模型目录"
        );
        path.parent().context("无法确定桌宠模型目录")?
    } else {
        path.as_path()
    };
    let (model, _package) = local(folder)?;
    super::renderer::validate_model(model)?;
    Ok(folder
        .to_str()
        .context("桌宠模型路径不是有效的 Unicode")?
        .to_owned())
}

#[cfg(test)]
#[test]
fn model_manifest_extension_is_case_insensitive() {
    assert!(is_model_manifest_name("cat.model3.json"));
    assert!(is_model_manifest_name("CAT.MODEL3.JSON"));
    assert!(!is_model_manifest_name("cat.model.json"));
}

#[cfg(any(feature = "settings-ui", test))]
type Behaviors = (Vec<String>, Vec<(String, usize)>);

#[cfg(any(feature = "settings-ui", test))]
pub(crate) fn behaviors(options: &PetConfig) -> Result<Behaviors> {
    let mut document = if options.model == PetModel::Custom {
        read_json(&manifest(Path::new(&options.custom_model))?)?
    } else {
        let entry = format!("{}/cat.model3.json", options.model.id());
        let bytes = super::MODEL_FILES
            .iter()
            .find(|(name, _)| *name == entry)
            .context("缺少预设模型入口")?
            .1;
        serde_json::from_slice(bytes)?
    };
    name_blank_behaviors(&mut document);
    let files = document
        .get("FileReferences")
        .context("桌宠模型缺少资源清单")?;
    let mut expressions = Vec::new();
    if let Some(items) = files["Expressions"].as_array() {
        for item in items {
            expressions.push(
                item["Name"]
                    .as_str()
                    .context("桌宠表情名称无效")?
                    .to_owned(),
            );
        }
    }
    let mut motions = Vec::new();
    if let Some(groups) = files["Motions"].as_object() {
        for (name, items) in groups {
            let items = items.as_array().context("桌宠动作列表无效")?;
            motions.extend((0..items.len()).map(|index| (name.clone(), index)));
        }
    }
    Ok((expressions, motions))
}
