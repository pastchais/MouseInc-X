pub mod install;

use crate::diagnostics::{self, Event, record};
use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    io::Read as _,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::{NamedTempFile, TempPath};
use url::Url;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

pub const SOURCE: &str = "https://api.github.com/repos/pastchais/MouseInc-X/releases";
pub const DEFAULT_MIRRORS: &[(&str, &str)] = &[
    ("GH-Proxy 主线", "https://gh-proxy.org/"),
    ("GH-Proxy 备用", "https://gh-proxy.com/"),
    ("GH-Proxy 香港", "https://hk.gh-proxy.com/"),
    ("GHProxy.net", "https://ghproxy.net/"),
];
const OFFICIAL_LABEL: &str = "官方 GitHub 直连";
const MANIFEST_URL: &str =
    "https://github.com/pastchais/MouseInc-X/releases/latest/download/latest-manifest.json";
const MAX_EXE: u64 = 256 * 1024 * 1024;
const CANCELLED: &str = "更新请求已取消";
static FETCH_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RouteMode {
    #[default]
    Auto,
    OfficialOnly,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DownloadStage {
    #[default]
    Idle,
    Checking,
    DownloadingChecksum,
    DownloadingPackage,
    Verifying,
    Done,
    Cancelled,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: u64,
    pub route_label: String,
    pub stage: DownloadStage,
    pub speed_bps: u64,
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteProbeResult {
    pub label: String,
    pub prefix: String,
    pub ok: bool,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Options {
    pub installed: bool,
    pub hours: u64,
    pub beta: bool,
    pub offline: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted_release: Option<String>,
    pub source: String,
    pub proxy: String,
    #[serde(default)]
    pub route_mode: RouteMode,
    #[serde(default)]
    pub mirrors: Vec<String>,
    #[serde(default)]
    pub last_good_mirror: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            installed: true,
            hours: 0,
            beta: false,
            offline: false,
            muted_release: None,
            source: SOURCE.into(),
            proxy: String::new(),
            route_mode: RouteMode::Auto,
            mirrors: Vec::new(),
            last_good_mirror: None,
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
    fn automatic(&self) -> bool {
        self.installed && !self.offline && self.hours > 0
    }

    pub fn accepts_release_from(&self, other: &Self) -> bool {
        self.installed && !self.offline && self.source == other.source && self.beta == other.beta
    }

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

    fn has_custom_source(&self) -> bool {
        self.source
            .split([';', '\n', '\r'])
            .map(str::trim)
            .filter(|source| !source.is_empty())
            .any(|source| source != SOURCE)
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
        validate_proxy(&self.proxy)?;
        for mirror in &self.mirrors {
            mirror_prefix(mirror)?;
        }
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        self.validate()?;
        diagnostics::store("updates.json", self)
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Release {
    pub tag_name: String,
    pub published_at: Option<String>,
    pub body: Option<String>,
    pub prerelease: bool,
    pub draft: bool,
    pub assets: Vec<Asset>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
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
    let value: serde_json::Value = serde_json::from_slice(json).context("更新源返回了无效 JSON")?;
    let releases: Vec<Release> = match value {
        serde_json::Value::Array(_) => {
            serde_json::from_value(value).context("更新源需要返回 Releases 数组")?
        }
        serde_json::Value::Object(_) => {
            vec![serde_json::from_value(value).context("更新清单格式错误")?]
        }
        _ => bail!("更新源需要返回 Releases 数组或清单对象"),
    };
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct Route {
    label: String,
    prefix: Option<String>,
}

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

fn route_from_prefix(raw: &str) -> Option<Route> {
    let prefix = mirror_prefix(raw).ok()?;
    let label = DEFAULT_MIRRORS
        .iter()
        .find_map(|(label, preset)| {
            (mirror_prefix(preset).ok().as_deref() == Some(prefix.as_str()))
                .then_some((*label).to_owned())
        })
        .unwrap_or_else(|| {
            Url::parse(&prefix)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_else(|| prefix.clone())
        });
    Some(Route {
        label,
        prefix: Some(prefix),
    })
}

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

fn candidate_routes(options: &Options) -> Vec<Route> {
    let mut routes = Vec::new();
    match options.route_mode {
        RouteMode::OfficialOnly => {}
        RouteMode::Auto => {
            let effective: Vec<(String, String)> = if options.mirrors.is_empty() {
                DEFAULT_MIRRORS
                    .iter()
                    .filter_map(|(label, prefix)| {
                        mirror_prefix(prefix).ok().map(|p| ((*label).to_owned(), p))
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct Candidate {
    label: String,
    mirror: Option<String>,
    url: String,
}

fn route_candidates(routes: &[Route], official_url: &str) -> Vec<Candidate> {
    routes
        .iter()
        .map(|route| Candidate {
            label: route.label.clone(),
            mirror: route.prefix.clone(),
            url: route.url(official_url),
        })
        .collect()
}

fn source_candidates(sources: &[String]) -> Vec<Candidate> {
    sources
        .iter()
        .map(|source| Candidate {
            label: source
                .parse::<Url>()
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_else(|| "更新源".to_owned()),
            mirror: None,
            url: source.clone(),
        })
        .collect()
}

fn remember_prefix(options: &Options, prefix: &str) {
    let Ok(prefix) = mirror_prefix(prefix) else {
        return;
    };
    let Ok(mut saved) = diagnostics::load::<Options>("updates.json") else {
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
    let _ = diagnostics::store("updates.json", &saved);
}

#[derive(Clone, Copy)]
enum HeaderMode {
    Manifest,
    Api,
    Asset,
}

#[derive(Clone, Copy)]
struct ProgressSink<'a> {
    progress: &'a Arc<Mutex<DownloadProgress>>,
    stage: DownloadStage,
    total: u64,
}

#[derive(Clone, Copy)]
struct Transfer<'a, 'b> {
    mode: HeaderMode,
    sink: Option<ProgressSink<'a>>,
    cancel: Option<&'b Arc<AtomicBool>>,
}

fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::SeqCst))
}

fn lock_progress(
    progress: &Arc<Mutex<DownloadProgress>>,
) -> std::sync::MutexGuard<'_, DownloadProgress> {
    progress.lock().unwrap_or_else(|error| error.into_inner())
}

fn write_progress(
    progress: &Arc<Mutex<DownloadProgress>>,
    stage: DownloadStage,
    downloaded: u64,
    total: u64,
    route_label: &str,
    speed_bps: u64,
) {
    let mut state = lock_progress(progress);
    state.stage = stage;
    state.downloaded = downloaded;
    state.total = total;
    state.route_label = route_label.to_owned();
    state.speed_bps = speed_bps;
}

fn mark_cancelled(progress: &Arc<Mutex<DownloadProgress>>) {
    let mut state = lock_progress(progress);
    state.stage = DownloadStage::Cancelled;
    state.speed_bps = 0;
}

fn set_sink_progress(sink: ProgressSink<'_>, route_label: &str, downloaded: u64, speed_bps: u64) {
    write_progress(
        sink.progress,
        sink.stage,
        downloaded,
        sink.total,
        route_label,
        speed_bps,
    );
}

fn system_tool(name: &str) -> Result<Command> {
    let path = PathBuf::from(std::env::var_os("SystemRoot").context("缺少 Windows 系统路径")?)
        .join("System32")
        .join(name);
    let mut cmd = Command::new(path);
    cmd.creation_flags(CREATE_NO_WINDOW.0);
    Ok(cmd)
}

fn wait_monitored(
    child: &mut std::process::Child,
    file: &Path,
    label: &str,
    transfer: Transfer<'_, '_>,
) -> Result<Output> {
    let mut last_time = Instant::now();
    let mut last_bytes = transfer
        .sink
        .and_then(|_| fs::metadata(file).ok())
        .map_or(0, |meta| meta.len());
    let mut speed = 0u64;
    loop {
        if is_cancelled(transfer.cancel) {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(sink) = transfer.sink {
                mark_cancelled(sink.progress);
            }
            bail!("{CANCELLED}");
        }
        if child.try_wait().context("无法等待 curl.exe")?.is_some() {
            break;
        }
        let now = Instant::now();
        let elapsed = now.duration_since(last_time).as_millis() as u64;
        if elapsed >= 100
            && let Some(sink) = transfer.sink
        {
            let bytes = fs::metadata(file)
                .map(|meta| meta.len())
                .unwrap_or(last_bytes);
            if bytes >= last_bytes {
                speed = (bytes - last_bytes) * 1000 / elapsed.max(1);
            }
            last_bytes = bytes;
            last_time = now;
            set_sink_progress(sink, label, bytes, speed);
        }
        thread::sleep(Duration::from_millis(30));
    }
    if let Some(sink) = transfer.sink {
        let final_bytes = fs::metadata(file)
            .map(|meta| meta.len())
            .unwrap_or(last_bytes);
        set_sink_progress(sink, label, final_bytes, 0);
    }
    let mut stdout = Vec::new();
    if let Some(mut pipe) = child.stdout.take() {
        pipe.read_to_end(&mut stdout)
            .context("无法读取 curl.exe 输出")?;
    }
    let status = child.wait().context("无法等待 curl.exe")?;
    Ok(Output {
        status,
        stdout,
        stderr: Vec::new(),
    })
}

fn curl_download(
    options: &Options,
    url: &Url,
    limit: u64,
    file: &Path,
    resume: bool,
    label: &str,
    transfer: Transfer<'_, '_>,
) -> Result<(String, bool, Option<i32>)> {
    if is_cancelled(transfer.cancel) {
        if let Some(sink) = transfer.sink {
            mark_cancelled(sink.progress);
        }
        bail!("{CANCELLED}");
    }
    let mut cmd = system_tool("curl.exe")?;
    let (connect, total) = match transfer.mode {
        HeaderMode::Asset => ("10", "180"),
        HeaderMode::Manifest | HeaderMode::Api => ("5", "20"),
    };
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
        connect,
        "--max-time",
        total,
        "--max-filesize",
    ])
    .arg(limit.to_string())
    .arg("--output")
    .arg(file)
    .args(["--write-out", "%{http_code}"]);
    cmd.arg("--header").arg(format!(
        "User-Agent: MouseInc-X/{}",
        env!("CARGO_PKG_VERSION")
    ));
    if matches!(transfer.mode, HeaderMode::Api) {
        cmd.arg("--header")
            .arg("Accept: application/vnd.github+json");
    }
    if resume {
        cmd.args(["--continue-at", "-"]);
    }
    if !options.proxy.is_empty() {
        cmd.arg("--proxy").arg(&options.proxy);
    }
    cmd.arg("--url").arg(url.as_str());
    cmd.stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(sink) = transfer.sink {
        let existing = fs::metadata(file).map(|meta| meta.len()).unwrap_or(0);
        set_sink_progress(sink, label, existing, 0);
    }
    let mut child = cmd.spawn().context("无法运行系统 curl.exe")?;
    let output = wait_monitored(&mut child, file, label, transfer)?;
    let status = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((status, output.status.success(), output.status.code()))
}

fn fetch_one(
    options: &Options,
    raw: &str,
    limit: u64,
    file: &Path,
    label: &str,
    transfer: Transfer<'_, '_>,
) -> Result<()> {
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
    let (status, success, code) =
        curl_download(options, &url, limit, file, existing > 0, label, transfer)?;
    if restart_for_resume_response(existing, &status, success, code)? {
        if is_cancelled(transfer.cancel) {
            bail!("{CANCELLED}");
        }
        fs::File::create(file)?.set_len(0)?;
        let (restarted, success, _) =
            curl_download(options, &url, limit, file, false, label, transfer)?;
        ensure!(
            success && restarted == "200",
            "服务器忽略断点续传，完整下载失败（HTTP {restarted}）"
        );
    }
    ensure!(file.metadata()?.len() <= limit, "响应超过大小限制");
    Ok(())
}

fn network_status(status: &str, code: Option<i32>) -> String {
    let response = match status {
        "" | "000" => "未收到 HTTP 响应".to_owned(),
        _ => format!("HTTP {status}"),
    };
    match code {
        Some(code) => format!("{response}，curl 退出码 {code}"),
        None => response,
    }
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
        "下载中断或网络不可用（{}），请检查网络、代理和发布地址",
        network_status(status, code)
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
    let root = crate::config::storage::updates_cache_dir()?;
    Ok(part_path_in(&root, identity, source))
}

fn try_sources<T>(
    candidates: &[Candidate],
    cancel: Option<&Arc<AtomicBool>>,
    mut part_path: impl FnMut(&Candidate) -> Result<PathBuf>,
    mut attempt: impl FnMut(&Candidate, &Path) -> Result<T>,
) -> Result<(T, Candidate)> {
    let mut errors = Vec::new();
    for candidate in candidates {
        if is_cancelled(cancel) {
            bail!("{CANCELLED}");
        }
        let part = part_path(candidate)?;
        match attempt(candidate, &part) {
            Ok(result) => return Ok((result, candidate.clone())),
            Err(error) => {
                if is_cancelled(cancel) {
                    bail!("{CANCELLED}");
                }
                errors.push(format!("{} · {error:#}", candidate.url));
            }
        }
    }
    bail!("所有更新线路均失败：{}", errors.join("；"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AssetPair {
    label: String,
    mirror: Option<String>,
    checksum_url: String,
    executable_url: String,
}

fn safe_asset_url(raw: &str) -> Option<String> {
    https(raw).ok().map(Into::into)
}

fn asset_pairs(
    options: &Options,
    release: &Release,
    checksum: &Asset,
    executable: &Asset,
    checksum_name: &str,
    executable_name: &str,
) -> Vec<AssetPair> {
    let official_checksum = official_asset_url(&release.tag_name, checksum_name);
    let official_executable = official_asset_url(&release.tag_name, executable_name);
    let mut pairs = Vec::new();
    if let (Some(checksum_url), Some(executable_url)) = (
        safe_asset_url(&checksum.browser_download_url),
        safe_asset_url(&executable.browser_download_url),
    ) && (checksum_url != official_checksum || executable_url != official_executable)
    {
        pairs.push(AssetPair {
            label: "发布附件直链".to_owned(),
            mirror: None,
            checksum_url,
            executable_url,
        });
    }
    for route in candidate_routes(options) {
        let pair = AssetPair {
            label: route.label.clone(),
            mirror: route.prefix.clone(),
            checksum_url: route.url(&official_checksum),
            executable_url: route.url(&official_executable),
        };
        if !pairs.contains(&pair) {
            pairs.push(pair);
        }
    }
    pairs
}

fn try_asset_pairs<T>(
    pairs: &[AssetPair],
    cancel: Option<&Arc<AtomicBool>>,
    mut attempt: impl FnMut(&AssetPair) -> Result<T>,
) -> Result<(T, AssetPair)> {
    let mut errors = Vec::new();
    for pair in pairs {
        if is_cancelled(cancel) {
            bail!("{CANCELLED}");
        }
        match attempt(pair) {
            Ok(result) => return Ok((result, pair.clone())),
            Err(error) => {
                if is_cancelled(cancel) {
                    bail!("{CANCELLED}");
                }
                errors.push(format!(
                    "校验和 {} 与程序 {}：{error:#}",
                    pair.checksum_url, pair.executable_url
                ));
            }
        }
    }
    bail!("所有更新附件线路均失败：{}", errors.join("；"))
}

fn fetch_sources<T>(
    options: &Options,
    candidates: &[Candidate],
    limit: u64,
    file: &Path,
    identity: &str,
    transfer: Transfer<'_, '_>,
    mut validate: impl FnMut(&Path) -> Result<T>,
) -> Result<(T, Candidate)> {
    let _guard = FETCH_LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("更新下载锁损坏"))?;
    try_sources(
        candidates,
        transfer.cancel,
        |candidate| part_path(identity, &candidate.url),
        |candidate, part| {
            if is_cancelled(transfer.cancel) {
                bail!("{CANCELLED}");
            }
            let downloaded = match fetch_one(
                options,
                &candidate.url,
                limit,
                part,
                &candidate.label,
                transfer,
            ) {
                Ok(()) => Ok(()),
                Err(first)
                    if !is_cancelled(transfer.cancel)
                        && part.metadata().is_ok_and(|meta| meta.len() > 0) =>
                {
                    fetch_one(
                        options,
                        &candidate.url,
                        limit,
                        part,
                        &candidate.label,
                        transfer,
                    )
                    .with_context(|| format!("首次失败：{first:#}"))
                }
                Err(error) => Err(error),
            };
            if let Err(error) = downloaded {
                if !matches!(transfer.mode, HeaderMode::Asset) && part.try_exists()? {
                    fs::remove_file(part)?;
                }
                return Err(error);
            }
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

fn with_per_page(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(mut url) => {
            if !url.query_pairs().any(|(key, _)| key == "per_page") {
                url.query_pairs_mut().append_pair("per_page", "10");
            }
            url.into()
        }
        Err(_) => raw.to_owned(),
    }
}

fn fetch_manifest(
    options: &Options,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(Release, Option<String>)> {
    let file = NamedTempFile::new()?.into_temp_path();
    let routes = candidate_routes(options);
    let candidates = route_candidates(&routes, MANIFEST_URL);
    let identity = format!("latest-manifest-{}", std::process::id());
    let (release, candidate) = fetch_sources(
        options,
        &candidates,
        4 * 1024 * 1024,
        &file,
        &identity,
        Transfer {
            mode: HeaderMode::Manifest,
            sink: None,
            cancel,
        },
        |path| select(&fs::read(path)?, false),
    )?;
    Ok((release, candidate.mirror))
}

fn fetch_api(options: &Options, cancel: Option<&Arc<AtomicBool>>) -> Result<Release> {
    let file = NamedTempFile::new()?.into_temp_path();
    let sources = options
        .sources()
        .into_iter()
        .map(|source| with_per_page(&source))
        .collect::<Vec<_>>();
    let candidates = source_candidates(&sources);
    let identity = format!("release-index-{}", std::process::id());
    let (release, _) = fetch_sources(
        options,
        &candidates,
        4 * 1024 * 1024,
        &file,
        &identity,
        Transfer {
            mode: HeaderMode::Api,
            sink: None,
            cancel,
        },
        |path| select(&fs::read(path)?, options.beta),
    )?;
    Ok(release)
}

fn fetch_release(options: &Options, cancel: Option<&Arc<AtomicBool>>) -> Result<Release> {
    ensure!(
        options.installed && !options.offline,
        "更新已停用或处于离线模式"
    );
    options.validate()?;
    let mut errors = Vec::new();
    if !options.beta && !options.has_custom_source() {
        match fetch_manifest(options, cancel) {
            Ok((release, mirror)) => {
                if let Some(prefix) = mirror {
                    remember_prefix(options, &prefix);
                }
                return Ok(release);
            }
            Err(error) => errors.push(format!("静态清单 · {error:#}")),
        }
    }
    ensure!(!is_cancelled(cancel), "{CANCELLED}");
    match fetch_api(options, cancel) {
        Ok(release) => Ok(release),
        Err(error) if errors.is_empty() => Err(error),
        Err(error) => bail!("{}；Releases API · {error:#}", errors.join("；")),
    }
}

#[derive(Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Check {
    pub time: u64,
    source: String,
    beta: bool,
    pub release: Option<Release>,
    pub error: Option<String>,
}

impl Check {
    fn due(&self, options: &Options, now: u64) -> bool {
        let hours = if self.error.is_some() {
            1
        } else {
            options.hours
        };
        options.automatic()
            && (self.time == 0 || now < self.time || now - self.time >= hours.saturating_mul(3600))
    }

    pub fn should_notify(&self, options: &Options) -> bool {
        options.installed
            && !options.offline
            && self.error.is_none()
            && self.release.as_ref().is_some_and(|release| {
                options.muted_release.as_ref() != Some(&release.tag_name)
                    && release.newer().unwrap_or(false)
            })
    }

    pub fn load(options: &Options) -> Result<Self> {
        let result: Self = diagnostics::load("check.json")?;
        if result.source != options.source || result.beta != options.beta {
            return Ok(Self::default());
        }
        Ok(result)
    }
}

fn acquire_check(directory: &Path) -> Result<Option<fs::File>> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join(".lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

pub fn check(options: &Options, cancel: &Arc<AtomicBool>) -> Result<Check> {
    ensure!(!is_cancelled(Some(cancel)), "{CANCELLED}");
    ensure!(
        options.installed && !options.offline,
        "软件更新已停用或处于离线模式"
    );
    let root = crate::config::storage::updates_cache_dir()?;
    let _guard = acquire_check(&root)?.context("正在后台检查更新，请稍后重试")?;
    check_locked(options, Some(cancel))
}

fn check_locked(options: &Options, cancel: Option<&Arc<AtomicBool>>) -> Result<Check> {
    record(Event::UpdateCheck);
    let root = crate::config::storage::active_data_root()?;
    let result = fetch_release(options, cancel);
    ensure!(!is_cancelled(cancel), "{CANCELLED}");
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
    ensure!(
        root == crate::config::storage::active_data_root()?
            && diagnostics::load::<Options>("updates.json")?.accepts_release_from(options),
        "更新设置或数据目录已更改，请重新检查"
    );
    diagnostics::store("check.json", &check)?;
    Ok(check)
}

pub fn startup() {
    install::cleanup_helper();
    background_check();
}

pub fn background_check() {
    let task = thread::Builder::new()
        .name("update-check".into())
        .spawn(|| {
            if let Err(e) = scheduled_check() {
                record(Event::UpdateFailed);
                eprintln!("后台检查更新失败 · {e:#}");
            }
        });
    if let Err(error) = task {
        record(Event::UpdateFailed);
        eprintln!("无法启动更新检查 · {error}");
    }
}

fn scheduled_check() -> Result<()> {
    let options: Options = diagnostics::load("updates.json")?;
    if !options.automatic() {
        return Ok(());
    }
    options.validate()?;
    let root = crate::config::storage::updates_cache_dir()?;
    let Some(_guard) = acquire_check(&root)? else {
        return Ok(());
    };
    let last = Check::load(&options)?;
    if last.due(&options, diagnostics::now()) {
        check_locked(&options, None)?;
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

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const WINTRUST_ACTION_GENERIC_VERIFY_V2: Guid = Guid {
    data1: 0x00AA_C56B,
    data2: 0xCD44,
    data3: 0x11D0,
    data4: [0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE],
};

#[repr(C)]
struct WinTrustFileInfo {
    cb_struct: u32,
    file_path: *const u16,
    file: *mut std::ffi::c_void,
    known_subject: *mut Guid,
}

#[repr(C)]
struct WinTrustData {
    cb_struct: u32,
    policy_callback_data: *mut std::ffi::c_void,
    sip_client_data: *mut std::ffi::c_void,
    ui_choice: u32,
    revocation_checks: u32,
    union_choice: u32,
    file: *mut WinTrustFileInfo,
    state_action: u32,
    state_data: *mut std::ffi::c_void,
    url_reference: *const u16,
    prov_flags: u32,
    ui_context: u32,
    signature_settings: *mut std::ffi::c_void,
}

#[link(name = "wintrust")]
unsafe extern "system" {
    fn WinVerifyTrust(
        hwnd: *mut std::ffi::c_void,
        action: *mut Guid,
        data: *mut std::ffi::c_void,
    ) -> i32;
}

fn win_verify_trust(path: &Path) -> Result<bool> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut file_info = WinTrustFileInfo {
        cb_struct: std::mem::size_of::<WinTrustFileInfo>() as u32,
        file_path: wide.as_ptr(),
        file: std::ptr::null_mut(),
        known_subject: std::ptr::null_mut(),
    };
    let mut data = WinTrustData {
        cb_struct: std::mem::size_of::<WinTrustData>() as u32,
        policy_callback_data: std::ptr::null_mut(),
        sip_client_data: std::ptr::null_mut(),
        ui_choice: 2,
        revocation_checks: 0,
        union_choice: 1,
        file: &mut file_info,
        state_action: 1,
        state_data: std::ptr::null_mut(),
        url_reference: std::ptr::null(),
        prov_flags: 0x1000,
        ui_context: 0,
        signature_settings: std::ptr::null_mut(),
    };
    let action = &WINTRUST_ACTION_GENERIC_VERIFY_V2 as *const Guid as *mut Guid;
    let result = unsafe {
        WinVerifyTrust(
            std::ptr::null_mut(),
            action,
            &mut data as *mut WinTrustData as *mut std::ffi::c_void,
        )
    };
    data.state_action = 2;
    unsafe {
        WinVerifyTrust(
            std::ptr::null_mut(),
            action,
            &mut data as *mut WinTrustData as *mut std::ffi::c_void,
        );
    }
    match result as u32 {
        0 => Ok(true),
        0x800B_0100 | 0x800B_0003 | 0x800B_0001 => Ok(false),
        _ => bail!("Authenticode 签名无效或不受信任（0x{:08X}）", result as u32),
    }
}

fn signature_powershell(path: &Path) -> Result<bool> {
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

fn signature(path: &Path) -> Result<bool> {
    win_verify_trust(path).or_else(|_| signature_powershell(path))
}

fn signature_status(status: &str) -> Result<bool> {
    match status {
        "Valid" => Ok(true),
        "NotSigned" => Ok(false),
        _ => bail!("Authenticode 签名无效或不受信任"),
    }
}

pub fn probe_routes(options: &Options, cancel: &Arc<AtomicBool>) -> Vec<RouteProbeResult> {
    if !options.installed || options.offline || is_cancelled(Some(cancel)) {
        return Vec::new();
    }
    let routes = candidate_routes(options);
    let proxy = options.proxy.as_str();
    std::thread::scope(|scope| {
        let handles: Vec<_> = routes
            .iter()
            .map(|route| {
                let route = route.clone();
                let url = https(&route.url(MANIFEST_URL));
                scope.spawn(move || probe_route(&route, url, proxy, cancel))
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect()
    })
}

fn probe_route(
    route: &Route,
    url: Result<Url>,
    proxy: &str,
    cancel: &Arc<AtomicBool>,
) -> RouteProbeResult {
    let prefix = route.prefix.clone().unwrap_or_default();
    let failure = |latency_ms: Option<u64>, error: String| RouteProbeResult {
        label: route.label.clone(),
        prefix: prefix.clone(),
        ok: false,
        latency_ms,
        error: Some(error),
    };
    let url = match url {
        Ok(url) => url,
        Err(error) => return failure(None, format!("{error:#}")),
    };
    let mut command = match system_tool("curl.exe") {
        Ok(command) => command,
        Err(error) => return failure(None, format!("{error:#}")),
    };
    command.args([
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
        "4",
        "--max-time",
        "10",
        "--range",
        "0-63",
        "--output",
        "NUL",
        "--write-out",
        "%{http_code} %{time_total}",
    ]);
    command.arg("--header").arg(format!(
        "User-Agent: MouseInc-X/{}",
        env!("CARGO_PKG_VERSION")
    ));
    if !proxy.is_empty() {
        command.arg("--proxy").arg(proxy);
    }
    command.arg("--url").arg(url.as_str());
    let started = Instant::now();
    let mut child = match command.stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
        Ok(child) => child,
        Err(error) => return failure(None, format!("无法运行系统 curl.exe：{error}")),
    };
    let output = match wait_monitored(
        &mut child,
        Path::new("NUL"),
        &route.label,
        Transfer {
            mode: HeaderMode::Manifest,
            sink: None,
            cancel: Some(cancel),
        },
    ) {
        Ok(output) => output,
        Err(error) => return failure(None, format!("{error:#}")),
    };
    let elapsed = started.elapsed().as_millis() as u64;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut fields = text.split_whitespace();
    let status = fields.next().unwrap_or_default();
    let latency_ms = fields
        .next()
        .and_then(|value| value.parse::<f64>().ok())
        .map(|seconds| (seconds * 1000.0).round() as u64)
        .unwrap_or(elapsed);
    if output.status.success() && status == "206" {
        RouteProbeResult {
            label: route.label.clone(),
            prefix: prefix.clone(),
            ok: true,
            latency_ms: Some(latency_ms),
            error: None,
        }
    } else if status == "200" {
        failure(
            Some(latency_ms),
            "未返回 HTTP 206（不支持断点续传）".to_owned(),
        )
    } else {
        failure(
            None,
            format!(
                "探测失败（{}）",
                network_status(status, output.status.code())
            ),
        )
    }
}

pub struct Package {
    path: TempPath,
    size: u64,
    hash: String,
    pub signed: bool,
}

pub fn download(options: &Options, release: &Release) -> Result<Package> {
    download_with_progress(
        options,
        release,
        Arc::new(Mutex::new(DownloadProgress::default())),
        Arc::new(AtomicBool::new(false)),
    )
}

pub fn download_with_progress(
    options: &Options,
    release: &Release,
    progress: Arc<Mutex<DownloadProgress>>,
    cancel: Arc<AtomicBool>,
) -> Result<Package> {
    let result = download_inner(options, release, &progress, &cancel);
    if result.is_err() && is_cancelled(Some(&cancel)) {
        mark_cancelled(&progress);
    }
    result
}

fn download_inner(
    options: &Options,
    release: &Release,
    progress: &Arc<Mutex<DownloadProgress>>,
    cancel: &Arc<AtomicBool>,
) -> Result<Package> {
    ensure!(release.newer()?, "已是最新版本");
    ensure!(!is_cancelled(Some(cancel)), "{CANCELLED}");
    ensure!(
        options.installed && !options.offline,
        "软件更新已停用或处于离线模式"
    );
    options.validate()?;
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
    write_progress(progress, DownloadStage::Checking, 0, sum.size, "", 0);
    let checksum_path = NamedTempFile::new()?.into_temp_path();
    let path = tempfile::Builder::new()
        .suffix(".exe")
        .tempfile()?
        .into_temp_path();
    let pairs = asset_pairs(options, release, sum, exe, &format!("{name}.sha256"), &name);
    let (values, pair) = try_asset_pairs(&pairs, Some(cancel), |pair| {
        if is_cancelled(Some(cancel)) {
            bail!("{CANCELLED}");
        }
        let checksum_candidate = Candidate {
            label: pair.label.clone(),
            mirror: pair.mirror.clone(),
            url: pair.checksum_url.clone(),
        };
        write_progress(
            progress,
            DownloadStage::DownloadingChecksum,
            0,
            sum.size,
            &pair.label,
            0,
        );
        let (hash, _) = fetch_sources(
            options,
            std::slice::from_ref(&checksum_candidate),
            sum.size,
            &checksum_path,
            &format!("{name}.sha256"),
            Transfer {
                mode: HeaderMode::Asset,
                sink: Some(ProgressSink {
                    progress,
                    stage: DownloadStage::DownloadingChecksum,
                    total: sum.size,
                }),
                cancel: Some(cancel),
            },
            |file| {
                ensure!(file.metadata()?.len() == sum.size, "校验文件下载中断");
                checksum(&fs::read_to_string(file)?, &name)
            },
        )?;
        let executable_candidate = Candidate {
            label: pair.label.clone(),
            mirror: pair.mirror.clone(),
            url: pair.executable_url.clone(),
        };
        write_progress(
            progress,
            DownloadStage::DownloadingPackage,
            0,
            exe.size,
            &pair.label,
            0,
        );
        let (signed, _) = fetch_sources(
            options,
            std::slice::from_ref(&executable_candidate),
            exe.size,
            &path,
            &name,
            Transfer {
                mode: HeaderMode::Asset,
                sink: Some(ProgressSink {
                    progress,
                    stage: DownloadStage::DownloadingPackage,
                    total: exe.size,
                }),
                cancel: Some(cancel),
            },
            |file| {
                write_progress(
                    progress,
                    DownloadStage::Verifying,
                    exe.size,
                    exe.size,
                    &pair.label,
                    0,
                );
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
    ensure!(!is_cancelled(Some(cancel)), "{CANCELLED}");
    if let Some(prefix) = pair.mirror.as_deref() {
        remember_prefix(options, prefix);
    }
    record(Event::UpdateVerified);
    write_progress(
        progress,
        DownloadStage::Done,
        exe.size,
        exe.size,
        &pair.label,
        0,
    );
    let (hash, signed) = values;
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

    fn sample_release(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            published_at: None,
            body: None,
            prerelease: false,
            draft: false,
            assets: Vec::new(),
        }
    }

    fn candidate(url: &str) -> Candidate {
        Candidate {
            label: url.to_owned(),
            mirror: None,
            url: url.to_owned(),
        }
    }

    #[test]
    fn automatic_checks_respect_schedule_errors_and_clock_changes() {
        let mut options = Options::default();
        let mut last = Check::default();
        let now = 1_800_000_000;
        assert!(!last.due(&options, now));
        for hours in [24, 168] {
            options.hours = hours;
            assert!(Check::default().due(&options, now));
            last.time = now;
            last.error = None;
            assert!(!last.due(&options, now + hours * 3600 - 1));
            assert!(last.due(&options, now + hours * 3600));
            assert!(last.due(&options, now - 1));
            last.error = Some("网络未就绪".into());
            assert!(!last.due(&options, now + 3599));
            assert!(last.due(&options, now + 3600));
        }
        options.offline = true;
        assert!(!last.due(&options, now + 86400));
        options.offline = false;
        options.installed = false;
        assert!(!last.due(&options, now + 86400));
        options.installed = true;
        options.hours = 0;
        assert!(!last.due(&options, now + 86400));
    }

    #[test]
    fn reminders_are_specific_to_one_release_without_hiding_manual_updates() -> Result<()> {
        let mut options = Options::default();
        let mut check = Check {
            release: Some(sample_release("v999.0.0")),
            ..Default::default()
        };
        assert!(check.should_notify(&options));
        options.muted_release = Some("v999.0.0".into());
        assert!(!check.should_notify(&options));
        assert!(check.release.as_ref().unwrap().newer()?);
        check.release = Some(sample_release("v999.0.1"));
        assert!(check.should_notify(&options));
        options.offline = true;
        assert!(!check.should_notify(&options));
        assert!(!options.accepts_release_from(&Options::default()));
        options.offline = false;
        options.installed = false;
        assert!(!check.should_notify(&options));
        options.installed = true;
        options.beta = true;
        assert!(!options.accepts_release_from(&Options::default()));
        options.beta = false;
        options.source = "https://example.test/releases".into();
        assert!(!options.accepts_release_from(&Options::default()));
        Ok(())
    }

    #[test]
    fn cancelling_a_check_does_not_start_any_network_work() {
        let cancel = Arc::new(AtomicBool::new(true));
        let options = Options::default();
        let error = check(&options, &cancel).err().expect("检查应已取消");
        assert_eq!(error.to_string(), CANCELLED);
        assert!(probe_routes(&options, &cancel).is_empty());
        let offline = Options {
            offline: true,
            ..Default::default()
        };
        cancel.store(false, Ordering::SeqCst);
        assert!(check(&offline, &cancel).is_err());
        assert!(probe_routes(&offline, &cancel).is_empty());
    }

    #[test]
    fn scheduled_and_manual_checks_do_not_share_partial_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let first = acquire_check(directory.path())?.context("缺少检查锁")?;
        assert!(acquire_check(directory.path())?.is_none());
        drop(first);
        assert!(acquire_check(directory.path())?.is_some());
        Ok(())
    }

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
        let candidates: Vec<Candidate> = sources.iter().map(|source| candidate(source)).collect();
        let mut attempted = Vec::new();
        let dir = tempfile::tempdir()?;
        let (selected, winner) = try_sources(
            &candidates,
            None,
            |candidate| Ok(part_path_in(dir.path(), "release-index", &candidate.url)),
            |candidate: &Candidate, part: &Path| {
                attempted.push(candidate.url.clone());
                if candidate.url == sources[0] {
                    fs::write(part, b"incomplete mirror data")?;
                    bail!("线路不可用")
                }
                fs::write(part, b"validated official data")?;
                Ok(candidate.url.clone())
            },
        )?;
        assert_eq!(selected, sources[1]);
        assert_eq!(winner.url, sources[1]);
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
        let candidates = [
            candidate(
                "https://gh-proxy.org/https://github.com/pastchais/MouseInc-X/releases/download/v0.9.0/file.exe",
            ),
            candidate("https://github.com/pastchais/MouseInc-X/releases/download/v0.9.0/file.exe"),
        ];
        let mut attempts = Vec::new();
        let (selected, _) = try_sources(
            &candidates,
            None,
            |candidate| Ok(part_path_in(dir.path(), "file.exe", &candidate.url)),
            |candidate, part| {
                attempts.push((candidate.url.clone(), part.to_path_buf()));
                if candidate.url == candidates[0].url {
                    fs::write(part, b"mirror-only prefix")?;
                    bail!("连接中断")
                }
                ensure!(!part.exists(), "官方线路继承了镜像残片");
                fs::write(part, b"complete official file")?;
                Ok(candidate.url.clone())
            },
        )?;

        assert_eq!(selected, candidates[1].url);
        assert_ne!(attempts[0].1, attempts[1].1);
        assert_eq!(fs::read(&attempts[0].1)?, b"mirror-only prefix");
        assert_eq!(fs::read(&attempts[1].1)?, b"complete official file");
        Ok(())
    }

    #[test]
    fn range_fallback_restarts_when_the_server_ignores_resume() {
        assert_eq!(
            network_status("000", Some(28)),
            "未收到 HTTP 响应，curl 退出码 28"
        );
        assert_eq!(network_status("403", None), "HTTP 403");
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
        let current = std::env::current_exe()?;
        win_verify_trust(&current)?;
        signature(&current)?;
        Ok(())
    }

    #[test]
    fn manifest_object_and_releases_array_are_both_accepted() -> Result<()> {
        let manifest = serde_json::json!({
            "tag_name": "v9.0.0",
            "published_at": "2026-12-21T00:00:00Z",
            "body": "release notes",
            "prerelease": false,
            "draft": false,
            "assets": [
                {
                    "name": "MouseInc-X-v9.0.0-windows-x86_64.exe",
                    "size": 3,
                    "sha256": "abc",
                    "browser_download_url": "https://github.com/pastchais/MouseInc-X/releases/download/v9.0.0/MouseInc-X-v9.0.0-windows-x86_64.exe"
                },
                {
                    "name": "MouseInc-X-v9.0.0-windows-x86_64.exe.sha256",
                    "size": 1,
                    "browser_download_url": "https://github.com/pastchais/MouseInc-X/releases/download/v9.0.0/MouseInc-X-v9.0.0-windows-x86_64.exe.sha256"
                }
            ]
        });
        let from_manifest = select(&serde_json::to_vec(&manifest)?, false)?;
        assert_eq!(from_manifest.tag_name, "v9.0.0");
        assert_eq!(
            from_manifest.published_at.as_deref(),
            Some("2026-12-21T00:00:00Z")
        );
        assert_eq!(from_manifest.body.as_deref(), Some("release notes"));
        assert_eq!(from_manifest.assets.len(), 2);
        assert!(from_manifest.newer()?);

        let from_array = select(&serde_json::to_vec(&serde_json::json!([manifest]))?, false)?;
        assert_eq!(from_array.tag_name, "v9.0.0");
        assert_eq!(from_array.assets.len(), 2);

        assert!(select(&serde_json::to_vec(&serde_json::json!({}))?, false).is_err());
        assert!(select(b"\"text\"", false).is_err());
        Ok(())
    }

    #[test]
    fn route_modes_order_mirrors_and_keep_official_fallback() -> Result<()> {
        let auto = candidate_routes(&Options::default());
        let prefixes: Vec<_> = auto.iter().map(|route| route.prefix.clone()).collect();
        assert_eq!(
            prefixes,
            [
                Some("https://gh-proxy.org/".to_owned()),
                Some("https://gh-proxy.com/".to_owned()),
                Some("https://hk.gh-proxy.com/".to_owned()),
                Some("https://ghproxy.net/".to_owned()),
                None,
            ]
        );
        assert_eq!(auto[0].label, "GH-Proxy 主线");
        assert_eq!(
            auto[0].url("https://github.com/a"),
            "https://gh-proxy.org/https://github.com/a"
        );
        assert_eq!(
            auto.last().map(|route| route.label.as_str()),
            Some(OFFICIAL_LABEL)
        );
        assert_eq!(
            auto.last().map(|route| route.url("https://github.com/a")),
            Some("https://github.com/a".to_owned())
        );

        let last_good = Options {
            last_good_mirror: Some("https://ghproxy.net".into()),
            ..Default::default()
        };
        let routes = candidate_routes(&last_good);
        assert_eq!(routes[0].prefix.as_deref(), Some("https://ghproxy.net/"));
        assert_eq!(routes[0].label, "GHProxy.net");
        assert_eq!(routes.len(), DEFAULT_MIRRORS.len() + 1);
        assert_eq!(
            routes
                .iter()
                .filter(|route| route.prefix.as_deref() == Some("https://ghproxy.net/"))
                .count(),
            1
        );

        let stale = Options {
            last_good_mirror: Some("https://not-configured.example/".into()),
            ..Default::default()
        };
        assert_eq!(
            candidate_routes(&stale)[0].prefix.as_deref(),
            Some("https://gh-proxy.org/")
        );

        let official = Options {
            route_mode: RouteMode::OfficialOnly,
            ..Default::default()
        };
        let routes = candidate_routes(&official);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].prefix, None);
        assert_eq!(routes[0].label, OFFICIAL_LABEL);

        let custom = Options {
            route_mode: RouteMode::Custom,
            mirrors: vec![
                "https://mirror.example/proxy".into(),
                "https://second.example/".into(),
            ],
            last_good_mirror: Some("https://gh-proxy.org/".into()),
            ..Default::default()
        };
        custom.validate()?;
        let routes = candidate_routes(&custom);
        let prefixes: Vec<_> = routes.iter().map(|route| route.prefix.clone()).collect();
        assert_eq!(
            prefixes,
            [
                Some("https://mirror.example/proxy/".to_owned()),
                Some("https://second.example/".to_owned()),
                None,
            ]
        );

        let overridden = Options {
            mirrors: vec!["https://only.example/".into()],
            ..Default::default()
        };
        let routes = candidate_routes(&overridden);
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].prefix.as_deref(), Some("https://only.example/"));
        assert_eq!(routes[1].prefix, None);
        Ok(())
    }

    #[test]
    fn mirror_prefixes_are_normalized_and_invalid_ones_rejected() -> Result<()> {
        for (_, prefix) in DEFAULT_MIRRORS {
            assert_eq!(mirror_prefix(prefix)?, *prefix);
        }
        assert_eq!(
            mirror_prefix(" https://gh-proxy.org ")?,
            "https://gh-proxy.org/"
        );
        assert_eq!(
            mirror_prefix("https://gh-proxy.org///")?,
            "https://gh-proxy.org/"
        );
        assert_eq!(
            mirror_prefix("https://example.org/proxy")?,
            "https://example.org/proxy/"
        );
        for invalid in [
            "",
            "http://gh-proxy.org/",
            "https://user:pw@gh-proxy.org/",
            "https://gh-proxy.org/?query=1",
            "https://gh-proxy.org/#fragment",
            "not a url",
            "ftp://gh-proxy.org/",
        ] {
            assert!(mirror_prefix(invalid).is_err(), "should reject {invalid:?}");
        }
        let invalid = Options {
            mirrors: vec!["http://mirror.example/".into()],
            ..Default::default()
        };
        assert!(invalid.validate().is_err());
        let valid = Options {
            route_mode: RouteMode::Custom,
            mirrors: vec!["https://mirror.example".into()],
            ..Default::default()
        };
        valid.validate()?;
        Ok(())
    }

    #[test]
    fn legacy_updates_json_without_route_fields_still_deserializes() -> Result<()> {
        let legacy = serde_json::json!({
            "installed": true,
            "hours": 24,
            "beta": true,
            "offline": false,
            "source": SOURCE,
            "proxy": "http://127.0.0.1:7890",
        });
        let options: Options = serde_json::from_value(legacy)?;
        assert_eq!(options.route_mode, RouteMode::Auto);
        assert!(options.mirrors.is_empty());
        assert_eq!(options.last_good_mirror, None);
        assert_eq!(options.muted_release, None);
        assert!(options.installed);
        assert_eq!(options.hours, 24);
        assert!(options.beta);
        assert!(!options.offline);
        assert_eq!(options.source, SOURCE);
        assert_eq!(options.proxy, "http://127.0.0.1:7890");

        let modern = Options {
            route_mode: RouteMode::Custom,
            mirrors: vec!["https://mirror.example/".into()],
            last_good_mirror: Some("https://mirror.example/".into()),
            ..Default::default()
        };
        let roundtrip: Options = serde_json::from_slice(&serde_json::to_vec(&modern)?)?;
        assert_eq!(roundtrip.route_mode, RouteMode::Custom);
        assert_eq!(roundtrip.mirrors, ["https://mirror.example/"]);
        assert_eq!(
            roundtrip.last_good_mirror.as_deref(),
            Some("https://mirror.example/")
        );
        Ok(())
    }

    #[test]
    fn asset_pairs_rewrite_checksum_and_executable_and_keep_official_fallback() {
        let release = sample_release("v0.9.0");
        let executable_name = "MouseInc-X-v0.9.0-windows-x86_64.exe";
        let checksum_name = format!("{executable_name}.sha256");
        let official_executable = official_asset_url(&release.tag_name, executable_name);
        let official_checksum = official_asset_url(&release.tag_name, &checksum_name);
        let executable = Asset {
            name: executable_name.into(),
            browser_download_url: official_executable.clone(),
            size: 3,
        };
        let sum = Asset {
            name: checksum_name.clone(),
            browser_download_url: official_checksum.clone(),
            size: 1,
        };

        let pairs = asset_pairs(
            &Options::default(),
            &release,
            &sum,
            &executable,
            &checksum_name,
            executable_name,
        );
        assert_eq!(pairs.len(), DEFAULT_MIRRORS.len() + 1);
        assert_eq!(pairs[0].label, "GH-Proxy 主线");
        assert_eq!(
            pairs[0].checksum_url,
            format!("https://gh-proxy.org/{official_checksum}")
        );
        assert_eq!(
            pairs[0].executable_url,
            format!("https://gh-proxy.org/{official_executable}")
        );
        let last = pairs.last().expect("official fallback");
        assert_eq!(last.label, OFFICIAL_LABEL);
        assert_eq!(last.mirror, None);
        assert_eq!(last.checksum_url, official_checksum);
        assert_eq!(last.executable_url, official_executable);

        let last_good = Options {
            last_good_mirror: Some("https://hk.gh-proxy.com/".into()),
            ..Default::default()
        };
        let pairs = asset_pairs(
            &last_good,
            &release,
            &sum,
            &executable,
            &checksum_name,
            executable_name,
        );
        assert_eq!(pairs[0].label, "GH-Proxy 香港");
        assert!(
            pairs[0]
                .executable_url
                .starts_with("https://hk.gh-proxy.com/")
        );
        assert_eq!(pairs[0].mirror.as_deref(), Some("https://hk.gh-proxy.com/"));

        let official_only = Options {
            route_mode: RouteMode::OfficialOnly,
            ..Default::default()
        };
        let pairs = asset_pairs(
            &official_only,
            &release,
            &sum,
            &executable,
            &checksum_name,
            executable_name,
        );
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].checksum_url, official_checksum);
        assert_eq!(pairs[0].executable_url, official_executable);

        let custom = Options {
            route_mode: RouteMode::Custom,
            mirrors: vec!["https://mirror.example/".into()],
            ..Default::default()
        };
        let pairs = asset_pairs(
            &custom,
            &release,
            &sum,
            &executable,
            &checksum_name,
            executable_name,
        );
        assert_eq!(pairs.len(), 2);
        assert_eq!(
            pairs[0].executable_url,
            format!("https://mirror.example/{official_executable}")
        );
        assert_eq!(pairs[1].executable_url, official_executable);
    }

    #[test]
    fn invalid_primary_asset_urls_leave_all_route_pairs_available() {
        let mut release = sample_release("v0.9.0");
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
        let pairs = asset_pairs(
            &Options::default(),
            &release,
            &sum,
            &executable,
            &sum.name,
            &executable.name,
        );
        assert_eq!(pairs.len(), DEFAULT_MIRRORS.len() + 1);
        let last = pairs.last().expect("official fallback");
        assert_eq!(
            last.checksum_url,
            official_asset_url(&release.tag_name, &sum.name)
        );
        assert_eq!(
            last.executable_url,
            official_asset_url(&release.tag_name, &executable.name)
        );
    }

    #[test]
    fn checksum_failure_retries_the_next_route_pair() -> Result<()> {
        let release = sample_release("v0.9.0");
        let checksum_name = "MouseInc-X-v0.9.0-windows-x86_64.exe.sha256";
        let executable_name = "MouseInc-X-v0.9.0-windows-x86_64.exe";
        let options = Options {
            route_mode: RouteMode::OfficialOnly,
            ..Default::default()
        };
        let pairs = asset_pairs(
            &options,
            &release,
            &Asset {
                name: checksum_name.into(),
                browser_download_url: "https://custom.example/file.exe.sha256".into(),
                size: 1,
            },
            &Asset {
                name: executable_name.into(),
                browser_download_url: "https://custom.example/file.exe".into(),
                size: 3,
            },
            checksum_name,
            executable_name,
        );
        assert_eq!(pairs.len(), 2);
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let mut attempted = Vec::new();
        let (selected, _) = try_asset_pairs(&pairs, None, |pair| {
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

    #[test]
    fn api_sources_add_pagination_and_detect_custom_overrides() {
        assert_eq!(with_per_page(SOURCE), format!("{SOURCE}?per_page=10"));
        assert_eq!(
            with_per_page("https://mirror.example/releases?per_page=5"),
            "https://mirror.example/releases?per_page=5"
        );
        assert!(!Options::default().has_custom_source());
        let combined = Options {
            source: format!("{SOURCE};https://mirror.example/releases"),
            ..Default::default()
        };
        assert!(combined.has_custom_source());
        let custom = Options {
            source: "https://mirror.example/releases".into(),
            ..Default::default()
        };
        assert!(custom.has_custom_source());
    }

    #[test]
    fn cancel_terminates_monitored_download_and_marks_cancelled() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let part = dir.path().join("payload.part");
        fs::write(&part, b"partial")?;
        let progress = Arc::new(Mutex::new(DownloadProgress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut child = system_tool("ping.exe")?
            .args(["-n", "20", "127.0.0.1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let sink = ProgressSink {
            progress: &progress,
            stage: DownloadStage::DownloadingPackage,
            total: 4096,
        };
        let trigger = cancel.clone();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            trigger.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        let result = wait_monitored(
            &mut child,
            &part,
            "测试线路",
            Transfer {
                mode: HeaderMode::Asset,
                sink: Some(sink),
                cancel: Some(&cancel),
            },
        );
        handle.join().expect("cancel trigger thread");
        let error = result.err().context("取消后应返回明确错误")?;
        assert!(format!("{error:#}").contains("取消"), "错误信息：{error:#}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(child.try_wait()?.is_some(), "取消后子进程必须终止");
        let state = lock_progress(&progress);
        assert_eq!(state.stage, DownloadStage::Cancelled);
        assert_eq!(state.speed_bps, 0);
        Ok(())
    }

    #[test]
    fn download_with_progress_honours_pre_cancelled_flag() -> Result<()> {
        let release = sample_release("v99.0.0");
        let progress = Arc::new(Mutex::new(DownloadProgress::default()));
        let cancel = Arc::new(AtomicBool::new(true));
        let error = download_with_progress(&Options::default(), &release, progress.clone(), cancel)
            .err()
            .context("应取消下载")?;
        assert!(format!("{error:#}").contains("取消"));
        assert_eq!(lock_progress(&progress).stage, DownloadStage::Cancelled);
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
        assert!(
            fetch_one(
                &offline,
                SOURCE,
                100,
                temp.path(),
                "测试",
                Transfer {
                    mode: HeaderMode::Asset,
                    sink: None,
                    cancel: None,
                },
            )
            .is_err()
        );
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
