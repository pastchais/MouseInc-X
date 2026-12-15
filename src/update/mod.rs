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
};
use tempfile::{NamedTempFile, TempPath};
use url::Url;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

pub const SOURCE: &str = "https://api.github.com/repos/pastchais/MouseInc-X/releases";
const MAX_EXE: u64 = 256 * 1024 * 1024;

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

impl Options {
    pub fn validate(&self) -> Result<()> {
        https(&self.source)?;
        ensure!(matches!(self.hours, 0 | 24 | 168), "检查频率无效");
        if !self.proxy.is_empty() {
            let url = Url::parse(&self.proxy).context("代理地址格式错误")?;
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
        }
        Ok(())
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
        https(&file.browser_download_url)?;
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

fn fetch(options: &Options, raw: &str, limit: u64, file: &Path) -> Result<()> {
    ensure!(
        options.installed && !options.offline,
        "更新已停用或处于离线模式"
    );
    options.validate()?;
    let url = https(raw)?;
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
    if !options.proxy.is_empty() {
        cmd.arg("--proxy").arg(&options.proxy);
    }
    let output = cmd
        .arg("--url")
        .arg(url.as_str())
        .output()
        .context("无法运行系统 curl.exe")?;
    let status = String::from_utf8_lossy(&output.stdout);
    ensure!(
        output.status.success() && status == "200",
        "下载中断或网络不可用（HTTP {status}，curl {}），请检查网络、代理和发布地址",
        output.status
    );
    ensure!(file.metadata()?.len() <= limit, "响应超过大小限制");
    Ok(())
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
        fetch(options, &options.source, 4 * 1024 * 1024, &file)?;
        select(&fs::read(file)?, options.beta)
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
    let temp = NamedTempFile::new()?.into_temp_path();
    fetch(options, &sum.browser_download_url, sum.size, &temp)?;
    ensure!(temp.metadata()?.len() == sum.size, "校验文件下载中断");
    let hash = checksum(&fs::read_to_string(temp)?, &name)?;
    let path = tempfile::Builder::new()
        .suffix(".exe")
        .tempfile()?
        .into_temp_path();
    fetch(options, &exe.browser_download_url, exe.size, &path)?;
    verify(&path, exe.size, &hash)?;
    let signed = signature(&path)?;
    ensure!(
        signed || !signature(&std::env::current_exe()?)?,
        "已签名版本禁止升级到无签名程序"
    );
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
        let data = br#"[{"tag_name":"v0.8.0","draft":false,"prerelease":false,"assets":[]},{"tag_name":"v1.0.0","draft":true,"prerelease":false,"assets":[]},{"tag_name":"v0.10.0-rc.1","draft":false,"prerelease":true,"assets":[]}]"#;
        assert!(!select(data, false)?.newer()?);
        assert!(select(data, true)?.newer()?);
        assert!(https("http://example.org").is_err());
        let temp = NamedTempFile::new()?;
        let offline = Options {
            offline: true,
            ..Default::default()
        };
        assert!(fetch(&offline, SOURCE, 100, temp.path()).is_err());
        fs::write(temp.path(), b"abc")?;
        let hash = checksum(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  x.exe",
            "x.exe",
        )?;
        verify(temp.path(), 3, &hash)?;
        assert!(verify(temp.path(), 4, &hash).is_err());
        assert!(verify(temp.path(), 3, &"0".repeat(64)).is_err());
        assert!(checksum(&format!("{hash} other.exe"), "x.exe").is_err());
        Ok(())
    }
}
