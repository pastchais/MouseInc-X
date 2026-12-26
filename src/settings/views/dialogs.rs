use super::*;
pub(super) use crate::native_dialog::{choose_file, choose_folder, confirm};
use anyhow::Context as _;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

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
