#[cfg(feature = "settings-ui")]
use crate::update::{DEFAULT_MIRRORS, Options, RouteMode};
use crate::{config::Config, modules::ModuleId};
use anyhow::{Context, Result, ensure};
#[cfg(feature = "settings-ui")]
use serde::Deserialize;
use std::{
    fs,
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
};
#[cfg(feature = "settings-ui")]
use std::{
    io::{Read, Seek, SeekFrom},
    os::windows::process::CommandExt,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
#[cfg(feature = "settings-ui")]
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::{Win32::Storage::FileSystem::GetDriveTypeW, core::PCWSTR};

const EXE: &str = "bongocat-app.exe";
#[cfg(feature = "settings-ui")]
const UNINSTALLER: &str = "uninstall.exe";
#[cfg(feature = "settings-ui")]
const RELEASES_API: &str = "https://api.github.com/repos/ayangweb/BongoCat/releases/latest";
#[cfg(feature = "settings-ui")]
const LATEST_JSON: &str =
    "https://github.com/ayangweb/BongoCat/releases/latest/download/latest.json";
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
#[cfg(feature = "settings-ui")]
const MAX_INSTALLER: u64 = 128 * 1024 * 1024;
#[cfg(feature = "settings-ui")]
const MAX_RELEASE_BYTES: u64 = 1024 * 1024;
#[cfg(feature = "settings-ui")]
const OFFICIAL_LABEL: &str = "官方 GitHub 直连";
#[cfg(feature = "settings-ui")]
const UNINSTALL_ROOT: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
#[cfg(feature = "settings-ui")]
const INSTALL_WAIT_SECS: u64 = 15;
#[cfg(feature = "settings-ui")]
const INSTALL_POLL_MS: u64 = 250;
#[cfg(feature = "settings-ui")]
const DOWNLOAD_TIMEOUT_SECS: u64 = 300;

#[cfg(test)]
fn install_dir(value: &[u16]) -> PathBuf {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    let quote = u16::from(b'"');
    let value = value.split(|&unit| unit == 0).next().unwrap_or_default();
    let value = match value {
        [first, middle @ .., last] if *first == quote && *last == quote => middle,
        _ => value,
    };
    PathBuf::from(OsString::from_wide(value))
}

fn local_path(path: &Path) -> Result<()> {
    let drive = match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => Some(drive),
            _ => None,
        },
        _ => None,
    };
    let drive = drive
        .filter(|_| path.is_absolute())
        .context("请选择本机安装的 BongoCat")?;
    let root = [u16::from(drive), b':' as u16, b'\\' as u16, 0];
    let kind = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
    ensure!(
        matches!(kind, DRIVE_REMOVABLE | DRIVE_FIXED),
        "请选择本机安装的 BongoCat"
    );
    Ok(())
}

fn canonical_exe(path: &Path) -> Result<PathBuf> {
    local_path(path)?;
    let path = fs::canonicalize(path).context("找不到 BongoCat 主程序")?;
    local_path(&path)?;
    ensure!(
        path.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(EXE))
            && path.is_file(),
        "请选择已安装的 BongoCat 主程序 {EXE}"
    );
    Ok(path)
}

#[cfg(feature = "settings-ui")]
fn strip_quotes(raw: &str) -> &str {
    let trimmed = raw.trim().trim_end_matches('\0');
    if let Some(rest) = trimmed.strip_prefix('"') {
        return rest.split('"').next().unwrap_or(rest);
    }
    trimmed
}

#[cfg(feature = "settings-ui")]
fn parse_display_icon(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_end_matches('\0');
    let path = if trimmed.starts_with('"') {
        strip_quotes(trimmed)
    } else {
        // DisplayIcon 可以写成 "路径,索引"；带引号时逗号属于路径本身。
        match trimmed.rsplit_once(',') {
            Some((head, tail)) if tail.trim().parse::<i32>().is_ok() => head.trim(),
            _ => trimmed,
        }
    };
    let path = path.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

#[cfg(feature = "settings-ui")]
fn parse_uninstall_string(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_end_matches('\0');
    let path = if trimmed.starts_with('"') {
        strip_quotes(trimmed).trim()
    } else {
        let lower = trimmed.to_ascii_lowercase();
        match lower.find(".exe") {
            Some(index) => trimmed[..index + 4].trim(),
            None => trimmed,
        }
    };
    (!path.is_empty()).then(|| PathBuf::from(path))
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct UninstallEntry {
    display_name: Option<String>,
    install_location: Option<String>,
    display_icon: Option<String>,
    uninstall_string: Option<String>,
}

#[cfg(feature = "settings-ui")]
fn display_name_matches(raw: &str) -> bool {
    raw.trim().eq_ignore_ascii_case("BongoCat")
}

#[cfg(feature = "settings-ui")]
fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = Vec::new();
    let mut unique = Vec::new();
    for path in paths {
        let key = path.to_string_lossy().to_ascii_lowercase();
        if seen.iter().any(|existing: &String| existing == &key) {
            continue;
        }
        seen.push(key);
        unique.push(path);
    }
    unique
}

#[cfg(feature = "settings-ui")]
impl UninstallEntry {
    fn candidates(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Some(location) = &self.install_location {
            let dir = PathBuf::from(strip_quotes(location));
            if !dir.as_os_str().is_empty() {
                paths.push(dir.join(EXE));
            }
        }
        if let Some(icon) = self.display_icon.as_deref().and_then(parse_display_icon) {
            if icon
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(EXE))
            {
                paths.push(icon);
            } else if let Some(parent) = icon.parent() {
                paths.push(parent.join(EXE));
            }
        }
        if let Some(parent) = self
            .uninstall_string
            .as_deref()
            .and_then(parse_uninstall_string)
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
        {
            paths.push(parent.join(EXE));
        }
        dedup_paths(paths)
    }

    fn uninstaller(&self) -> Option<PathBuf> {
        if let Some(path) = self
            .uninstall_string
            .as_deref()
            .and_then(parse_uninstall_string)
        {
            return Some(path);
        }
        self.install_location
            .as_deref()
            .map(|location| PathBuf::from(strip_quotes(location)).join(UNINSTALLER))
    }
}

#[cfg(feature = "settings-ui")]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(feature = "settings-ui")]
fn reg_string(subkey: &str, value_name: &str) -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let subkey = wide(subkey);
    let value_name = wide(value_name);
    let mut buffer = vec![0u16; 32_768];
    let mut bytes = (buffer.len() * size_of::<u16>()) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status.is_err() {
        return None;
    }
    let units = &buffer[..(bytes as usize / size_of::<u16>()).min(buffer.len())];
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    let text = String::from_utf16_lossy(&units[..end]);
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(feature = "settings-ui")]
fn read_uninstall_entry(subkey: &str) -> UninstallEntry {
    let path = format!("{UNINSTALL_ROOT}\\{subkey}");
    UninstallEntry {
        display_name: reg_string(&path, "DisplayName"),
        install_location: reg_string(&path, "InstallLocation"),
        display_icon: reg_string(&path, "DisplayIcon"),
        uninstall_string: reg_string(&path, "UninstallString"),
    }
}

#[cfg(feature = "settings-ui")]
fn uninstall_subkeys() -> Vec<String> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
    };
    let root = wide(UNINSTALL_ROOT);
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(root.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
    };
    if status.is_err() {
        return Vec::new();
    }
    let mut names = Vec::new();
    for index in 0.. {
        let mut buffer = [0u16; 512];
        let mut len = buffer.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(windows::core::PWSTR(buffer.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if status.is_err() {
            break;
        }
        let name = String::from_utf16_lossy(&buffer[..len as usize]);
        if !name.is_empty() {
            names.push(name);
        }
    }
    unsafe {
        let _ = RegCloseKey(key);
    }
    names
}

#[cfg(feature = "settings-ui")]
fn registry_entries() -> Vec<UninstallEntry> {
    let mut entries = Vec::new();
    let fixed = read_uninstall_entry("BongoCat");
    if fixed.display_name.is_some()
        || fixed.install_location.is_some()
        || fixed.display_icon.is_some()
        || fixed.uninstall_string.is_some()
    {
        entries.push(fixed);
    }
    for name in uninstall_subkeys() {
        if name.eq_ignore_ascii_case("BongoCat") {
            continue;
        }
        let entry = read_uninstall_entry(&name);
        if entry
            .display_name
            .as_deref()
            .is_some_and(display_name_matches)
        {
            entries.push(entry);
        }
    }
    entries
}

#[cfg(feature = "settings-ui")]
fn fallback_paths(local_app_data: &Path) -> [PathBuf; 2] {
    [
        local_app_data.join("BongoCat").join(EXE),
        local_app_data.join("Programs").join("BongoCat").join(EXE),
    ]
}

#[cfg(feature = "settings-ui")]
fn registered_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in registry_entries() {
        paths.extend(entry.candidates());
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        for path in fallback_paths(Path::new(&local)) {
            if path.is_file() {
                paths.push(path);
            }
        }
    }
    dedup_paths(paths)
}

#[cfg(feature = "settings-ui")]
fn registered_uninstallers() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in registry_entries() {
        if let Some(path) = entry.uninstaller() {
            paths.push(path);
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let path = PathBuf::from(local).join("BongoCat").join(UNINSTALLER);
        if path.is_file() {
            paths.push(path);
        }
    }
    dedup_paths(paths)
}

#[cfg(feature = "settings-ui")]
pub(crate) fn detect() -> Result<PathBuf> {
    let candidates = registered_candidates();
    if candidates.is_empty() {
        anyhow::bail!("没有找到当前用户安装的 BongoCat，请先运行官方安装器");
    }
    let mut last = None;
    for path in candidates {
        match bind(&path) {
            Ok(path) => return Ok(path),
            Err(error) => last = Some(error),
        }
    }
    Err(last.expect("candidates is not empty"))
        .context("没有找到可用的 BongoCat 安装，请重新安装官方版本")
}

pub(crate) fn bind(selected: &Path) -> Result<PathBuf> {
    let path = canonical_exe(selected)?;
    verify_product(&path)?;
    Ok(path)
}

pub(crate) fn bound_path(cfg: &Config) -> Result<PathBuf> {
    let bound = cfg
        .bongocat
        .as_deref()
        .context("请先在设置中心接入 BongoCat")?;
    bind(bound).context("请重新检测或选择已安装的 BongoCat 主程序")
}

#[cfg(feature = "settings-ui")]
fn version_data(path: &Path) -> Result<Option<Vec<u32>>> {
    use windows::{
        Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW},
        core::HSTRING,
    };
    let path = HSTRING::from(path.as_os_str());
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    if size == 0 {
        return Ok(None);
    }
    let mut data = vec![0u32; (size as usize).div_ceil(size_of::<u32>())];
    unsafe { GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()) }
        .context("无法读取 BongoCat 产品信息")?;
    Ok(Some(data))
}

#[cfg(feature = "settings-ui")]
fn version_string(data: &[u32], field: PCWSTR) -> Option<String> {
    use windows::Win32::Storage::FileSystem::VerQueryValueW;
    let mut text = std::ptr::null_mut();
    let mut len = 0u32;
    let ok = unsafe { VerQueryValueW(data.as_ptr().cast(), field, &mut text, &mut len).as_bool() };
    if !ok || text.is_null() || len == 0 {
        return None;
    }
    let units: Vec<u16> = unsafe { std::slice::from_raw_parts(text.cast::<u16>(), len as usize) }
        .iter()
        .copied()
        .take_while(|&unit| unit != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn verify_product(path: &Path) -> Result<()> {
    #[cfg(not(feature = "settings-ui"))]
    {
        use windows::{
            Win32::Storage::FileSystem::{
                GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
            },
            core::{HSTRING, w},
        };
        let path = HSTRING::from(path.as_os_str());
        let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
        ensure!(size > 0, "缺少 BongoCat 产品信息，请从官方渠道重新安装");
        let mut data = vec![0u32; (size as usize).div_ceil(size_of::<u32>())];
        unsafe { GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()) }
            .context("无法读取 BongoCat 产品信息")?;
        for (field, expected) in [
            (w!("\\StringFileInfo\\040904b0\\ProductName"), "BongoCat"),
            (w!("\\StringFileInfo\\040904b0\\CompanyName"), "ayangweb"),
            (w!("\\StringFileInfo\\040904b0\\OriginalFilename"), EXE),
        ] {
            let mut text = std::ptr::null_mut();
            let mut len = 0;
            let matches = unsafe {
                VerQueryValueW(data.as_ptr().cast(), field, &mut text, &mut len).as_bool()
                    && !text.is_null()
                    && std::slice::from_raw_parts(text.cast::<u16>(), len as usize)
                        .iter()
                        .copied()
                        .take_while(|&unit| unit != 0)
                        .eq(expected.encode_utf16())
            };
            ensure!(matches, "BongoCat 产品信息不匹配，请从官方渠道重新安装");
        }
        Ok(())
    }
    #[cfg(feature = "settings-ui")]
    {
        use windows::core::w;
        let Some(data) = version_data(path)? else {
            anyhow::bail!("缺少 BongoCat 产品信息，请从官方渠道重新安装");
        };
        // Windows 发布版声明英语 Unicode 产品信息，参见官方 bongocat-app.rc。
        for (field, expected) in [
            (w!("\\StringFileInfo\\040904b0\\ProductName"), "BongoCat"),
            (w!("\\StringFileInfo\\040904b0\\CompanyName"), "ayangweb"),
            (w!("\\StringFileInfo\\040904b0\\OriginalFilename"), EXE),
        ] {
            ensure!(
                version_string(&data, field).as_deref() == Some(expected),
                "BongoCat 产品信息不匹配，请从官方渠道重新安装"
            );
        }
        Ok(())
    }
}

#[cfg(feature = "settings-ui")]
pub(crate) fn running(path: &Path) -> bool {
    use windows::{Win32::UI::WindowsAndMessaging::FindWindowW, core::w};
    let Ok(hwnd) =
        (unsafe { FindWindowW(w!("BongoCatProductionSingleInstanceOwnerWindow"), None) })
    else {
        return false;
    };
    crate::modules::context::process_path(hwnd)
        .ok()
        .and_then(|exe| canonical_exe(Path::new(&exe)).ok())
        .is_some_and(|exe| exe == path)
}

#[cfg(feature = "settings-ui")]
fn owner_window() -> Option<windows::Win32::Foundation::HWND> {
    use windows::{Win32::UI::WindowsAndMessaging::FindWindowW, core::w};
    (unsafe { FindWindowW(w!("BongoCatProductionSingleInstanceOwnerWindow"), None) }).ok()
}

#[cfg(feature = "settings-ui")]
fn owner_pid(hwnd: windows::Win32::Foundation::HWND) -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    (pid != 0).then_some(pid)
}

#[cfg(feature = "settings-ui")]
fn terminate_pid(pid: u32) -> Result<()> {
    use windows::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
            WaitForSingleObject,
        },
    };
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) }
        .context("无法打开 BongoCat 进程")?;
    let result = (|| -> Result<()> {
        unsafe { TerminateProcess(handle, 1) }.context("无法结束 BongoCat 进程")?;
        let wait = unsafe { WaitForSingleObject(handle, 5000) };
        ensure!(wait == WAIT_OBJECT_0, "等待 BongoCat 退出超时");
        Ok(())
    })();
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

pub(crate) fn open(cfg: &Config) -> Result<()> {
    cfg.require_installed(ModuleId::BongoCat)?;
    ensure!(
        cfg.modules[&ModuleId::BongoCat],
        "请先启用 BongoCat 桌宠集成"
    );
    let path = bound_path(cfg)?;
    // 只从本机按钮或托盘调用。重复启动由 BongoCat 单实例逻辑打开设置。
    Command::new(&path)
        .current_dir(path.parent().context("BongoCat 安装目录无效")?)
        .spawn()
        .context("无法打开 BongoCat，请在设置中心重新检测安装")?;
    Ok(())
}

#[cfg(feature = "settings-ui")]
pub(crate) fn close(cfg: &Config) -> Result<bool> {
    let path = bound_path(cfg)?;
    let Some(hwnd) = owner_window() else {
        return Ok(false);
    };
    let pid = owner_pid(hwnd).context("无法定位 BongoCat 进程")?;
    let running_exe = crate::modules::context::process_path(hwnd)
        .ok()
        .and_then(|exe| canonical_exe(Path::new(&exe)).ok());
    ensure!(
        running_exe.as_deref() == Some(path.as_path()),
        "运行中的 BongoCat 不是当前绑定的程序"
    );
    terminate_pid(pid)?;
    Ok(true)
}

#[cfg(feature = "settings-ui")]
pub(crate) fn open_install_dir(cfg: &Config) -> Result<()> {
    let exe = if cfg.bongocat.is_some() {
        bound_path(cfg)?
    } else {
        detect()?
    };
    let dir = exe.parent().context("BongoCat 安装目录无效")?;
    let root = std::env::var_os("SystemRoot").context("缺少 Windows 系统路径")?;
    let explorer = PathBuf::from(root).join("explorer.exe");
    // 只打开已通过本地路径校验的安装目录。
    Command::new(explorer)
        .arg(dir)
        .spawn()
        .context("无法打开 BongoCat 安装目录")?;
    Ok(())
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Stage {
    #[default]
    Fetching,
    Downloading,
    Verifying,
    Installing,
    Detecting,
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Progress {
    pub stage: Stage,
    pub received: u64,
    pub total: u64,
    pub speed_bps: u64,
    pub route_label: String,
}

#[cfg(feature = "settings-ui")]
impl Progress {
    pub(crate) fn fraction(&self) -> f32 {
        match self.stage {
            Stage::Downloading if self.total > 0 => {
                (self.received.min(self.total) as f64 / self.total as f64) as f32
            }
            Stage::Verifying | Stage::Installing | Stage::Detecting => 1.0,
            _ => 0.0,
        }
    }
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Default)]
pub(crate) struct ProgressHandle {
    progress: Arc<Mutex<Progress>>,
    cancelled: Arc<AtomicBool>,
}

#[cfg(feature = "settings-ui")]
impl ProgressHandle {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn set(&self, progress: Progress) {
        *self
            .progress
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = progress;
    }

    fn update(&self, apply: impl FnOnce(&mut Progress)) {
        apply(
            &mut self
                .progress
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
    }

    pub(crate) fn snapshot(&self) -> Progress {
        self.progress
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailureStage {
    FetchVersion,
    Download,
    Verify,
    RunInstaller,
    DetectAfterInstall,
}

#[cfg(feature = "settings-ui")]
impl FailureStage {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::FetchVersion => "获取版本",
            Self::Download => "下载安装包",
            Self::Verify => "校验文件",
            Self::RunInstaller => "运行安装器",
            Self::DetectAfterInstall => "安装后检测",
        }
    }
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InstallFailure {
    pub stage: FailureStage,
    pub code: &'static str,
    pub message: String,
    pub target: Option<PathBuf>,
    pub log: String,
}

#[cfg(feature = "settings-ui")]
impl InstallFailure {
    pub(crate) fn title(&self) -> &'static str {
        if self.code.starts_with("uninstall") {
            "卸载失败"
        } else {
            "安装失败"
        }
    }
}

#[cfg(feature = "settings-ui")]
impl std::fmt::Display for InstallFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

#[cfg(feature = "settings-ui")]
impl std::error::Error for InstallFailure {}

#[cfg(feature = "settings-ui")]
fn make_failure(
    stage: FailureStage,
    code: &'static str,
    message: impl Into<String>,
    target: Option<PathBuf>,
    log: impl Into<String>,
) -> anyhow::Error {
    anyhow::Error::new(InstallFailure {
        stage,
        code,
        message: message.into(),
        target,
        log: log.into(),
    })
}

#[cfg(feature = "settings-ui")]
pub(crate) fn failure_from(error: &anyhow::Error) -> InstallFailure {
    error
        .downcast_ref::<InstallFailure>()
        .cloned()
        .unwrap_or_else(|| InstallFailure {
            stage: FailureStage::RunInstaller,
            code: "unexpected",
            message: format!("{error:#}"),
            target: None,
            log: String::new(),
        })
}

#[cfg(feature = "settings-ui")]
pub(crate) fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / MB)
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(feature = "settings-ui")]
pub(crate) fn format_speed(bytes_per_second: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    if bytes_per_second >= 1024 * 1024 {
        format!("{:.1} MB/s", bytes_per_second as f64 / MB)
    } else {
        format!("{:.0} KB/s", bytes_per_second as f64 / KB)
    }
}

#[cfg(feature = "settings-ui")]
fn https(raw: &str) -> Result<url::Url> {
    let url = url::Url::parse(raw).context("地址格式错误")?;
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "地址必须使用无凭据的 HTTPS"
    );
    Ok(url)
}

#[cfg(feature = "settings-ui")]
fn mirror_prefix(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "镜像地址不能为空");
    let normalized = format!("{}/", trimmed.trim_end_matches('/'));
    let url = https(&normalized)?;
    ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "镜像地址不能包含查询参数或片段"
    );
    Ok(normalized)
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Debug, PartialEq, Eq)]
struct Route {
    label: String,
    prefix: Option<String>,
}

#[cfg(feature = "settings-ui")]
impl Route {
    fn official() -> Self {
        Self {
            label: OFFICIAL_LABEL.to_owned(),
            prefix: None,
        }
    }

    fn url(&self, official_url: &str) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}{official_url}"),
            None => official_url.to_owned(),
        }
    }
}

#[cfg(feature = "settings-ui")]
fn route_from_prefix(raw: &str) -> Option<Route> {
    let prefix = mirror_prefix(raw).ok()?;
    let label = DEFAULT_MIRRORS
        .iter()
        .find_map(|(label, preset)| {
            (mirror_prefix(preset).ok().as_deref() == Some(prefix.as_str()))
                .then_some((*label).to_owned())
        })
        .unwrap_or_else(|| {
            url::Url::parse(&prefix)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_else(|| prefix.clone())
        });
    Some(Route {
        label,
        prefix: Some(prefix),
    })
}

#[cfg(feature = "settings-ui")]
fn push_route(routes: &mut Vec<Route>, route: Route) {
    if let Some(prefix) = &route.prefix
        && routes
            .iter()
            .any(|existing| existing.prefix.as_deref() == Some(prefix.as_str()))
    {
        return;
    }
    routes.push(route);
}

#[cfg(feature = "settings-ui")]
fn candidate_routes(options: &Options) -> Vec<Route> {
    let mut routes = Vec::new();
    match options.route_mode {
        RouteMode::OfficialOnly => {}
        RouteMode::Auto => {
            let effective: Vec<(String, String)> = if options.mirrors.is_empty() {
                DEFAULT_MIRRORS
                    .iter()
                    .filter_map(|(label, prefix)| {
                        mirror_prefix(prefix)
                            .ok()
                            .map(|prefix| ((*label).to_owned(), prefix))
                    })
                    .collect()
            } else {
                options
                    .mirrors
                    .iter()
                    .filter_map(|raw| {
                        route_from_prefix(raw).map(|route| (route.label, route.prefix.unwrap()))
                    })
                    .collect()
            };
            if let Some(last) = options
                .last_good_mirror
                .as_deref()
                .and_then(|raw| mirror_prefix(raw).ok())
                && let Some((label, prefix)) = effective.iter().find(|(_, prefix)| *prefix == last)
            {
                routes.push(Route {
                    label: label.clone(),
                    prefix: Some(prefix.clone()),
                });
            }
            for (label, prefix) in effective {
                push_route(
                    &mut routes,
                    Route {
                        label,
                        prefix: Some(prefix),
                    },
                );
            }
        }
        RouteMode::Custom => {
            for mirror in &options.mirrors {
                if let Some(route) = route_from_prefix(mirror) {
                    push_route(&mut routes, route);
                }
            }
        }
    }
    push_route(&mut routes, Route::official());
    routes
}

#[cfg(feature = "settings-ui")]
fn remember_prefix(options: &Options, prefix: &str) {
    let Ok(prefix) = mirror_prefix(prefix) else {
        return;
    };
    let Ok(mut saved) = crate::diagnostics::load::<Options>("updates.json") else {
        return;
    };
    if saved.source != options.source {
        return;
    }
    let current = saved
        .last_good_mirror
        .as_deref()
        .and_then(|raw| mirror_prefix(raw).ok());
    if current.as_deref() == Some(prefix.as_str()) {
        return;
    }
    saved.last_good_mirror = Some(prefix);
    let _ = crate::diagnostics::store("updates.json", &saved);
}

#[cfg(feature = "settings-ui")]
#[derive(Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: Option<String>,
    assets: Vec<Asset>,
}

#[cfg(feature = "settings-ui")]
#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
}

#[cfg(feature = "settings-ui")]
#[derive(Deserialize)]
struct LatestManifest {
    #[serde(default)]
    version: Option<String>,
    platforms: LatestPlatforms,
}

#[cfg(feature = "settings-ui")]
#[derive(Deserialize)]
struct LatestPlatforms {
    #[serde(rename = "windows-x86_64")]
    windows_x86_64: Option<LatestAsset>,
}

#[cfg(feature = "settings-ui")]
#[derive(Deserialize)]
struct LatestAsset {
    url: String,
    #[serde(default)]
    format: Option<String>,
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Debug, PartialEq, Eq)]
struct Installer {
    name: String,
    size: Option<u64>,
    url: String,
    version: Option<String>,
}

#[cfg(feature = "settings-ui")]
fn installer_name(name: &str) -> bool {
    name.starts_with("BongoCat_") && name.ends_with("_x64.exe")
}

#[cfg(feature = "settings-ui")]
fn validate_installer_url(raw: &str) -> Result<url::Url> {
    let url = url::Url::parse(raw).context("BongoCat 下载地址无效")?;
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "BongoCat 下载地址必须使用无凭据的 HTTPS"
    );
    Ok(url)
}

#[cfg(feature = "settings-ui")]
fn select_installer(json: &[u8]) -> Result<Installer> {
    let release: Release = serde_json::from_slice(json).context("无法解析 BongoCat 发布信息")?;
    let mut matches = release
        .assets
        .into_iter()
        .filter(|asset| installer_name(&asset.name));
    let asset = matches
        .next()
        .context("当前 BongoCat 版本没有 Windows x64 安装包")?;
    ensure!(
        matches.next().is_none(),
        "BongoCat 发布信息包含多个 Windows x64 安装包"
    );
    ensure!(
        asset.size > 0 && asset.size <= MAX_INSTALLER,
        "BongoCat 安装包大小无效"
    );
    let url = validate_installer_url(&asset.browser_download_url)?;
    let version = release
        .tag_name
        .as_deref()
        .map(|tag| tag.trim().trim_start_matches('v').to_owned())
        .filter(|version| !version.is_empty());
    Ok(Installer {
        name: asset.name,
        size: Some(asset.size),
        url: url.to_string(),
        version,
    })
}

#[cfg(feature = "settings-ui")]
fn select_latest(json: &[u8]) -> Result<Installer> {
    let manifest: LatestManifest =
        serde_json::from_slice(json).context("无法解析 BongoCat 版本清单")?;
    let asset = manifest
        .platforms
        .windows_x86_64
        .context("当前 BongoCat 版本没有 Windows x64 安装包")?;
    ensure!(
        asset
            .format
            .as_deref()
            .is_none_or(|format| format.eq_ignore_ascii_case("nsis")),
        "BongoCat 安装包格式不受支持"
    );
    let url = validate_installer_url(&asset.url)?;
    let name = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .context("BongoCat 下载地址无效")?;
    ensure!(installer_name(name), "BongoCat 下载地址无效");
    let version = manifest
        .version
        .as_deref()
        .map(|version| version.trim().trim_start_matches('v').to_owned())
        .filter(|version| !version.is_empty());
    Ok(Installer {
        name: name.to_owned(),
        size: None,
        url: url.to_string(),
        version,
    })
}

#[cfg(feature = "settings-ui")]
fn curl_command() -> Result<Command> {
    let root = std::env::var_os("SystemRoot").context("缺少 Windows 系统路径")?;
    let path = PathBuf::from(root).join("System32").join("curl.exe");
    ensure!(path.is_file(), "找不到系统 curl.exe");
    let mut cmd = Command::new(path);
    cmd.creation_flags(CREATE_NO_WINDOW.0);
    Ok(cmd)
}

#[cfg(feature = "settings-ui")]
fn curl_args(cmd: &mut Command, proxy: &str) {
    cmd.args([
        "-q",
        "--silent",
        "--fail",
        "--show-error",
        "--globoff",
        "--location",
        "--max-redirs",
        "5",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "10",
    ]);
    if !proxy.is_empty() {
        cmd.arg("--proxy").arg(proxy);
    }
}

#[cfg(feature = "settings-ui")]
fn curl_detail(stderr: &str, status: std::process::ExitStatus) -> String {
    let detail = stderr.trim();
    if detail.is_empty() {
        format!("curl {status}")
    } else {
        detail.to_owned()
    }
}

#[cfg(feature = "settings-ui")]
fn fetch_bytes(
    options: &Options,
    url: &str,
    api: bool,
    handle: &ProgressHandle,
    dir: &Path,
) -> Result<Vec<u8>> {
    if handle.is_cancelled() {
        anyhow::bail!("已取消操作");
    }
    let output = dir.join("fetch.out");
    let errors = dir.join("fetch.err");
    let _ = fs::remove_file(&output);
    let mut cmd = curl_command()?;
    curl_args(&mut cmd, &options.proxy);
    cmd.args(["--max-time", "30", "--max-filesize"])
        .arg(MAX_RELEASE_BYTES.to_string())
        .args(["--user-agent", "MouseInc-X"]);
    if api {
        cmd.args(["--header", "Accept: application/vnd.github+json"]);
    }
    cmd.arg("--output")
        .arg(&output)
        .arg("--url")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            fs::File::create(&errors).context("无法创建版本请求日志")?,
        ));
    let mut child = cmd.spawn().context("无法运行系统 curl.exe")?;
    let deadline = Instant::now() + Duration::from_secs(35);
    loop {
        if handle.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("已取消操作");
        }
        if let Some(status) = child.try_wait().context("等待 BongoCat 版本请求时失败")? {
            if !status.success() {
                let detail = fs::read_to_string(&errors).unwrap_or_default();
                anyhow::bail!(
                    "获取 BongoCat 发布信息失败：{}",
                    curl_detail(&detail, status)
                );
            }
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("获取 BongoCat 发布信息超时");
        }
        thread::sleep(Duration::from_millis(30));
    }
    let bytes = fs::read(&output).context("读取 BongoCat 版本响应失败")?;
    ensure!(
        bytes.len() as u64 <= MAX_RELEASE_BYTES,
        "BongoCat 发布信息超过大小限制"
    );
    Ok(bytes)
}

#[cfg(feature = "settings-ui")]
fn fetch_installer(
    options: &Options,
    routes: &[Route],
    handle: &ProgressHandle,
    dir: &Path,
) -> Result<Installer> {
    let mut errors = Vec::new();
    for route in routes {
        if handle.is_cancelled() {
            return Err(make_failure(
                FailureStage::FetchVersion,
                "cancelled",
                "已取消操作",
                None,
                "",
            ));
        }
        handle.update(|progress| {
            *progress = Progress {
                stage: Stage::Fetching,
                route_label: route.label.clone(),
                ..Progress::default()
            };
        });
        let url = route.url(RELEASES_API);
        match fetch_bytes(options, &url, true, handle, dir).and_then(|json| select_installer(&json))
        {
            Ok(installer) => return Ok(installer),
            Err(error) => {
                if handle.is_cancelled() {
                    return Err(make_failure(
                        FailureStage::FetchVersion,
                        "cancelled",
                        "已取消操作",
                        None,
                        "",
                    ));
                }
                errors.push(format!("GitHub API · {} · {error:#}", route.label));
            }
        }
    }
    for route in routes {
        if handle.is_cancelled() {
            return Err(make_failure(
                FailureStage::FetchVersion,
                "cancelled",
                "已取消操作",
                None,
                "",
            ));
        }
        handle.update(|progress| {
            *progress = Progress {
                stage: Stage::Fetching,
                route_label: route.label.clone(),
                ..Progress::default()
            };
        });
        let url = route.url(LATEST_JSON);
        match fetch_bytes(options, &url, false, handle, dir).and_then(|json| select_latest(&json)) {
            Ok(installer) => return Ok(installer),
            Err(error) => {
                if handle.is_cancelled() {
                    return Err(make_failure(
                        FailureStage::FetchVersion,
                        "cancelled",
                        "已取消操作",
                        None,
                        "",
                    ));
                }
                errors.push(format!("latest.json · {} · {error:#}", route.label));
            }
        }
    }
    Err(make_failure(
        FailureStage::FetchVersion,
        "fetch_failed",
        "无法获取 BongoCat 版本信息",
        None,
        errors.join("\n"),
    ))
}

#[cfg(feature = "settings-ui")]
struct CurlOutcome {
    status: String,
    success: bool,
    exit_code: Option<i32>,
    stderr: String,
}

#[cfg(feature = "settings-ui")]
#[allow(clippy::too_many_arguments)]
fn curl_download_part(
    options: &Options,
    url: &str,
    file: &Path,
    resume: bool,
    total: u64,
    route_label: &str,
    handle: &ProgressHandle,
    error_log: &Path,
) -> Result<CurlOutcome> {
    if handle.is_cancelled() {
        anyhow::bail!("已取消操作");
    }
    let _ = fs::remove_file(error_log);
    let existing = fs::metadata(file).map(|meta| meta.len()).unwrap_or(0);
    handle.update(|progress| {
        *progress = Progress {
            stage: Stage::Downloading,
            received: existing,
            total,
            speed_bps: 0,
            route_label: route_label.to_owned(),
        };
    });
    let mut cmd = curl_command()?;
    curl_args(&mut cmd, &options.proxy);
    cmd.args([
        "--max-time",
        &DOWNLOAD_TIMEOUT_SECS.to_string(),
        "--max-filesize",
    ])
    .arg(MAX_INSTALLER.to_string())
    .arg("--header")
    .arg(format!(
        "User-Agent: MouseInc-X/{}",
        env!("CARGO_PKG_VERSION")
    ))
    .arg("--write-out")
    .arg("%{http_code}");
    if resume {
        cmd.args(["--continue-at", "-"]);
    }
    cmd.arg("--output")
        .arg(file)
        .arg("--url")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(
            fs::File::create(error_log).context("无法创建下载日志")?,
        ));
    let mut child = cmd.spawn().context("无法运行系统 curl.exe")?;
    let mut last_time = Instant::now();
    let mut last_bytes = existing;
    let mut speed = 0u64;
    let mut latest_received = existing;
    loop {
        if handle.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("已取消操作");
        }
        if child
            .try_wait()
            .context("等待 BongoCat 下载时失败")?
            .is_some()
        {
            break;
        }
        let now = Instant::now();
        let elapsed = now.duration_since(last_time);
        if elapsed >= Duration::from_millis(100) {
            let received = fs::metadata(file)
                .map(|meta| meta.len())
                .unwrap_or(last_bytes);
            if received >= last_bytes {
                speed = ((received - last_bytes) as u128 * 1000)
                    .checked_div(elapsed.as_millis().max(1))
                    .unwrap_or(0) as u64;
            }
            last_bytes = received;
            latest_received = received;
            last_time = now;
            handle.update(|progress| {
                progress.stage = Stage::Downloading;
                progress.received = received;
                progress.total = total;
                progress.speed_bps = speed;
                progress.route_label = route_label.to_owned();
            });
        }
        thread::sleep(Duration::from_millis(30));
    }
    let output = child
        .wait_with_output()
        .context("读取 BongoCat 下载结果失败")?;
    let final_bytes = fs::metadata(file)
        .map(|meta| meta.len())
        .unwrap_or(latest_received);
    handle.update(|progress| {
        progress.stage = Stage::Downloading;
        progress.received = final_bytes;
        progress.total = total;
        progress.speed_bps = 0;
        progress.route_label = route_label.to_owned();
    });
    Ok(CurlOutcome {
        status: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        success: output.status.success(),
        exit_code: output.status.code(),
        stderr: fs::read_to_string(error_log).unwrap_or_default(),
    })
}

#[cfg(feature = "settings-ui")]
fn mz_pe_offset(bytes: &[u8]) -> Option<u64> {
    if bytes.len() < 64 || &bytes[..2] != b"MZ" {
        return None;
    }
    Some(u64::from(u32::from_le_bytes(
        bytes[0x3c..0x40].try_into().ok()?,
    )))
}

#[cfg(all(feature = "settings-ui", test))]
fn pe_signature_ok(bytes: &[u8]) -> bool {
    let Some(offset) = mz_pe_offset(bytes) else {
        return false;
    };
    let Ok(offset) = usize::try_from(offset) else {
        return false;
    };
    bytes
        .get(offset..offset.saturating_add(4))
        .is_some_and(|signature| signature == b"PE\0\0")
}

#[cfg(feature = "settings-ui")]
fn pe_file_ok(path: &Path) -> Result<bool> {
    if fs::metadata(path).map(|meta| meta.len()).unwrap_or(0) < 64 {
        return Ok(false);
    }
    let mut file = fs::File::open(path).context("无法读取 BongoCat 安装包")?;
    let mut header = [0u8; 64];
    if file.read_exact(&mut header).is_err() {
        return Ok(false);
    }
    let Some(offset) = mz_pe_offset(&header) else {
        return Ok(false);
    };
    let len = file.metadata()?.len();
    if offset.saturating_add(4) > len {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(offset))
        .context("无法读取 BongoCat 安装包")?;
    let mut signature = [0u8; 4];
    if file.read_exact(&mut signature).is_err() {
        return Ok(false);
    }
    Ok(&signature == b"PE\0\0")
}

#[cfg(feature = "settings-ui")]
fn verify_installer(
    path: &Path,
    expected_size: Option<u64>,
    expected_version: Option<&str>,
) -> Result<()> {
    use windows::core::w;
    let meta = fs::metadata(path).context("找不到 BongoCat 安装包")?;
    ensure!(meta.is_file(), "找不到 BongoCat 安装包");
    let actual = meta.len();
    ensure!(
        actual > 0 && actual <= MAX_INSTALLER,
        "BongoCat 安装包大小无效"
    );
    if let Some(expected) = expected_size {
        ensure!(
            actual == expected,
            "BongoCat 安装包大小不符（预期 {expected} 字节，实际 {actual} 字节）"
        );
    }
    ensure!(
        pe_file_ok(path).context("无法校验 BongoCat 安装包")?,
        "BongoCat 安装包不是有效的 PE 文件"
    );
    let Some(data) = version_data(path)? else {
        anyhow::bail!("BongoCat 安装包缺少产品信息");
    };
    ensure!(
        version_string(&data, w!("\\StringFileInfo\\040904b0\\ProductName")).as_deref()
            == Some("BongoCat"),
        "BongoCat 安装包产品信息不匹配"
    );
    let Some(version) = version_string(&data, w!("\\StringFileInfo\\040904b0\\ProductVersion"))
    else {
        anyhow::bail!("BongoCat 安装包缺少版本信息");
    };
    let version = version.trim();
    ensure!(!version.is_empty(), "BongoCat 安装包缺少版本信息");
    if let Some(expected) = expected_version {
        ensure!(
            version == expected.trim().trim_start_matches('v'),
            "BongoCat 安装包版本与发布信息不一致"
        );
    }
    Ok(())
}

#[cfg(feature = "settings-ui")]
fn download_installer(
    options: &Options,
    routes: &[Route],
    installer: &Installer,
    dir: &Path,
    handle: &ProgressHandle,
) -> Result<PathBuf> {
    let mut download_errors = Vec::new();
    let mut verify_errors = Vec::new();
    let mut last_verify_error = None;
    let error_log = dir.join("curl-error.txt");
    let expected_size = installer.size;
    let total = expected_size.unwrap_or(0);
    for (index, route) in routes.iter().enumerate() {
        let url = route.url(&installer.url);
        let part = dir.join(format!("installer-{index}.part"));
        for attempt in 0..2 {
            if handle.is_cancelled() {
                return Err(make_failure(
                    FailureStage::Download,
                    "cancelled",
                    "已取消操作",
                    Some(part),
                    download_errors.join("\n"),
                ));
            }
            if let Some(expected) = expected_size
                && fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0) > expected
            {
                let _ = fs::remove_file(&part);
            }
            let existing = fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
            let first = match curl_download_part(
                options,
                &url,
                &part,
                existing > 0,
                total,
                &route.label,
                handle,
                &error_log,
            ) {
                Ok(outcome) => outcome,
                Err(error) => {
                    if handle.is_cancelled() {
                        return Err(make_failure(
                            FailureStage::Download,
                            "cancelled",
                            "已取消操作",
                            Some(part),
                            download_errors.join("\n"),
                        ));
                    }
                    download_errors
                        .push(format!("{} · {} · {error:#}", route.label, installer.name));
                    continue;
                }
            };
            let outcome = if existing > 0
                && (first.status == "416"
                    || (first.status == "200" && (first.success || first.exit_code == Some(33))))
            {
                // 服务端忽略 Range 或续传区间失效时，清空分片从头下载一次。
                let _ = fs::remove_file(&part);
                match curl_download_part(
                    options,
                    &url,
                    &part,
                    false,
                    total,
                    &route.label,
                    handle,
                    &error_log,
                ) {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        if handle.is_cancelled() {
                            return Err(make_failure(
                                FailureStage::Download,
                                "cancelled",
                                "已取消操作",
                                Some(part),
                                download_errors.join("\n"),
                            ));
                        }
                        download_errors
                            .push(format!("{} · {} · {error:#}", route.label, installer.name));
                        continue;
                    }
                }
            } else {
                first
            };
            let ok_status = outcome.success && matches!(outcome.status.as_str(), "200" | "206");
            if !ok_status || outcome.exit_code == Some(33) {
                let detail = outcome.stderr.trim();
                download_errors.push(format!(
                    "{} · HTTP {} · curl {:?}{}",
                    route.label,
                    if outcome.status.is_empty() {
                        "无响应"
                    } else {
                        &outcome.status
                    },
                    outcome.exit_code,
                    if detail.is_empty() {
                        String::new()
                    } else {
                        format!(" · {detail}")
                    }
                ));
                if attempt == 0 {
                    thread::sleep(Duration::from_millis(200));
                }
                continue;
            }
            let actual = fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
            let size_ok = expected_size.is_none_or(|expected| actual == expected);
            if !size_ok || actual == 0 || actual > MAX_INSTALLER {
                let message = if let Some(expected) = expected_size {
                    format!(
                        "{} · 大小不符（预期 {expected} 字节，实际 {actual} 字节）",
                        route.label
                    )
                } else {
                    format!("{} · 安装包大小无效（{actual} 字节）", route.label)
                };
                download_errors.push(message);
                let _ = fs::remove_file(&part);
                continue;
            }
            handle.update(|progress| {
                progress.stage = Stage::Verifying;
                progress.total = actual;
                progress.received = actual;
                progress.speed_bps = 0;
                progress.route_label = route.label.clone();
            });
            match verify_installer(&part, expected_size, installer.version.as_deref()) {
                Ok(()) => {
                    let file = dir.join("installer.exe");
                    fs::rename(&part, &file).context("无法保存 BongoCat 安装包")?;
                    if let Some(prefix) = &route.prefix {
                        remember_prefix(options, prefix);
                    }
                    return Ok(file);
                }
                Err(error) => {
                    let message = format!("{} · {error:#}", route.label);
                    last_verify_error = Some(error);
                    verify_errors.push(message);
                    let _ = fs::remove_file(&part);
                }
            }
        }
    }
    if handle.is_cancelled() {
        return Err(make_failure(
            FailureStage::Download,
            "cancelled",
            "已取消操作",
            None,
            String::new(),
        ));
    }
    let mut log = Vec::new();
    log.extend(download_errors.iter().cloned());
    log.extend(verify_errors.iter().cloned());
    if !verify_errors.is_empty() && download_errors.is_empty() {
        Err(make_failure(
            FailureStage::Verify,
            "verify_failed",
            last_verify_error
                .map(|error| format!("{error:#}"))
                .unwrap_or_else(|| "BongoCat 安装包校验失败".to_owned()),
            Some(dir.join("installer.exe")),
            log.join("\n"),
        ))
    } else {
        Err(make_failure(
            FailureStage::Download,
            "download_failed",
            "无法下载 BongoCat 安装包",
            Some(dir.join("installer.exe")),
            log.join("\n"),
        ))
    }
}

#[cfg(feature = "settings-ui")]
fn run_silent(installer: &Path, dir: &Path) -> std::io::Result<std::process::ExitStatus> {
    let mut cmd = Command::new(installer);
    cmd.arg("/S")
        .current_dir(dir)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);
    // 官方 Windows 安装器为 NSIS，/S 静默安装到当前用户目录并写入卸载登记。
    cmd.status()
}

#[cfg(feature = "settings-ui")]
fn run_wizard(installer: &Path, dir: &Path) -> std::io::Result<std::process::ExitStatus> {
    Command::new(installer)
        .current_dir(dir)
        .stdin(Stdio::null())
        .status()
}

#[cfg(feature = "settings-ui")]
fn detect_after_install() -> Result<PathBuf> {
    let deadline = Instant::now() + Duration::from_secs(INSTALL_WAIT_SECS);
    loop {
        match detect() {
            Ok(path) => return Ok(path),
            Err(error) => {
                if Instant::now() >= deadline {
                    return Err(error).context("BongoCat 安装完成但无法自动绑定");
                }
            }
        }
        thread::sleep(Duration::from_millis(INSTALL_POLL_MS));
    }
}

#[cfg(feature = "settings-ui")]
fn install_and_detect(installer: &Path, dir: &Path, handle: &ProgressHandle) -> Result<PathBuf> {
    handle.set(Progress {
        stage: Stage::Installing,
        ..Progress::default()
    });
    let mut log = Vec::new();
    let silent = run_silent(installer, dir);
    let mut need_wizard = match &silent {
        Ok(status) => {
            log.push(format!("静默安装退出：{status}"));
            if !status.success() {
                true
            } else {
                handle.set(Progress {
                    stage: Stage::Detecting,
                    ..Progress::default()
                });
                match detect_after_install() {
                    Ok(path) => return Ok(path),
                    Err(error) => {
                        log.push(format!("静默安装后检测：{error:#}"));
                        true
                    }
                }
            }
        }
        Err(error) => {
            log.push(format!("静默安装无法启动：{error}"));
            true
        }
    };
    if need_wizard {
        log.push("启动图形安装向导等待用户完成".to_owned());
        handle.set(Progress {
            stage: Stage::Installing,
            ..Progress::default()
        });
        match run_wizard(installer, dir) {
            Ok(status) if status.success() => log.push(format!("安装向导退出：{status}")),
            Ok(status) => {
                log.push(format!("安装向导退出失败：{status}"));
                return Err(make_failure(
                    FailureStage::RunInstaller,
                    "wizard_failed",
                    "BongoCat 安装向导未能完成安装",
                    Some(installer.to_path_buf()),
                    log.join("\n"),
                ));
            }
            Err(error) => {
                log.push(format!("安装向导无法启动：{error}"));
                return Err(make_failure(
                    FailureStage::RunInstaller,
                    "wizard_launch_failed",
                    "无法启动 BongoCat 安装向导",
                    Some(installer.to_path_buf()),
                    log.join("\n"),
                ));
            }
        }
        handle.set(Progress {
            stage: Stage::Detecting,
            ..Progress::default()
        });
        match detect_after_install() {
            Ok(path) => return Ok(path),
            Err(error) => {
                log.push(format!("安装向导后检测：{error:#}"));
                return Err(make_failure(
                    FailureStage::DetectAfterInstall,
                    "detect_timeout",
                    "BongoCat 安装完成但无法自动绑定",
                    Some(installer.to_path_buf()),
                    log.join("\n"),
                ));
            }
        }
    }
    need_wizard = false;
    let _ = need_wizard;
    Err(make_failure(
        FailureStage::DetectAfterInstall,
        "detect_timeout",
        "BongoCat 安装完成但无法自动绑定",
        Some(installer.to_path_buf()),
        log.join("\n"),
    ))
}

#[cfg(feature = "settings-ui")]
pub(crate) fn download_and_install(options: &Options, handle: &ProgressHandle) -> Result<PathBuf> {
    if let Err(error) = options.validate() {
        return Err(make_failure(
            FailureStage::FetchVersion,
            "invalid_options",
            "更新或代理设置无效",
            None,
            format!("{error:#}"),
        ));
    }
    crate::update::validate_proxy(&options.proxy).map_err(|error| {
        make_failure(
            FailureStage::FetchVersion,
            "invalid_options",
            "代理地址无效",
            None,
            format!("{error:#}"),
        )
    })?;
    handle.set(Progress {
        stage: Stage::Fetching,
        ..Progress::default()
    });
    let dir = match tempfile::Builder::new()
        .prefix("mouseinc-bongocat-")
        .tempdir()
    {
        Ok(dir) => dir,
        Err(error) => {
            return Err(make_failure(
                FailureStage::Download,
                "temp_dir_failed",
                "无法创建临时目录",
                None,
                format!("{error:#}"),
            ));
        }
    };
    let routes = candidate_routes(options);
    let installer = fetch_installer(options, &routes, handle, dir.path())?;
    let file = download_installer(options, &routes, &installer, dir.path(), handle)?;
    install_and_detect(&file, dir.path(), handle)
}

#[cfg(feature = "settings-ui")]
pub(crate) fn install_local(
    options: &Options,
    selected: &Path,
    handle: &ProgressHandle,
) -> Result<PathBuf> {
    if let Err(error) = crate::update::validate_proxy(&options.proxy) {
        return Err(make_failure(
            FailureStage::Verify,
            "invalid_options",
            "代理地址无效",
            Some(selected.to_path_buf()),
            format!("{error:#}"),
        ));
    }
    let installer = (|| -> Result<PathBuf> {
        local_path(selected)?;
        let path = fs::canonicalize(selected).context("找不到 BongoCat 安装包")?;
        local_path(&path)?;
        ensure!(
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("exe")),
            "请选择 BongoCat 安装包 .exe 文件"
        );
        Ok(path)
    })()
    .map_err(|error| {
        make_failure(
            FailureStage::Verify,
            "local_invalid",
            format!("{error:#}"),
            Some(selected.to_path_buf()),
            String::new(),
        )
    })?;
    handle.set(Progress {
        stage: Stage::Verifying,
        ..Progress::default()
    });
    verify_installer(&installer, None, None).map_err(|error| {
        make_failure(
            FailureStage::Verify,
            "verify_failed",
            format!("{error:#}"),
            Some(installer.clone()),
            String::new(),
        )
    })?;
    let dir = installer
        .parent()
        .context("BongoCat 安装包目录无效")
        .map_err(|error| {
            make_failure(
                FailureStage::RunInstaller,
                "installer_dir_invalid",
                format!("{error:#}"),
                Some(installer.clone()),
                String::new(),
            )
        })?;
    install_and_detect(&installer, dir, handle)
}

#[cfg(feature = "settings-ui")]
fn is_bongocat_install_dir(dir: &Path, local_app_data: Option<&Path>) -> bool {
    let Some(name) = dir.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if !name.eq_ignore_ascii_case("BongoCat") {
        return false;
    }
    if let Some(local) = local_app_data {
        let norm = |p: &Path| {
            p.to_string_lossy()
                .trim_start_matches(r"\\?\")
                .trim_end_matches(['\\', '/'])
                .to_ascii_lowercase()
        };
        if norm(dir) == norm(local) || norm(dir) == norm(&local.join("Programs")) {
            return false;
        }
    }
    true
}

#[cfg(feature = "settings-ui")]
pub(crate) fn uninstall(cfg: &Config) -> Result<()> {
    if let Some(hwnd) = owner_window() {
        if let Some(pid) = owner_pid(hwnd) {
            let _ = terminate_pid(pid);
        }
        for _ in 0..20 {
            if owner_window().is_none() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
    let bound = cfg
        .bongocat
        .as_deref()
        .and_then(|path| bind(path).ok())
        .or_else(|| detect().ok());
    let mut uninstallers = registered_uninstallers();
    if let Some(parent) = bound.as_deref().and_then(Path::parent) {
        let candidate = parent.join(UNINSTALLER);
        if candidate.is_file() {
            uninstallers.push(candidate);
        }
    }
    uninstallers = dedup_paths(uninstallers);
    let uninstaller = uninstallers.into_iter().find(|path| path.is_file());
    let Some(uninstaller) = uninstaller else {
        if bound.as_ref().is_some_and(|path| path.is_file()) {
            return Err(make_failure(
                FailureStage::RunInstaller,
                "uninstall_failed",
                "未找到 BongoCat 卸载程序",
                bound,
                String::new(),
            ));
        }
        return Ok(());
    };
    let dir = uninstaller.parent().context("BongoCat 卸载程序目录无效")?;
    let mut cmd = Command::new(&uninstaller);
    cmd.arg("/S")
        .current_dir(dir)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);
    let status = cmd.status().map_err(|error| {
        make_failure(
            FailureStage::RunInstaller,
            "uninstall_failed",
            "无法启动 BongoCat 卸载程序",
            Some(uninstaller.clone()),
            format!("{error:#}"),
        )
    })?;
    if !status.success() {
        return Err(make_failure(
            FailureStage::RunInstaller,
            "uninstall_failed",
            format!("BongoCat 卸载程序退出失败（{status}）"),
            Some(uninstaller.clone()),
            String::new(),
        ));
    }
    // NSIS 卸载器会复制到临时目录后由子进程继续删除，主进程退出时 exe 可能已消失，
    // 但 uninstall.exe、注册表键和 resources 仍由子进程处理；等待整个卸载结束再清理。
    let unfinished = || {
        bound.as_ref().is_some_and(|exe| exe.exists())
            || uninstaller.exists()
            || !registry_entries().is_empty()
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    while unfinished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(250));
    }
    if unfinished() {
        return Err(make_failure(
            FailureStage::RunInstaller,
            "uninstall_failed",
            "BongoCat 卸载未完成",
            bound.clone().or(Some(uninstaller.clone())),
            String::new(),
        ));
    }
    let mut dirs = Vec::new();
    if let Some(parent) = bound.as_deref().and_then(Path::parent) {
        dirs.push(parent.to_path_buf());
    }
    dirs.push(dir.to_path_buf());
    for entry in registry_entries() {
        if let Some(location) = &entry.install_location {
            dirs.push(PathBuf::from(strip_quotes(location)));
        }
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    if let Some(local) = &local {
        dirs.push(local.join("BongoCat"));
    }
    for dir in dedup_paths(dirs) {
        if !dir.exists() || dir.join(EXE).exists() || dir.join(UNINSTALLER).exists() {
            continue;
        }
        if is_bongocat_install_dir(&dir, local.as_deref()) {
            // 官方卸载器会遗留 resources 等安装目录文件；NSIS 子进程可能在主进程退出后仍短暂占用目录。
            for _ in 0..20 {
                if !dir.exists() || fs::remove_dir_all(&dir).is_ok() {
                    break;
                }
                thread::sleep(Duration::from_millis(250));
            }
        }
    }
    // 遵循官方 ADR-0023：默认卸载仅清理产品安装文件，不擅自删除用户在 %APPDATA%\com.ayangweb.bongo-cat 的模型与配置。
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{TrayPin, validate};

    #[test]
    fn nsis_install_location_preserves_spaces_and_non_ascii() {
        let path = r"D:\桌宠工具\BongoCat";
        let value: Vec<_> = format!("\"{path}\"\0").encode_utf16().collect();
        assert_eq!(install_dir(&value), Path::new(path));
        let unquoted: Vec<_> = path.encode_utf16().collect();
        assert_eq!(install_dir(&unquoted), Path::new(path));
    }

    #[test]
    fn refuses_relative_and_network_paths_before_probing_files() {
        assert!(canonical_exe(Path::new(EXE)).is_err());
        assert!(canonical_exe(Path::new(r"\\server\share\bongocat-app.exe")).is_err());
        assert!(canonical_exe(Path::new(r"\\?\UNC\server\share\bongocat-app.exe")).is_err());
    }

    #[test]
    fn refuses_launch_when_uninstalled_disabled_or_unbound() -> Result<()> {
        let mut cfg = Config::default();
        assert!(open(&cfg).unwrap_err().to_string().contains("未添加"));
        cfg.set_installed(ModuleId::BongoCat, true)?;
        assert!(open(&cfg).unwrap_err().to_string().contains("请先启用"));
        cfg.set_enabled(ModuleId::BongoCat, true)?;
        assert!(
            open(&cfg)
                .unwrap_err()
                .to_string()
                .contains("请先在设置中心接入")
        );
        Ok(())
    }

    #[test]
    fn removing_integration_forgets_binding_and_preserves_live_echo_policy() -> Result<()> {
        let mut cfg = Config::default();
        let echo = ModuleId::LiveEcho;
        cfg.app_profiles
            .entry("editor.exe".into())
            .or_default()
            .modules
            .insert(echo, true);
        cfg.set_installed(ModuleId::BongoCat, true)?;
        cfg.set_enabled(ModuleId::BongoCat, true)?;
        cfg.bongocat = Some(PathBuf::from(r"C:\BongoCat\bongocat-app.exe"));
        cfg.tray_pins.push(TrayPin::OpenBongoCat);
        validate(&cfg)?;
        assert!(cfg.tray_pin_available(TrayPin::OpenBongoCat));
        assert!(!cfg.needs_listener(ModuleId::BongoCat));
        assert!(!cfg.enabled_for(ModuleId::BongoCat, "editor.exe"));
        assert!(cfg.needs_listener(echo));
        assert!(cfg.enabled_for(echo, "editor.exe"));

        cfg.set_enabled(ModuleId::BongoCat, false)?;
        validate(&cfg)?;
        assert!(!cfg.tray_pin_available(TrayPin::OpenBongoCat));
        assert_eq!(cfg.tray_pins, [TrayPin::OpenBongoCat]);
        assert!(cfg.bongocat.is_some());
        assert!(!cfg.modules[&echo]);
        assert!(cfg.needs_listener(echo));
        assert!(cfg.enabled_for(echo, "editor.exe"));

        cfg.set_installed(ModuleId::BongoCat, false)?;
        validate(&cfg)?;
        assert!(cfg.tray_pins.is_empty());
        assert!(cfg.bongocat.is_none());
        assert!(cfg.enabled_for(echo, "editor.exe"));
        cfg.set_installed(ModuleId::BongoCat, true)?;
        assert!(!cfg.modules[&ModuleId::BongoCat]);
        assert!(cfg.bongocat.is_none());
        Ok(())
    }

    #[cfg(feature = "settings-ui")]
    const RELEASE: &str = r#"{
        "tag_name": "v2.4.1",
        "assets": [
            {"name": "BongoCat_2.4.1_aarch64.dmg", "size": 100, "browser_download_url": "https://github.com/ayangweb/BongoCat/releases/download/v2.4.1/BongoCat_2.4.1_aarch64.dmg"},
            {"name": "BongoCat_2.4.1_x64.exe", "size": 11018656, "browser_download_url": "https://github.com/ayangweb/BongoCat/releases/download/v2.4.1/BongoCat_2.4.1_x64.exe"},
            {"name": "BongoCat_2.4.1_x64.exe.sig", "size": 300, "browser_download_url": "https://github.com/ayangweb/BongoCat/releases/download/v2.4.1/BongoCat_2.4.1_x64.exe.sig"}
        ]
    }"#;

    #[cfg(feature = "settings-ui")]
    const LATEST: &str = r#"{
        "version": "2.4.1",
        "notes": "release notes",
        "platforms": {
            "macos-aarch64": {"url": "https://github.com/ayangweb/BongoCat/releases/download/v2.4.1/BongoCat_2.4.1_aarch64.dmg"},
            "windows-x86_64": {
                "url": "https://github.com/ayangweb/BongoCat/releases/download/v2.4.1/BongoCat_2.4.1_x64.exe",
                "signature": "ignored",
                "format": "nsis"
            }
        }
    }"#;

    #[cfg(feature = "settings-ui")]
    #[test]
    fn selects_windows_x64_installer_and_ignores_other_assets() -> Result<()> {
        let installer = select_installer(RELEASE.as_bytes())?;
        assert_eq!(installer.name, "BongoCat_2.4.1_x64.exe");
        assert_eq!(installer.size, Some(11_018_656));
        assert_eq!(
            installer.url,
            "https://github.com/ayangweb/BongoCat/releases/download/v2.4.1/BongoCat_2.4.1_x64.exe"
        );
        assert_eq!(installer.version.as_deref(), Some("2.4.1"));
        Ok(())
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn parses_latest_manifest_and_rejects_missing_or_unsafe_assets() -> Result<()> {
        let installer = select_latest(LATEST.as_bytes())?;
        assert_eq!(installer.name, "BongoCat_2.4.1_x64.exe");
        assert_eq!(installer.size, None);
        assert_eq!(installer.version.as_deref(), Some("2.4.1"));
        assert_eq!(
            installer.url,
            "https://github.com/ayangweb/BongoCat/releases/download/v2.4.1/BongoCat_2.4.1_x64.exe"
        );
        let missing =
            r#"{"version":"2.4.1","platforms":{"macos-x86_64":{"url":"https://a.example/x.dmg"}}}"#;
        assert!(select_latest(missing.as_bytes()).is_err());
        let bad_format = LATEST.replace("\"nsis\"", "\"dmg\"");
        assert!(select_latest(bad_format.as_bytes()).is_err());
        let http = LATEST.replace("https://github.com", "http://github.com");
        assert!(select_latest(http.as_bytes()).is_err());
        let creds = LATEST.replace("https://github.com", "https://user:pass@github.com");
        assert!(select_latest(creds.as_bytes()).is_err());
        let wrong_name = LATEST.replace("BongoCat_2.4.1_x64.exe", "other.exe");
        assert!(select_latest(wrong_name.as_bytes()).is_err());
        Ok(())
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn rejects_ambiguous_or_unsafe_installers() {
        let two = r#"{"assets": [
            {"name": "BongoCat_1_x64.exe", "size": 1, "browser_download_url": "https://a.example/x.exe"},
            {"name": "BongoCat_2_x64.exe", "size": 1, "browser_download_url": "https://a.example/y.exe"}
        ]}"#;
        assert!(select_installer(two.as_bytes()).is_err());
        let missing = r#"{"assets": [
            {"name": "BongoCat_1_x64.exe.sig", "size": 1, "browser_download_url": "https://a.example/x.sig"}
        ]}"#;
        assert!(select_installer(missing.as_bytes()).is_err());
        for (size, url) in [
            (0u64, "https://a.example/x.exe"),
            (128 * 1024 * 1024 + 1, "https://a.example/x.exe"),
            (10, "http://a.example/x.exe"),
            (10, "https://user:pass@a.example/x.exe"),
        ] {
            let json = format!(
                r#"{{"assets":[{{"name":"BongoCat_1_x64.exe","size":{size},"browser_download_url":"{url}"}}]}}"#
            );
            assert!(select_installer(json.as_bytes()).is_err(), "{url} {size}");
        }
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn progress_fraction_is_bounded_and_stage_aware() {
        let downloading = Progress {
            stage: Stage::Downloading,
            received: 5,
            total: 10,
            speed_bps: 512,
            route_label: "GH-Proxy 主线".into(),
        };
        assert_eq!(downloading.fraction(), 0.5);
        assert_eq!(
            Progress {
                stage: Stage::Downloading,
                received: 20,
                total: 10,
                speed_bps: 0,
                route_label: String::new(),
            }
            .fraction(),
            1.0
        );
        assert_eq!(
            Progress {
                stage: Stage::Fetching,
                received: 5,
                total: 10,
                speed_bps: 0,
                route_label: String::new(),
            }
            .fraction(),
            0.0
        );
        for stage in [Stage::Verifying, Stage::Installing, Stage::Detecting] {
            assert_eq!(
                Progress {
                    stage,
                    received: 0,
                    total: 0,
                    speed_bps: 0,
                    route_label: String::new(),
                }
                .fraction(),
                1.0
            );
        }
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn resolves_route_fallbacks_and_remembers_last_good_mirror() {
        let mut options = Options::default();
        let routes = candidate_routes(&options);
        assert_eq!(routes.len(), DEFAULT_MIRRORS.len() + 1);
        assert_eq!(routes.first().unwrap().label, "GH-Proxy 主线");
        assert_eq!(routes.last().unwrap().label, OFFICIAL_LABEL);
        assert_eq!(
            routes[0].url(RELEASES_API),
            format!("https://gh-proxy.org/{RELEASES_API}")
        );

        options.last_good_mirror = Some("https://gh-proxy.com/".into());
        let routes = candidate_routes(&options);
        assert_eq!(routes.first().unwrap().label, "GH-Proxy 备用");
        assert_eq!(
            routes
                .iter()
                .filter(|route| route.label == "GH-Proxy 备用")
                .count(),
            1
        );

        options.route_mode = RouteMode::OfficialOnly;
        let routes = candidate_routes(&options);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].label, OFFICIAL_LABEL);

        options.route_mode = RouteMode::Custom;
        options.mirrors = vec![
            "https://mirror.example/".into(),
            "not-a-url".into(),
            "https://gh-proxy.org/".into(),
        ];
        let routes = candidate_routes(&options);
        assert_eq!(routes.len(), 3);
        assert_eq!(routes[0].label, "mirror.example");
        assert_eq!(routes[1].label, "GH-Proxy 主线");
        assert_eq!(routes[2].label, OFFICIAL_LABEL);

        options.route_mode = RouteMode::Auto;
        options.mirrors = vec!["https://mirror.example/".into()];
        let routes = candidate_routes(&options);
        assert_eq!(routes[0].label, "mirror.example");
        assert_eq!(routes[1].label, OFFICIAL_LABEL);
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn formats_size_and_speed_for_progress_ui() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "2 KB");
        assert_eq!(format_size(11_018_656), "10.5 MB");
        assert_eq!(format_speed(512 * 1024), "512 KB/s");
        assert_eq!(format_speed(3 * 1024 * 1024), "3.0 MB/s");
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn parses_uninstall_registry_paths() {
        assert_eq!(
            parse_display_icon(r#""C:\Users\me\AppData\Local\BongoCat\bongocat-app.exe",0"#),
            Some(PathBuf::from(
                r"C:\Users\me\AppData\Local\BongoCat\bongocat-app.exe"
            ))
        );
        assert_eq!(
            parse_display_icon(r"C:\Tools\BongoCat\bongocat-app.exe,-101"),
            Some(PathBuf::from(r"C:\Tools\BongoCat\bongocat-app.exe"))
        );
        assert_eq!(
            parse_uninstall_string(r#""C:\Tools\BongoCat\uninstall.exe" /S"#),
            Some(PathBuf::from(r"C:\Tools\BongoCat\uninstall.exe"))
        );
        assert_eq!(
            parse_uninstall_string(r"C:\Tools\BongoCat\uninstall.exe /S"),
            Some(PathBuf::from(r"C:\Tools\BongoCat\uninstall.exe"))
        );
        let entry = UninstallEntry {
            display_name: Some("BongoCat".into()),
            install_location: Some(r#""C:\Users\me\AppData\Local\BongoCat""#.into()),
            display_icon: Some(r#""C:\Users\me\AppData\Local\BongoCat\bongocat-app.exe""#.into()),
            uninstall_string: Some(r#""C:\Users\me\AppData\Local\BongoCat\uninstall.exe""#.into()),
        };
        assert!(display_name_matches(" BongoCat "));
        assert!(!display_name_matches("BongoCat2"));
        assert_eq!(
            entry.candidates(),
            vec![PathBuf::from(
                r"C:\Users\me\AppData\Local\BongoCat\bongocat-app.exe"
            )]
        );
        assert_eq!(
            entry.uninstaller(),
            Some(PathBuf::from(
                r"C:\Users\me\AppData\Local\BongoCat\uninstall.exe"
            ))
        );
        let local = Path::new(r"C:\Users\me\AppData\Local");
        assert_eq!(
            fallback_paths(local),
            [
                local.join("BongoCat").join(EXE),
                local.join("Programs").join("BongoCat").join(EXE),
            ]
        );
        assert!(is_bongocat_install_dir(
            Path::new(r"C:\Custom\BongoCat"),
            Some(local)
        ));
        assert!(is_bongocat_install_dir(
            &local.join("BongoCat"),
            Some(local)
        ));
        assert!(is_bongocat_install_dir(
            &local.join("Programs").join("BongoCat"),
            Some(local)
        ));
        assert!(!is_bongocat_install_dir(local, Some(local)));
        assert!(!is_bongocat_install_dir(
            &local.join("Programs"),
            Some(local)
        ));
        assert!(!is_bongocat_install_dir(
            &local.join("Anything"),
            Some(local)
        ));
        assert!(!is_bongocat_install_dir(
            Path::new(r"C:\Custom\Other"),
            Some(local)
        ));
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn structured_failure_keeps_stage_code_target_and_log() {
        let target = PathBuf::from(r"C:\Temp\installer.exe");
        let error = make_failure(
            FailureStage::Download,
            "download_failed",
            "下载失败",
            Some(target.clone()),
            "线路 A: timeout",
        );
        let failure = failure_from(&error);
        assert_eq!(failure.stage, FailureStage::Download);
        assert_eq!(failure.stage.label(), "下载安装包");
        assert_eq!(failure.code, "download_failed");
        assert_eq!(failure.message, "下载失败");
        assert_eq!(failure.target, Some(target));
        assert_eq!(failure.log, "线路 A: timeout");
        assert_eq!(failure.title(), "安装失败");
        assert_eq!(error.to_string(), "下载失败");
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn validates_pe_headers_and_rejects_invalid_local_installers() -> Result<()> {
        let mut mz = vec![0u8; 0x80];
        mz[..2].copy_from_slice(b"MZ");
        mz[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        assert!(!pe_signature_ok(&mz));
        mz[0x40..0x44].copy_from_slice(b"PE\0\0");
        assert!(pe_signature_ok(&mz));
        let mut not_mz = mz.clone();
        not_mz[0] = b'X';
        assert!(!pe_signature_ok(&not_mz));

        let dir = tempfile::tempdir()?;
        let missing = dir.path().join("missing.exe");
        assert!(verify_installer(&missing, None, None).is_err());
        let empty = dir.path().join("empty.exe");
        fs::write(&empty, b"")?;
        assert!(verify_installer(&empty, None, None).is_err());
        let text = dir.path().join("text.exe");
        fs::write(&text, b"this is not a portable executable")?;
        assert!(verify_installer(&text, None, None).is_err());
        let pe = dir.path().join("fake.exe");
        fs::write(&pe, &mz)?;
        let error = verify_installer(&pe, None, None).unwrap_err().to_string();
        assert!(error.contains("产品信息"), "{error}");
        assert!(verify_installer(&pe, Some(1), None).is_err());
        let local_ok = install_local(&Options::default(), &pe, &ProgressHandle::new());
        assert!(local_ok.is_err());
        assert!(!local_ok.unwrap_err().to_string().is_empty());
        Ok(())
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn progress_handle_can_be_cancelled() {
        let handle = ProgressHandle::new();
        assert!(!handle.is_cancelled());
        handle.cancel();
        assert!(handle.is_cancelled());
        assert_eq!(handle.snapshot().stage, Stage::Fetching);
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    #[ignore = "真实联网下载并安装/卸载本机 BongoCat，仅手动执行"]
    fn real_download_install_bind_launch_close_uninstall() -> Result<()> {
        assert!(detect().is_err(), "测试前本机必须没有已安装的 BongoCat");
        let handle = ProgressHandle::new();
        let watcher = handle.clone();
        let observing = Arc::new(AtomicBool::new(true));
        let stop = observing.clone();
        let observer = thread::spawn(move || {
            let mut samples = Vec::new();
            while stop.load(Ordering::Relaxed) {
                let snapshot = watcher.snapshot();
                if samples
                    .last()
                    .map(|last: &Progress| {
                        last.stage != snapshot.stage
                            || last.route_label != snapshot.route_label
                            || last.received != snapshot.received
                            || last.total != snapshot.total
                    })
                    .unwrap_or(true)
                {
                    samples.push(snapshot);
                }
                thread::sleep(Duration::from_millis(50));
            }
            samples
        });
        let started = Instant::now();
        let result = download_and_install(&Options::default(), &handle);
        observing.store(false, Ordering::Relaxed);
        let samples = observer.join().unwrap_or_default();
        let installed = result?;
        let elapsed = started.elapsed();
        let stages: Vec<_> = samples.iter().map(|p| format!("{:?}", p.stage)).collect();
        let routes: Vec<_> = {
            let mut unique = samples
                .iter()
                .map(|p| p.route_label.clone())
                .filter(|label| !label.is_empty())
                .collect::<Vec<_>>();
            unique.dedup();
            unique
        };
        let peak = samples.iter().map(|p| p.received).max().unwrap_or(0);
        let total = samples.iter().map(|p| p.total).max().unwrap_or(0);
        println!(
            "download_and_install elapsed={elapsed:?} installed={} stages={:?} routes={:?} peak={peak}/{total}",
            installed.display(),
            stages,
            routes
        );
        assert_eq!(installed, bind(&installed)?);
        let detected = detect()?;
        assert_eq!(detected, bind(&installed)?);
        let mut cfg = Config::default();
        cfg.set_installed(ModuleId::BongoCat, true)?;
        cfg.set_enabled(ModuleId::BongoCat, true)?;
        cfg.bongocat = Some(detected.clone());
        validate(&cfg)?;
        assert!(!running(&detected));
        open(&cfg)?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while !running(&detected) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(250));
        }
        let was_running = running(&detected);
        println!(
            "open running={was_running} pid_window={}",
            owner_window().and_then(owner_pid).unwrap_or(0)
        );
        assert!(was_running, "启动 BongoCat 后未检测到运行窗口");
        let closed = close(&cfg)?;
        println!("close requested={closed}");
        assert!(closed);
        let deadline = Instant::now() + Duration::from_secs(10);
        while running(&detected) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(100));
        }
        assert!(!running(&detected), "关闭后 BongoCat 仍在运行");
        uninstall(&cfg)?;
        let local_left = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .is_some_and(|local| local.join("BongoCat").exists());
        println!(
            "uninstall exe_exists={} local_exists={local_left}",
            detected.exists()
        );
        assert!(!detected.exists());
        assert!(!local_left);
        // 测试过程产生的临时 Roaming 数据仅由测试自行清理，不放入生产卸载逻辑。
        if let Some(roam) = std::env::var_os("APPDATA") {
            let data = PathBuf::from(roam).join("com.ayangweb.bongo-cat");
            if data.is_dir() {
                let _ = fs::remove_dir_all(data);
            }
        }
        assert!(detect().is_err());
        assert!(owner_window().is_none());
        Ok(())
    }
}
