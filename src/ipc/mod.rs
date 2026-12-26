//! Single-line UTF-8 JSON. Request IDs are scoped to a connection.
pub mod client;
pub mod server;
use crate::{
    config::{self, Config, retired_module},
    modules::ModuleId,
};
use anyhow::{Result, ensure};
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, value::StringDeserializer},
};
use std::{
    collections::BTreeMap,
    io::{BufRead, Read, Write},
    path::Path,
};
pub const PIPE: &str = r"\\.\pipe\MouseIncX_Settings_v1";
const LIMIT: usize = 8 * 1024 * 1024 + 1024;
const VERSION: u32 = 1;
pub fn pipe_name(path: &Path) -> Result<String> {
    pipe_name_for(path, Some(&config::storage::pipe_default_config_path()?))
}

fn pipe_name_for(path: &Path, default: Option<&Path>) -> Result<String> {
    let key = |p: &Path| -> Result<String> {
        Ok(std::path::absolute(p)?.to_string_lossy().to_lowercase())
    };
    let name = key(path)?;
    if let Some(default) = default
        && name == key(default)?
    {
        return Ok(PIPE.into());
    }
    // Stable FNV-1a so independent clients can derive the same endpoint.
    let hash = name.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    Ok(format!("{PIPE}_{hash:016x}"))
}
#[derive(Serialize, Deserialize)]
pub struct Message<T> {
    pub version: u32,
    pub request_id: u64,
    pub body: T,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum TemporaryPause {
    Minutes(u8),
    UntilExit(crate::modules::context::ProcessStamp),
    CancelTimer,
    CancelProcess,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct TemporaryStatus {
    pub minutes: Option<u8>,
    pub process: Option<String>,
    pub in_process: bool,
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    Ping,
    ExitForUpdate(std::path::PathBuf),
    GetStatus,
    GetConfig,
    GetSavedConfig,
    PreviewVolume(config::VolumeConfig),
    PetCommand(crate::bongocat::PetCommand),
    ApplyPreview(Box<Config>),
    CancelPreview,
    SaveConfig(Box<Config>),
    SaveChanges {
        base: Box<Config>,
        edited: Box<Config>,
    },
    ReloadConfig,
    RelocateConfig(std::path::PathBuf),
    SetModule(ModuleId, bool),
    SetPaused(bool),
    TemporaryPause(TemporaryPause),
    SetPractice(bool),
    TriggerPointerPreview,
    #[cfg(feature = "settings-ui")]
    TriggerEchoPreview,
    TriggerRadialPreview {
        profile_id: Option<String>,
        page_index: usize,
    },
    GetClipboardHistory,
    ClearClipboardHistory,
}
#[derive(Serialize, Deserialize)]
pub enum Reply {
    Ok,
    VolumeOutput(String),
    Config(Box<Config>),
    ClipboardHistory(Vec<String>),
    Status {
        version: String,
        #[serde(default)]
        supports_custom_colors: bool,
        #[serde(default)]
        supports_pet: bool,
        #[serde(default)]
        supports_recording_privacy: bool,
        #[serde(default)]
        supports_window_layouts: bool,
        #[serde(default)]
        supports_layout_displays: bool,
        #[serde(default)]
        supports_changes: bool,
        #[serde(default)]
        config_revision: u64,
        #[serde(default)]
        pet_error: Option<String>,
        paused: bool,
        #[serde(default)]
        manual_paused: bool,
        #[serde(default)]
        fullscreen_paused: bool,
        #[serde(default)]
        temporary: Option<TemporaryStatus>,
        preview_active: bool,
        config_path: String,
        #[serde(deserialize_with = "read_running_modules")]
        running: Vec<ModuleId>,
        #[serde(default, deserialize_with = "read_module_switches")]
        module_switches: BTreeMap<ModuleId, bool>,
        hotkey_error: Option<String>,
        #[serde(default)]
        hotkey_conflicts: Vec<String>,
    },
    Error(String),
}

// 先读取旧核心状态，再由设置中心提示所需版本。
fn read_running_modules<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ModuleId>, D::Error> {
    Vec::<String>::deserialize(deserializer)?
        .into_iter()
        .filter(|id| !retired_module(id))
        .map(|id| ModuleId::deserialize(StringDeserializer::<D::Error>::new(id)))
        .collect()
}

fn read_module_switches<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<ModuleId, bool>, D::Error> {
    BTreeMap::<String, bool>::deserialize(deserializer)?
        .into_iter()
        .filter(|(id, _)| !retired_module(id))
        .map(|(id, on)| {
            ModuleId::deserialize(StringDeserializer::<D::Error>::new(id)).map(|id| (id, on))
        })
        .collect()
}

fn read_frame(stream: &mut impl BufRead) -> Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    if stream
        .take(LIMIT as u64 + 1)
        .read_until(b'\n', &mut bytes)?
        == 0
    {
        return Ok(None);
    }
    ensure!(bytes.pop() == Some(b'\n'), "IPC 消息过大或缺少换行");
    Ok(Some(bytes))
}
fn read<T: DeserializeOwned>(stream: &mut impl BufRead) -> Result<Option<Message<T>>> {
    let Some(bytes) = read_frame(stream)? else {
        return Ok(None);
    };
    Ok(Some(serde_json::from_slice(&bytes)?))
}
fn write<T: Serialize>(stream: &mut impl Write, id: u64, body: T) -> Result<()> {
    let mut bytes = serde_json::to_vec(&Message {
        version: VERSION,
        request_id: id,
        body,
    })?;
    ensure!(bytes.len() <= LIMIT, "IPC 消息过大");
    bytes.push(b'\n');
    stream.write_all(&bytes)?;
    Ok(())
}
#[test]
fn rejects_truncated_and_oversized_frames() {
    assert!(read::<Request>(&mut &b"{}"[..]).is_err());
    assert!(read::<Request>(&mut &vec![b' '; LIMIT + 1][..]).is_err());
}
#[cfg(test)]
mod tests {
    use super::{client::Client, *};
    use std::{thread, time::Duration};
    use windows::Win32::{
        Foundation::*, System::Threading::GetCurrentThreadId, UI::WindowsAndMessaging::*,
    };

    #[test]
    fn decodes_status_from_core_with_retired_modules() -> Result<()> {
        let mut frame = serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "request_id": 2,
            "body": {"Status": {
                "version": "0.10.0",
                "paused": false,
                "preview_active": false,
                "config_path": "MouseInc-X.json",
                "running": ["Keycast", "ActionHistory", "LiveEcho"],
                "module_switches": {"ActionHistory": true, "Keycast": true, "LiveEcho": true},
                "hotkey_error": null
            }}
        }))?;
        frame.push(b'\n');
        let reply = read::<Reply>(&mut frame.as_slice())?.unwrap();
        match reply.body {
            Reply::Status {
                version,
                supports_custom_colors,
                running,
                module_switches,
                ..
            } => {
                assert_eq!(version, "0.10.0");
                assert!(!supports_custom_colors);
                assert_eq!(running, vec![ModuleId::LiveEcho]);
                assert_eq!(
                    module_switches,
                    BTreeMap::from([(ModuleId::LiveEcho, true)])
                );
            }
            _ => panic!("预期状态响应"),
        }
        Ok(())
    }

    #[test]
    fn pipe_roundtrip_disconnect_restores_saved_config() -> Result<()> {
        let _core_lock = crate::app::core_test_lock();
        let dir = std::env::temp_dir().join(format!("mx-pipe-{}", std::process::id()));
        let path = dir.join("MouseInc-X.json");
        let mut saved = Config::default();
        saved.fullscreen_pause.enabled = false;
        saved.modules.insert(ModuleId::RadialMenu, false);
        saved.modules.insert(ModuleId::PointerLocator, false);
        config::save(&path, &saved)?;
        let worker_path = path.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let initial = saved.clone();
        let daemon = thread::spawn(move || {
            tx.send(unsafe { GetCurrentThreadId() }).unwrap();
            crate::app::run(worker_path, initial)
        });
        let tid = rx.recv()?;
        let connect = || -> Result<Client> {
            for _ in 0..100 {
                if let Ok(client) = Client::connect(&path) {
                    return Ok(client);
                }
                thread::sleep(Duration::from_millis(20));
            }
            Client::connect(&path)
        };
        let mut editor = connect()?;
        assert!(matches!(editor.request(Request::Ping)?, Reply::Ok));
        let disabled = config::VolumeConfig {
            preview_sound: false,
            ..Default::default()
        };
        assert!(
            matches!(editor.request(Request::PreviewVolume(disabled))?, Reply::Error(message) if message.contains("已关闭"))
        );
        let mut legacy = serde_json::to_value(&saved)?;
        legacy["bongocat"] = serde_json::json!(r"C:\Tools\BongoCat\bongocat-app.exe");
        for operation in ["SaveConfig", "ApplyPreview"] {
            let request = serde_json::json!({ (operation): legacy });
            let response = editor.exchange(request)?;
            assert!(matches!(response, Reply::Error(reason) if reason.contains("设置中心")));
            assert!(matches!(
                editor.request(Request::GetStatus)?,
                Reply::Status {
                    preview_active: false,
                    ..
                }
            ));
        }
        assert!(config::load(&path)? == saved);
        let mut draft = saved.clone();
        draft.pointer.max_scale = 4.5;
        assert!(matches!(
            editor.request(Request::ApplyPreview(Box::new(draft.clone())))?,
            Reply::Ok
        ));
        assert!(config::load(&path)? == saved);
        let mut observer = connect()?;
        assert!(matches!(observer.request(Request::GetConfig)?,Reply::Config(c) if *c==draft));
        assert!(
            matches!(observer.request(Request::GetSavedConfig)?, Reply::Config(cfg) if *cfg == saved)
        );
        assert!(matches!(
            observer.request(Request::SaveChanges {
                base: Box::new(saved.clone()),
                edited: Box::new(draft.clone())
            })?,
            Reply::Error(_)
        ));
        assert!(matches!(
            observer.request(Request::CancelPreview)?,
            Reply::Error(_)
        ));
        assert!(matches!(
            editor.request(Request::SetPractice(true))?,
            Reply::Ok
        ));
        assert!(matches!(
            observer.request(Request::SetPractice(false))?,
            Reply::Error(_)
        ));
        assert!(matches!(
            observer.request(Request::GetStatus)?,
            Reply::Status { paused: true, .. }
        ));
        drop(editor);
        for _ in 0..100 {
            if matches!(
                observer.request(Request::GetStatus)?,
                Reply::Status {
                    preview_active: false,
                    paused: false,
                    ..
                }
            ) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(observer.request(Request::GetConfig)?,Reply::Config(c) if *c==saved));
        let Reply::Status {
            paused,
            manual_paused,
            fullscreen_paused,
            preview_active,
            supports_custom_colors,
            ..
        } = observer.request(Request::GetStatus)?
        else {
            anyhow::bail!("预期断连恢复状态响应");
        };
        ensure!(
            !paused && supports_custom_colors,
            "设置中心断连后核心状态异常：paused={paused}, manual_paused={manual_paused}, fullscreen_paused={fullscreen_paused}, preview_active={preview_active}, supports_custom_colors={supports_custom_colors}"
        );
        let mut timer_client = connect()?;
        assert!(matches!(
            timer_client.request(Request::TemporaryPause(TemporaryPause::Minutes(5)))?,
            Reply::Ok
        ));
        drop(timer_client);
        assert!(matches!(
            observer.request(Request::GetStatus)?,
            Reply::Status {
                paused: true,
                manual_paused: false,
                temporary: Some(TemporaryStatus {
                    minutes: Some(5),
                    ..
                }),
                ..
            }
        ));
        assert!(matches!(
            observer.request(Request::SetPaused(true))?,
            Reply::Ok
        ));
        assert!(matches!(
            observer.request(Request::TemporaryPause(TemporaryPause::CancelTimer))?,
            Reply::Ok
        ));
        assert!(matches!(
            observer.request(Request::SetPractice(true))?,
            Reply::Ok
        ));
        assert!(matches!(
            observer.request(Request::SetPractice(false))?,
            Reply::Ok
        ));
        assert!(matches!(
            observer.request(Request::GetStatus)?,
            Reply::Status {
                paused: true,
                manual_paused: true,
                ..
            }
        ));
        assert!(matches!(
            observer.request(Request::SetPaused(false))?,
            Reply::Ok
        ));
        assert!(matches!(
            observer.request(Request::SaveConfig(Box::new(draft.clone())))?,
            Reply::Ok
        ));
        assert!(config::load(&path)? == draft);
        let mut theme = saved.clone();
        theme.theme.appearance = config::ThemeAppearance::Dark;
        let mut merged = draft.clone();
        merged.theme = theme.theme.clone();
        assert!(matches!(observer.request(Request::SaveChanges {
            base: Box::new(saved.clone()), edited: Box::new(theme.clone())
        })?, Reply::Config(cfg) if *cfg == merged));
        theme.pointer.max_scale = 3.75;
        assert!(matches!(observer.request(Request::SaveChanges {
            base: Box::new(saved.clone()), edited: Box::new(theme)
        })?, Reply::Error(message) if message.contains("配置冲突")));
        assert!(config::load(&path)? == merged);
        // 验证常驻核心支持运行中切换数据目录而不中断服务。
        let relocated_dir = dir.join("中文 数据目录");
        let relocated_path = relocated_dir.join("MouseInc-X.json");
        let mut relocated_cfg = draft.clone();
        relocated_cfg.pointer.max_scale = 3.25;
        config::save(&relocated_path, &relocated_cfg)?;
        assert!(matches!(
            observer.request(Request::RelocateConfig(relocated_path.clone()))?,
            Reply::Ok
        ));
        assert!(matches!(
            observer.request(Request::GetConfig)?,
            Reply::Config(c) if c.pointer.max_scale == 3.25
        ));
        assert!(matches!(
            observer.request(Request::GetStatus)?,
            Reply::Status { config_path, .. } if config_path.ends_with(r"中文 数据目录\MouseInc-X.json")
        ));
        assert!(matches!(
            observer.request(Request::ExitForUpdate("other.exe".into()))?,
            Reply::Error(_)
        ));
        let shutdown = observer.request(Request::ExitForUpdate(std::env::current_exe()?));
        if !matches!(shutdown, Ok(Reply::Ok)) {
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0))?;
            }
        }
        assert!(matches!(shutdown?, Reply::Ok));
        drop(observer);
        daemon.join().unwrap()?;
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn pipe_roundtrip_matches_request_ids_across_read_only_calls() -> Result<()> {
        let _core_lock = crate::app::core_test_lock();
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("MouseInc-X.json");
        let saved = Config::default();
        config::save(&path, &saved)?;
        let worker_path = path.clone();
        let (thread_sender, thread_receiver) = std::sync::mpsc::channel();
        let daemon = thread::spawn(move || {
            thread_sender.send(unsafe { GetCurrentThreadId() }).unwrap();
            crate::app::run(worker_path, saved)
        });
        let thread_id = thread_receiver.recv()?;
        let connect = || -> Result<Client> {
            for _ in 0..100 {
                if let Ok(client) = Client::connect(&path) {
                    return Ok(client);
                }
                thread::sleep(Duration::from_millis(20));
            }
            Client::connect(&path)
        };

        let result = (|| -> Result<()> {
            let mut client = connect()?;
            assert!(matches!(client.request(Request::Ping)?, Reply::Ok));
            assert!(matches!(
                client.request(Request::GetStatus)?,
                Reply::Status { .. }
            ));
            assert!(matches!(
                client.request(Request::ExitForUpdate(std::env::current_exe()?))?,
                Reply::Ok
            ));
            Ok(())
        })();
        if result.is_err() {
            unsafe {
                PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0))?;
            }
        }
        let daemon_result = daemon.join().unwrap();
        result?;
        daemon_result?;
        Ok(())
    }
}

#[cfg(test)]
mod pipe_name_tests {
    use super::*;

    #[test]
    fn default_pipe_is_retained_and_isolated_paths_are_stable() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let default = directory.path().join("MouseInc-X.json");
        let isolated = directory.path().join("other").join("MouseInc-X.json");
        assert_eq!(pipe_name_for(&default, Some(&default))?, PIPE);
        let first = pipe_name_for(&isolated, Some(&default))?;
        assert_ne!(first, PIPE);
        assert_eq!(first, pipe_name_for(&isolated, Some(&default))?);
        assert_eq!(first, pipe_name_for(&isolated, None)?);
        Ok(())
    }
}
