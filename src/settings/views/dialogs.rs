use super::*;
use anyhow::Context as _;
use std::{ffi::OsString, os::windows::ffi::OsStringExt};
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::Controls::Dialogs::*,
    },
    core::{PCWSTR, PWSTR, w},
};

pub(super) fn on_sta<T: Send + 'static>(
    run: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    std::thread::Builder::new()
        .name("MouseInc-X native dialog".into())
        .spawn(move || {
            struct ComGuard;
            impl Drop for ComGuard {
                fn drop(&mut self) {
                    unsafe { CoUninitialize() };
                }
            }
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .context("初始化对话框失败")?;
            let _guard = ComGuard;
            run()
        })?
        .join()
        .map_err(|_| anyhow::anyhow!("对话框线程异常退出"))?
}

pub(super) fn confirm(owner: isize, title: &str, message: &str) -> Result<Option<()>> {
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

pub(super) fn choose_file(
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

pub(super) fn choose_folder(owner: isize) -> Result<Option<PathBuf>> {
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

pub(super) struct Dialog<'a, 'app> {
    owner: isize,
    cx: &'a mut Context<'app, Settings>,
}

pub(super) fn dialog_click(
    cx: &Context<Settings>,
    prepare: impl Fn(&mut Settings, Dialog<'_, '_>) -> Result<()> + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |settings, _, window, cx| {
        if settings.busy || settings.dialog_busy {
            return;
        }
        settings.finish_slider();
        settings.error.clear();
        let result = window_hwnd(window)
            .context("无法获取设置窗口")
            .and_then(|owner| {
                prepare(
                    settings,
                    Dialog {
                        owner: owner.0 as isize,
                        cx,
                    },
                )
            });
        if let Err(error) = result {
            settings.error = format!("{error:#}");
        }
        cx.notify();
    })
}

pub(super) fn dialog_button(
    cx: &Context<Settings>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    prepare: impl Fn(&mut Settings, Dialog<'_, '_>) -> Result<()> + 'static,
) -> Button {
    let label = label.into();
    Button::new(id.into())
        .compact()
        .label(label.clone())
        .accessibility_label(label)
        .on_click(dialog_click(cx, prepare))
}

impl Settings {
    pub(super) fn show_dialog<T: Send + 'static>(
        &mut self,
        dialog: Dialog<'_, '_>,
        run: impl FnOnce(isize) -> Result<Option<T>> + Send + 'static,
        accept: impl FnOnce(&mut Settings, T) -> Result<()> + 'static,
    ) -> Result<()> {
        ensure!(!self.dialog_busy, "请先关闭当前对话框");
        self.dialog_busy = true;
        let revision = self.editor_revision;
        let Dialog { owner, cx } = dialog;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { on_sta(move || run(owner)) })
                .await;
            let _ = this.update(cx, |settings, cx| {
                settings.dialog_busy = false;
                match result {
                    Ok(None) => {}
                    Err(error) => settings.error = format!("{error:#}"),
                    Ok(Some(_)) if settings.busy || settings.editor_revision != revision => {
                        settings.error = "当前设置已变化，请重新操作".into();
                    }
                    Ok(Some(value)) => settings.run_control(|settings| accept(settings, value), cx),
                }
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }
}
