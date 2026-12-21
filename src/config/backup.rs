use super::*;
use windows::Win32::System::SystemInformation::GetLocalTime;

#[cfg(test)]
#[test]
fn retains_ten_valid_snapshots_and_restores() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("mx-history-{}", std::process::id()));
    let path = dir.join(NAME);
    let mut cfg = load(&path)?;
    for i in 1..=13 {
        cfg.pointer.hold_ms = i;
        save(&path, &cfg)?;
    }
    let history = list(&path)?;
    assert_eq!(history.len(), 10);
    assert_eq!(history[0].size, fs::metadata(&history[0].path)?.len());
    assert_eq!(history[0].read()?.pointer.hold_ms, 12);
    save(&path, &history[9].read()?)?;
    assert_eq!(load(&path)?.pointer.hold_ms, 3);
    assert_eq!(list(&path)?[0].read()?.pointer.hold_ms, 13);
    fs::remove_dir_all(dir)?;
    Ok(())
}

pub struct Backup {
    path: PathBuf,
    pub stamp: String,
    #[cfg_attr(not(any(feature = "settings-ui", test)), allow(dead_code))]
    pub size: u64,
}
impl Backup {
    #[cfg_attr(not(any(feature = "settings-ui", test)), allow(dead_code))]
    pub fn read(&self) -> Result<Config> {
        read_validated(&self.path)
    }
}
fn directory(path: &Path) -> Result<PathBuf> {
    Ok(path.parent().context("无效配置目录")?.join(".backups"))
}
pub fn list(path: &Path) -> Result<Vec<Backup>> {
    let dir = directory(path)?;
    let mut entries = Vec::new();
    if !dir.try_exists()? {
        return Ok(entries);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(stamp) = name
            .to_str()
            .and_then(|n| n.strip_prefix("MouseInc-X-"))
            .and_then(|n| n.strip_suffix(".json"))
        else {
            continue;
        };
        if stamp.len() != 27
            || !stamp.bytes().all(|b| b.is_ascii_digit() || b == b'-')
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        entries.push(Backup {
            path: entry.path(),
            stamp: stamp.into(),
            size: entry.metadata()?.len(),
        });
    }
    entries.sort_by(|a, b| b.stamp.cmp(&a.stamp));
    Ok(entries)
}
pub(super) fn snapshot(path: &Path) -> Result<()> {
    let dir = directory(path)?;
    fs::create_dir_all(&dir)?;
    let t = unsafe { GetLocalTime() };
    let stamp = format!(
        "{:04}-{:02}-{:02}-{:02}-{:02}-{:02}-{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    );
    for seq in 0..1000 {
        let target = dir.join(format!("MouseInc-X-{stamp}-{seq:03}.json"));
        let mut out = match fs::File::create_new(&target) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        let result = fs::File::open(path)
            .and_then(|mut src| std::io::copy(&mut src, &mut out))
            .and_then(|_| out.sync_all());
        drop(out);
        if let Err(e) = result {
            fs::remove_file(target)?;
            return Err(e.into());
        }
        for old in list(path)?.into_iter().skip(10) {
            fs::remove_file(old.path)?;
        }
        return Ok(());
    }
    anyhow::bail!("备份时间戳冲突")
}
