use super::*;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{fs::File, io::BufReader, path::Path};

#[derive(Default, Debug)]
pub struct ImportReport {
    pub templates: usize,
    pub global_rules: usize,
    pub app_groups: usize,
    pub app_rules: usize,
    pub hotkeys: usize,
    pub unsupported: Vec<String>,
    pub unsupported_enhancements: usize,
    pub rejected_templates: Vec<String>,
    pub rejected_hotkeys: usize,
}
pub struct LegacySuite {
    pub gesture: GestureConfig,
    pub hotkeys: HotkeysConfig,
    pub wheel_edge: WheelEdgeConfig,
    pub hot_corner: HotCornerConfig,
    pub window_enhance: WindowEnhanceConfig,
    #[cfg_attr(not(feature = "settings-ui"), allow(dead_code))]
    pub fullscreen_pause_enabled: bool,
    pub report: ImportReport,
}
#[derive(Deserialize)]
struct Legacy {
    #[serde(rename = "Gestures", default)]
    gestures: Vec<LegacyTemplate>,
    #[serde(rename = "MatchGlobal", default)]
    global: Vec<LegacyRule>,
    #[serde(rename = "MatchCustom", default)]
    groups: Vec<LegacyGroup>,
    #[serde(rename = "Excludes", default)]
    excludes: Vec<String>,
    #[serde(rename = "MouseGesture", default)]
    settings: LegacySettings,
    #[serde(rename = "Hotkeys", default)]
    hotkeys: Vec<LegacyHotkey>,
    #[serde(rename = "WheelEdge", default)]
    wheel_edge: LegacyWheelEdge,
    #[serde(rename = "HotCorner", default)]
    hot_corner: LegacyHotCorner,
    #[serde(rename = "AltDrag", default = "yes")]
    alt_drag: bool,
    #[serde(rename = "WheelNatural", default)]
    wheel_natural: bool,
    #[serde(rename = "WheelThrough", default)]
    wheel_through: bool,
    #[serde(rename = "IgnoreFullScreen", default = "yes")]
    ignore_fullscreen: bool,
    #[serde(rename = "VolumeControlSound", default = "yes")]
    volume_control_sound: bool,
    #[serde(rename = "VolumeSoundIndex", default = "default_volume_sound_index")]
    volume_sound_index: u8,
}
fn default_volume_sound_index() -> u8 {
    1
}
#[derive(Deserialize)]
struct LegacyHotkey {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Keys", default)]
    keys: String,
    #[serde(rename = "Valid", default)]
    valid: bool,
    #[serde(rename = "Actions", default)]
    actions: Vec<Vec<String>>,
}
#[derive(Deserialize, Default)]
struct LegacyEdge {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Valid", default)]
    valid: bool,
    #[serde(rename = "UpActions", default)]
    up: Vec<Vec<String>>,
    #[serde(rename = "DownActions", default)]
    down: Vec<Vec<String>>,
    #[serde(rename = "PressActions", default)]
    press: Vec<Vec<String>>,
}
#[derive(Deserialize, Default)]
struct LegacyWheelEdge {
    #[serde(rename = "Left", default)]
    left: LegacyEdge,
    #[serde(rename = "Right", default)]
    right: LegacyEdge,
    #[serde(rename = "Top", default)]
    top: LegacyEdge,
    #[serde(rename = "Bottom", default)]
    bottom: LegacyEdge,
}
#[derive(Deserialize, Default)]
struct LegacyCorner {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Valid", default)]
    valid: bool,
    #[serde(rename = "Actions", default)]
    actions: Vec<Vec<String>>,
}
#[derive(Deserialize, Default)]
struct LegacyHotCorner {
    #[serde(rename = "TopLeft", default)]
    top_left: LegacyCorner,
    #[serde(rename = "TopRight", default)]
    top_right: LegacyCorner,
    #[serde(rename = "BottomLeft", default)]
    bottom_left: LegacyCorner,
    #[serde(rename = "BottomRight", default)]
    bottom_right: LegacyCorner,
}
#[derive(Deserialize)]
struct LegacyTemplate {
    #[serde(rename = "Sign")]
    sign: String,
    #[serde(rename = "Data")]
    data: Vec<f32>,
}
#[derive(Deserialize)]
struct LegacyRule {
    #[serde(rename = "Sign")]
    sign: String,
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Valid", default)]
    valid: bool,
    #[serde(rename = "Actions", default)]
    actions: Vec<Vec<String>>,
}
#[derive(Deserialize)]
struct LegacyGroup {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Match", default)]
    apps: Vec<String>,
    #[serde(rename = "IgnoreGlobal", default)]
    ignore: bool,
    #[serde(rename = "List", default)]
    rules: Vec<LegacyRule>,
}
#[derive(Deserialize, Default)]
struct LegacySettings {
    #[serde(rename = "DrawTrace", default = "yes")]
    trace: bool,
    #[serde(rename = "DrawResult", default = "yes")]
    result: bool,
    #[serde(rename = "TraceArrow", default = "yes")]
    arrow: bool,
    #[serde(rename = "TraceWidth", default)]
    width: f32,
    #[serde(rename = "DrawColor", default)]
    color: String,
    #[serde(rename = "FailColor", default)]
    fail: String,
    #[serde(rename = "RandColor", default)]
    random: bool,
    #[serde(rename = "FontSize", default)]
    font: f32,
    #[serde(rename = "Sensitive", default)]
    sensitive: u8,
    #[serde(rename = "StartDistance", default)]
    distance: u32,
    #[serde(rename = "Timeout", default)]
    timeout: u64,
    #[serde(rename = "WheelSwitch", default)]
    wheel: bool,
}
fn yes() -> bool {
    true
}
fn split_command_target(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('"')
        && let Some(end) = rest.find('"')
    {
        return (rest[..end].to_string(), rest[end + 1..].trim().to_string());
    }
    match trimmed.split_once(char::is_whitespace) {
        Some((exe, args)) => (exe.to_string(), args.trim().to_string()),
        None => (trimmed.to_string(), String::new()),
    }
}
fn unsupported(action: &[String], report: &mut ImportReport, note: String) -> Action {
    report.unsupported.push(format!(
        "{}：{}",
        note,
        serde_json::to_string(action).unwrap_or_default()
    ));
    Action::LegacyUnsupported {
        raw: vec![action.to_vec()],
        note,
    }
}
fn convert_actions(actions: &[Vec<String>], report: &mut ImportReport) -> Vec<Action> {
    let mut out = vec![];
    let mut i = 0;
    while i < actions.len() {
        let a = &actions[i];
        let kind = a.first().map(String::as_str).unwrap_or("");
        let arg = a.get(1).map(String::as_str).unwrap_or("");
        match kind {
            "SendKeys" => out.push(Action::SendKeys { keys: arg.into() }),
            "Window" => {
                let op = match arg {
                    "Close" => Some(WindowOp::Close),
                    "CloseSimilar" => Some(WindowOp::CloseSimilar),
                    "Maximize" => Some(WindowOp::ToggleMaximize),
                    "Minimize" => Some(WindowOp::Minimize),
                    _ => None,
                };
                if let Some(op) = op {
                    out.push(Action::WindowOp { op })
                } else {
                    out.push(unsupported(a, report, "未知窗口操作".into()))
                }
            }
            "Internal"
                if arg == "tempstr"
                    && actions
                        .get(i + 1)
                        .is_some_and(|n| n.first().is_some_and(|v| v == "Execute")) =>
            {
                let target = actions[i + 1]
                    .get(1)
                    .cloned()
                    .unwrap_or_default()
                    .replace("%tempstr%", "%selection%");
                if target.starts_with("http://") || target.starts_with("https://") {
                    out.push(Action::OpenUrl { url: target })
                } else {
                    out.push(Action::RunCommand {
                        command: target,
                        hidden: false,
                    })
                }
                i += 1
            }
            "Execute" => {
                let target = arg.trim().to_string();
                if target.starts_with("http://") || target.starts_with("https://") {
                    out.push(Action::OpenUrl { url: target })
                } else if a.get(2).is_some_and(|v| v.eq_ignore_ascii_case("admin")) {
                    let (exe, args) = split_command_target(&target);
                    out.push(Action::LaunchOrSwitch {
                        path: exe,
                        args,
                        working_dir: String::new(),
                        admin: true,
                        switch_if_running: false,
                        toggle_minimize: false,
                        process_name: None,
                    })
                } else if !target.contains(['%', ' ', '/', '\\']) && !target.contains(':') {
                    out.push(Action::LaunchOrSwitch {
                        path: target,
                        args: String::new(),
                        working_dir: String::new(),
                        admin: false,
                        switch_if_running: true,
                        toggle_minimize: false,
                        process_name: None,
                    })
                } else {
                    out.push(Action::RunCommand {
                        command: target,
                        hidden: false,
                    })
                }
            }
            "PostMessage" => {
                if let (Some(msg), Some(wp)) = (
                    a.get(1).and_then(|v| v.parse().ok()),
                    a.get(2).and_then(|v| v.parse().ok()),
                ) {
                    if let Some(lp) = a.get(3).map(|v| v.parse().ok()).unwrap_or(Some(0)) {
                        out.push(Action::PostMessage {
                            msg,
                            wparam: wp,
                            lparam: lp,
                        })
                    } else {
                        out.push(unsupported(a, report, "PostMessage 参数无效".into()))
                    }
                } else {
                    out.push(unsupported(a, report, "PostMessage 参数无效".into()))
                }
            }
            "Explorer" if arg.eq_ignore_ascii_case("select") => out.push(Action::WindowOp {
                op: WindowOp::LocateExecutable,
            }),
            "Internal" => {
                let command = match arg {
                    "Exit" => Some(Internal::Exit),
                    "Reload" => Some(Internal::ReloadConfig),
                    "Settings" => Some(Internal::OpenSettings),
                    "Exclude" => Some(Internal::ExcludeCurrentApp),
                    "Pause" => Some(Internal::PauseAll),
                    _ => None,
                };
                if let Some(command) = command {
                    out.push(Action::Internal { command })
                } else {
                    out.push(unsupported(a, report, "旧版内部动作暂不支持".into()))
                }
            }
            _ => {
                let note = format!("暂不支持旧版动作 {kind} {arg}");
                out.push(unsupported(a, report, note))
            }
        }
        i += 1;
    }
    out
}
#[cfg(feature = "settings-ui")]
pub fn import(path: &Path) -> Result<(GestureConfig, ImportReport)> {
    let suite = import_suite(path)?;
    Ok((suite.gesture, suite.report))
}

fn convert_edge(e: LegacyEdge, fallback: EdgeBinding, report: &mut ImportReport) -> EdgeBinding {
    if e.name.is_empty() && e.up.is_empty() && e.down.is_empty() && e.press.is_empty() {
        return fallback;
    }
    EdgeBinding {
        name: if e.name.is_empty() {
            fallback.name
        } else {
            e.name
        },
        valid: e.valid,
        up_actions: convert_actions(&e.up, report),
        down_actions: convert_actions(&e.down, report),
        press_actions: convert_actions(&e.press, report),
    }
}

fn convert_corner(
    c: LegacyCorner,
    fallback: CornerBinding,
    report: &mut ImportReport,
) -> CornerBinding {
    if c.name.is_empty() && c.actions.is_empty() {
        return fallback;
    }
    CornerBinding {
        name: if c.name.is_empty() {
            fallback.name
        } else {
            c.name
        },
        valid: c.valid,
        actions: convert_actions(&c.actions, report),
    }
}

pub fn import_suite(path: &Path) -> Result<LegacySuite> {
    let f = File::open(path).with_context(|| format!("只读打开 {}", path.display()))?;
    let legacy: Legacy = serde_json::from_reader(BufReader::new(f))?;
    let mut report = ImportReport::default();
    let templates: Vec<GestureTemplate> = legacy
        .gestures
        .into_iter()
        .filter_map(|t| {
            if t.data.len() % 2 != 0 {
                report
                    .rejected_templates
                    .push(format!("{}：点数据长度不是偶数", t.sign));
                return None;
            }
            Some(GestureTemplate {
                sign: t.sign,
                points: t.data.as_chunks::<2>().0.to_vec(),
            })
        })
        .collect();
    let mut gesture = GestureConfig {
        templates,
        ..Default::default()
    };
    report.templates = gesture.templates.len();
    gesture.global_rules = legacy
        .global
        .into_iter()
        .map(|r| GestureRule {
            sign: r.sign,
            name: r.name,
            valid: r.valid,
            actions: convert_actions(&r.actions, &mut report),
        })
        .collect();
    report.global_rules = gesture.global_rules.len();
    gesture.app_groups = legacy
        .groups
        .into_iter()
        .map(|g| {
            report.app_rules += g.rules.iter().filter(|r| r.valid).count();
            GestureAppGroup {
                name: g.name,
                match_apps: g.apps,
                ignore_global: g.ignore,
                rules: g
                    .rules
                    .into_iter()
                    .map(|r| GestureRule {
                        sign: r.sign,
                        name: r.name,
                        valid: r.valid,
                        actions: convert_actions(&r.actions, &mut report),
                    })
                    .collect(),
            }
        })
        .collect();
    report.app_groups = gesture.app_groups.len();
    for name in &legacy.excludes {
        if !gesture
            .excluded_apps
            .iter()
            .any(|item| item.eq_ignore_ascii_case(name))
        {
            gesture.excluded_apps.push(name.clone())
        }
    }
    let s = legacy.settings;
    gesture.draw_trace = s.trace;
    gesture.draw_result = s.result;
    gesture.trace_arrow = s.arrow;
    if (1.0..=12.0).contains(&s.width) {
        gesture.trace_width = s.width;
    }
    if !s.color.is_empty() {
        gesture.trace_color = s.color
    }
    if !s.fail.is_empty() {
        gesture.fail_color = s.fail
    }
    gesture.random_color = s.random;
    if s.font > 0. {
        gesture.font_size = s.font
    }
    if s.sensitive > 0 {
        gesture.sensitive = s.sensitive
    }
    if s.distance > 0 {
        gesture.start_distance = s.distance
    }
    if s.timeout > 0 {
        gesture.timeout_ms = s.timeout
    }
    gesture.wheel_switch = s.wheel;
    ensure!(!gesture.templates.is_empty(), "导入文件没有有效手势模板");

    let mut hk_report = ImportReport::default();
    let total_hotkeys = legacy.hotkeys.len();
    let hk_rules: Vec<HotkeyRule> = legacy
        .hotkeys
        .into_iter()
        .filter(|h| {
            !h.keys.trim().is_empty() && crate::actions::hotkey_parse::parse(&h.keys).is_ok()
        })
        .map(|h| HotkeyRule {
            name: if h.name.trim().is_empty() {
                h.keys.clone()
            } else {
                h.name
            },
            keys: h.keys,
            valid: h.valid,
            actions: convert_actions(&h.actions, &mut hk_report),
        })
        .collect();
    report.hotkeys = hk_rules.len();
    report.rejected_hotkeys = total_hotkeys - report.hotkeys;
    let hotkeys = HotkeysConfig {
        rules: hk_rules,
        excluded_apps: legacy.excludes.clone(),
        ..HotkeysConfig::default()
    };
    let mut we_def = WheelEdgeConfig::default();
    we_def.volume.preview_sound = legacy.volume_control_sound;
    we_def.volume.sound_style = match legacy.volume_sound_index {
        0 => VolumeSoundStyle::Crisp,
        _ => VolumeSoundStyle::Bubble,
    };
    let wheel_edge = WheelEdgeConfig {
        left: convert_edge(legacy.wheel_edge.left, we_def.left, &mut hk_report),
        right: convert_edge(legacy.wheel_edge.right, we_def.right, &mut hk_report),
        top: convert_edge(legacy.wheel_edge.top, we_def.top, &mut hk_report),
        bottom: convert_edge(legacy.wheel_edge.bottom, we_def.bottom, &mut hk_report),
        excluded_apps: legacy.excludes.clone(),
        ..we_def
    };
    let hc_def = HotCornerConfig::default();
    let hot_corner = HotCornerConfig {
        top_left: convert_corner(legacy.hot_corner.top_left, hc_def.top_left, &mut hk_report),
        top_right: convert_corner(
            legacy.hot_corner.top_right,
            hc_def.top_right,
            &mut hk_report,
        ),
        bottom_left: convert_corner(
            legacy.hot_corner.bottom_left,
            hc_def.bottom_left,
            &mut hk_report,
        ),
        bottom_right: convert_corner(
            legacy.hot_corner.bottom_right,
            hc_def.bottom_right,
            &mut hk_report,
        ),
        corner_size_dp: hc_def.corner_size_dp,
        dwell_ms: hc_def.dwell_ms,
        cooldown_ms: hc_def.cooldown_ms,
        excluded_apps: legacy.excludes.clone(),
        ..hc_def
    };
    let window_enhance = WindowEnhanceConfig {
        snap: Default::default(),
        alt_drag: legacy.alt_drag,
        alt_resize: true,
        wheel_through: legacy.wheel_through,
        wheel_natural: legacy.wheel_natural,
        excluded_apps: legacy.excludes,
        ..WindowEnhanceConfig::default()
    };

    report.unsupported_enhancements = hk_report.unsupported.len();
    Ok(LegacySuite {
        gesture,
        hotkeys,
        wheel_edge,
        hot_corner,
        window_enhance,
        fullscreen_pause_enabled: legacy.ignore_fullscreen,
        report,
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_reports_skipped_keys_and_separates_unsupported_actions() -> Result<()> {
        let path = std::env::temp_dir().join(format!("mx-suite-{}.json", std::process::id()));
        std::fs::write(
            &path,
            br#"{
            "Gestures":[{"Sign":"UP","Data":[0,1,0,0]}],
            "MatchGlobal":[{"Sign":"UP","Name":"Sample","Actions":[["Unsupported"]]}],
            "Hotkeys":[{"Keys":""},{"Keys":"Ctrl+K","Actions":[["Unsupported"]]}],
            "WheelEdge":{"Left":{"UpActions":[["Unsupported"]]}}
        }"#,
        )?;
        let suite = import_suite(&path);
        std::fs::remove_file(path)?;
        let report = suite?.report;
        assert_eq!(report.unsupported.len(), 1);
        assert_eq!(report.unsupported_enhancements, 2);
        assert_eq!(report.hotkeys, 1);
        assert_eq!(report.rejected_hotkeys, 1);
        Ok(())
    }

    #[test]
    fn imports_local_legacy_without_writing() {
        if let Some(path) = std::env::var_os("MOUSEINC_TEST_LEGACY_JSON") {
            let path = Path::new(&path);
            let before = std::fs::read(path).unwrap();
            let suite = import_suite(path).unwrap();
            assert_eq!(std::fs::read(path).unwrap(), before);
            assert_eq!(suite.gesture.templates.len(), 36);
            assert_eq!(suite.report.global_rules, 22);
            assert_eq!(suite.report.app_groups, 4);
            assert_eq!(suite.report.app_rules, 13);
            assert_eq!(suite.report.hotkeys, 12);
            assert_eq!(suite.report.unsupported.len(), 2);
            assert_eq!(suite.gesture.trace_width, 3.0);
            assert!(suite.wheel_edge.left.valid);
            assert!(suite.wheel_edge.top.valid);
            assert!(suite.window_enhance.alt_drag);
            let mut full = Config {
                gesture: suite.gesture,
                hotkeys: suite.hotkeys,
                wheel_edge: suite.wheel_edge,
                hot_corner: suite.hot_corner,
                window_enhance: suite.window_enhance,
                ..Config::default()
            };
            validate(&full).unwrap();
            // Verify browser UP overrides global UP
            full.modules
                .insert(crate::modules::ModuleId::MouseGesture, true);
            let chrome = crate::gesture::resolver::resolve(&full, Some("chrome.exe"));
            assert_eq!(chrome["UP"].rule.name, "页面顶部");
            assert_eq!(chrome["UP"].overridden, ["全局 · 复制"]);
            assert!(chrome["UP"].same_scope_conflicts.is_empty());
        }
    }
}
