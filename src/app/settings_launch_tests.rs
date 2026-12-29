use super::*;

#[test]
fn only_pending_requests_look_up_and_verify_the_settings_window() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("MouseInc-X.json");
    let identity = settings_identity(&path)?;
    register_class()?;
    let hwnd = window(WS_EX_TOOLWINDOW)?;
    let wrong_pid = std::process::id() + 1;
    unsafe { SetPropW(hwnd, &identity, Some(HANDLE(wrong_pid as _)))? };
    let mut launch = SettingsLaunchState::default();
    let idle = launch.deliver_pending(&path);
    launch.request(true, false, Some(ModuleId::Hotkeys));
    let pending = launch.deliver_pending(&path);
    unsafe { DestroyWindow(hwnd)? };
    idle?;
    assert_eq!(pending.unwrap_err().to_string(), "设置中心身份校验失败");
    launch.deliver_pending(&path)?;
    assert_eq!(launch.pending_module, Some(ModuleId::Hotkeys));
    Ok(())
}

#[test]
fn closing_settings_window_is_absent_after_discovery() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("MouseInc-X.json");
    let identity = settings_identity(&path)?;
    register_class()?;
    let hwnd = window(WS_EX_TOOLWINDOW)?;
    let pid = std::process::id();
    unsafe { SetPropW(hwnd, &identity, Some(HANDLE(pid as _)))? };
    assert_eq!(find_settings_window(&path)?, Some((hwnd, pid)));
    unsafe { RemovePropW(hwnd, &identity)? };
    assert_eq!(settings_window_pid(hwnd, &identity)?, None);
    unsafe { DestroyWindow(hwnd)? };
    assert_eq!(settings_window_pid(hwnd, &identity)?, None);
    Ok(())
}

#[cfg(feature = "settings-ui")]
#[test]
fn pending_request_survives_a_closed_window_and_is_delivered_once() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("MouseInc-X.json");
    let identity = settings_identity(&path)?;
    register_class()?;
    let closed = window(WS_EX_TOOLWINDOW)?;
    unsafe { DestroyWindow(closed)? };
    let mut launch = SettingsLaunchState::default();
    launch.forward(closed, Some(ModuleId::Hotkeys))?;
    assert_eq!(launch.pending_module, Some(ModuleId::Hotkeys));
    let hwnd = window(WS_EX_TOOLWINDOW)?;
    unsafe { SetPropW(hwnd, &identity, Some(HANDLE(std::process::id() as _)))? };
    let property = w!("MouseIncX.Settings.OpenModule.v1");
    launch.deliver_pending(&path)?;
    let index = unsafe { RemovePropW(hwnd, property)? }.0 as usize;
    launch.deliver_pending(&path)?;
    let duplicate = unsafe { GetPropW(hwnd, property) };
    unsafe { DestroyWindow(hwnd)? };
    assert_eq!(ModuleId::AVAILABLE[index - 1], ModuleId::Hotkeys);
    assert!(duplicate.is_invalid());
    assert_eq!(launch.pending_module, None);
    Ok(())
}

#[test]
fn settings_launcher_is_reused_and_pending_module_is_forwarded_once() {
    let mut launch = SettingsLaunchState::default();
    assert_eq!(
        launch.request(false, false, None),
        SettingsLaunchAction::Spawn(None)
    );
    assert_eq!(
        launch.request(true, false, Some(ModuleId::Hotkeys)),
        SettingsLaunchAction::Wait,
        "a second request must wait for the tracked launcher"
    );
    assert_eq!(
        launch.request(false, true, None),
        SettingsLaunchAction::Forward(ModuleId::Hotkeys),
        "a module request made during startup must be delivered after the real window appears"
    );
    assert_eq!(
        launch.request(false, true, None),
        SettingsLaunchAction::Focus,
        "pending module requests must be consumed exactly once"
    );
}

#[test]
fn explicit_startup_module_supersedes_a_waiting_request_without_replaying_it() {
    let mut launch = SettingsLaunchState::default();
    launch.request(true, false, Some(ModuleId::Hotkeys));
    assert_eq!(
        launch.request(false, false, Some(ModuleId::MouseGesture)),
        SettingsLaunchAction::Spawn(Some(ModuleId::MouseGesture))
    );
    assert_eq!(
        launch.request(false, true, None),
        SettingsLaunchAction::Focus
    );
}
