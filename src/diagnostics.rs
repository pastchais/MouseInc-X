use crate::modules::ModuleId;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, mpsc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const LIMIT: u64 = 1024 * 1024;
const WEEK: u64 = 7 * 86400;
const OPTIONS_TTL: Duration = Duration::from_secs(2);
const LOG_QUEUE_CAP: usize = 256;
const FILES: [&str; 5] = [
    "runtime.jsonl",
    "runtime.1.jsonl",
    "runtime.2.jsonl",
    "runtime.3.jsonl",
    "runtime.4.jsonl",
];

static OPTIONS_CACHE: Mutex<Option<(Instant, LogOptions)>> = Mutex::new(None);

fn cached_log_options() -> Result<LogOptions> {
    let now = Instant::now();
    if let Ok(guard) = OPTIONS_CACHE.lock()
        && let Some((at, ref opts)) = *guard
        && now.duration_since(at) <= OPTIONS_TTL
    {
        return Ok(opts.clone());
    }
    let opts: LogOptions = load("logging.json")?;
    if let Ok(mut guard) = OPTIONS_CACHE.lock() {
        *guard = Some((now, opts.clone()));
    }
    Ok(opts)
}

#[cfg(feature = "settings-ui")]
fn invalidate_options_cache() {
    if let Ok(mut guard) = OPTIONS_CACHE.lock() {
        *guard = None;
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn root() -> Result<PathBuf> {
    crate::config::storage::active_data_root()
}

pub fn directory() -> Result<PathBuf> {
    let dir = root()?.join("logs");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn load<T: DeserializeOwned + Default>(name: &str) -> Result<T> {
    let path = root()?.join(name);
    if !path.try_exists()? {
        return Ok(T::default());
    }
    serde_json::from_slice(&fs::read(path)?).with_context(|| format!("无法解析 {name}"))
}

#[cfg(feature = "settings-ui")]
pub fn store(name: &str, value: &impl Serialize) -> Result<()> {
    let dir = root()?;
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut file, value)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name))?;
    if name == "logging.json" {
        invalidate_options_cache();
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LogOptions {
    pub installed: bool,
    pub enabled: bool,
    pub until: u64,
}
impl Default for LogOptions {
    fn default() -> Self {
        Self {
            installed: true,
            enabled: true,
            until: 0,
        }
    }
}

// Only enumerated reasons and numeric fields cross the diagnostic boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Event {
    StartupFailed,
    Panic,
    CoreStarted,
    DispatchFailed,
    PipeFailed,
    SettingsOpened,
    SettingsFailed,
    ConfigLoaded,
    ConfigSaved,
    ConfigReadFailed,
    ConfigWriteFailed,
    ModuleStarted(ModuleId),
    ModuleStopped(ModuleId),
    ModuleFailed(ModuleId),
    HotkeyConflict,
    VolumeEndpointFailed,
    VolumeEndpointChanged,
    VolumeReadFailed,
    VolumeUnchanged,
    VolumeVerifyTimeout,
    VolumeSoundInvalid,
    VolumePlayFailed,
    VolumeNoSession,
    VolumeCancelled,
    VolumePlayStarted,
    VolumeReadback {
        mode: crate::config::VolumeOsdMode,
        elapsed_ms: u32,
    },
    GestureMatched,
    GestureUnbound,
    GestureTrial,
    UpdateCheck,
    UpdateFailed,
    UpdateVerified,
    Updated,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Level {
    Error,
    Warning,
    Info,
    Diagnostic,
}

impl Event {
    fn level(self) -> Level {
        use Event::*;
        match self {
            StartupFailed | Panic | DispatchFailed | PipeFailed | SettingsFailed
            | ConfigReadFailed | ConfigWriteFailed | ModuleFailed(_) | UpdateFailed => Level::Error,
            VolumeEndpointFailed | VolumeReadFailed | VolumeSoundInvalid | VolumePlayFailed => {
                Level::Error
            }
            HotkeyConflict | VolumeVerifyTimeout => Level::Warning,
            GestureMatched
            | GestureUnbound
            | GestureTrial
            | ConfigLoaded
            | VolumeEndpointChanged
            | VolumeUnchanged
            | VolumeNoSession
            | VolumeCancelled
            | VolumePlayStarted
            | VolumeReadback { .. } => Level::Diagnostic,
            _ => Level::Info,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Entry {
    unix_seconds: u64,
    pid: u32,
    level: Level,
    event: Event,
    count: u64,
}

#[derive(Default)]
struct Counts(BTreeMap<Event, (u64, u64)>);
impl Counts {
    fn count(&mut self, event: Event, time: u64) -> Option<u64> {
        let (last, repeats) = self.0.entry(event).or_default();
        if time.saturating_sub(*last) < 30 && *last != 0 {
            *repeats += 1;
            return None;
        }
        *last = time;
        Some(std::mem::take(repeats) + 1)
    }
}

fn lock(dir: &Path) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(".lock"))?;
    file.lock()?;
    Ok(file)
}

fn rotate(dir: &Path, bytes: u64, time: u64, clear: bool) -> Result<()> {
    for (i, name) in FILES.iter().enumerate() {
        let path = dir.join(name);
        if !path.try_exists()? {
            continue;
        }
        let modified = path
            .metadata()?
            .modified()?
            .duration_since(UNIX_EPOCH)?
            .as_secs();
        if (clear && i > 0) || time.saturating_sub(modified) >= WEEK {
            fs::remove_file(path)?;
        }
    }
    let active = dir.join(FILES[0]);
    if active.try_exists()? && active.metadata()?.len() + bytes > LIMIT {
        for pair in FILES.windows(2).rev() {
            let source = dir.join(pair[0]);
            if source.try_exists()? {
                fs::rename(source, dir.join(pair[1]))?;
            }
        }
    }
    Ok(())
}

fn write(event: Event, time: u64) -> Result<()> {
    static COUNTS: Mutex<Counts> = Mutex::new(Counts(BTreeMap::new()));
    let level = event.level();
    let options = cached_log_options()?;
    if !options.installed
        || !options.enabled
        || (level == Level::Diagnostic && options.until <= time)
    {
        return Ok(());
    }
    let count = if matches!(level, Level::Error | Level::Warning) {
        let Some(count) = COUNTS
            .lock()
            .map_err(|_| anyhow::anyhow!("日志计数器异常"))?
            .count(event, time)
        else {
            return Ok(());
        };
        count
    } else {
        1
    };
    let mut line = serde_json::to_vec(&Entry {
        unix_seconds: time,
        pid: std::process::id(),
        level,
        event,
        count,
    })?;
    line.push(b'\n');
    let dir = directory()?;
    let _guard = lock(&dir)?;
    rotate(&dir, line.len() as u64, time, false)?;
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(FILES[0]))?
        .write_all(&line)?;
    Ok(())
}

fn log_worker() -> Option<&'static mpsc::SyncSender<(Event, u64)>> {
    static WORKER: OnceLock<Option<mpsc::SyncSender<(Event, u64)>>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<(Event, u64)>(LOG_QUEUE_CAP);
            std::thread::Builder::new()
                .name("MouseInc-X diagnostics".into())
                .spawn(move || {
                    while let Ok((event, time)) = rx.recv() {
                        if let Err(e) = write(event, time) {
                            eprintln!("写入日志失败 · {e:#}");
                        }
                    }
                })
                .ok()
                .map(|_| tx)
        })
        .as_ref()
}

pub fn record(event: Event) {
    if cfg!(test) {
        return;
    }
    let time = now();
    // 快速预过滤：使用短 TTL 缓存跳过未启用或过期的诊断级日志，避免唤醒后台线程。
    if let Ok(options) = cached_log_options()
        && (!options.installed
            || !options.enabled
            || (event.level() == Level::Diagnostic && options.until <= time))
    {
        return;
    }
    // 崩溃或启动失败事件需同步落盘，确保进程退出前不丢日志。
    if matches!(event, Event::Panic | Event::StartupFailed) {
        if let Err(e) = write(event, time) {
            eprintln!("写入日志失败 · {e:#}");
        }
        return;
    }
    if let Some(tx) = log_worker() {
        let _ = tx.try_send((event, time));
    } else if let Err(e) = write(event, time) {
        eprintln!("写入日志失败 · {e:#}");
    }
}

pub fn init() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        record(Event::Panic);
        previous(info);
    }));
}

#[cfg(feature = "settings-ui")]
pub fn clear_old() -> Result<()> {
    let dir = directory()?;
    let _guard = lock(&dir)?;
    rotate(&dir, 0, now(), true)
}

#[cfg(any(feature = "settings-ui", test))]
fn filtered(dir: &Path, time: u64) -> Result<BTreeMap<String, Vec<Entry>>> {
    let mut logs = BTreeMap::new();
    for name in FILES {
        let path = dir.join(name);
        if !path.try_exists()? {
            continue;
        }
        let file = path.symlink_metadata()?;
        if !file.is_file() || file.len() > LIMIT {
            continue;
        }
        let bytes = fs::read(path)?;
        let rows: Vec<_> = bytes
            .split(|b| *b == b'\n')
            .filter_map(|line| serde_json::from_slice::<Entry>(line).ok())
            .filter(|entry| time.saturating_sub(entry.unix_seconds) < WEEK)
            .collect();
        if !rows.is_empty() {
            logs.insert(name.to_owned(), rows);
        }
    }
    Ok(logs)
}

#[cfg(feature = "settings-ui")]
pub struct Bundle {
    pub manifest: String,
    pub preview: String,
    data: Vec<u8>,
}

#[cfg(feature = "settings-ui")]
impl Bundle {
    pub fn review(config: &crate::config::Config, update: &'static str) -> Result<Self> {
        Self::review_in(&directory()?, config, update)
    }

    fn review_in(dir: &Path, config: &crate::config::Config, update: &'static str) -> Result<Self> {
        let logs = {
            let _guard = lock(dir)?;
            filtered(dir, now())?
        };
        let modules: BTreeMap<_, _> = ModuleId::AVAILABLE
            .into_iter()
            .map(|id| {
                let state = serde_json::json!({
                    "installed": config.installed(id),
                    "enabled": config.modules[&id],
                    "listener": config.needs_listener(id)
                });
                (id, state)
            })
            .collect();
        let summary = serde_json::json!({
            "version":env!("CARGO_PKG_VERSION"),
            "windows":windows_version()?,
            "modules":modules,
            "update":update
        });
        let mut manifest = format!(
            "summary.json · Windows、版本、已保存的模块配置和更新状态\n{}",
            logs.iter()
                .map(|(name, rows)| format!("{name} · {} 条", rows.len()))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let mut preview = serde_json::to_string_pretty(&summary)?;
        for entry in logs.values().flatten().take(5) {
            preview.push('\n');
            preview.push_str(&serde_json::to_string(entry)?);
        }
        let data =
            serde_json::to_vec_pretty(&serde_json::json!({"summary.json":summary,"logs":logs}))?;
        manifest.push_str(&format!("\n本地 JSON 诊断包 · {} 字节", data.len()));
        Ok(Self {
            manifest,
            preview,
            data,
        })
    }

    pub fn export(&self) -> Result<PathBuf> {
        self.export_in(&directory()?)
    }

    fn export_in(&self, dir: &Path) -> Result<PathBuf> {
        let mut file = tempfile::Builder::new()
            .prefix("MouseInc-X-diagnostics-")
            .suffix(".json")
            .tempfile_in(dir)?;
        file.write_all(&self.data)?;
        file.as_file().sync_all()?;
        Ok(file.keep()?.1)
    }
}

#[cfg(feature = "settings-ui")]
fn windows_version() -> Result<String> {
    use windows::{
        Win32::Storage::FileSystem::*,
        core::{HSTRING, w},
    };
    let dll = PathBuf::from(std::env::var_os("SystemRoot").context("缺少 Windows 目录")?)
        .join(r"System32\kernel32.dll");
    let path = HSTRING::from(dll.as_os_str());
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    let mut data = vec![0u8; size as usize];
    let mut info = std::ptr::null_mut();
    let mut len = 0;
    unsafe {
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast())?;
        anyhow::ensure!(
            VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut info, &mut len).as_bool()
                && !info.is_null()
                && len as usize >= size_of::<VS_FIXEDFILEINFO>(),
            "Windows 版本不可用"
        );
        let v = info.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        Ok(format!(
            "{}.{}.{}",
            v.dwProductVersionMS >> 16,
            v.dwProductVersionMS & 65535,
            v.dwProductVersionLS >> 16
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "settings-ui")]
    #[test]
    fn export_only_the_reviewed_snapshot() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let mut cfg = crate::config::Config::default();
        cfg.gesture.excluded_apps.push("private-app.exe".into());
        let review = || Bundle::review_in(dir, &cfg, "offline");
        drop(review()?);
        assert_eq!(fs::read_dir(dir)?.count(), 1);
        let snapshot = review()?;
        fs::write(dir.join(FILES[0]), "clipboard text")?;
        let file = snapshot.export_in(dir)?;
        let data = fs::read_to_string(file)?;
        assert_eq!(data.as_bytes(), snapshot.data);
        assert!(!data.contains("private-app") && !data.contains("clipboard text"));
        assert!(data.contains("offline") && data.contains("windows"));
        Ok(())
    }
    #[test]
    fn retention_redaction_and_counts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let time = now();
        let mut counts = Counts::default();
        assert_eq!(counts.count(Event::Panic, time), Some(1));
        assert_eq!(counts.count(Event::Panic, time + 1), None);
        assert_eq!(counts.count(Event::Panic, time + 30), Some(2));
        for i in 0..8 {
            rotate(dir, LIMIT, time, false)?;
            fs::write(
                dir.join(FILES[0]),
                format!(
                    r#"{{"unix_seconds":{time},"pid":{i},"level":"Info","event":"ConfigSaved","count":1,"extra":"C:\\Users\\secret clipboard title token"}}"#
                ),
            )?;
        }
        assert_eq!(fs::read_dir(dir)?.count(), 5);
        let logs = filtered(dir, time)?;
        assert_eq!(logs.len(), 5);
        let text = serde_json::to_string(&logs)?;
        assert!(!text.contains("secret") && !text.contains("clipboard") && !text.contains("Users"));
        rotate(dir, 0, time + WEEK + 2, false)?;
        assert_eq!(fs::read_dir(dir)?.count(), 0);
        Ok(())
    }
}
