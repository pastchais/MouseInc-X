use super::*;
use crate::ipc::{Reply, Request, client::Client};
use std::{
    env,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    thread,
    time::{Duration, SystemTime},
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

const HELPER: &str = ".mx-helper.exe";
const BACKUPS: &str = "MouseInc-X.backups";

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn backup_path(exe: &Path) -> PathBuf {
    let dir = exe.with_file_name(BACKUPS);
    sibling(&dir.join(exe.file_name().expect("程序文件名")), ".previous")
}

fn plain_directory(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| {
        meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
    })
}

fn backup_date(path: &Path) -> Option<SystemTime> {
    let program = path.symlink_metadata().ok()?;
    let sum = sibling(path, ".sha256").symlink_metadata().ok()?;
    if !program.is_file() || !sum.is_file() || sum.len() != 64 {
        return None;
    }
    program.modified().ok()
}

fn find_backup(exe: &Path) -> Option<PathBuf> {
    let current = backup_path(exe);
    let legacy = sibling(exe, ".previous");
    let current_date = current
        .parent()
        .filter(|dir| plain_directory(dir))
        .and_then(|_| backup_date(&current));
    let legacy_date = backup_date(&legacy);
    if legacy_date.is_some() && legacy_date >= current_date {
        Some(legacy)
    } else {
        current_date.map(|_| current)
    }
}

pub fn backup_available() -> bool {
    env::current_exe().is_ok_and(|path| find_backup(&path).is_some())
}

fn cleanup_helper_at(exe: &Path, attempts: usize) -> Result<()> {
    if exe
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(HELPER))
    {
        return Ok(());
    }
    let helper = sibling(exe, HELPER);
    if helper.try_exists()? {
        if let Err(error) = wait_free(&helper, attempts) {
            if helper.try_exists()? {
                return Err(error).context("更新助手尚未退出，暂不迁移备份");
            }
        } else if let Err(error) = fs::remove_file(&helper)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error).context("无法清理更新助手");
        }
    }
    migrate_backup(exe)
}

pub fn cleanup_helper() {
    let Ok(exe) = env::current_exe() else { return };
    if !sibling(&exe, HELPER).is_file() && !sibling(&exe, ".previous").is_file() {
        return;
    }
    thread::spawn(move || {
        if let Err(error) = cleanup_helper_at(&exe, 200) {
            record(Event::UpdateFailed);
            eprintln!("更新备份整理失败 · {error:#}");
        }
    });
}

fn stage(source: &Path, destination: &Path) -> Result<TempPath> {
    let mut file = NamedTempFile::new_in(destination.parent().context("缺少程序目录")?)?;
    io::copy(&mut fs::File::open(source)?, file.as_file_mut())?;
    file.as_file().sync_all()?;
    Ok(file.into_temp_path())
}

fn save_backup(exe: &Path, source: &Path, expected: Option<&str>) -> Result<(PathBuf, String)> {
    let backup = backup_path(exe);
    let dir = backup.parent().context("缺少备份目录")?;
    fs::create_dir_all(dir).context("无法创建更新备份目录")?;
    ensure!(plain_directory(dir), "更新备份目录必须是普通目录");
    let staged = stage(source, &backup)?;
    let hash = digest(&staged)?;
    if let Some(expected) = expected {
        ensure!(hash == expected, "旧版备份校验失败，保留原文件");
    }
    let mut sum = NamedTempFile::new_in(dir)?;
    io::Write::write_all(&mut sum, hash.as_bytes())?;
    sum.as_file().sync_all()?;
    staged.persist(&backup)?;
    sum.persist(sibling(&backup, ".sha256"))?;
    Ok((backup, hash))
}

fn migrate_backup(exe: &Path) -> Result<()> {
    let legacy = sibling(exe, ".previous");
    if backup_date(&legacy).is_none() {
        return Ok(());
    }
    let sum = sibling(&legacy, ".sha256");
    let mut file = match fs::File::open(&sum) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    file.lock()?;
    if !legacy.try_exists()? {
        return Ok(());
    }
    let mut hash = String::new();
    file.read_to_string(&mut hash)?;
    let newest = find_backup(exe).context("未找到完整的更新备份")?;
    if newest == legacy {
        save_backup(exe, &legacy, Some(&hash))?;
    } else {
        verify(&legacy, legacy.metadata()?.len(), &hash)?;
        let current_hash = fs::read_to_string(sibling(&newest, ".sha256"))?;
        verify(&newest, newest.metadata()?.len(), &current_hash)?;
    }
    fs::remove_file(&legacy)?;
    fs::remove_file(&sum)?;
    Ok(())
}

pub fn prepare(config: &Path, online: bool, package: Option<&Package>) -> Result<()> {
    let exe = env::current_exe()?;
    let helper = sibling(&exe, HELPER);
    let (source, size, hash) = match package {
        Some(p) => (p.path.to_path_buf(), p.size, p.hash.clone()),
        None => {
            let previous = find_backup(&exe).context("未找到完整的上一版本备份")?;
            let hash = fs::read_to_string(sibling(&previous, ".sha256"))?;
            let size = previous.metadata()?.len();
            (previous, size, hash)
        }
    };
    let staged = stage(&source, &exe).context("无法写入程序目录，请检查权限和剩余空间")?;
    verify(&staged, size, &hash)?;
    stage(&exe, &exe)?.persist(&helper)?;
    let next = sibling(&exe, ".next");
    staged.persist(&next)?;
    let mut child = Command::new(&helper)
        .arg("--apply-update")
        .arg(config)
        .arg(hash)
        .arg(if online { "daemon" } else { "settings" })
        .stdin(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .context("无法启动更新助手")?;
    // Only release the helper after the core has agreed to shut down.
    if online {
        match Client::connect(config)?.request(Request::ExitForUpdate(exe.clone()))? {
            Reply::Ok => (),
            Reply::Error(e) => bail!("{e}"),
            _ => bail!("常驻核心拒绝退出"),
        }
    }
    use io::Write;
    child
        .stdin
        .take()
        .context("更新助手通信失败")?
        .write_all(b"1")?;
    Ok(())
}

fn wait_free(exe: &Path, attempts: usize) -> Result<()> {
    for _ in 0..attempts {
        match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(exe)
        {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(error.into()),
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
    bail!("程序仍被占用或目录不可写。请关闭其他实例和 MCP 客户端再重试")
}

fn replace(exe: &Path, next: &Path, hash: &str, start: impl FnOnce() -> Result<()>) -> Result<()> {
    ensure!(digest(next)? == hash, "安装前复核 SHA-256 失败");
    let (backup, old_hash) = save_backup(exe, exe, None)?;
    fs::rename(next, exe).context("替换失败，原程序已保留")?;
    if let Err(err) = start() {
        wait_free(exe, 50)?;
        ensure!(
            digest(&backup)? == old_hash,
            "备份校验失败，请检查 {}",
            backup.display()
        );
        stage(&backup, exe)?
            .persist(exe)
            .with_context(|| format!("恢复失败，旧程序保留在 {}", backup.display()))?;
        bail!("新版启动失败，已回滚。{err:#}");
    }
    Ok(())
}

fn launch(exe: &Path, config: &Path, daemon: bool) -> Result<()> {
    let mut command = Command::new(exe);
    if !daemon {
        command.arg("--settings");
    }
    let mut child = command
        .arg("--config")
        .arg(config)
        .env("MOUSEINC_UPDATE_PROBE", "1")
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()?;
    for _ in 0..150 {
        ensure!(child.try_wait()?.is_none(), "进程提前退出");
        let ready = if daemon {
            Client::connect(config).is_ok()
        } else {
            use windows::{
                Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId},
                core::w,
            };
            let mut pid = 0;
            if let Ok(hwnd) = unsafe { FindWindowW(None, w!("MouseInc-X 设置中心")) } {
                unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            }
            pid == child.id()
        };
        if ready {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    child.kill()?;
    child.wait()?;
    bail!("等待程序就绪超时")
}

pub fn helper() -> Result<()> {
    use io::Read;
    let mut signal = [0];
    if io::stdin().read_exact(&mut signal).is_err() || signal != *b"1" {
        return Ok(());
    }
    let helper = env::current_exe()?;
    let exe = PathBuf::from(
        helper
            .to_str()
            .and_then(|s| s.strip_suffix(HELPER))
            .context("更新助手名称错误")?,
    );
    ensure!(
        exe.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            && digest(&helper)? == digest(&exe)?,
        "当前程序已变更"
    );
    let mut args = env::args_os().skip(2);
    let config = crate::config::resolve(Some(PathBuf::from(args.next().context("缺少配置路径")?)))?;
    crate::config::storage::sync_active_for_config(&config);
    let hash = args.next().context("缺少校验值")?;
    let daemon = args.next().context("缺少启动模式")? == "daemon";
    let next = sibling(&exe, ".next");
    let result = wait_free(&exe, 150).and_then(|_| {
        replace(&exe, &next, &hash.to_string_lossy(), || {
            launch(&exe, &config, daemon)
        })
    });
    let message = match &result {
        Ok(()) => {
            record(Event::Updated);
            "程序替换完成".to_owned()
        }
        Err(e) => {
            record(Event::UpdateFailed);
            format!("更新失败 · {e:#}")
        }
    };
    let saved = diagnostics::store("install.json", &message);
    if result.is_err() && daemon {
        Command::new(&exe)
            .arg("--config")
            .arg(&config)
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()?;
    }
    if daemon || result.is_err() {
        Command::new(&exe)
            .arg("--settings")
            .arg("--config")
            .arg(config)
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()?;
    }
    saved
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn busy_tampered_failed_launch_and_recovery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("MouseInc-X.exe");
        let next = sibling(&exe, ".next");
        fs::write(&exe, b"old")?;
        fs::write(&next, b"new")?;
        let hash = digest(&next)?;
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&exe)?;
        assert!(wait_free(&exe, 1).is_err());
        drop(lock);
        assert!(replace(&exe, &next, "bad", || Ok(())).is_err());
        assert_eq!(fs::read(&exe)?, b"old");
        let lock = fs::OpenOptions::new().read(true).share_mode(1).open(&exe)?;
        assert!(replace(&exe, &next, &hash, || Ok(())).is_err());
        drop(lock);
        assert_eq!(fs::read(&exe)?, b"old");
        assert!(replace(&exe, &next, &hash, || bail!("启动失败")).is_err());
        assert_eq!(fs::read(&exe)?, b"old");
        fs::write(&next, b"new")?;
        replace(&exe, &next, &hash, || Ok(()))?;
        assert_eq!(fs::read(&exe)?, b"new");
        let backup = dir.path().join(BACKUPS).join("MouseInc-X.exe.previous");
        assert_eq!(find_backup(&exe).as_ref(), Some(&backup));
        assert_eq!(fs::read(&backup)?, b"old");
        fs::write(&next, b"latest")?;
        replace(&exe, &next, &digest(&next)?, || Ok(()))?;
        assert_eq!(fs::read(&exe)?, b"latest");
        assert_eq!(fs::read(&backup)?, b"new");
        assert_eq!(fs::read_to_string(sibling(&backup, ".sha256"))?, hash);
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        assert_eq!(fs::read_dir(dir.path().join(BACKUPS))?.count(), 2);
        stage(&backup, &next)?.persist(&next)?;
        replace(&exe, &next, &hash, || Ok(()))?;
        assert_eq!(fs::read(&exe)?, b"new");
        assert_eq!(fs::read(&backup)?, b"latest");
        Ok(())
    }

    fn legacy_pair(exe: &Path, bytes: &[u8]) -> Result<PathBuf> {
        let previous = sibling(exe, ".previous");
        fs::write(&previous, bytes)?;
        fs::write(sibling(&previous, ".sha256"), digest(&previous)?)?;
        Ok(previous)
    }

    #[test]
    fn upgrade_waits_for_legacy_helper_before_moving_backup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("鼠标工具 v0.2.1.exe");
        fs::write(&exe, b"current")?;
        let legacy = legacy_pair(&exe, b"previous")?;
        let helper = sibling(&exe, HELPER);
        fs::write(&helper, b"previous")?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&helper)?;
        assert!(cleanup_helper_at(&exe, 1).is_err());
        assert_eq!(find_backup(&exe).as_ref(), Some(&legacy));
        assert!(!backup_path(&exe).exists());
        drop(lock);
        cleanup_helper_at(&exe, 1)?;
        cleanup_helper_at(&exe, 1)?;
        assert!(!legacy.exists());
        assert!(!sibling(&legacy, ".sha256").exists());
        let backup = backup_path(&exe);
        assert_eq!(find_backup(&exe).as_ref(), Some(&backup));
        assert_eq!(fs::read(&backup)?, b"previous");
        assert_eq!(
            fs::read_to_string(sibling(&backup, ".sha256"))?,
            digest(&backup)?
        );
        assert_eq!(fs::read(&exe)?, b"current");
        Ok(())
    }

    #[test]
    fn invalid_or_blocked_migration_preserves_original_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("portable.exe");
        fs::write(&exe, b"original")?;
        let legacy = legacy_pair(&exe, b"previous")?;
        let sum = sibling(&legacy, ".sha256");
        fs::write(&sum, "0".repeat(64))?;
        assert!(migrate_backup(&exe).is_err());
        assert!(!backup_path(&exe).exists());
        assert_eq!(fs::read(&legacy)?, b"previous");
        fs::remove_file(&sum)?;
        assert!(find_backup(&exe).is_none());
        migrate_backup(&exe)?;
        assert!(legacy.exists());
        fs::write(&sum, digest(&legacy)?)?;
        let next = sibling(&exe, ".next");
        fs::write(&next, b"update")?;
        let blocked = dir.path().join(BACKUPS);
        fs::remove_dir(&blocked)?;
        fs::write(&blocked, b"unrelated")?;
        assert!(migrate_backup(&exe).is_err());
        assert!(replace(&exe, &next, &digest(&next)?, || Ok(())).is_err());
        assert_eq!(fs::read(&exe)?, b"original");
        assert_eq!(fs::read(&blocked)?, b"unrelated");
        assert_eq!(find_backup(&exe).as_ref(), Some(&legacy));
        Ok(())
    }

    #[test]
    fn migration_preserves_the_newest_pair_for_each_program() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let first = dir.path().join("first.exe");
        let second = dir.path().join("second.exe");
        let legacy = legacy_pair(&first, b"older")?;
        fs::OpenOptions::new()
            .write(true)
            .open(&legacy)?
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(100))?;
        fs::write(&first, b"newer")?;
        save_backup(&first, &first, None)?;
        legacy_pair(&second, b"other")?;
        migrate_backup(&first)?;
        migrate_backup(&second)?;
        assert!(!legacy.exists());
        assert_eq!(fs::read(backup_path(&first))?, b"newer");
        assert_eq!(fs::read(backup_path(&second))?, b"other");
        legacy_pair(&first, b"from another upgrade")?;
        migrate_backup(&first)?;
        assert_eq!(fs::read(backup_path(&first))?, b"from another upgrade");
        Ok(())
    }

    #[test]
    fn cleanup_helper_removes_only_the_sibling_of_a_regular_executable() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("MouseInc-X.exe");
        let helper = sibling(&exe, HELPER);
        fs::write(&exe, b"core")?;
        fs::write(&helper, b"helper")?;
        cleanup_helper_at(&helper, 1)?;
        assert!(helper.is_file(), "助手不得删除自身");
        cleanup_helper_at(&exe, 1)?;
        assert!(!helper.exists());
        assert_eq!(fs::read(&exe)?, b"core");
        cleanup_helper_at(&exe, 1)?;
        Ok(())
    }
}
