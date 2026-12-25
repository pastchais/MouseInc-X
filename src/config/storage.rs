use super::{NAME, check_path};
#[cfg(any(feature = "settings-ui", test))]
use super::{backup, read_validated};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Write,
    path::{Component, Path, PathBuf, Prefix},
    sync::RwLock,
};
#[cfg(any(feature = "settings-ui", test))]
use windows::{Win32::Storage::FileSystem::GetDiskFreeSpaceExW, core::HSTRING};

const LOCATOR_FILE: &str = "storage.json";
const REDIRECT_MARKER: &str = ".settings.redirect";
#[cfg(any(feature = "settings-ui", test))]
const MIN_FREE_MARGIN_BYTES: u64 = 16 * 1024 * 1024;
#[cfg(any(feature = "settings-ui", test))]
const STATE_FILES: [&str; 4] = ["updates.json", "logging.json", "check.json", "install.json"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageLocator {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_root: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageMode {
    Custom,
    Portable,
    Default,
}

impl StorageMode {
    #[cfg(feature = "settings-ui")]
    pub fn label(self) -> &'static str {
        match self {
            Self::Custom => "自定义目录",
            Self::Portable => "便携目录",
            Self::Default => "默认目录",
        }
    }
}

#[cfg(any(feature = "settings-ui", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageSwitchMode {
    MigrateExisting,
    UseExisting,
}

#[cfg(feature = "settings-ui")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageInfo {
    pub current_root: PathBuf,
    pub config_path: PathBuf,
    pub default_root: PathBuf,
    pub reset_target_root: PathBuf,
    pub mode: StorageMode,
    pub cache_bytes: u64,
    pub custom_root: Option<PathBuf>,
}

#[cfg(any(feature = "settings-ui", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationReport {
    pub old_root: PathBuf,
    pub new_root: PathBuf,
    pub new_config_path: PathBuf,
    pub copied_files: usize,
    pub backup_created: bool,
}

#[derive(Clone, Debug)]
struct ActiveStorage {
    data_root: PathBuf,
    isolated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RedirectMarker {
    target: PathBuf,
    locator_path: PathBuf,
    locator: StorageLocator,
}

fn redirect_marker_path(root: &Path) -> PathBuf {
    root.join(REDIRECT_MARKER)
}

fn read_redirect_marker(root: &Path) -> Result<Option<RedirectMarker>> {
    let path = redirect_marker_path(root);
    if !path.try_exists()? {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("读取配置目录迁移标记失败：{}", path.display()))?;
    let marker: RedirectMarker = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .with_context(|| format!("配置目录迁移标记格式无效：{}", path.display()))?;
    let target = std::path::absolute(&marker.target)
        .with_context(|| format!("配置目录迁移目标无效：{}", marker.target.display()))?;
    ensure!(
        target
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(NAME)),
        "配置目录迁移目标不是有效配置文件：{}",
        target.display()
    );
    let locator_path = std::path::absolute(&marker.locator_path).with_context(|| {
        format!(
            "配置目录定位文件路径无效：{}",
            marker.locator_path.display()
        )
    })?;
    Ok(Some(RedirectMarker {
        target,
        locator_path,
        locator: marker.locator,
    }))
}

pub(crate) fn reject_redirect(path: &Path) -> Result<()> {
    let root = path.parent().context("无效配置目录")?;
    let Some(marker) = read_redirect_marker(root)? else {
        return Ok(());
    };
    let current_locator = read_locator_at(&marker.locator_path)?;
    if !locators_match(&current_locator, &marker.locator)? {
        return Ok(());
    }
    bail!(
        "配置目录已迁移至 {}，请重新加载后再写入",
        marker.target.display()
    );
}

fn locators_match(current: &StorageLocator, expected: &StorageLocator) -> Result<bool> {
    let (Some(current), Some(expected)) = (&current.custom_root, &expected.custom_root) else {
        return Ok(current.custom_root.is_none() && expected.custom_root.is_none());
    };
    let normalize = |path: &Path| -> Result<PathBuf> {
        let absolute = std::path::absolute(path)?;
        match fs::canonicalize(&absolute) {
            Ok(path) => Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(absolute),
            Err(error) => Err(error)
                .with_context(|| format!("无法规范化配置目录路径：{}", absolute.display())),
        }
    };
    Ok(paths_equal(&normalize(current)?, &normalize(expected)?))
}

#[cfg(any(feature = "settings-ui", test))]
fn read_marker_bytes(root: &Path) -> Result<Option<Vec<u8>>> {
    let path = redirect_marker_path(root);
    match fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            Err(error).with_context(|| format!("读取配置目录迁移标记失败：{}", path.display()))
        }
    }
}

#[cfg(any(feature = "settings-ui", test))]
fn restore_marker_bytes(root: &Path, bytes: Option<&[u8]>) -> Result<()> {
    let path = redirect_marker_path(root);
    match bytes {
        Some(bytes) => {
            let parent = path.parent().context("无效配置目录")?;
            fs::create_dir_all(parent)?;
            let tmp = parent.join(format!(".settings.redirect.restore-{}", std::process::id()));
            fs::write(&tmp, bytes)?;
            let result = fs::rename(&tmp, &path);
            if result.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            result.with_context(|| format!("恢复配置目录迁移标记失败：{}", path.display()))?;
        }
        None => match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("清理配置目录迁移标记失败：{}", path.display()));
            }
        },
    }
    Ok(())
}

#[cfg(any(feature = "settings-ui", test))]
fn write_redirect_marker(
    root: &Path,
    target: &Path,
    locator_path: &Path,
    locator: &StorageLocator,
) -> Result<()> {
    let marker = serde_json::to_vec_pretty(&RedirectMarker {
        target: std::path::absolute(target)?,
        locator_path: std::path::absolute(locator_path)?,
        locator: locator.clone(),
    })?;
    let parent = root;
    fs::create_dir_all(parent)?;
    let path = redirect_marker_path(root);
    let tmp = parent.join(format!(".settings.redirect.tmp-{}", std::process::id()));
    fs::write(&tmp, marker)?;
    let old = parent.join(format!(".settings.redirect.old-{}", std::process::id()));
    let had_old = path.try_exists()?;
    if had_old {
        fs::rename(&path, &old)
            .with_context(|| format!("暂存配置目录迁移标记失败：{}", path.display()))?;
    }
    let result = fs::rename(&tmp, &path);
    if let Err(error) = result {
        let _ = fs::remove_file(&tmp);
        if had_old {
            let _ = fs::rename(&old, &path);
        }
        return Err(error).with_context(|| format!("写入配置目录迁移标记失败：{}", path.display()));
    }
    if had_old {
        let _ = fs::remove_file(old);
    }
    Ok(())
}

#[cfg(any(feature = "settings-ui", test))]
fn apply_redirect_transition(
    old_root: &Path,
    target: &Path,
    locator_path: &Path,
    locator: &StorageLocator,
    commit_locator: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let old_bytes = read_marker_bytes(old_root)?;
    let result = (|| -> Result<()> {
        write_redirect_marker(old_root, target, locator_path, locator)?;
        commit_locator()?;
        Ok(())
    })();
    if let Err(error) = result {
        if let Err(rollback_error) = restore_marker_bytes(old_root, old_bytes.as_deref()) {
            return Err(error.context(format!(
                "迁移标记更新失败，且回滚标记失败：{rollback_error:#}"
            )));
        }
        return Err(error);
    }
    Ok(())
}

static ACTIVE: RwLock<Option<ActiveStorage>> = RwLock::new(None);

pub fn default_root() -> Result<PathBuf> {
    Ok(PathBuf::from(env::var_os("LOCALAPPDATA").context("缺少 LOCALAPPDATA")?).join("MouseInc-X"))
}

fn locator_path_in(anchor_root: &Path) -> PathBuf {
    anchor_root.join(LOCATOR_FILE)
}

pub fn locator_path() -> Result<PathBuf> {
    Ok(locator_path_in(&default_root()?))
}

pub fn pipe_default_config_path() -> Result<PathBuf> {
    pipe_default_config_path_in(&default_root()?, portable_pipe_config_path)
}

fn pipe_default_config_path_in(
    root: &Path,
    portable: impl FnOnce() -> Result<Option<PathBuf>>,
) -> Result<PathBuf> {
    if let Some(custom) = read_locator_at(&locator_path_in(root))?.custom_root {
        ensure!(!custom.as_os_str().is_empty(), "自定义数据目录无效");
        ensure!(custom.is_absolute(), "自定义数据目录必须使用绝对路径");
        return Ok(std::path::absolute(custom)?.join(NAME));
    }
    Ok(portable()?.unwrap_or_else(|| root.join(NAME)))
}

fn portable_pipe_config_path() -> Result<Option<PathBuf>> {
    static PATH: std::sync::OnceLock<std::result::Result<Option<PathBuf>, String>> =
        std::sync::OnceLock::new();
    match PATH.get_or_init(|| {
        let result = (|| -> Result<Option<PathBuf>> {
            let executable = env::current_exe().context("无法获取程序目录以确定 IPC 管道")?;
            let directory = executable.parent().context("程序目录无效")?;
            portable_pipe_config_path_in(directory)
        })();
        result.map_err(|error| format!("{error:#}"))
    }) {
        Ok(path) => Ok(path.clone()),
        Err(error) => bail!("{error}"),
    }
}

fn portable_pipe_config_path_in(directory: &Path) -> Result<Option<PathBuf>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{FILE_ADD_FILE, FILE_FLAG_BACKUP_SEMANTICS};

    let access = fs::OpenOptions::new()
        .access_mode(FILE_ADD_FILE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(directory);
    match access {
        Ok(directory) => drop(directory),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
            ) =>
        {
            return Ok(None);
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("读取便携目录权限失败：{}", directory.display()));
        }
    }
    let path = directory.join(NAME);
    match fs::metadata(&path) {
        Ok(metadata) if metadata.permissions().readonly() => Ok(None),
        Ok(_) => Ok(Some(path)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Some(path)),
        Err(error) => {
            Err(error).with_context(|| format!("读取便携配置属性失败：{}", path.display()))
        }
    }
}

fn read_locator_at(path: &Path) -> Result<StorageLocator> {
    if !path.try_exists()? {
        return Ok(StorageLocator::default());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("读取存储定位文件失败：{}", path.display()))?;
    serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .with_context(|| format!("存储定位文件格式无效：{}", path.display()))
}

#[cfg(any(feature = "settings-ui", test))]
fn write_locator_at(path: &Path, locator: &StorageLocator) -> Result<()> {
    let parent = path.parent().context("存储定位路径无效")?;
    fs::create_dir_all(parent)?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create(&tmp)?;
    let result = (|| -> Result<()> {
        serde_json::to_writer_pretty(&mut file, locator)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub fn read_locator() -> Result<StorageLocator> {
    read_locator_at(&locator_path()?)
}

pub fn set_active_storage(data_root: PathBuf, isolated: bool) {
    if let Ok(mut guard) = ACTIVE.write() {
        *guard = Some(ActiveStorage {
            data_root,
            isolated,
        });
    }
}

/// 当配置路径对应自定义根目录时同步活动存储根，确保日志、更新与资源文件落到同一目录。
pub fn sync_active_for_config(config_path: &Path) {
    let Ok(abs_config) = std::path::absolute(config_path) else {
        return;
    };
    let Some(parent) = abs_config.parent().map(Path::to_path_buf) else {
        return;
    };
    let is_custom = read_locator()
        .ok()
        .and_then(|locator| locator.custom_root)
        .and_then(|root| std::path::absolute(root).ok())
        .is_some_and(|root| paths_equal(&root, &parent));
    if is_custom {
        set_active_storage(parent, true);
    } else if let Ok(default) = default_root() {
        set_active_storage(default, false);
    }
}

/// 返回当前用于日志、维护配置、下载缓存与自定义资源的活动数据目录。
/// 未设置自定义根目录时回退默认 `%LOCALAPPDATA%\MouseInc-X`，与 v0.2.1 便携模式兼容。
pub fn active_data_root() -> Result<PathBuf> {
    if let Ok(guard) = ACTIVE.read()
        && let Some(active) = guard.as_ref()
        && active.isolated
    {
        return Ok(active.data_root.clone());
    }
    default_root()
}

#[cfg(feature = "settings-ui")]
pub fn updates_cache_dir() -> Result<PathBuf> {
    let dir = active_data_root()?.join("updates");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(feature = "settings-ui")]
pub fn has_existing_config(dir: &Path) -> bool {
    dir.join(NAME).is_file()
}

pub(crate) fn paths_equal(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

#[cfg(any(feature = "settings-ui", test))]
fn is_descendant(parent: &Path, candidate: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase()
    };
    let p = norm(parent);
    let c = norm(candidate);
    c.len() > p.len()
        && c.starts_with(&p)
        && c.as_bytes()
            .get(p.len())
            .is_some_and(|&b| b == b'\\' || b == b'/')
}

fn drive_root(path: &Path) -> Option<PathBuf> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                Some(PathBuf::from(format!("{}:\\", drive as char)))
            }
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                let mut root = PathBuf::from(r"\\");
                root.push(server);
                root.push(share);
                Some(root)
            }
            _ => None,
        },
        _ => None,
    }
}

fn validate_target_dir(dir: &Path) -> Result<PathBuf> {
    ensure!(!dir.as_os_str().is_empty(), "请选择有效的数据目录");
    ensure!(dir.is_absolute(), "数据目录必须使用绝对路径");
    let abs = std::path::absolute(dir).context("无法解析目标目录路径")?;
    if let Some(root) = drive_root(&abs) {
        ensure!(
            root.try_exists().unwrap_or(false),
            "目标磁盘或卷不可用：{}",
            root.display()
        );
    }
    if abs.try_exists()? {
        let meta = abs.symlink_metadata()?;
        ensure!(!meta.is_symlink(), "禁止使用符号链接作为数据目录");
        ensure!(meta.is_dir(), "目标路径不是文件夹：{}", abs.display());
    }
    Ok(abs)
}

fn ensure_writable(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| {
        format!(
            "无法创建目标目录（请检查权限或磁盘状态）：{}",
            dir.display()
        )
    })?;
    let probe = dir.join(format!(".mouseinc-probe-{}", std::process::id()));
    let mut file = fs::File::create_new(&probe)
        .with_context(|| format!("目标目录没有写入权限：{}", dir.display()))?;
    file.write_all(b"ok")?;
    drop(file);
    let _ = fs::remove_file(&probe);
    Ok(())
}

#[cfg(any(feature = "settings-ui", test))]
fn available_bytes(dir: &Path) -> Result<u64> {
    let mut free_for_caller = 0u64;
    let wide = HSTRING::from(dir.as_os_str());
    unsafe {
        GetDiskFreeSpaceExW(&wide, Some(&mut free_for_caller), None, None)
            .with_context(|| format!("无法检测目标磁盘剩余空间：{}", dir.display()))?;
    }
    Ok(free_for_caller)
}

#[cfg(any(feature = "settings-ui", test))]
fn dir_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries.flatten().map(|entry| dir_size(&entry.path())).sum()
}

#[cfg(any(feature = "settings-ui", test))]
fn estimate_config_bytes(config_dir: &Path) -> u64 {
    let mut total = fs::metadata(config_dir.join(NAME))
        .map(|m| m.len())
        .unwrap_or(0);
    total = total.saturating_add(dir_size(&config_dir.join(".backups")));
    total
}

#[cfg(any(feature = "settings-ui", test))]
fn estimate_state_bytes(state_dir: &Path) -> u64 {
    let mut total = dir_size(&state_dir.join("resources"));
    for name in STATE_FILES {
        if let Ok(meta) = fs::metadata(state_dir.join(name)) {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

#[cfg(any(feature = "settings-ui", test))]
struct CopyTransaction {
    created: Vec<PathBuf>,
    replaced: Vec<(PathBuf, PathBuf)>,
    seq: u64,
}

#[cfg(any(feature = "settings-ui", test))]
impl CopyTransaction {
    fn new() -> Self {
        Self {
            created: Vec::new(),
            replaced: Vec::new(),
            seq: 0,
        }
    }

    /// 覆盖前把已有普通文件改名为同目录临时备份，失败时可原子还原。
    fn stage(&mut self, dst: &Path) -> Result<()> {
        match fs::symlink_metadata(dst) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink() && meta.is_file(),
                    "目标路径已存在且不是普通文件：{}",
                    dst.display()
                );
                let backup = self.next_backup_path(dst)?;
                fs::rename(dst, &backup)
                    .with_context(|| format!("暂存目标文件失败：{}", dst.display()))?;
                self.replaced.push((dst.to_path_buf(), backup));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("无法检查目标路径：{}", dst.display()));
            }
        }
        // 先登记新建目标：复制或校验中途失败时也能删除半成品。
        self.created.push(dst.to_path_buf());
        Ok(())
    }

    fn next_backup_path(&mut self, dst: &Path) -> Result<PathBuf> {
        let parent = dst.parent().context("无效目标文件路径")?;
        let name = dst.file_name().context("无效目标文件名")?;
        loop {
            self.seq += 1;
            let mut backup_name = std::ffi::OsString::from(".");
            backup_name.push(name);
            backup_name.push(format!(
                ".mouseinc-rollback-{}-{}.bak",
                std::process::id(),
                self.seq
            ));
            let candidate = parent.join(backup_name);
            if !candidate.try_exists()? {
                return Ok(candidate);
            }
        }
    }

    fn rollback(&mut self) -> Result<()> {
        let mut failures = Vec::new();
        for path in self.created.drain(..).rev() {
            if let Err(error) = fs::remove_file(&path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                failures.push(format!("清理迁移半成品失败（{}）：{error}", path.display()));
            }
        }
        for (dst, backup) in self.replaced.drain(..).rev() {
            if let Err(error) = fs::rename(&backup, &dst) {
                failures.push(format!(
                    "还原目标文件失败（{}）：{error}；原文件备份保留在 {}",
                    dst.display(),
                    backup.display()
                ));
            }
        }
        if !failures.is_empty() {
            bail!("存储迁移回滚不完整：{}", failures.join("；"));
        }
        Ok(())
    }

    fn commit(&mut self) {
        self.created.clear();
        for (_, backup) in self.replaced.drain(..) {
            let _ = fs::remove_file(backup);
        }
    }
}

#[cfg(any(feature = "settings-ui", test))]
fn with_rollback_error(error: anyhow::Error, rollback: Result<()>) -> anyhow::Error {
    match rollback {
        Ok(()) => error,
        Err(rollback_error) => {
            anyhow::anyhow!("{error:#}；迁移回滚也失败：{rollback_error:#}")
        }
    }
}

#[cfg(any(feature = "settings-ui", test))]
fn copy_file_verified(src: &Path, dst: &Path, tx: &mut CopyTransaction) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let expected = fs::metadata(src)
        .with_context(|| format!("无法读取源文件：{}", src.display()))?
        .len();
    tx.stage(dst)?;
    fs::copy(src, dst)
        .with_context(|| format!("复制文件失败：{} -> {}", src.display(), dst.display()))?;
    let actual = fs::metadata(dst)
        .with_context(|| format!("无法校验目标文件：{}", dst.display()))?
        .len();
    ensure!(
        actual == expected,
        "文件复制校验失败：{}（预期 {expected} 字节，实际 {actual} 字节）",
        dst.display()
    );
    Ok(())
}

#[cfg(any(feature = "settings-ui", test))]
fn copy_tree_verified(
    src_dir: &Path,
    dst_dir: &Path,
    tx: &mut CopyTransaction,
    copied: &mut usize,
) -> Result<()> {
    if !src_dir.try_exists()? || !src_dir.is_dir() {
        return Ok(());
    }
    if let Ok(meta) = fs::symlink_metadata(dst_dir) {
        ensure!(
            !meta.file_type().is_symlink() && meta.is_dir(),
            "目标路径已存在且不是普通目录：{}",
            dst_dir.display()
        );
    }
    fs::create_dir_all(dst_dir)?;
    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let src = entry.path();
        let meta = entry.metadata()?;
        if meta.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        if [".lock", ".settings.lock"]
            .iter()
            .any(|ignored| name.to_string_lossy().eq_ignore_ascii_case(ignored))
        {
            continue;
        }
        let dst = dst_dir.join(&name);
        if meta.is_dir() {
            copy_tree_verified(&src, &dst, tx, copied)?;
        } else if meta.is_file() {
            copy_file_verified(&src, &dst, tx)?;
            *copied += 1;
        }
    }
    Ok(())
}

fn resolve_default_config(
    portable_dir: Option<&Path>,
    fallback_root: &Path,
) -> Result<(PathBuf, StorageMode)> {
    if let Some(dir) = portable_dir {
        let portable = dir.join(NAME);
        let probe = portable.with_extension(format!("probe-{}", std::process::id()));
        if let Ok(file) = fs::File::create_new(&probe) {
            drop(file);
            let _ = fs::remove_file(&probe);
            if !portable.exists() || !portable.metadata()?.permissions().readonly() {
                return Ok((portable, StorageMode::Portable));
            }
        }
    }
    Ok((fallback_root.join(NAME), StorageMode::Default))
}

/// 统一解析配置文件路径，并在默认/自定义模式下同步活动数据根目录。
pub(super) fn resolve_with(
    cli_path: Option<PathBuf>,
    locator_root: &Path,
    portable_dir: Option<&Path>,
    fallback_root: &Path,
    update_active: bool,
) -> Result<(PathBuf, StorageMode)> {
    if let Some(path) = cli_path {
        check_path(&path)?;
        let abs = std::path::absolute(path)?;
        if update_active {
            sync_active_for_config(&abs);
        }
        return Ok((abs, StorageMode::Default));
    }

    let locator = read_locator_at(&locator_path_in(locator_root))?;
    if let Some(custom_root) = locator.custom_root {
        let custom_dir = validate_target_dir(&custom_root).with_context(|| {
            format!(
                "自定义数据目录不可用：{}。请检查磁盘连接或权限，或在设置中心重新指定位置",
                custom_root.display()
            )
        })?;
        ensure!(
            custom_dir.try_exists()?,
            "自定义数据目录不存在或磁盘未连接：{}。已阻止生成空白配置，请恢复该目录或重新定位",
            custom_dir.display()
        );
        ensure_writable(&custom_dir).with_context(|| {
            format!(
                "自定义数据目录不可写：{}。请检查权限后重试",
                custom_dir.display()
            )
        })?;
        let config_path = custom_dir.join(NAME);
        check_path(&config_path)?;
        if update_active {
            set_active_storage(custom_dir, true);
        }
        return Ok((config_path, StorageMode::Custom));
    }

    let (config_path, mode) = resolve_default_config(portable_dir, fallback_root)?;
    if update_active {
        set_active_storage(fallback_root.to_path_buf(), false);
    }
    Ok((config_path, mode))
}

pub fn resolve_config_path(cli_path: Option<PathBuf>) -> Result<PathBuf> {
    let fallback = default_root()?;
    let portable_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let (path, _) = resolve_with(
        cli_path,
        &fallback,
        portable_dir.as_deref(),
        &fallback,
        true,
    )?;
    Ok(path)
}

#[cfg(feature = "settings-ui")]
pub fn inspect_storage(current_config: &Path) -> Result<StorageInfo> {
    let default = default_root()?;
    let locator = read_locator_at(&locator_path_in(&default))?;
    let abs_config = std::path::absolute(current_config)?;
    let current_root = abs_config.parent().context("无效配置目录")?.to_path_buf();
    let mode = if locator
        .custom_root
        .as_deref()
        .and_then(|p| std::path::absolute(p).ok())
        .is_some_and(|custom| paths_equal(&custom, &current_root))
    {
        StorageMode::Custom
    } else if paths_equal(&current_root, &default) {
        StorageMode::Default
    } else {
        StorageMode::Portable
    };
    let state_dir = if mode == StorageMode::Custom {
        current_root.clone()
    } else {
        default.clone()
    };
    let portable_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let reset_target_root = resolve_default_config(portable_dir.as_deref(), &default)
        .ok()
        .and_then(|(cfg, _)| cfg.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| default.clone());
    let cache_bytes = cache_size_in(&state_dir);
    Ok(StorageInfo {
        current_root,
        config_path: abs_config,
        default_root: default,
        reset_target_root,
        mode,
        cache_bytes,
        custom_root: locator.custom_root,
    })
}

#[cfg(any(feature = "settings-ui", test))]
fn cache_size_in(state_root: &Path) -> u64 {
    let mut bytes = 0u64;
    let updates = state_root.join("updates");
    if let Ok(entries) = fs::read_dir(&updates) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                    e.eq_ignore_ascii_case("part") || e.eq_ignore_ascii_case("tmp")
                })
            {
                bytes = bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            }
        }
    }
    if let Ok(entries) = fs::read_dir(state_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("tmp"))
            {
                bytes = bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            }
        }
    }
    bytes
}

#[cfg(any(feature = "settings-ui", test))]
fn clear_cache_in(
    state_root: &Path,
    remove_file: impl Fn(&Path) -> std::io::Result<()>,
) -> Result<u64> {
    let mut freed = 0u64;
    for (dir, exts) in [
        (state_root.join("updates"), &["part", "tmp"][..]),
        (state_root.to_path_buf(), &["tmp"][..]),
    ] {
        if !dir.try_exists()? {
            continue;
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let matches = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| exts.iter().any(|wanted| ext.eq_ignore_ascii_case(wanted)));
            if matches {
                let len = match entry.metadata() {
                    Ok(metadata) => metadata.len(),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => {
                        return Err(error).with_context(|| {
                            format!("无法读取缓存文件元数据：{}", path.display())
                        });
                    }
                };
                match remove_file(&path) {
                    Ok(()) => freed = freed.saturating_add(len),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("无法删除缓存文件：{}", path.display()));
                    }
                }
            }
        }
    }
    Ok(freed)
}

#[cfg(feature = "settings-ui")]
pub fn clear_cache(current_config: &Path) -> Result<u64> {
    let info = inspect_storage(current_config)?;
    let state_root = if info.mode == StorageMode::Custom {
        info.current_root
    } else {
        info.default_root
    };
    clear_cache_in(&state_root, |path| fs::remove_file(path))
}

#[cfg(any(feature = "settings-ui", test))]
#[allow(clippy::too_many_arguments)]
fn switch_storage_in(
    current_config: &Path,
    current_state_dir: &Path,
    target_dir: &Path,
    locator_root: &Path,
    store_custom_locator: bool,
    mode: StorageSwitchMode,
    update_active: bool,
) -> Result<MigrationReport> {
    let abs_current_config = std::path::absolute(current_config)?;
    let old_root = abs_current_config
        .parent()
        .context("无效原配置目录")?
        .to_path_buf();
    let new_root = validate_target_dir(target_dir)?;
    ensure!(
        !paths_equal(&old_root, &new_root),
        "目标目录与当前数据目录相同"
    );
    ensure!(
        !is_descendant(&old_root, &new_root),
        "目标目录不能位于当前数据目录内部"
    );
    ensure!(
        !is_descendant(&new_root, &old_root),
        "目标目录不能是当前数据目录的上级目录"
    );

    ensure_writable(&new_root)?;
    let target_state_dir = if store_custom_locator {
        new_root.clone()
    } else {
        validate_target_dir(locator_root)?
    };
    let migrate_state = !paths_equal(current_state_dir, &target_state_dir);
    if migrate_state && !paths_equal(&new_root, &target_state_dir) {
        ensure_writable(&target_state_dir)?;
    }
    let new_config_path = new_root.join(NAME);
    check_path(&new_config_path)?;

    // Always acquire source and target locks in a stable path order. This keeps
    // migration and reverse migration from deadlocking while either side is active.
    let mut lock_paths = [abs_current_config.clone(), new_config_path.clone()];
    lock_paths.sort_by_key(|path| path.to_string_lossy().to_ascii_lowercase());
    let _write_locks = lock_paths
        .iter()
        .map(|path| super::write_lock_for_migration(path))
        .collect::<Result<Vec<_>>>()?;

    let mut copied_files = 0usize;
    let mut backup_created = false;
    let mut transaction = CopyTransaction::new();

    match mode {
        StorageSwitchMode::UseExisting => {
            ensure!(
                new_config_path.try_exists()?,
                "目标目录中没有现有配置文件（{NAME}）"
            );
            read_validated(&new_config_path)
                .with_context(|| format!("目标目录中的配置无效：{}", new_config_path.display()))?;
        }
        StorageSwitchMode::MigrateExisting => {
            let config_bytes = estimate_config_bytes(&old_root);
            let state_bytes = if migrate_state {
                estimate_state_bytes(current_state_dir)
            } else {
                0
            };
            let primary_needed = if paths_equal(&new_root, &target_state_dir) {
                config_bytes.saturating_add(state_bytes)
            } else {
                config_bytes
            };
            let free = available_bytes(&new_root)?;
            ensure!(
                free >= primary_needed.saturating_add(MIN_FREE_MARGIN_BYTES),
                "目标磁盘剩余空间不足（需要至少 {} MiB，当前可用 {} MiB）",
                primary_needed
                    .saturating_add(MIN_FREE_MARGIN_BYTES)
                    .div_ceil(1024 * 1024),
                free / (1024 * 1024)
            );
            if migrate_state && !paths_equal(&new_root, &target_state_dir) {
                let state_free = available_bytes(&target_state_dir)?;
                ensure!(
                    state_free >= state_bytes.saturating_add(MIN_FREE_MARGIN_BYTES),
                    "状态目录所在磁盘剩余空间不足（需要至少 {} MiB，当前可用 {} MiB）",
                    state_bytes
                        .saturating_add(MIN_FREE_MARGIN_BYTES)
                        .div_ceil(1024 * 1024),
                    state_free / (1024 * 1024)
                );
            }

            if abs_current_config.try_exists()? {
                backup::snapshot(&abs_current_config).context("迁移前备份原配置失败")?;
                backup_created = true;
            }
            if new_config_path.try_exists()? {
                // 目标已有旧配置时先做一份快照备份，防止误覆写导致无法找回。
                backup::snapshot(&new_config_path).context("迁移前备份目标目录中的原配置失败")?;
            }

            let copy_result = (|| -> Result<()> {
                if abs_current_config.try_exists()? {
                    copy_file_verified(&abs_current_config, &new_config_path, &mut transaction)?;
                    copied_files += 1;
                }
                copy_tree_verified(
                    &old_root.join(".backups"),
                    &new_root.join(".backups"),
                    &mut transaction,
                    &mut copied_files,
                )?;
                if migrate_state {
                    copy_tree_verified(
                        &current_state_dir.join("resources"),
                        &target_state_dir.join("resources"),
                        &mut transaction,
                        &mut copied_files,
                    )?;
                    for name in STATE_FILES {
                        let src = current_state_dir.join(name);
                        if src.is_file() {
                            copy_file_verified(
                                &src,
                                &target_state_dir.join(name),
                                &mut transaction,
                            )?;
                            copied_files += 1;
                        }
                    }
                }
                if new_config_path.try_exists()? {
                    read_validated(&new_config_path).context("迁移后配置完整性校验失败")?;
                }
                Ok(())
            })();

            if let Err(err) = copy_result {
                return Err(with_rollback_error(err, transaction.rollback()));
            }
        }
    }

    let locator_file = locator_path_in(locator_root);
    let next_locator = StorageLocator {
        custom_root: store_custom_locator.then(|| new_root.clone()),
    };

    // The destination is locked for this validation and the locator commit below.
    let validation: Result<()> = match new_config_path.try_exists() {
        Ok(true) => read_validated(&new_config_path).map(|_| ()),
        Ok(false) => Ok(()),
        Err(err) => Err(err.into()),
    };
    if let Err(err) = validation {
        return Err(with_rollback_error(
            err.context("切换存储目录前加载校验失败"),
            transaction.rollback(),
        ));
    }
    if let Err(err) = apply_redirect_transition(
        &old_root,
        &new_config_path,
        &locator_file,
        &next_locator,
        || {
            write_locator_at(&locator_file, &next_locator)
                .context("写入存储位置定位文件失败，已保留原目录")
        },
    ) {
        return Err(with_rollback_error(err, transaction.rollback()));
    }
    #[cfg(test)]
    if tests::PANIC_AFTER_LOCATOR_WRITE.with(|panic| panic.replace(false)) {
        panic!("injected crash after storage locator write");
    }
    transaction.commit();

    if update_active {
        if store_custom_locator {
            set_active_storage(new_root.clone(), true);
        } else {
            set_active_storage(locator_root.to_path_buf(), false);
        }
    }

    Ok(MigrationReport {
        old_root,
        new_root,
        new_config_path,
        copied_files,
        backup_created,
    })
}

#[cfg(feature = "settings-ui")]
pub fn migrate_storage(
    current_config: &Path,
    target_dir: &Path,
    mode: StorageSwitchMode,
) -> Result<MigrationReport> {
    let info = inspect_storage(current_config)?;
    let state_dir = if info.mode == StorageMode::Custom {
        info.current_root.clone()
    } else {
        info.default_root.clone()
    };
    switch_storage_in(
        current_config,
        &state_dir,
        target_dir,
        &info.default_root,
        true,
        mode,
        true,
    )
}

#[cfg(feature = "settings-ui")]
pub fn reset_storage_to_default(
    current_config: &Path,
    mode: StorageSwitchMode,
) -> Result<MigrationReport> {
    let info = inspect_storage(current_config)?;
    let portable_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let (default_config, _) = resolve_default_config(portable_dir.as_deref(), &info.default_root)?;
    let target_dir = default_config
        .parent()
        .context("默认配置目录无效")?
        .to_path_buf();
    let state_dir = if info.mode == StorageMode::Custom {
        info.current_root.clone()
    } else {
        info.default_root.clone()
    };
    switch_storage_in(
        current_config,
        &state_dir,
        &target_dir,
        &info.default_root,
        false,
        mode,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, save};

    thread_local! {
        pub(super) static PANIC_AFTER_LOCATOR_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn pipe_default_path_keeps_an_unavailable_custom_target_without_creating_it() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let locator_root = directory.path().join("locator");
        let custom_root = directory.path().join("offline-drive").join("MouseInc-X");
        write_locator_at(
            &locator_path_in(&locator_root),
            &StorageLocator {
                custom_root: Some(custom_root.clone()),
            },
        )?;

        assert_eq!(
            pipe_default_config_path_in(&locator_root, || {
                bail!("离线自定义目录不应查询便携目录权限")
            })?,
            std::path::absolute(custom_root.clone())?.join(NAME)
        );
        assert!(!custom_root.exists());
        Ok(())
    }

    #[test]
    fn pipe_default_path_uses_default_root_without_creating_it() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let locator_root = directory.path().join("locator");
        assert_eq!(
            pipe_default_config_path_in(&locator_root, || Ok(None))?,
            locator_root.join(NAME)
        );
        assert!(!locator_root.exists());
        Ok(())
    }

    #[test]
    fn pipe_default_path_reports_invalid_locator_instead_of_changing_endpoints() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let locator = locator_path_in(directory.path());
        fs::write(&locator, b"invalid storage locator")?;
        let error = pipe_default_config_path_in(directory.path(), || Ok(None)).unwrap_err();
        assert!(format!("{error:#}").contains("存储定位文件格式无效"));
        assert_eq!(fs::read(&locator)?, b"invalid storage locator");
        Ok(())
    }

    #[test]
    fn pipe_default_path_does_not_wait_for_or_change_active_storage() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let locator_root = directory.path().join("locator");
        let portable_path = directory.path().join("portable").join(NAME);
        let expected = portable_path.clone();
        let active = ACTIVE.read().unwrap();
        let before = active
            .as_ref()
            .map(|storage| (storage.data_root.clone(), storage.isolated));
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = pipe_default_config_path_in(&locator_root, || Ok(Some(portable_path)));
            sender.send(result).unwrap();
        });
        let result = receiver.recv_timeout(std::time::Duration::from_secs(2));
        let after = active
            .as_ref()
            .map(|storage| (storage.data_root.clone(), storage.isolated));
        drop(active);
        worker.join().unwrap();
        assert_eq!(before, after);
        assert_eq!(result.context("IPC 命名被活动存储写锁阻塞")??, expected);
        assert!(fs::read_dir(directory.path())?.next().is_none());
        Ok(())
    }

    #[test]
    fn portable_pipe_path_matches_writable_portable_without_probe_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        assert_eq!(
            portable_pipe_config_path_in(directory.path())?,
            Some(directory.path().join(NAME))
        );
        assert!(fs::read_dir(directory.path())?.next().is_none());
        Ok(())
    }

    #[test]
    fn portable_pipe_path_uses_fallback_for_readonly_config() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(NAME);
        fs::write(&path, b"readonly configuration")?;
        let permissions = fs::metadata(&path)?.permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly)?;
        let result = portable_pipe_config_path_in(directory.path());
        fs::set_permissions(&path, permissions)?;
        assert_eq!(result?, None);
        assert_eq!(fs::read(&path)?, b"readonly configuration");
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn migration_rejects_stale_source_writes_and_allows_returning_to_the_source() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source_root = directory.path().join("source");
        let target_root = directory.path().join("target");
        let locator_root = directory.path().join("locator");
        let source_path = source_root.join(NAME);
        let saved = Config::default();
        save(&source_path, &saved)?;
        let report = switch_storage_in(
            &source_path,
            &source_root,
            &target_root,
            &locator_root,
            true,
            StorageSwitchMode::MigrateExisting,
            false,
        )?;
        let source_bytes = fs::read(&source_path)?;
        let target_bytes = fs::read(&report.new_config_path)?;
        let mut edited = saved.clone();
        edited.pointer.max_scale = 3.8;
        for result in [
            crate::config::save_changes(&source_path, &saved, &edited).map(|_| ()),
            crate::config::save_checked(&source_path, &saved, &edited),
        ] {
            let error = result.expect_err("a migrated source must not accept stale writes");
            assert!(format!("{error:#}").contains(&report.new_config_path.display().to_string()));
        }
        assert_eq!(fs::read(&source_path)?, source_bytes);
        assert_eq!(fs::read(&report.new_config_path)?, target_bytes);

        switch_storage_in(
            &report.new_config_path,
            &target_root,
            &source_root,
            &locator_root,
            true,
            StorageSwitchMode::MigrateExisting,
            false,
        )?;
        crate::config::save_checked(&source_path, &saved, &edited)?;
        assert_eq!(read_validated(&source_path)?.pointer.max_scale, 3.8);
        assert!(crate::config::save_checked(&report.new_config_path, &saved, &edited).is_err());
        Ok(())
    }

    #[test]
    fn migration_serializes_with_a_target_writer_before_reading_existing_config() -> Result<()> {
        use std::{sync::mpsc, thread, time::Duration};

        let directory = tempfile::tempdir()?;
        let source_root = directory.path().join("source");
        let target_root = directory.path().join("target");
        let locator_root = directory.path().join("locator");
        let source_path = source_root.join(NAME);
        let target_path = target_root.join(NAME);
        save(&source_path, &Config::default())?;
        save(&target_path, &Config::default())?;
        let (ready_sender, ready_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        let (writer_done_sender, writer_done_receiver) = mpsc::channel();
        let writer_path = target_path.clone();
        let writer = thread::spawn(move || {
            let lock = crate::config::write_lock(&writer_path).unwrap();
            ready_sender.send(()).unwrap();
            release_receiver.recv().unwrap();
            let mut committed = Config::default();
            committed.pointer.max_scale = 3.7;
            crate::config::write_config(&writer_path, &committed).unwrap();
            drop(lock);
            writer_done_sender.send(committed).unwrap();
        });
        ready_receiver.recv_timeout(Duration::from_secs(5))?;
        let (done_sender, done_receiver) = mpsc::channel();
        let worker_target = target_root.clone();
        let worker = thread::spawn(move || {
            let result = switch_storage_in(
                &source_path,
                &source_root,
                &worker_target,
                &locator_root,
                true,
                StorageSwitchMode::UseExisting,
                false,
            );
            done_sender.send(result).unwrap();
        });
        let premature = done_receiver.recv_timeout(Duration::from_millis(200));
        release_sender.send(())?;
        let committed = writer_done_receiver.recv_timeout(Duration::from_secs(5))?;
        writer.join().unwrap();
        worker.join().unwrap();
        assert!(
            matches!(premature, Err(mpsc::RecvTimeoutError::Timeout)),
            "migration must not inspect or overwrite a target while its writer owns the lock"
        );
        let report = done_receiver.recv_timeout(Duration::from_secs(5))??;
        assert_eq!(
            read_validated(&report.new_config_path)?.pointer.max_scale,
            committed.pointer.max_scale
        );
        Ok(())
    }

    #[test]
    fn failed_locator_commit_keeps_the_source_writable_and_target_unchanged() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source_root = directory.path().join("source");
        let target_root = directory.path().join("target");
        let locator_root = directory.path().join("locator");
        fs::create_dir_all(locator_path_in(&locator_root))?;
        let source_path = source_root.join(NAME);
        let target_path = target_root.join(NAME);
        let saved = Config::default();
        let mut existing = saved.clone();
        existing.pointer.max_scale = 3.2;
        save(&source_path, &saved)?;
        save(&target_path, &existing)?;
        let target_bytes = fs::read(&target_path)?;
        assert!(
            switch_storage_in(
                &source_path,
                &source_root,
                &target_root,
                &locator_root,
                true,
                StorageSwitchMode::MigrateExisting,
                false,
            )
            .is_err()
        );
        let mut edited = saved.clone();
        edited.pointer.max_scale = 3.9;
        crate::config::save_checked(&source_path, &saved, &edited)?;
        assert_eq!(
            read_validated(&source_path)?.pointer.max_scale,
            edited.pointer.max_scale
        );
        assert_eq!(fs::read(&target_path)?, target_bytes);
        Ok(())
    }

    #[test]
    fn crash_after_locator_switch_keeps_old_path_writes_blocked() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source_root = directory.path().join("source");
        let target_root = directory.path().join("target");
        let locator_root = directory.path().join("locator");
        let source_path = source_root.join(NAME);
        let saved = Config::default();
        save(&source_path, &saved)?;
        PANIC_AFTER_LOCATOR_WRITE.with(|panic| panic.set(true));
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            switch_storage_in(
                &source_path,
                &source_root,
                &target_root,
                &locator_root,
                true,
                StorageSwitchMode::MigrateExisting,
                false,
            )
        }));
        assert!(
            interrupted.is_err(),
            "test must simulate an abrupt process interruption"
        );
        let locator = read_locator_at(&locator_path_in(&locator_root))?;
        assert!(
            locator
                .custom_root
                .is_some_and(|root| paths_equal(&root, &target_root))
        );
        let mut edited = saved.clone();
        edited.pointer.max_scale = 3.6;
        let error = crate::config::save_checked(&source_path, &saved, &edited)
            .expect_err("the old config path must not accept writes after locator switch");
        assert!(format!("{error:#}").contains(&target_root.join(NAME).display().to_string()));
        assert_eq!(
            read_validated(&target_root.join(NAME))?.pointer.max_scale,
            saved.pointer.max_scale
        );
        Ok(())
    }

    #[test]
    fn stale_writer_rechecks_redirect_after_waiting_for_migration_lock() -> Result<()> {
        use std::{sync::mpsc, thread, time::Duration};

        let directory = tempfile::tempdir()?;
        let source_root = directory.path().join("source");
        let target_root = directory.path().join("target");
        let locator_root = directory.path().join("locator");
        let source_path = source_root.join(NAME);
        let saved = Config::default();
        save(&source_path, &saved)?;
        fs::create_dir_all(source_root.join(".backups"))?;
        let source_lock = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(source_root.join(".backups/.settings.lock"))?;
        source_lock.lock()?;
        let (checked_sender, checked_receiver) = mpsc::channel();
        let (resume_sender, resume_receiver) = mpsc::channel();
        let worker_path = source_path.clone();
        let worker_saved = saved.clone();
        let writer = thread::spawn(move || {
            crate::config::set_write_lock_precheck_hook(move || {
                checked_sender.send(()).unwrap();
                resume_receiver.recv().unwrap();
            });
            let mut edited = worker_saved.clone();
            edited.pointer.max_scale = 3.5;
            crate::config::save_checked(&worker_path, &worker_saved, &edited)
        });
        checked_receiver.recv_timeout(Duration::from_secs(5))?;
        drop(source_lock);
        let report = switch_storage_in(
            &source_path,
            &source_root,
            &target_root,
            &locator_root,
            true,
            StorageSwitchMode::MigrateExisting,
            false,
        )?;
        resume_sender.send(())?;
        let writer_result = writer.join().unwrap();
        let error = writer_result.expect_err(
            "a writer that passed the pre-lock check must recheck after acquiring the migration lock",
        );
        assert!(format!("{error:#}").contains(&report.new_config_path.display().to_string()));
        assert_eq!(
            read_validated(&report.new_config_path)?.pointer.max_scale,
            saved.pointer.max_scale
        );
        Ok(())
    }

    #[test]
    fn migrates_unicode_and_spaced_paths_and_restores_default() -> Result<()> {
        let root = tempfile::tempdir()?;
        let locator_root = root.path().join("locator");
        let old_dir = root.path().join("old data");
        let new_dir = root.path().join("中文 目录 空间").join("MouseInc Data");
        fs::create_dir_all(&old_dir)?;

        let old_cfg_path = old_dir.join(NAME);
        let mut cfg = Config::default();
        cfg.pointer.max_scale = 3.6;
        save(&old_cfg_path, &cfg)?;
        fs::write(old_dir.join("updates.json"), r#"{"hours":24}"#)?;
        fs::create_dir_all(old_dir.join("resources"))?;
        fs::write(old_dir.join("resources").join("ping.wav"), b"RIFF0000WAVE")?;

        let report = switch_storage_in(
            &old_cfg_path,
            &old_dir,
            &new_dir,
            &locator_root,
            true,
            StorageSwitchMode::MigrateExisting,
            false,
        )?;
        assert_eq!(report.new_config_path, new_dir.join(NAME));
        assert!(report.backup_created);
        assert!(report.copied_files >= 3);
        assert!(new_dir.join("resources").join("ping.wav").is_file());
        assert!(new_dir.join("updates.json").is_file());

        let (resolved, mode) = resolve_with(None, &locator_root, None, &locator_root, false)?;
        assert_eq!(mode, StorageMode::Custom);
        assert_eq!(resolved, new_dir.join(NAME));
        assert_eq!(read_validated(&resolved)?.pointer.max_scale, 3.6);

        // 恢复默认目录时应清除 custom_root 并迁移配置。
        let restored = switch_storage_in(
            &resolved,
            &new_dir,
            &locator_root,
            &locator_root,
            false,
            StorageSwitchMode::MigrateExisting,
            false,
        )?;
        assert_eq!(restored.new_config_path, locator_root.join(NAME));
        assert!(
            read_locator_at(&locator_path_in(&locator_root))?
                .custom_root
                .is_none()
        );
        let (after_reset, after_mode) =
            resolve_with(None, &locator_root, None, &locator_root, false)?;
        assert_eq!(after_mode, StorageMode::Default);
        assert_eq!(after_reset, locator_root.join(NAME));
        assert_eq!(read_validated(&after_reset)?.pointer.max_scale, 3.6);
        Ok(())
    }

    #[test]
    fn use_existing_validates_target_and_rejects_corrupt_or_missing() -> Result<()> {
        let root = tempfile::tempdir()?;
        let locator_root = root.path().join("locator");
        let old_dir = root.path().join("old");
        let empty_dir = root.path().join("empty");
        let bad_dir = root.path().join("bad");
        let good_dir = root.path().join("good");
        for d in [&old_dir, &empty_dir, &bad_dir, &good_dir] {
            fs::create_dir_all(d)?;
        }
        save(&old_dir.join(NAME), &Config::default())?;
        fs::write(bad_dir.join(NAME), b"{not-valid-json")?;
        let mut existing = Config::default();
        existing.radial.hotkey = "Ctrl+Alt+Space".into();
        save(&good_dir.join(NAME), &existing)?;

        assert!(
            switch_storage_in(
                &old_dir.join(NAME),
                &old_dir,
                &empty_dir,
                &locator_root,
                true,
                StorageSwitchMode::UseExisting,
                false,
            )
            .is_err()
        );
        assert!(
            switch_storage_in(
                &old_dir.join(NAME),
                &old_dir,
                &bad_dir,
                &locator_root,
                true,
                StorageSwitchMode::UseExisting,
                false,
            )
            .is_err()
        );
        assert!(
            read_locator_at(&locator_path_in(&locator_root))?
                .custom_root
                .is_none()
        );

        let report = switch_storage_in(
            &old_dir.join(NAME),
            &old_dir,
            &good_dir,
            &locator_root,
            true,
            StorageSwitchMode::UseExisting,
            false,
        )?;
        assert_eq!(report.copied_files, 0);
        assert_eq!(
            read_validated(&report.new_config_path)?.radial.hotkey,
            "Ctrl+Alt+Space"
        );
        Ok(())
    }

    #[test]
    fn unavailable_custom_root_fails_closed_without_blank_fallback() -> Result<()> {
        let root = tempfile::tempdir()?;
        let locator_root = root.path().join("locator");
        let missing = root.path().join("unplugged-drive-folder");
        write_locator_at(
            &locator_path_in(&locator_root),
            &StorageLocator {
                custom_root: Some(missing.clone()),
            },
        )?;
        let err = resolve_with(None, &locator_root, None, &locator_root, false).unwrap_err();
        assert!(err.to_string().contains("不可用") || err.to_string().contains("不存在"));
        assert!(!missing.exists());
        assert!(!locator_root.join(NAME).exists());
        Ok(())
    }

    #[test]
    fn rejects_nested_same_or_relative_targets_and_clears_cache() -> Result<()> {
        let root = tempfile::tempdir()?;
        let locator_root = root.path().join("locator");
        let old_dir = root.path().join("data");
        fs::create_dir_all(old_dir.join("updates"))?;
        fs::create_dir_all(old_dir.join("resources"))?;
        fs::create_dir_all(old_dir.join(".backups"))?;
        save(&old_dir.join(NAME), &Config::default())?;
        fs::write(old_dir.join("updates").join("abc.part"), vec![1u8; 2048])?;
        fs::write(old_dir.join("stale.tmp"), vec![2u8; 512])?;
        fs::write(old_dir.join("updates").join("keep.zip"), b"update")?;
        fs::write(old_dir.join("resources").join("tone.wav"), b"resource")?;
        fs::write(old_dir.join(".backups").join("snapshot.json"), b"backup")?;

        assert!(
            switch_storage_in(
                &old_dir.join(NAME),
                &old_dir,
                &old_dir,
                &locator_root,
                true,
                StorageSwitchMode::MigrateExisting,
                false,
            )
            .is_err()
        );
        assert!(
            switch_storage_in(
                &old_dir.join(NAME),
                &old_dir,
                &old_dir.join("child"),
                &locator_root,
                true,
                StorageSwitchMode::MigrateExisting,
                false,
            )
            .is_err()
        );
        assert!(
            switch_storage_in(
                &old_dir.join(NAME),
                &old_dir,
                Path::new("relative/dir"),
                &locator_root,
                true,
                StorageSwitchMode::MigrateExisting,
                false,
            )
            .is_err()
        );

        assert_eq!(cache_size_in(&old_dir), 2560);
        assert_eq!(
            clear_cache_in(&old_dir, |path| fs::remove_file(path))?,
            2560
        );
        assert_eq!(cache_size_in(&old_dir), 0);
        assert!(old_dir.join(NAME).is_file());
        assert_eq!(
            fs::read(old_dir.join("updates").join("keep.zip"))?,
            b"update"
        );
        assert_eq!(
            fs::read(old_dir.join("resources").join("tone.wav"))?,
            b"resource"
        );
        assert_eq!(
            fs::read(old_dir.join(".backups").join("snapshot.json"))?,
            b"backup"
        );
        Ok(())
    }

    #[test]
    fn clear_cache_reports_delete_errors_without_counting_bytes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let cache = root.path().join("blocked.tmp");
        let content = b"cache data";
        fs::write(&cache, content)?;
        let error = clear_cache_in(root.path(), |path| {
            if path == cache {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "injected cache deletion failure",
                ))
            } else {
                fs::remove_file(path)
            }
        })
        .expect_err("cache deletion failure must be returned");
        assert!(error.to_string().contains(&cache.display().to_string()));
        assert_eq!(fs::read(&cache)?, content);
        Ok(())
    }

    #[test]
    fn clear_cache_ignores_files_removed_during_cleanup() -> Result<()> {
        let root = tempfile::tempdir()?;
        let cache = root.path().join("raced.tmp");
        fs::write(&cache, b"cache data")?;
        let freed = clear_cache_in(root.path(), |_path| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "injected concurrent removal",
            ))
        })?;
        assert_eq!(freed, 0);
        assert!(cache.is_file());
        Ok(())
    }

    fn rollback_leftovers(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let Ok(entries) = fs::read_dir(dir) else {
            return found;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                found.extend(rollback_leftovers(&path));
            } else if path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().contains(".mouseinc-rollback-"))
            {
                found.push(path);
            }
        }
        found
    }

    #[test]
    fn failed_migration_restores_overwritten_target_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let locator_root = root.path().join("locator");
        let old_dir = root.path().join("old");
        let new_dir = root.path().join("new");
        fs::create_dir_all(old_dir.join("resources"))?;
        fs::create_dir_all(new_dir.join("resources"))?;

        let old_config = old_dir.join(NAME);
        let mut old_cfg = Config::default();
        old_cfg.pointer.max_scale = 3.6;
        save(&old_config, &old_cfg)?;
        fs::write(old_dir.join("updates.json"), r#"{"hours":24}"#)?;
        fs::write(old_dir.join("resources").join("ping.wav"), b"NEW")?;
        fs::write(old_dir.join("resources").join("extra.wav"), b"EXTRA")?;

        let new_config = new_dir.join(NAME);
        let mut new_cfg = Config::default();
        new_cfg.pointer.max_scale = 1.7;
        save(&new_config, &new_cfg)?;
        let original_config_bytes = fs::read(&new_config)?;
        fs::write(new_dir.join("resources").join("ping.wav"), b"OLD")?;
        // 目标状态文件是目录，触发 STATE_FILES 阶段失败，验证已覆盖文件全部还原。
        fs::create_dir_all(new_dir.join("updates.json"))?;

        let err = switch_storage_in(
            &old_config,
            &old_dir,
            &new_dir,
            &locator_root,
            true,
            StorageSwitchMode::MigrateExisting,
            false,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("不是普通文件"));
        assert_eq!(fs::read(&new_config)?, original_config_bytes);
        assert_eq!(read_validated(&new_config)?.pointer.max_scale, 1.7);
        assert_eq!(
            fs::read(new_dir.join("resources").join("ping.wav"))?,
            b"OLD"
        );
        assert!(!new_dir.join("resources").join("extra.wav").exists());
        assert!(new_dir.join("updates.json").is_dir());
        assert!(
            read_locator_at(&locator_path_in(&locator_root))?
                .custom_root
                .is_none()
        );
        assert!(rollback_leftovers(&new_dir).is_empty());
        Ok(())
    }

    #[test]
    fn migration_overwrites_target_files_and_cleans_staging_backups() -> Result<()> {
        let root = tempfile::tempdir()?;
        let locator_root = root.path().join("locator");
        let old_dir = root.path().join("old");
        let new_dir = root.path().join("new");
        fs::create_dir_all(old_dir.join("resources"))?;
        fs::create_dir_all(new_dir.join("resources"))?;

        let old_config = old_dir.join(NAME);
        let mut old_cfg = Config::default();
        old_cfg.pointer.max_scale = 3.6;
        save(&old_config, &old_cfg)?;
        fs::write(old_dir.join("resources").join("ping.wav"), b"NEW")?;

        let new_config = new_dir.join(NAME);
        let mut new_cfg = Config::default();
        new_cfg.pointer.max_scale = 1.7;
        save(&new_config, &new_cfg)?;
        fs::write(new_dir.join("resources").join("ping.wav"), b"OLD")?;

        let report = switch_storage_in(
            &old_config,
            &old_dir,
            &new_dir,
            &locator_root,
            true,
            StorageSwitchMode::MigrateExisting,
            false,
        )?;
        assert_eq!(
            read_validated(&report.new_config_path)?.pointer.max_scale,
            3.6
        );
        assert_eq!(
            fs::read(new_dir.join("resources").join("ping.wav"))?,
            b"NEW"
        );
        assert!(rollback_leftovers(&new_dir).is_empty());
        Ok(())
    }

    #[test]
    fn migration_stops_before_overwriting_when_target_backup_fails() -> Result<()> {
        let root = tempfile::tempdir()?;
        let locator_root = root.path().join("locator");
        let old_dir = root.path().join("old");
        let new_dir = root.path().join("new");
        fs::create_dir_all(&old_dir)?;
        fs::create_dir_all(&new_dir)?;

        let old_config = old_dir.join(NAME);
        let mut old_cfg = Config::default();
        old_cfg.pointer.max_scale = 3.6;
        save(&old_config, &old_cfg)?;

        let new_config = new_dir.join(NAME);
        fs::create_dir(&new_config)?;

        let error = switch_storage_in(
            &old_config,
            &old_dir,
            &new_dir,
            &locator_root,
            true,
            StorageSwitchMode::MigrateExisting,
            false,
        )
        .expect_err("target backup failure must abort migration");
        assert!(
            format!("{error:#}").contains("迁移前备份目标目录中的原配置失败"),
            "{error:#}"
        );
        assert!(new_config.is_dir());
        assert!(!locator_root.join(LOCATOR_FILE).exists());
        Ok(())
    }

    #[test]
    fn reset_to_portable_places_config_in_portable_and_state_in_locator_root() -> Result<()> {
        let root = tempfile::tempdir()?;
        let locator_root = root.path().join("localappdata");
        let portable_dir = root.path().join("portable");
        let custom_dir = root.path().join("custom");
        fs::create_dir_all(&locator_root)?;
        fs::create_dir_all(&portable_dir)?;
        fs::create_dir_all(custom_dir.join("resources"))?;

        let custom_config = custom_dir.join(NAME);
        let mut cfg = Config::default();
        cfg.pointer.max_scale = 3.4;
        save(&custom_config, &cfg)?;
        fs::write(custom_dir.join("updates.json"), r#"{"hours":12}"#)?;
        fs::write(custom_dir.join("resources").join("tone.wav"), b"WAVE")?;

        // 从自定义目录恢复到便携目录时：配置与备份写回便携目录，状态与资源写回默认状态根目录。
        let report = switch_storage_in(
            &custom_config,
            &custom_dir,
            &portable_dir,
            &locator_root,
            false,
            StorageSwitchMode::MigrateExisting,
            false,
        )?;
        assert_eq!(report.new_config_path, portable_dir.join(NAME));
        assert_eq!(
            read_validated(&portable_dir.join(NAME))?.pointer.max_scale,
            3.4
        );
        assert!(locator_root.join("updates.json").is_file());
        assert_eq!(
            fs::read(locator_root.join("resources").join("tone.wav"))?,
            b"WAVE"
        );
        assert!(!portable_dir.join("updates.json").exists());
        assert!(!portable_dir.join("resources").exists());
        Ok(())
    }

    #[test]
    fn reset_from_custom_at_locator_root_to_portable_avoids_self_overwrite() -> Result<()> {
        let root = tempfile::tempdir()?;
        let locator_root = root.path().join("localappdata");
        let portable_dir = root.path().join("portable");
        fs::create_dir_all(locator_root.join("resources"))?;
        fs::create_dir_all(&portable_dir)?;

        let custom_config = locator_root.join(NAME);
        let mut cfg = Config::default();
        cfg.pointer.max_scale = 2.9;
        save(&custom_config, &cfg)?;
        fs::write(locator_root.join("updates.json"), r#"{"hours":6}"#)?;
        fs::write(locator_root.join("resources").join("keep.wav"), b"KEEP")?;

        let report = switch_storage_in(
            &custom_config,
            &locator_root,
            &portable_dir,
            &locator_root,
            false,
            StorageSwitchMode::MigrateExisting,
            false,
        )?;
        assert_eq!(report.new_config_path, portable_dir.join(NAME));
        assert_eq!(
            read_validated(&portable_dir.join(NAME))?.pointer.max_scale,
            2.9
        );
        assert_eq!(
            fs::read_to_string(locator_root.join("updates.json"))?,
            r#"{"hours":6}"#
        );
        assert_eq!(
            fs::read(locator_root.join("resources").join("keep.wav"))?,
            b"KEEP"
        );
        assert!(rollback_leftovers(&locator_root).is_empty());
        assert!(rollback_leftovers(&portable_dir).is_empty());
        Ok(())
    }
}
