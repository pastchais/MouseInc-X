pub mod install;

use crate::diagnostics::{self, Event, record};
use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};
use tempfile::{NamedTempFile, TempPath};
use url::Url;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

pub const SOURCE: &str = "https://api.github.com/repos/pastchais/MouseInc-X/releases";
const MAX_EXE: u64 = 256 * 1024 * 1024;
static FETCH_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Options {
    pub installed: bool,
    pub hours: u64,
    pub beta: bool,
    pub offline: bool,
    pub source: String,
    pub proxy: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            installed: true,
            hours: 0,
            beta: false,
            offline: false,
            source: SOURCE.into(),
            proxy: String::new(),
        }
    }
}

pub(crate) fn validate_proxy(proxy: &str) -> Result<()> {
    if proxy.is_empty() {
        return Ok(());
    }
    let url = Url::parse(proxy).context("代理地址格式错误")?;
    ensure!(
        matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path().trim_matches('/').is_empty()
            && url.query().is_none()
            && url.fragment().is_none(),
        "代理仅支持无凭据的 HTTP、HTTPS 或 SOCKS5 地址"
    );
    Ok(())
}

impl Options {
    fn sources(&self) -> Vec<String> {
        let mut sources = Vec::new();
        for source in self
            .source
            .split([';', '\n', '\r'])
            .map(str::trim)
            .filter(|source| !source.is_empty())
            .chain(std::iter::once(SOURCE))
        {
            if !sources.iter().any(|current| current == source) {
                sources.push(source.to_owned());
            }
        }
        sources
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self
                .source
                .split([';', '\n', '\r'])
                .all(|source| source.trim().is_empty()),
            "至少需要一个更新源"
        );
        for source in self
            .source
            .split([';', '\n', '\r'])
            .map(str::trim)
            .filter(|source| !source.is_empty())
        {
            https(source)?;
        }
        ensure!(matches!(self.hours, 0 | 24 | 168), "检查频率无效");
        validate_proxy(&self.proxy)
    }

    pub fn save(&self) -> Result<()> {
        self.validate()?;
        diagnostics::store("updates.json", self)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Release {
    pub tag_name: String,
    pub published_at: Option<String>,
    pub body: Option<String>,
    pub prerelease: bool,
    pub draft: bool,
    pub assets: Vec<Asset>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Asset {
    name: String,
    browser_download_url: String,
    size: u64,
}

impl Release {
    pub fn newer(&self) -> Result<bool> {
        Ok(version(&self.tag_name)?
            .cmp_precedence(&Version::parse(env!("CARGO_PKG_VERSION"))?)
            .is_gt())
    }

    fn asset(&self, name: &str, limit: u64) -> Result<&Asset> {
        let mut found = self.assets.iter().filter(|a| a.name == name);
        let file = found
            .next()
            .with_context(|| format!("发布缺少附件 {name}"))?;
        ensure!(
            found.next().is_none() && (1..=limit).contains(&file.size),
            "附件重复或大小异常"
        );
        Ok(file)
    }
}

fn version(tag: &str) -> Result<Version> {
    Ok(Version::parse(
        tag.strip_prefix('v').context("版本标签应以 v 开头")?,
    )?)
}

fn select(json: &[u8], beta: bool) -> Result<Release> {
    let releases: Vec<Release> =
        serde_json::from_slice(json).context("更新源需要返回 Releases 数组")?;
    releases
        .into_iter()
        .filter_map(|r| {
            let v = version(&r.tag_name).ok()?;
            (!r.draft && (beta || (!r.prerelease && v.pre.is_empty()))).then_some((v, r))
        })
        .max_by(|a, b| a.0.cmp_precedence(&b.0))
        .map(|(_, r)| r)
        .context("当前通道暂无可用版本")
}

fn https(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("更新地址格式错误")?;
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "更新地址必须使用无凭据的 HTTPS"
    );
    Ok(url)
}

fn system_tool(name: &str) -> Result<Command> {
    let path = PathBuf::from(std::env::var_os("SystemRoot").context("缺少 Windows 系统路径")?)
        .join("System32")
        .join(name);
    let mut cmd = Command::new(path);
    cmd.creation_flags(CREATE_NO_WINDOW.0);
    Ok(cmd)
}

fn curl_download(
    options: &Options,
    url: &Url,
    limit: u64,
    file: &Path,
    resume: bool,
) -> Result<(String, bool, Option<i32>)> {
    let mut cmd = system_tool("curl.exe")?;
    cmd.args([
        "-q",
        "--silent",
        "--fail",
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
        "--max-time",
        "180",
        "--max-filesize",
    ])
    .arg(limit.to_string())
    .arg("--output")
    .arg(file)
    .args(["--write-out", "%{http_code}"]);
    if resume {
        cmd.args(["--continue-at", "-"]);
    }
    if !options.proxy.is_empty() {
        cmd.arg("--proxy").arg(&options.proxy);
    }
    let output = cmd
        .arg("--url")
        .arg(url.as_str())
        .output()
        .context("无法运行系统 curl.exe")?;
    let status = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((status, output.status.success(), output.status.code()))
}

fn fetch_one(options: &Options, raw: &str, limit: u64, file: &Path) -> Result<()> {
    ensure!(
        options.installed && !options.offline,
        "更新已停用或处于离线模式"
    );
    options.validate()?;
    let url = https(raw)?;
    let existing = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    ensure!(existing <= limit, "续传文件超过大小限制");
    if existing == limit && existing > 0 {
        return Ok(());
    }
    let (status, success, code) = curl_download(options, &url, limit, file, existing > 0)?;
    if restart_for_resume_response(existing, &status, success, code)? {
        fs::File::create(file)?.set_len(0)?;
        let (restarted, success, _) = curl_download(options, &url, limit, file, false)?;
        ensure!(
            success && restarted == "200",
            "服务器忽略断点续传，完整下载失败（HTTP {restarted}）"
        );
    }
    ensure!(file.metadata()?.len() <= limit, "响应超过大小限制");
    Ok(())
}

fn restart_for_resume_response(
    existing: u64,
    status: &str,
    success: bool,
    code: Option<i32>,
) -> Result<bool> {
    if existing > 0 && status == "416" {
        return Ok(true);
    }
    if existing > 0 && status == "200" && (success || code == Some(33)) {
        return Ok(true);
    }
    ensure!(
        success && matches!(status, "200" | "206"),
        "下载中断或网络不可用（HTTP {status}，curl 退出码 {code:?}），请检查网络、代理和发布地址"
    );
    Ok(false)
}

fn part_path_in(root: &Path, identity: &str, source: &str) -> PathBuf {
    let mut sha = Sha256::new();
    sha.update(identity.as_bytes());
    sha.update([0]);
    sha.update(source.as_bytes());
    root.join(format!("{:x}.part", sha.finalize()))
}

fn part_path(identity: &str, source: &str) -> Result<PathBuf> {
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("缺少 LOCALAPPDATA")?)
        .join("MouseInc-X")
        .join("updates");
    fs::create_dir_all(&root)?;
    Ok(part_path_in(&root, identity, source))
}

fn try_sources<T>(
    sources: &[String],
    mut part_path: impl FnMut(&str) -> Result<PathBuf>,
    mut attempt: impl FnMut(&str, &Path) -> Result<T>,
) -> Result<T> {
    let mut errors = Vec::new();
    for source in sources {
        let part = part_path(source)?;
        match attempt(source, &part) {
            Ok(result) => return Ok(result),
            Err(error) => errors.push(format!("{source} · {error:#}")),
        }
    }
    bail!("所有更新线路均失败：{}", errors.join("；"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AssetPair {
    checksum_url: String,
    executable_url: String,
}

fn safe_asset_url(raw: &str) -> Option<String> {
    https(raw).ok().map(Into::into)
}

fn asset_pairs(
    release: &Release,
    checksum: &Asset,
    executable: &Asset,
    checksum_name: &str,
    executable_name: &str,
) -> Vec<AssetPair> {
    let mut pairs = Vec::new();
    if let (Some(checksum_url), Some(executable_url)) = (
        safe_asset_url(&checksum.browser_download_url),
        safe_asset_url(&executable.browser_download_url),
    ) {
        pairs.push(AssetPair {
            checksum_url,
            executable_url,
        });
    }
    let official = AssetPair {
        checksum_url: official_asset_url(&release.tag_name, checksum_name),
        executable_url: official_asset_url(&release.tag_name, executable_name),
    };
    if !pairs.contains(&official) {
        pairs.push(official);
    }
    pairs
}

fn try_asset_pairs<T>(
    pairs: &[AssetPair],
    mut attempt: impl FnMut(&AssetPair) -> Result<T>,
) -> Result<T> {
    let mut errors = Vec::new();
    for pair in pairs {
        match attempt(pair) {
            Ok(result) => return Ok(result),
            Err(error) => errors.push(format!(
                "校验和 {} 与程序 {}：{error:#}",
                pair.checksum_url, pair.executable_url
            )),
        }
    }
    bail!("所有更新附件线路均失败：{}", errors.join("；"))
}

fn fetch_sources<T>(
    options: &Options,
    sources: &[String],
    limit: u64,
    file: &Path,
    identity: &str,
    mut validate: impl FnMut(&Path) -> Result<T>,
) -> Result<T> {
    let _guard = FETCH_LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("更新下载锁损坏"))?;
    try_sources(
        sources,
        |source| part_path(identity, source),
        |source, part| {
            let downloaded = match fetch_one(options, source, limit, part) {
                Ok(()) => Ok(()),
                Err(first) if part.metadata().is_ok_and(|meta| meta.len() > 0) => {
                    fetch_one(options, source, limit, part)
                        .with_context(|| format!("首次失败：{first:#}"))
                }
                Err(error) => Err(error),
            };
            downloaded?;
            let result = match validate(part) {
                Ok(result) => result,
                Err(error) => {
                    fs::remove_file(part)?;
                    return Err(error);
                }
            };
            fs::copy(part, file)?;
            fs::remove_file(part)?;
            Ok(result)
        },
    )
}

#[derive(Default, Serialize, Deserialize)]
pub struct Check {
    pub time: u64,
    source: String,
    beta: bool,
    pub release: Option<Release>,
    pub error: Option<String>,
}

impl Check {
    pub fn load(options: &Options) -> Result<Self> {
        let result: Self = diagnostics::load("check.json")?;
        if result.source != options.source || result.beta != options.beta {
            return Ok(Self::default());
        }
        Ok(result)
    }
}

pub fn check(options: &Options) -> Result<Check> {
    record(Event::UpdateCheck);
    let result = (|| -> Result<Release> {
        let file = NamedTempFile::new()?.into_temp_path();
        fetch_sources(
            options,
            &options.sources(),
            4 * 1024 * 1024,
            &file,
            &format!("release-index-{}", std::process::id()),
            |path| select(&fs::read(path)?, options.beta),
        )
    })();
    let mut check = Check {
        time: diagnostics::now(),
        source: options.source.clone(),
        beta: options.beta,
        ..Default::default()
    };
    match result {
        Ok(release) => check.release = Some(release),
        Err(e) => {
            record(Event::UpdateFailed);
            check.error = Some(format!("{e:#}"));
        }
    }
    diagnostics::store("check.json", &check)?;
    Ok(check)
}

pub fn startup() {
    std::thread::spawn(|| {
        if let Err(e) = startup_check() {
            record(Event::UpdateFailed);
            eprintln!("启动检查失败 · {e:#}");
        }
    });
}

fn startup_check() -> Result<()> {
    let options: Options = diagnostics::load("updates.json")?;
    if !options.installed || options.offline || options.hours == 0 {
        return Ok(());
    }
    options.validate()?;
    let last = Check::load(&options)?;
    if diagnostics::now().saturating_sub(last.time) >= options.hours * 3600 {
        check(&options)?;
    }
    Ok(())
}

fn checksum(text: &str, name: &str) -> Result<String> {
    let mut parts = text.trim_start_matches('\u{feff}').split_whitespace();
    let hash = parts.next().context("缺少 SHA-256")?;
    ensure!(
        hash.len() == 64
            && hash.bytes().all(|c| c.is_ascii_hexdigit())
            && parts
                .next()
                .is_none_or(|s| s.trim_start_matches('*') == name)
            && parts.next().is_none(),
        "校验文件内容或文件名错误"
    );
    Ok(hash.to_ascii_lowercase())
}

fn digest(path: &Path) -> Result<String> {
    let mut sha = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

fn verify(path: &Path, size: u64, hash: &str) -> Result<()> {
    ensure!(
        path.metadata()?.len() == size && (1..=MAX_EXE).contains(&size),
        "文件大小不符，下载可能已中断"
    );
    ensure!(digest(path)? == hash, "SHA-256 不匹配，已拒绝安装");
    Ok(())
}

fn official_asset_url(tag: &str, name: &str) -> String {
    format!("https://github.com/pastchais/MouseInc-X/releases/download/{tag}/{name}")
}

fn signature(path: &Path) -> Result<bool> {
    let result = system_tool(r"WindowsPowerShell\v1.0\powershell.exe")?
        .env_remove("PSModulePath")
        .env("MOUSEINC_VERIFY", path)
        .args(["-NoProfile", "-NonInteractive", "-Command", r#"
            $ErrorActionPreference='Stop'
            [Console]::OutputEncoding=[Text.Encoding]::UTF8
            Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.Security\Microsoft.PowerShell.Security.psd1')
            (Get-AuthenticodeSignature -LiteralPath $env:MOUSEINC_VERIFY).Status.ToString()
        "#])
        .output().context("无法调用 Windows 签名验证")?;
    ensure!(
        result.status.success(),
        "Windows 签名验证失败 · {}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    signature_status(String::from_utf8_lossy(&result.stdout).trim())
}

fn signature_status(status: &str) -> Result<bool> {
    match status {
        "Valid" => Ok(true),
        "NotSigned" => Ok(false),
        _ => bail!("Authenticode 签名无效或不受信任"),
    }
}

pub struct Package {
    path: TempPath,
    size: u64,
    hash: String,
    pub signed: bool,
}

pub fn download(options: &Options, release: &Release) -> Result<Package> {
    ensure!(release.newer()?, "已是最新版本");
    let name = format!("MouseInc-X-{}-windows-x86_64.exe", release.tag_name);
    let exe = release.asset(&name, MAX_EXE)?;
    let sum = release.asset(&format!("{name}.sha256"), 1024)?;
    ensure!(
        !release
            .assets
            .iter()
            .any(|a| a.name.ends_with(".sig") || a.name.ends_with(".asc")),
        "此版本包含暂不支持的分离签名，请手动验证"
    );
    let checksum_path = NamedTempFile::new()?.into_temp_path();
    let path = tempfile::Builder::new()
        .suffix(".exe")
        .tempfile()?
        .into_temp_path();
    let pairs = asset_pairs(release, sum, exe, &format!("{name}.sha256"), &name);
    let (hash, signed) = try_asset_pairs(&pairs, |pair| {
        let hash = fetch_sources(
            options,
            std::slice::from_ref(&pair.checksum_url),
            sum.size,
            &checksum_path,
            &format!("{name}.sha256"),
            |file| {
                ensure!(file.metadata()?.len() == sum.size, "校验文件下载中断");
                checksum(&fs::read_to_string(file)?, &name)
            },
        )?;
        let signed = fetch_sources(
            options,
            std::slice::from_ref(&pair.executable_url),
            exe.size,
            &path,
            &name,
            |file| {
                verify(file, exe.size, &hash)?;
                let signed = signature(file)?;
                ensure!(
                    signed || !signature(&std::env::current_exe()?)?,
                    "已签名版本禁止升级到无签名程序"
                );
                Ok(signed)
            },
        )?;
        Ok((hash, signed))
    })?;
    record(Event::UpdateVerified);
    Ok(Package {
        path,
        size: exe.size,
        hash,
        signed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordered_sources_fall_back_and_include_official_github() -> Result<()> {
        let options = Options {
            source: "https://mirror.example/releases;https://backup.example/releases".into(),
            ..Default::default()
        };
        assert_eq!(
            options.sources(),
            [
                "https://mirror.example/releases",
                "https://backup.example/releases",
                SOURCE,
            ]
        );

        let sources = options.sources();
        let mut attempted = Vec::new();
        let dir = tempfile::tempdir()?;
        let selected = try_sources(
            &sources,
            |source| Ok(part_path_in(dir.path(), "release-index", source)),
            |source: &str, part: &Path| {
                attempted.push(source.to_owned());
                if source == sources[0] {
                    fs::write(part, b"incomplete mirror data")?;
                    bail!("线路不可用")
                }
                fs::write(part, b"validated official data")?;
                Ok(source.to_owned())
            },
        )?;
        assert_eq!(selected, sources[1]);
        assert_eq!(attempted, sources[..2]);
        assert_eq!(
            fs::read(part_path_in(dir.path(), "release-index", &sources[0]))?,
            b"incomplete mirror data"
        );
        assert_eq!(
            fs::read(part_path_in(dir.path(), "release-index", &sources[1]))?,
            b"validated official data"
        );

        let duplicate = Options {
            source: format!("https://mirror.example/releases;{SOURCE}"),
            ..Default::default()
        };
        assert_eq!(duplicate.sources().len(), 2);
        Ok(())
    }

    #[test]
    fn interrupted_mirror_download_does_not_seed_the_official_resume_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let sources = [
            "https://mirror.example/file.exe".to_owned(),
            "https://github.com/pastchais/MouseInc-X/releases/download/v0.9.0/file.exe".to_owned(),
        ];
        let mut attempts = Vec::new();
        let selected = try_sources(
            &sources,
            |source| Ok(part_path_in(dir.path(), "file.exe", source)),
            |source, part| {
                attempts.push((source.to_owned(), part.to_path_buf()));
                if source == sources[0] {
                    fs::write(part, b"mirror-only prefix")?;
                    bail!("连接中断")
                }
                ensure!(!part.exists(), "官方线路继承了镜像残片");
                fs::write(part, b"complete official file")?;
                Ok(source.to_owned())
            },
        )?;

        assert_eq!(selected, sources[1]);
        assert_ne!(attempts[0].1, attempts[1].1);
        assert_eq!(fs::read(&attempts[0].1)?, b"mirror-only prefix");
        assert_eq!(fs::read(&attempts[1].1)?, b"complete official file");
        Ok(())
    }

    #[test]
    fn range_fallback_restarts_when_the_server_ignores_resume() {
        assert!(restart_for_resume_response(128, "200", true, None).unwrap());
        assert!(restart_for_resume_response(128, "200", false, Some(33)).unwrap());
        assert!(!restart_for_resume_response(128, "206", true, None).unwrap());
        assert!(restart_for_resume_response(128, "416", false, Some(22)).unwrap());
        assert!(restart_for_resume_response(128, "200", false, Some(18)).is_err());
        assert!(restart_for_resume_response(0, "416", false, Some(22)).is_err());
        assert!(!restart_for_resume_response(0, "200", true, None).unwrap());
    }

    #[test]
    fn windows_signature_must_be_valid_or_explicitly_absent() -> Result<()> {
        assert!(signature_status("HashMismatch").is_err());
        assert!(signature_status("NotTrusted").is_err());
        assert!(signature_status("").is_err());
        assert!(!signature_status("NotSigned")?);
        assert!(signature_status("Valid")?);
        signature(&std::env::current_exe()?)?;
        Ok(())
    }
    #[test]
    fn channels_version_and_integrity() -> Result<()> {
        let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
        let next = Version::new(current.major, current.minor + 1, 0);
        let data = serde_json::to_vec(&serde_json::json!([
            {"tag_name": format!("v{current}"), "draft":false, "prerelease":false, "assets":[]},
            {"tag_name": format!("v{next}"), "draft":true, "prerelease":false, "assets":[]},
            {"tag_name": format!("v{next}-rc.1"), "draft":false, "prerelease":true, "assets":[]}
        ]))?;
        assert!(!select(&data, false)?.newer()?);
        let beta = select(&data, true)?;
        assert!(beta.newer()?);
        assert_eq!(beta.tag_name, format!("v{next}-rc.1"));
        assert!(https("http://example.org").is_err());
        let temp = NamedTempFile::new()?;
        let offline = Options {
            offline: true,
            ..Default::default()
        };
        assert!(fetch_one(&offline, SOURCE, 100, temp.path()).is_err());
        fs::write(temp.path(), b"abc")?;
        let hash = checksum(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  x.exe",
            "x.exe",
        )?;
        verify(temp.path(), 3, &hash)?;
        assert!(verify(temp.path(), 4, &hash).is_err());
        assert!(verify(temp.path(), 3, &"0".repeat(64)).is_err());
        assert!(checksum(&format!("{hash} other.exe"), "x.exe").is_err());
        let release = Release {
            tag_name: "v0.9.0".into(),
            published_at: None,
            body: None,
            prerelease: false,
            draft: false,
            assets: Vec::new(),
        };
        let executable = Asset {
            name: "MouseInc-X-v0.9.0-windows-x86_64.exe".into(),
            browser_download_url: "https://mirror.example/file.exe".into(),
            size: 3,
        };
        let sum = Asset {
            name: format!("{}.sha256", executable.name),
            browser_download_url: "https://mirror.example/file.exe.sha256".into(),
            size: 1,
        };
        let pairs = asset_pairs(&release, &sum, &executable, &sum.name, &executable.name);
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].checksum_url, sum.browser_download_url);
        assert_eq!(pairs[0].executable_url, executable.browser_download_url);
        assert_eq!(
            pairs[1].checksum_url,
            official_asset_url(&release.tag_name, &sum.name)
        );
        assert_eq!(
            pairs[1].executable_url,
            official_asset_url(&release.tag_name, &executable.name)
        );
        Ok(())
    }

    #[test]
    fn invalid_primary_asset_urls_leave_the_official_pair_available() {
        let mut release = Release {
            tag_name: "v0.9.0".into(),
            published_at: None,
            body: None,
            prerelease: false,
            draft: false,
            assets: Vec::new(),
        };
        let sum = Asset {
            name: "MouseInc-X-v0.9.0-windows-x86_64.exe.sha256".into(),
            browser_download_url: "http://mirror.example/file.sha256".into(),
            size: 1,
        };
        let executable = Asset {
            name: "MouseInc-X-v0.9.0-windows-x86_64.exe".into(),
            browser_download_url: "not a URL".into(),
            size: 1,
        };
        release.assets = vec![sum.clone(), executable.clone()];
        assert!(release.asset(&sum.name, 10).is_ok());
        assert!(release.asset(&executable.name, 10).is_ok());
        let pairs = asset_pairs(&release, &sum, &executable, &sum.name, &executable.name);
        assert_eq!(pairs.len(), 1);
        assert_eq!(
            pairs[0].checksum_url,
            official_asset_url(&release.tag_name, &sum.name)
        );
        assert_eq!(
            pairs[0].executable_url,
            official_asset_url(&release.tag_name, &executable.name)
        );
    }

    #[test]
    fn checksum_failure_retries_the_matching_official_executable_pair() -> Result<()> {
        let release = Release {
            tag_name: "v0.9.0".into(),
            published_at: None,
            body: None,
            prerelease: false,
            draft: false,
            assets: Vec::new(),
        };
        let checksum_name = "MouseInc-X-v0.9.0-windows-x86_64.exe.sha256";
        let executable_name = "MouseInc-X-v0.9.0-windows-x86_64.exe";
        let pairs = asset_pairs(
            &release,
            &Asset {
                name: checksum_name.into(),
                browser_download_url: "https://mirror.example/file.exe.sha256".into(),
                size: 1,
            },
            &Asset {
                name: executable_name.into(),
                browser_download_url: "https://mirror.example/file.exe".into(),
                size: 3,
            },
            checksum_name,
            executable_name,
        );
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let mut attempted = Vec::new();
        let selected = try_asset_pairs(&pairs, |pair| {
            attempted.push(pair.clone());
            let provided = if pair == &pairs[0] {
                "0".repeat(64)
            } else {
                expected.to_owned()
            };
            let hash = checksum(&provided, executable_name)?;
            ensure!(hash == expected, "SHA-256 不匹配");
            Ok(pair.clone())
        })?;
        assert_eq!(attempted, pairs);
        assert_eq!(selected, pairs[1]);
        Ok(())
    }
}
