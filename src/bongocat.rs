mod cadence;
mod models;
mod placement;
mod renderer;
mod supervisor;

use crate::{
    config::{Config, PetConfig, PetPosition},
    modules::{ModuleId, pause::PauseState},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    sync::{Mutex, OnceLock},
    thread,
};
use supervisor::Request;

pub(crate) const RENDERER_ARG: &str = "--bongocat-renderer";
const MODEL_FILES: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/bongocat_models.rs"));

#[cfg(any(feature = "settings-ui", test))]
pub(crate) use models::{behaviors, import_model};
#[cfg(feature = "settings-ui")]
pub(crate) use placement::monitors;
pub(crate) use renderer::run;

struct ModelDirectory(PathBuf);

impl ModelDirectory {
    fn path(&self) -> &Path {
        &self.0
    }
}

fn extract_models() -> Result<ModelDirectory> {
    static CACHE_LOCK: Mutex<()> = Mutex::new(());
    let _guard = CACHE_LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("桌宠缓存锁已损坏"))?;
    let local = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?;
    let cache_root = PathBuf::from(local).join("MouseInc-X").join("pet-assets");
    fs::create_dir_all(&cache_root)?;
    let hash = model_hash();
    let cached = cache_root.join(&hash);
    if model_cache_valid(&cached) {
        return Ok(ModelDirectory(cached));
    }

    let staging = tempfile::Builder::new()
        .prefix("pet-assets-")
        .tempdir_in(&cache_root)?;
    for &(name, bytes) in MODEL_FILES {
        let target = staging.path().join(name);
        fs::create_dir_all(target.parent().context("桌宠模型路径无效")?)?;
        fs::write(&target, bytes).with_context(|| format!("无法写入桌宠资源 {name}"))?;
    }
    ensure!(model_cache_valid(staging.path()), "桌宠缓存构建校验失败");

    let backup = cache_root.join(format!(
        ".{hash}.backup-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let moved_existing = cached.exists();
    if moved_existing && let Err(error) = fs::rename(&cached, &backup) {
        if model_cache_valid(&cached) {
            return Ok(ModelDirectory(cached));
        }
        return Err(error).context("移动损坏的桌宠缓存失败");
    }
    if let Err(error) = fs::rename(staging.path(), &cached) {
        if model_cache_valid(&cached) {
            if moved_existing {
                let _ = fs::remove_dir_all(&backup);
            }
            return Ok(ModelDirectory(cached));
        }
        if moved_existing {
            fs::rename(&backup, &cached).context("恢复桌宠缓存失败")?;
        }
        return Err(error).context("发布桌宠缓存失败");
    }
    let _ = staging.keep();
    if moved_existing {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(ModelDirectory(cached))
}

fn model_hash() -> String {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for &(name, bytes) in MODEL_FILES {
            for byte in name.bytes().chain(bytes.iter().copied()) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        format!("{hash:016x}")
    })
    .clone()
}

fn model_cache_valid(directory: &Path) -> bool {
    MODEL_FILES.iter().all(|(name, expected)| {
        fs::read(directory.join(name)).is_ok_and(|actual| actual.as_slice() == *expected)
    })
}

#[cfg(feature = "settings-ui")]
pub(crate) fn cover(model: crate::config::PetModel) -> &'static [u8] {
    let name = format!("{}/resources/cover.png", model.id());
    MODEL_FILES
        .iter()
        .find(|(path, _)| *path == name)
        .expect("构建时已校验模型封面")
        .1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PetCommand {
    Retry,
    Recenter,
    Expression(String),
    Motion { group: String, index: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Session {
    options: PetConfig,
    visible: bool,
    #[serde(default)]
    revision: u64,
}

impl Session {
    fn desired(config: &Config, pause: PauseState) -> Option<Self> {
        if !config.installed(ModuleId::BongoCat)
            || !config.modules[&ModuleId::BongoCat]
            || pause.manual
            || pause.temporary_active()
            || pause.fullscreen_latched
            || pause.practice_owner.is_some()
        {
            return None;
        }
        let mut options = config.pet.clone();
        if config.recording_privacy.is_some() {
            options.keyboard = false;
            options.show_all_pressed_keys = false;
        }
        Some(Self {
            options,
            visible: !(pause.fullscreen && config.fullscreen_pause.hide_bongocat),
            revision: 0,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Placement {
    revision: u64,
    monitor: String,
    position: PetPosition,
    x_percent: u8,
    y_percent: u8,
    scale_percent: u16,
}

impl Placement {
    fn apply(self, options: &mut PetConfig) {
        options.position = self.position;
        options.monitor = self.monitor;
        options.x_percent = self.x_percent;
        options.y_percent = self.y_percent;
        options.scale_percent = self.scale_percent;
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Message {
    Configure(Session),
    Command(PetCommand),
}

enum Report {
    State(u64, Result<bool, String>),
    CommandError(u64, String),
    Moved(Placement),
}

#[derive(Default)]
pub(crate) struct Pet {
    sender: Option<Sender<Request>>,
    desired: Option<Session>,
    revision: u64,
    updates: Option<Receiver<Report>>,
    placement: Option<Placement>,
    worker: Option<thread::JoinHandle<()>>,
    pub running: bool,
    pub error: Option<String>,
}

impl Pet {
    pub fn sync(&mut self, config: &Config, pause: PauseState) -> Result<()> {
        let mut desired = Session::desired(config, pause);
        if let Some(session) = &mut desired {
            session.revision = self.revision;
        }
        if desired == self.desired {
            return Ok(());
        }
        self.configure(desired, false)
    }

    fn configure(&mut self, mut desired: Option<Session>, restart: bool) -> Result<()> {
        if self.sender.is_none() {
            let (sender, requests) = mpsc::channel();
            let (reports, updates) = mpsc::channel();
            self.worker = Some(
                thread::Builder::new()
                    .name("pet-manager".into())
                    .spawn(move || supervisor::supervise(requests, reports))?,
            );
            self.sender = Some(sender);
            self.updates = Some(updates);
        }
        let revision = self.revision.wrapping_add(1);
        if let Some(session) = &mut desired {
            session.revision = revision;
        }
        self.send(Request::Configure(desired.clone(), restart))?;
        self.desired = desired;
        self.revision = revision;
        self.placement = None;
        self.error = None;
        if self.desired.is_none() || restart {
            self.running = false;
        }
        Ok(())
    }

    fn send(&self, request: Request) -> Result<()> {
        self.sender
            .as_ref()
            .context("桌宠设置通道不可用")?
            .send(request)
            .context("桌宠管理线程已退出")
    }

    pub fn command(&mut self, command: PetCommand) -> Result<()> {
        self.refresh();
        let session = self
            .desired
            .as_ref()
            .context("请先开启桌宠并恢复常驻核心")?;
        if command == PetCommand::Retry {
            return self.configure(self.desired.clone(), true);
        }
        ensure!(session.visible, "请先退出全屏以显示桌宠");
        ensure!(self.running, "桌宠尚未启动，请稍后重试");
        self.send(Request::Command(command))
    }

    pub fn refresh(&mut self) {
        let Some(updates) = &self.updates else { return };
        for report in updates.try_iter() {
            match report {
                Report::State(revision, result) if revision == self.revision => {
                    self.running = matches!(result, Ok(true));
                    self.error = result.err();
                }
                Report::Moved(change) if change.revision == self.revision => {
                    self.placement = Some(change);
                }
                Report::CommandError(revision, message) if revision == self.revision => {
                    self.error = Some(message);
                }
                _ => {}
            }
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
        {
            self.worker.take();
            self.sender = None;
            self.updates = None;
            self.running = false;
            self.error = Some("桌宠管理线程已退出，请重试".into());
        }
    }

    pub fn take_placement(&mut self, options: &mut PetConfig) -> bool {
        self.refresh();
        let Some(change) = self.placement.take() else {
            return false;
        };
        let Some(desired) = &self.desired else {
            return false;
        };
        if desired.options != *options || change.revision != self.revision {
            return false;
        }
        change.apply(options);
        desired.options != *options
    }
}

impl Drop for Pet {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("桌宠管理线程异常退出");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{PetModel, PetPosition, validate};
    use bongocat_model::{ModelId, ModelPackageLimits, PresetModelCatalog};

    #[test]
    fn bundled_models_load_without_a_desktop_installation() -> Result<()> {
        let directory = extract_models()?;
        let catalog = PresetModelCatalog::open(directory.path(), ModelPackageLimits::default())?;
        for model in [PetModel::Standard, PetModel::Keyboard, PetModel::Gamepad] {
            let id = ModelId::parse(model.id())?;
            let loaded = catalog.load(&id)?;
            assert_eq!(loaded.id(), &id);
            let options = PetConfig {
                model,
                ..Default::default()
            };
            let (expressions, motions) = behaviors(&options)?;
            assert_eq!(expressions.len(), loaded.index().expressions.len());
            assert_eq!(
                expressions.len() + motions.len(),
                loaded.snapshot().behaviors.len()
            );
            assert!(!expressions.is_empty() && !motions.is_empty());
            #[cfg(feature = "settings-ui")]
            assert!(image::load_from_memory(cover(model)).is_ok());
        }
        Ok(())
    }

    #[test]
    fn local_models_accept_a_directory_or_manifest_and_keep_blank_names_off_disk() -> Result<()> {
        let cached = extract_models()?;
        let directory = tempfile::tempdir()?;
        for (name, _) in MODEL_FILES
            .iter()
            .filter(|(name, _)| name.starts_with("keyboard/"))
        {
            let source = cached.path().join(name);
            let target = directory.path().join(name);
            fs::create_dir_all(target.parent().context("桌宠测试路径无效")?)?;
            fs::copy(source, target)?;
        }
        let folder = directory.path().join("keyboard");
        let entry = folder.join("cat.model3.json");
        assert_eq!(import_model(&folder)?, import_model(&entry)?);
        assert!(import_model(&folder.join("resources/cover.png")).is_err());
        let mut document: serde_json::Value = serde_json::from_slice(&fs::read(&entry)?)?;
        let files = &mut document["FileReferences"];
        files["Expressions"][0]["Name"] = "".into();
        files["Expressions"][1]["Name"] = "表情 1".into();
        let motions = files["Motions"].as_object_mut().unwrap();
        let clips = motions.remove("CAT_motion").unwrap();
        motions.insert(String::new(), clips);
        let input = serde_json::to_vec(&document)?;
        fs::write(&entry, &input)?;
        let options = PetConfig {
            model: PetModel::Custom,
            custom_model: import_model(&entry)?,
            ..Default::default()
        };
        let (model, copy) = models::load(directory.path(), &options)?;
        assert!(copy.is_some());
        let (expressions, motions) = behaviors(&options)?;
        assert_eq!(expressions[0], "表情 2");
        assert!(motions.contains(&("动作 1".into(), 0)));
        assert_eq!(model.index().expressions[0].name, expressions[0]);
        assert_eq!(fs::read(&entry)?, input);
        fs::write(folder.join(&model.index().moc), [])?;
        assert!(import_model(&folder).is_err());
        fs::remove_file(&entry)?;
        options.validate()?;
        assert!(import_model(&folder).is_err());
        assert!(models::load(directory.path(), &options).is_err());
        Ok(())
    }

    #[test]
    fn stale_renderer_changes_cannot_override_new_settings_or_retry() -> Result<()> {
        let (reports, updates) = mpsc::channel();
        let (sender, requests) = mpsc::channel();
        let mut options = PetConfig::default();
        let mut pet = Pet {
            sender: Some(sender),
            updates: Some(updates),
            desired: Some(Session {
                options: options.clone(),
                visible: true,
                revision: 3,
            }),
            revision: 3,
            placement: None,
            worker: None,
            running: false,
            error: None,
        };
        let moved = |revision| {
            Report::Moved(Placement {
                revision,
                monitor: "second".into(),
                position: PetPosition::Free,
                x_percent: 21,
                y_percent: 80,
                scale_percent: 132,
            })
        };
        reports.send(moved(2)).unwrap();
        assert!(!pet.take_placement(&mut options));
        reports.send(moved(3)).unwrap();
        options.scale_percent = 110;
        assert!(!pet.take_placement(&mut options));
        options.scale_percent = 100;
        reports.send(moved(3)).unwrap();
        assert!(pet.take_placement(&mut options));
        assert_eq!(options.scale_percent, 132);
        assert_eq!(options.position, PetPosition::Free);
        pet.command(PetCommand::Retry)?;
        assert!(
            matches!(requests.try_recv()?, Request::Configure(Some(session), true) if session.revision == 4)
        );
        reports.send(Report::State(3, Ok(true))).unwrap();
        pet.refresh();
        assert!(!pet.running);
        Ok(())
    }

    #[test]
    fn legacy_pet_configuration_has_non_disruptive_defaults() -> Result<()> {
        let mut options: PetConfig =
            serde_json::from_str(r#"{"model":"Keyboard","position":"TopLeft"}"#)?;
        assert!(options.gamepad && !options.motion_sound && options.monitor.is_empty());
        options.validate()?;
        options.random_interval_seconds = 0;
        assert!(options.validate().is_err());
        options.random_interval_seconds = 3600;
        options.hover_delay_seconds = 60;
        options.validate()?;
        options.hover_delay_seconds = 61;
        assert!(options.validate().is_err());
        options.hover_delay_seconds = 1;
        options.x_percent = 101;
        assert!(options.validate().is_err());
        Ok(())
    }

    #[test]
    fn session_follows_module_and_pause_state() -> Result<()> {
        let mut config = Config::default();
        let mut pause = PauseState::default();
        let module = ModuleId::BongoCat;
        config.set_installed(module, true)?;
        assert!(Session::desired(&config, pause).is_none());
        config.set_enabled(module, true)?;
        assert!(Session::desired(&config, pause).unwrap().visible);
        pause.fullscreen = true;
        assert!(!Session::desired(&config, pause).unwrap().visible);
        config.fullscreen_pause.hide_bongocat = false;
        assert!(Session::desired(&config, pause).unwrap().visible);
        pause.manual = true;
        assert!(Session::desired(&config, pause).is_none());
        pause.manual = false;
        pause.set_practice(Some(1));
        assert!(Session::desired(&config, pause).is_none());
        pause.set_practice(None);
        config.set_installed(module, false)?;
        assert!(Session::desired(&config, pause).is_none());
        Ok(())
    }

    #[test]
    fn recording_privacy_disables_only_runtime_pet_keys() -> Result<()> {
        let mut config = Config::default();
        config.set_installed(ModuleId::BongoCat, true)?;
        config.set_enabled(ModuleId::BongoCat, true)?;
        config.pet.keyboard = true;
        config.pet.show_all_pressed_keys = true;
        let original = config.pet.clone();
        config.recording_privacy = Some(Default::default());
        let session = Session::desired(&config, PauseState::default()).unwrap();
        assert!(session.visible);
        assert!(!session.options.keyboard);
        assert!(!session.options.show_all_pressed_keys);
        assert_eq!(config.pet, original);
        config.recording_privacy = None;
        assert_eq!(
            Session::desired(&config, PauseState::default())
                .unwrap()
                .options,
            original
        );
        Ok(())
    }

    #[test]
    fn pet_preferences_roundtrip_and_reject_invalid_values() -> Result<()> {
        let base = Config::default();
        let mut config = base.clone();
        config.pet.position = PetPosition::TopLeft;
        config.pet.opacity_percent = 62;
        config.pet.keyboard = false;
        validate(&config)?;
        let restored: Config = serde_json::from_slice(&serde_json::to_vec(&config)?)?;
        assert_eq!(config.pet, restored.pet);
        let diff = crate::config::diff::compute_diff(&base, &config);
        assert_eq!(diff.len(), 3);
        assert!(diff.iter().any(|entry| entry.field.ends_with("键盘响应")));
        config.pet.opacity_percent = 0;
        assert!(validate(&config).is_err());
        config.pet = PetConfig {
            maximum_fps: 241,
            ..Default::default()
        };
        assert!(validate(&config).is_err());
        config.pet = PetConfig {
            scale_percent: 401,
            ..Default::default()
        };
        assert!(validate(&config).is_err());
        config.pet = PetConfig {
            hide_on_idle_delay_seconds: 601,
            ..Default::default()
        };
        assert!(validate(&config).is_err());
        Ok(())
    }
}
