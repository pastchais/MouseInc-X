use crate::config::legacy_import::import_suite;
use anyhow::{Context, Result, ensure};
use std::{
    env,
    path::{Path, PathBuf},
};
use windows::{
    Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FFI_SIGNATURE, VS_FIXEDFILEINFO,
        VerQueryValueW,
    },
    core::{HSTRING, w},
};

const LEGACY_VERSION: [u16; 4] = [2, 13, 4, 0];

fn product_version(exe: &Path) -> Result<[u16; 4]> {
    let path = HSTRING::from(exe.as_os_str());
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    ensure!(size > 0, "缺少产品版本信息");
    let mut data = vec![0u8; size as usize];
    let mut fixed = std::ptr::null_mut();
    let mut length = 0;
    let info = unsafe {
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast())?;
        ensure!(
            VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut fixed, &mut length).as_bool()
                && !fixed.is_null()
                && length as usize >= size_of::<VS_FIXEDFILEINFO>(),
            "产品版本信息不完整"
        );
        // 版本信息指向 data 内部，复制后再释放原缓冲区。
        fixed.cast::<VS_FIXEDFILEINFO>().read_unaligned()
    };
    ensure!(
        info.dwSignature == VS_FFI_SIGNATURE as u32,
        "产品版本信息无效"
    );
    Ok([
        (info.dwProductVersionMS >> 16) as u16,
        info.dwProductVersionMS as u16,
        (info.dwProductVersionLS >> 16) as u16,
        info.dwProductVersionLS as u16,
    ])
}

fn check_config(exe: &Path, version: [u16; 4]) -> Result<PathBuf> {
    ensure!(version == LEGACY_VERSION, "自动迁移仅支持 MouseInc 2.13.4");
    let path = exe.with_file_name("MouseInc.json");
    let suite = import_suite(&path).with_context(|| format!("无法读取 {}", path.display()))?;
    super::setup::import_settings(&mut crate::config::Config::default(), suite)?;
    Ok(path)
}

pub fn detect_legacy(running: Option<&Path>, config: &Path) -> (Option<PathBuf>, Option<String>) {
    let mut candidates: Vec<_> = running.into_iter().map(Path::to_path_buf).collect();
    candidates.push(config.with_file_name("MouseInc.exe"));
    if let Some(dir) = env::var_os("MOUSEINC_LEGACY_DIR").filter(|dir| !dir.is_empty()) {
        candidates.push(PathBuf::from(dir).join("MouseInc.exe"));
    }
    for key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(base) = env::var_os(key) {
            let base = PathBuf::from(base);
            candidates.push(base.join(r"MouseInc\MouseInc.exe"));
            if key == "LOCALAPPDATA" {
                candidates.push(base.join(r"Programs\MouseInc\MouseInc.exe"));
            }
        }
    }
    let mut issue = None;
    for exe in candidates {
        if !exe.is_file() {
            continue;
        }
        match product_version(&exe).and_then(|version| check_config(&exe, version)) {
            Ok(config) => return (Some(config), None),
            Err(error) if issue.is_none() => issue = Some(format!("{} · {error:#}", exe.display())),
            Err(_) => {}
        }
    }
    (None, issue)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_readable_configuration_are_both_required() -> Result<()> {
        let directory = env::temp_dir().join(format!("mx-detect-{}", std::process::id()));
        std::fs::create_dir(&directory)?;
        let exe = directory.join("MouseInc.exe");
        let path = directory.join("MouseInc.json");
        assert!(check_config(&exe, LEGACY_VERSION).is_err());
        std::fs::write(&path, b"{}")?;
        assert!(check_config(&exe, LEGACY_VERSION).is_err());
        std::fs::write(&path, br#"{"Gestures":[{"Sign":"UP","Data":[0,1,0,0]}],"MatchGlobal":[{"Sign":"UP","Name":""}]}"#)?;
        assert!(check_config(&exe, LEGACY_VERSION).is_err());
        let sample = br#"{"Gestures":[{"Sign":"UP","Data":[0,1,0,0]}]}"#;
        std::fs::write(&path, sample)?;
        assert!(check_config(&exe, [2, 13, 3, 0]).is_err());
        assert!(check_config(&exe, [2, 13, 4, 1]).is_err());
        assert_eq!(check_config(&exe, LEGACY_VERSION)?, path);
        assert_eq!(std::fs::read(&path)?, sample);
        std::fs::remove_file(path)?;
        std::fs::remove_dir(directory)?;
        Ok(())
    }

    #[test]
    fn detects_local_product_version_if_available() -> Result<()> {
        let Some(dir) = env::var_os("MOUSEINC_LEGACY_DIR") else {
            return Ok(());
        };
        let exe = PathBuf::from(dir).join("MouseInc.exe");
        let path = exe.with_file_name("MouseInc.json");
        assert_eq!(product_version(&exe)?, LEGACY_VERSION);
        let (detected, issue) = detect_legacy(None, Path::new("MouseInc-X.json"));
        assert_eq!(detected.as_deref(), Some(path.as_path()));
        assert_eq!(issue, None);
        Ok(())
    }
}
