use super::*;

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
