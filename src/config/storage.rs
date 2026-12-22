use super::{NAME, check_path};
#[cfg(any(feature = "settings-ui", test))]
use super::{backup, read_validated};
#[cfg(any(feature = "settings-ui", test))]
use anyhow::bail;
use anyhow::{Context, Result, ensure};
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

    fn rollback(&mut self) {
        for path in self.created.drain(..).rev() {
            let _ = fs::remove_file(path);
        }
        for (dst, backup) in self.replaced.drain(..).rev() {
            let _ = fs::rename(backup, dst);
        }
    }

    fn commit(&mut self) {
        self.created.clear();
        for (_, backup) in self.replaced.drain(..) {
            let _ = fs::remove_file(backup);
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
        if name.to_string_lossy().eq_ignore_ascii_case(".lock") {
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
fn clear_cache_in(state_root: &Path) -> Result<u64> {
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
                let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                if fs::remove_file(&path).is_ok() {
                    freed = freed.saturating_add(len);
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
    clear_cache_in(&state_root)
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
                let _ = backup::snapshot(&new_config_path);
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
                transaction.rollback();
                return Err(err);
            }
        }
    }

    let locator_file = locator_path_in(locator_root);
    let old_locator = read_locator_at(&locator_file).unwrap_or_default();
    let next_locator = StorageLocator {
        custom_root: store_custom_locator.then(|| new_root.clone()),
    };
    if let Err(err) = write_locator_at(&locator_file, &next_locator) {
        transaction.rollback();
        return Err(err).context("写入存储位置定位文件失败，已保留原目录");
    }

    // 切换后立即按新配置重新验证读取，异常时自动回滚定位文件。
    let validation: Result<()> = match new_config_path.try_exists() {
        Ok(true) => read_validated(&new_config_path).map(|_| ()),
        Ok(false) => Ok(()),
        Err(err) => Err(err.into()),
    };
    if let Err(err) = validation {
        let _ = write_locator_at(&locator_file, &old_locator);
        transaction.rollback();
        bail!("切换到新目录后加载校验失败，已恢复原目录：{err:#}");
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
        save(&old_dir.join(NAME), &Config::default())?;
        fs::write(old_dir.join("updates").join("abc.part"), vec![1u8; 2048])?;
        fs::write(old_dir.join("stale.tmp"), vec![2u8; 512])?;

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
        assert_eq!(clear_cache_in(&old_dir)?, 2560);
        assert_eq!(cache_size_in(&old_dir), 0);
        assert!(old_dir.join(NAME).is_file());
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
