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
    os::windows::process::CommandExt,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
#[cfg(feature = "settings-ui")]
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::{
    Win32::Storage::FileSystem::GetDriveTypeW,
    core::{PCWSTR, w},
};

const EXE: &str = "bongocat-app.exe";
#[cfg(feature = "settings-ui")]
const INSTALL_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\BongoCat");
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

#[cfg(feature = "settings-ui")]
const RELEASES_API: &str = "https://api.github.com/repos/ayangweb/BongoCat/releases/latest";
#[cfg(feature = "settings-ui")]
const MAX_INSTALLER: u64 = 128 * 1024 * 1024;
#[cfg(feature = "settings-ui")]
const MAX_RELEASE_BYTES: u64 = 1024 * 1024;

#[cfg(any(feature = "settings-ui", test))]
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
fn registered_exe() -> Result<PathBuf> {
    use windows::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
    };
    let mut value = vec![0u16; 32_768];
    let mut bytes = (value.len() * size_of::<u16>()) as u32;
    // 官方 Windows 当前用户安装器的登记也覆盖使用者自选的安装目录。
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            INSTALL_KEY,
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    ensure!(
        !matches!(code, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND),
        "没有找到当前用户安装的 BongoCat，请先运行官方安装器"
    );
    code.ok().context("读取 BongoCat 安装位置失败")?;
    let dir = install_dir(&value[..bytes as usize / size_of::<u16>()]);
    Ok(dir.join(EXE))
}

fn verify_product(path: &Path) -> Result<()> {
    use windows::{
        Win32::Storage::FileSystem::{
            GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
        },
        core::HSTRING,
    };

    let path = HSTRING::from(path.as_os_str());
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    ensure!(size > 0, "缺少 BongoCat 产品信息，请从官方渠道重新安装");
    let mut data = vec![0u32; (size as usize).div_ceil(size_of::<u32>())];
    unsafe { GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()) }
        .context("无法读取 BongoCat 产品信息")?;
    // Windows 发布版声明英语 Unicode 产品信息，参见官方 bongocat-app.rc。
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
pub(crate) fn detect() -> Result<PathBuf> {
    let path = registered_exe()?;
    bind(&path)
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
pub(crate) fn running(path: &Path) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Stage {
    #[default]
    Fetching,
    Downloading,
    Installing,
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Progress {
    pub stage: Stage,
    pub received: u64,
    pub total: u64,
}

#[cfg(feature = "settings-ui")]
impl Progress {
    pub(crate) fn fraction(self) -> f32 {
        match self.stage {
            Stage::Downloading if self.total > 0 => {
                (self.received.min(self.total) as f64 / self.total as f64) as f32
            }
            Stage::Installing => 1.0,
            _ => 0.0,
        }
    }
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Default)]
pub(crate) struct ProgressHandle(Arc<Mutex<Progress>>);

#[cfg(feature = "settings-ui")]
impl ProgressHandle {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn set(&self, progress: Progress) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = progress;
    }

    pub(crate) fn snapshot(&self) -> Progress {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(feature = "settings-ui")]
#[derive(Deserialize)]
struct Release {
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
#[derive(Debug, PartialEq, Eq)]
struct Installer {
    name: String,
    size: u64,
    url: String,
}

#[cfg(feature = "settings-ui")]
fn installer_name(name: &str) -> bool {
    name.starts_with("BongoCat_") && name.ends_with("_x64.exe")
}

#[cfg(feature = "settings-ui")]
fn select_installer(json: &[u8]) -> Result<Installer> {
    let release: Release = serde_json::from_slice(json).context("无法解析 BongoCat 发布信息")?;
    let mut matches = release
        .assets
        .into_iter()
        .filter(|a| installer_name(&a.name));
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
    let url = url::Url::parse(&asset.browser_download_url).context("BongoCat 下载地址无效")?;
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "BongoCat 下载地址必须使用无凭据的 HTTPS"
    );
    Ok(Installer {
        name: asset.name,
        size: asset.size,
        url: url.to_string(),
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
fn fetch_release(proxy: &str) -> Result<Vec<u8>> {
    crate::update::validate_proxy(proxy)?;
    let mut cmd = curl_command()?;
    curl_args(&mut cmd, proxy);
    cmd.args(["--max-time", "30", "--max-filesize"])
        .arg(MAX_RELEASE_BYTES.to_string())
        .args(["--user-agent", "MouseInc-X"])
        .args(["--header", "Accept: application/vnd.github+json"])
        .arg("--url")
        .arg(RELEASES_API);
    let output = cmd.output().context("无法运行系统 curl.exe")?;
    ensure!(
        output.status.success(),
        "获取 BongoCat 发布信息失败：{}",
        curl_detail(&String::from_utf8_lossy(&output.stderr), output.status)
    );
    ensure!(
        output.stdout.len() as u64 <= MAX_RELEASE_BYTES,
        "BongoCat 发布信息超过大小限制"
    );
    Ok(output.stdout)
}

#[cfg(feature = "settings-ui")]
fn download(
    installer: &Installer,
    dir: &Path,
    proxy: &str,
    handle: &ProgressHandle,
) -> Result<PathBuf> {
    let file = dir.join("installer.exe");
    let errors = dir.join("curl-error.txt");
    let mut cmd = curl_command()?;
    curl_args(&mut cmd, proxy);
    cmd.args(["--max-time", "300", "--max-filesize"])
        .arg(MAX_INSTALLER.to_string())
        .arg("--output")
        .arg(&file)
        .arg("--url")
        .arg(&installer.url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            fs::File::create(&errors).context("无法创建下载日志")?,
        ));
    let mut child = cmd.spawn().context("无法运行系统 curl.exe")?;
    let mut reported = 0;
    loop {
        if let Some(status) = child.try_wait().context("等待 BongoCat 下载时失败")? {
            if !status.success() {
                let detail = fs::read_to_string(&errors).unwrap_or_default();
                anyhow::bail!("下载 BongoCat 失败：{}", curl_detail(&detail, status));
            }
            break;
        }
        let received = fs::metadata(&file)
            .map(|m| m.len())
            .unwrap_or(0)
            .min(installer.size);
        if received != reported {
            reported = received;
            handle.set(Progress {
                stage: Stage::Downloading,
                received,
                total: installer.size,
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let actual = fs::metadata(&file)
        .with_context(|| format!("未找到下载的 {}", installer.name))?
        .len();
    ensure!(
        actual == installer.size,
        "BongoCat 安装包大小不符（预期 {} 字节，实际 {} 字节）",
        installer.size,
        actual
    );
    Ok(file)
}

#[cfg(feature = "settings-ui")]
fn run_installer(installer: &Path, dir: &Path) -> Result<()> {
    let mut cmd = Command::new(installer);
    cmd.arg("/S").current_dir(dir);
    // 官方 Windows 安装器为 NSIS，/S 静默安装到当前用户目录并写入卸载登记。
    cmd.creation_flags(CREATE_NO_WINDOW.0);
    let status = cmd.status().context("无法启动 BongoCat 安装器")?;
    ensure!(status.success(), "BongoCat 安装器退出失败（{status}）");
    Ok(())
}

#[cfg(feature = "settings-ui")]
fn detect_after_install() -> Result<PathBuf> {
    let mut last = None;
    for attempt in 0..5 {
        match detect() {
            Ok(path) => return Ok(path),
            Err(error) => last = Some(error),
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let error = last.expect("detect loop runs at least once");
    Err(error).context("BongoCat 安装完成但无法自动绑定")
}

#[cfg(feature = "settings-ui")]
pub(crate) fn download_and_install(handle: &ProgressHandle, proxy: &str) -> Result<PathBuf> {
    crate::update::validate_proxy(proxy)?;
    handle.set(Progress {
        stage: Stage::Fetching,
        received: 0,
        total: 0,
    });
    let json = fetch_release(proxy)?;
    let installer = select_installer(&json)?;
    handle.set(Progress {
        stage: Stage::Downloading,
        received: 0,
        total: installer.size,
    });
    let dir = tempfile::Builder::new()
        .prefix("mouseinc-bongocat-")
        .tempdir()
        .context("无法创建临时目录")?;
    let file = download(&installer, dir.path(), proxy, handle)?;
    handle.set(Progress {
        stage: Stage::Installing,
        received: 0,
        total: 0,
    });
    run_installer(&file, dir.path())?;
    detect_after_install()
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
    #[test]
    fn selects_windows_x64_installer_and_ignores_other_assets() -> Result<()> {
        let installer = select_installer(RELEASE.as_bytes())?;
        assert_eq!(installer.name, "BongoCat_2.4.1_x64.exe");
        assert_eq!(installer.size, 11_018_656);
        assert_eq!(
            installer.url,
            "https://github.com/ayangweb/BongoCat/releases/download/v2.4.1/BongoCat_2.4.1_x64.exe"
        );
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
        };
        assert_eq!(downloading.fraction(), 0.5);
        assert_eq!(
            Progress {
                stage: Stage::Downloading,
                received: 20,
                total: 10
            }
            .fraction(),
            1.0
        );
        assert_eq!(
            Progress {
                stage: Stage::Fetching,
                received: 5,
                total: 10
            }
            .fraction(),
            0.0
        );
        assert_eq!(
            Progress {
                stage: Stage::Installing,
                received: 0,
                total: 0
            }
            .fraction(),
            1.0
        );
    }
}
