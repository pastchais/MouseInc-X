use crate::config::storage;
use anyhow::{Context, Result, ensure};
use std::{
    ffi::OsString,
    fs, io,
    os::windows::{ffi::OsStringExt, fs::MetadataExt},
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetLongPathNameW},
        System::Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, STGM_READ,
        },
        UI::Shell::{
            FOLDERID_Startup, IShellLinkW, KF_FLAG_CREATE, KF_FLAG_DONT_VERIFY,
            SHGetKnownFolderPath, SLGP_RAWPATH, ShellLink,
        },
    },
    core::{HSTRING, Interface},
};

const NAME: &str = "MouseInc-X.lnk";
const DESCRIPTION: &str = "MouseInc-X · 开机自启";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) enum Status {
    #[default]
    Off,
    On,
    Different(PathBuf),
    Failed(String),
}

fn startup_file(create: bool) -> Result<PathBuf> {
    let flags = if create {
        KF_FLAG_CREATE
    } else {
        KF_FLAG_DONT_VERIFY
    };
    let path = unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Startup, flags, None)
            .context("无法定位当前用户的启动目录")?;
        let path = OsString::from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        PathBuf::from(path)
    };
    ensure!(path.is_absolute(), "启动目录无效");
    Ok(path.join(NAME))
}

#[derive(Debug, PartialEq, Eq)]
struct Shortcut {
    program: PathBuf,
    arguments: String,
}

impl Shortcut {
    fn current(config: &Path) -> Result<Self> {
        let default = storage::pipe_default_config_path()?;
        let arguments = if storage::paths_equal(config, &default) {
            String::new()
        } else {
            let path = config.to_str().context("配置路径无法保存到快捷方式")?;
            ensure!(config.is_absolute() && !path.contains('"'), "配置路径无效");
            format!("--config \"{path}\"")
        };
        Ok(Self {
            program: std::env::current_exe()?,
            arguments,
        })
    }

    fn load(file: &Path) -> Result<Option<Self>> {
        let metadata = match file.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("无法读取启动项"),
        };
        ensure!(
            metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
            "同名启动项不是普通快捷方式"
        );
        let mut description = [0; 256];
        let mut target = vec![0; 32768];
        let mut arguments = vec![0; 32768];
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let persisted: IPersistFile = link.cast()?;
            persisted
                .Load(&HSTRING::from(file.as_os_str()), STGM_READ)
                .context("同名启动快捷方式无法读取")?;
            link.GetDescription(&mut description)?;
            ensure!(
                text(&description)? == DESCRIPTION,
                "同名启动项不是由 MouseInc-X 创建的"
            );
            link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
            link.GetArguments(&mut arguments)?;
        }
        let program = PathBuf::from(text(&target)?);
        ensure!(program.is_absolute(), "自启程序路径无效");
        Ok(Some(Self {
            program,
            arguments: text(&arguments)?,
        }))
    }

    fn save(&self, file: &Path) -> Result<()> {
        let directory = self.program.parent().context("程序目录无效")?;
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(self.program.as_os_str()))?;
            link.SetWorkingDirectory(&HSTRING::from(directory.as_os_str()))?;
            link.SetArguments(&HSTRING::from(self.arguments.as_str()))?;
            link.SetDescription(&HSTRING::from(DESCRIPTION))?;
            let persisted: IPersistFile = link.cast()?;
            persisted.Save(&HSTRING::from(file.as_os_str()), true)?;
        }
        Ok(())
    }

    fn matches_program(&self, target: &Path) -> Result<bool> {
        if storage::paths_equal(target, &self.program) {
            return Ok(true);
        }
        let current = HSTRING::from(self.program.as_os_str());
        let mut expanded = vec![0; 32768];
        let length = unsafe { GetLongPathNameW(&current, Some(&mut expanded)) } as usize;
        if length == 0 {
            return Err(io::Error::last_os_error()).context("无法展开当前程序路径");
        }
        ensure!(length < expanded.len(), "当前程序路径过长");
        let program = PathBuf::from(OsString::from_wide(&expanded[..length]));
        Ok(storage::paths_equal(target, &program))
    }

    fn status(&self, file: &Path) -> Result<Status> {
        Ok(match Self::load(file)? {
            None => Status::Off,
            Some(entry)
                if entry.arguments == self.arguments && self.matches_program(&entry.program)? =>
            {
                Status::On
            }
            Some(entry) => Status::Different(entry.program),
        })
    }

    fn change(&self, file: &Path, expected: &Status, enable: bool) -> Result<()> {
        let before = self.status(file)?;
        ensure!(&before == expected, "启动项已更改，请重新确认");
        if enable && before != Status::On {
            let parent = file.parent().context("启动目录无效")?;
            let staging = tempfile::tempdir_in(parent)?;
            let staged = staging.path().join(NAME);
            self.save(&staged).context("无法创建启动快捷方式")?;
            ensure!(self.status(&staged)? == Status::On, "启动快捷方式校验失败");
            let staged = tempfile::TempPath::try_from_path(staged)?;
            if before == Status::Off {
                staged.persist_noclobber(file)?;
            } else {
                ensure!(self.status(file)? == before, "启动项已更改，请重新确认");
                staged.persist(file)?;
            }
        } else if !enable && before != Status::Off {
            fs::remove_file(file).context("无法移除启动快捷方式")?;
        }
        ensure!(
            self.status(file)? == if enable { Status::On } else { Status::Off },
            "启动项状态与预期不符"
        );
        Ok(())
    }
}

fn text(buffer: &[u16]) -> Result<String> {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .context("启动项内容过长")?;
    Ok(String::from_utf16(&buffer[..end])?)
}

pub(super) fn inspect(config: &Path) -> Status {
    Shortcut::current(config)
        .and_then(|entry| entry.status(&startup_file(false)?))
        .unwrap_or_else(|error| Status::Failed(format!("{error:#}")))
}

pub(super) fn set(config: &Path, expected: &Status, enable: bool) -> Result<()> {
    Shortcut::current(config)?.change(&startup_file(enable)?, expected, enable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

    #[test]
    fn shortcut_toggle_and_rebind_preserve_unowned_files() -> Result<()> {
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { OleUninitialize() };
            }
        }
        unsafe { OleInitialize(None)? };
        let _apartment = Apartment;
        let directory = tempfile::tempdir()?;
        let file = directory.path().join(NAME);
        let program = directory.path().join("带 空格的应用.exe");
        fs::write(&program, b"test")?;
        let mut short = vec![0; 32768];
        let input = HSTRING::from(program.as_os_str());
        let length = unsafe { GetShortPathNameW(&input, Some(&mut short)) } as usize;
        assert!((1..short.len()).contains(&length));
        let original = Shortcut {
            program: OsString::from_wide(&short[..length]).into(),
            arguments: String::new(),
        };
        assert_eq!(original.status(&file)?, Status::Off);
        original.change(&file, &Status::Off, true)?;
        assert_eq!(original.status(&file)?, Status::On);
        let saved = Shortcut::load(&file)?.unwrap();
        assert_eq!(saved.program.canonicalize()?, program.canonicalize()?);
        assert_eq!(saved.arguments, original.arguments);
        assert!(original.change(&file, &Status::Off, false).is_err());
        let replacement = Shortcut {
            program: directory.path().join("新版本.exe"),
            arguments: "--config \"D:\\测试 目录\\MouseInc-X.json\"".to_owned(),
        };
        fs::write(&replacement.program, b"new")?;
        let different = replacement.status(&file)?;
        assert_eq!(different, Status::Different(saved.program));
        replacement.change(&file, &different, true)?;
        let entry = Shortcut::load(&file)?.unwrap();
        assert_eq!(
            entry.program.canonicalize()?,
            replacement.program.canonicalize()?
        );
        assert_eq!(entry.arguments, replacement.arguments);
        entry.change(&file, &Status::On, false)?;
        assert!(!file.exists());
        fs::write(&file, b"unowned")?;
        assert!(entry.change(&file, &Status::Off, true).is_err());
        assert!(entry.change(&file, &Status::On, false).is_err());
        assert_eq!(fs::read(&file)?, b"unowned");
        assert_eq!(fs::read(&original.program)?, b"test");
        Ok(())
    }
}
