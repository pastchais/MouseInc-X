use anyhow::{Context as _, Result, ensure};
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
use windows::{
    Win32::{Foundation::HWND, UI::Controls::Dialogs::*},
    core::{PCWSTR, PWSTR, w},
};

pub(crate) fn confirm(owner: isize, title: &str, message: &str) -> Result<Option<()>> {
    use windows::{
        Win32::UI::WindowsAndMessaging::{
            IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW,
        },
        core::HSTRING,
    };
    let answer = unsafe {
        MessageBoxW(
            Some(HWND(owner as _)),
            &HSTRING::from(message),
            &HSTRING::from(title),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    };
    ensure!(answer.0 != 0, "显示确认框失败");
    Ok((answer == IDYES).then_some(()))
}

pub(crate) fn cancel_owned(owner: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetClassNameW, GetWindow, IsWindowVisible, PostMessageW, WM_CLOSE,
    };
    unsafe extern "system" fn close_dialog(
        hwnd: HWND,
        data: windows::Win32::Foundation::LPARAM,
    ) -> windows::core::BOOL {
        if !unsafe { IsWindowVisible(hwnd).as_bool() }
            || unsafe { GetWindow(hwnd, GW_OWNER).ok() } != Some(HWND(data.0 as _))
        {
            return windows::core::BOOL(1);
        }
        let mut class = [0u16; 32];
        let length = unsafe { GetClassNameW(hwnd, &mut class) };
        if length > 0 && String::from_utf16_lossy(&class[..length as usize]) == "#32770" {
            let _ = unsafe {
                PostMessageW(Some(hwnd), WM_CLOSE, Default::default(), Default::default())
            };
        }
        windows::core::BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(
            Some(close_dialog),
            windows::Win32::Foundation::LPARAM(owner),
        );
    }
}

pub(crate) fn choose_file(
    owner: isize,
    filter: PCWSTR,
    save_json: Option<&str>,
) -> Result<Option<PathBuf>> {
    let mut path = vec![0u16; 32_768];
    if let Some(name) = save_json {
        let name: Vec<_> = name.encode_utf16().collect();
        ensure!(name.len() < path.len(), "文件名过长");
        path[..name.len()].copy_from_slice(&name);
    }
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: HWND(owner as _),
        lpstrFilter: filter,
        lpstrFile: PWSTR(path.as_mut_ptr()),
        nMaxFile: path.len() as u32,
        Flags: OFN_NOCHANGEDIR | OFN_DONTADDTORECENT | OFN_EXPLORER | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    let accepted = if save_json.is_some() {
        dialog.lpstrDefExt = w!("json");
        dialog.Flags |= OFN_OVERWRITEPROMPT;
        unsafe { GetSaveFileNameW(&mut dialog) }
    } else {
        dialog.Flags |= OFN_FILEMUSTEXIST;
        unsafe { GetOpenFileNameW(&mut dialog) }
    };
    if !accepted.as_bool() {
        let error = unsafe { CommDlgExtendedError() };
        ensure!(error.0 == 0, "打开文件选择框失败，错误码 {}", error.0);
        return Ok(None);
    }
    let end = path
        .iter()
        .position(|&unit| unit == 0)
        .context("文件路径过长")?;
    Ok(Some(PathBuf::from(OsString::from_wide(&path[..end]))))
}

pub(crate) fn choose_folder(owner: isize) -> Result<Option<PathBuf>> {
    use windows::{
        Win32::{
            Foundation::ERROR_CANCELLED,
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            UI::Shell::{
                FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
                IFileDialog, SIGDN_FILESYSPATH,
            },
        },
        core::HRESULT,
    };
    unsafe {
        let dialog: IFileDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
            .context("创建文件夹选择对话框失败")?;
        let options = dialog.GetOptions().context("读取文件夹选择选项失败")?;
        dialog
            .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
            .context("设置文件夹选择选项失败")?;
        if let Err(error) = dialog.Show(Some(windows::Win32::Foundation::HWND(owner as _))) {
            if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Ok(None);
            }
            return Err(error).context("打开文件夹选择对话框失败");
        }
        let item = dialog.GetResult().context("读取文件夹选择结果失败")?;
        let raw = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .context("读取文件夹路径失败")?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.0.cast()));
        let path = path.context("解析文件夹路径失败")?;
        Ok(Some(PathBuf::from(path)))
    }
}
