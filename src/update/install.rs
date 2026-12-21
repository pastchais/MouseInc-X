use super::*;
use crate::ipc::{Reply, Request, client::Client};
use std::{env, os::windows::fs::OpenOptionsExt, thread, time::Duration};

const HELPER: &str = ".mx-helper.exe";

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub fn backup_available() -> bool {
    env::current_exe().is_ok_and(|path| {
        sibling(&path, ".previous").is_file() && sibling(&path, ".previous.sha256").is_file()
    })
}

fn cleanup_helper_at(exe: &Path) {
    if exe
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(HELPER))
    {
        return;
    }
    let helper = sibling(exe, HELPER);
    if helper.is_file() {
        let _ = fs::remove_file(helper);
    }
}

/// Removes a helper left behind when the previous update exited without cleanup.
pub fn cleanup_helper() {
    if let Ok(exe) = env::current_exe() {
        cleanup_helper_at(&exe);
    }
}

fn stage(source: &Path, destination: &Path) -> Result<TempPath> {
    let mut file = NamedTempFile::new_in(destination.parent().context("缺少程序目录")?)?;
    io::copy(&mut fs::File::open(source)?, file.as_file_mut())?;
    file.as_file().sync_all()?;
    Ok(file.into_temp_path())
}

pub fn prepare(config: &Path, online: bool, package: Option<&Package>) -> Result<()> {
    let exe = env::current_exe()?;
    let helper = sibling(&exe, HELPER);
    let previous = sibling(&exe, ".previous");
    let (source, size, hash) = match package {
        Some(p) => (p.path.to_path_buf(), p.size, p.hash.clone()),
        None => {
            let hash = fs::read_to_string(sibling(&exe, ".previous.sha256"))?;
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
        if fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(exe)
            .is_ok()
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    bail!("程序仍被占用或目录不可写。请关闭其他实例和 MCP 客户端再重试")
}

fn replace(exe: &Path, next: &Path, hash: &str, start: impl FnOnce() -> Result<()>) -> Result<()> {
    ensure!(digest(next)? == hash, "安装前复核 SHA-256 失败");
    let backup = sibling(exe, ".previous");
    let old = stage(exe, exe)?;
    let old_hash = digest(&old)?;
    old.persist(&backup)?;
    let mut sum = NamedTempFile::new_in(exe.parent().context("缺少程序目录")?)?;
    io::Write::write_all(&mut sum, old_hash.as_bytes())?;
    sum.persist(sibling(exe, ".previous.sha256"))?;
    fs::rename(next, exe).context("替换失败，原程序已保留")?;
    if let Err(err) = start() {
        wait_free(exe, 50)?;
        ensure!(
            digest(&backup)? == old_hash,
            "备份校验失败，请检查 .previous 文件"
        );
        stage(&backup, exe)?
            .persist(exe)
            .context("恢复失败，旧程序保留在 .previous")?;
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
        assert_eq!(fs::read(sibling(&exe, ".previous"))?, b"old");
        Ok(())
    }

    #[test]
    fn cleanup_helper_removes_only_the_sibling_of_a_regular_executable() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("MouseInc-X.exe");
        let helper = sibling(&exe, HELPER);
        fs::write(&exe, b"core")?;
        fs::write(&helper, b"helper")?;
        cleanup_helper_at(&helper);
        assert!(helper.is_file(), "助手不得删除自身");
        cleanup_helper_at(&exe);
        assert!(!helper.exists());
        assert_eq!(fs::read(&exe)?, b"core");
        cleanup_helper_at(&exe);
        Ok(())
    }
}
