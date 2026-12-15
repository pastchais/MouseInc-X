//! Single-line UTF-8 JSON. Request IDs are scoped to a connection.
pub mod client;
pub mod server;
use crate::{
    config::{self, Config},
    modules::ModuleId,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{BufRead, Read, Write},
    path::Path,
};
pub const PIPE: &str = r"\\.\pipe\MouseIncX_Settings_v1";
const LIMIT: usize = 4 * 1024 * 1024;
const VERSION: u32 = 1;
pub fn pipe_name(path: &Path) -> Result<String> {
    let key = |p: &Path| -> Result<String> {
        Ok(std::path::absolute(p)?.to_string_lossy().to_lowercase())
    };
    let name = key(path)?;
    if name == key(&config::resolve(None)?)? {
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
#[derive(Serialize, Deserialize)]
pub enum Request {
    Ping,
    ExitForUpdate(std::path::PathBuf),
    GetStatus,
    GetConfig,
    ApplyPreview(Box<Config>),
    CancelPreview,
    SaveConfig(Box<Config>),
    ReloadConfig,
    SetModule(ModuleId, bool),
    SetPaused(bool),
    SetPractice(bool),
    TriggerPointerPreview,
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
    Config(Box<Config>),
    ClipboardHistory(Vec<String>),
    Status {
        version: String,
        paused: bool,
        preview_active: bool,
        config_path: String,
        running: Vec<ModuleId>,
        hotkey_error: Option<String>,
        #[serde(default)]
        hotkey_conflicts: Vec<String>,
    },
    Error(String),
}
fn read<T: DeserializeOwned>(stream: &mut impl BufRead) -> Result<Option<Message<T>>> {
    let mut bytes = Vec::new();
    if stream
        .take(LIMIT as u64 + 1)
        .read_until(b'\n', &mut bytes)?
        == 0
    {
        return Ok(None);
    }
    ensure!(bytes.pop() == Some(b'\n'), "IPC 消息超过 4 MiB 或缺少换行");
    Ok(Some(serde_json::from_slice(&bytes)?))
}
fn write<T: Serialize>(stream: &mut impl Write, id: u64, body: T) -> Result<()> {
    let mut bytes = serde_json::to_vec(&Message {
        version: VERSION,
        request_id: id,
        body,
    })?;
    ensure!(bytes.len() <= LIMIT, "IPC 消息超过 4 MiB");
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
    fn pipe_roundtrip_disconnect_restores_saved_config() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("mx-pipe-{}", std::process::id()));
        let path = dir.join("MouseInc-X.json");
        let mut saved = Config::default();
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
        let mut draft = saved.clone();
        draft.pointer.max_scale = 4.5;
        assert!(matches!(
            editor.request(Request::ApplyPreview(Box::new(draft.clone())))?,
            Reply::Ok
        ));
        assert!(config::load(&path)? == saved);
        let mut observer = connect()?;
        assert!(matches!(observer.request(Request::GetConfig)?,Reply::Config(c) if *c==draft));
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
        assert!(matches!(
            observer.request(Request::GetStatus)?,
            Reply::Status { paused: false, .. }
        ));
        assert!(matches!(
            observer.request(Request::SetPaused(true))?,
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
            Reply::Status { paused: true, .. }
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
}
