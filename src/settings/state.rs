use super::*;
use crate::config::storage::{self, MigrationReport, StorageInfo, StorageSwitchMode};
use component::select::SelectState;
use ipc::client::Client;
use semver::Version;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    future::Future,
    rc::Rc,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    task::{Poll, Waker},
};

type ModuleSwitches = BTreeMap<ModuleId, bool>;

const HISTORY_LIMIT: usize = 30;
const AUTO_SAVE_DELAY: Duration = Duration::from_millis(180);
const PREVIEW_INTERVAL: Duration = Duration::from_millis(100);
const FAST_TICK: Duration = Duration::from_millis(70);
const DOWNLOAD_TICK: Duration = Duration::from_millis(100);
const IDLE_TICK: Duration = Duration::from_millis(1500);
// 空闲轮询步进：首次 1.5s，随后 4s、8s；窗口最小化或失焦进一步放宽到 15s。
const IDLE_BACKOFF: [Duration; 3] = [
    Duration::from_millis(1500),
    Duration::from_millis(4000),
    Duration::from_millis(8000),
];
const IDLE_BACKGROUND_TICK: Duration = Duration::from_millis(15_000);
const TOAST_FADE_AT: Duration = Duration::from_millis(2550);
const TOAST_LIFETIME: Duration = Duration::from_secs(3);

// 会话级撤销栈：锚定一份基准快照，每条记录只存相对锚点的最小递归 JSON 补丁，
// 内存占用与单次修改量相关，不再为每一步保留完整 Config 深拷贝。仍不写入磁盘。
#[derive(Clone, Debug, PartialEq)]
enum Patch {
    Unchanged,
    Replace(Value),
    Remove,
    Object(BTreeMap<String, Patch>),
    Array(Vec<(usize, Patch)>),
    Splice {
        start: usize,
        remove: usize,
        insert: Vec<Value>,
    },
}

fn snapshot_config(cfg: &Config) -> Result<Value> {
    let mut value = config::normalized_snapshot(cfg)?;
    value["panel_hotkey"] = Value::String(cfg.panel_hotkey.clone());
    value["panel_hotkey"] = Value::String(cfg.panel_hotkey.clone());
    Ok(value)
}

fn diff_value(base: &Value, next: &Value) -> Patch {
    if base == next {
        return Patch::Unchanged;
    }
    if let (Value::Array(old), Value::Array(new)) = (base, next) {
        if old.len() == new.len() {
            let edits = old
                .iter()
                .zip(new)
                .enumerate()
                .filter_map(|(index, (before, after))| {
                    let patch = diff_value(before, after);
                    (patch != Patch::Unchanged).then_some((index, patch))
                })
                .collect();
            return Patch::Array(edits);
        }
        let start = old
            .iter()
            .zip(new)
            .take_while(|(before, after)| before == after)
            .count();
        let suffix = old[start..]
            .iter()
            .rev()
            .zip(new[start..].iter().rev())
            .take_while(|(before, after)| before == after)
            .count();
        return Patch::Splice {
            start,
            remove: old.len() - start - suffix,
            insert: new[start..new.len() - suffix].to_vec(),
        };
    }
    let (Value::Object(base_map), Value::Object(next_map)) = (base, next) else {
        return Patch::Replace(next.clone());
    };
    let mut changes = BTreeMap::new();
    for (key, old) in base_map {
        match next_map.get(key) {
            Some(new) => {
                let patch = diff_value(old, new);
                if patch != Patch::Unchanged {
                    changes.insert(key.clone(), patch);
                }
            }
            None => {
                changes.insert(key.clone(), Patch::Remove);
            }
        }
    }
    for (key, new) in next_map {
        if !base_map.contains_key(key) {
            changes.insert(key.clone(), Patch::Replace(new.clone()));
        }
    }
    if changes.is_empty() {
        Patch::Unchanged
    } else {
        Patch::Object(changes)
    }
}

fn apply_value(value: &mut Value, patch: &Patch) -> Result<()> {
    match patch {
        Patch::Unchanged => {}
        Patch::Replace(next) => value.clone_from(next),
        Patch::Remove => bail!("撤销补丁缺少待移除字段"),
        Patch::Object(changes) => {
            let fields = value
                .as_object_mut()
                .ok_or_else(|| anyhow::anyhow!("撤销补丁需要对象"))?;
            for (key, change) in changes {
                match change {
                    Patch::Remove => {
                        ensure!(fields.remove(key).is_some(), "撤销字段不存在 · {key}");
                    }
                    Patch::Replace(next) => {
                        fields.insert(key.clone(), next.clone());
                    }
                    _ => {
                        let child = fields
                            .get_mut(key)
                            .ok_or_else(|| anyhow::anyhow!("撤销字段不存在 · {key}"))?;
                        apply_value(child, change)?;
                    }
                }
            }
        }
        Patch::Array(edits) => {
            let rows = value
                .as_array_mut()
                .ok_or_else(|| anyhow::anyhow!("撤销补丁需要列表"))?;
            for (index, change) in edits {
                let row = rows
                    .get_mut(*index)
                    .ok_or_else(|| anyhow::anyhow!("撤销列表项不存在 · {index}"))?;
                apply_value(row, change)?;
            }
        }
        Patch::Splice {
            start,
            remove,
            insert,
        } => {
            let rows = value
                .as_array_mut()
                .ok_or_else(|| anyhow::anyhow!("撤销补丁需要列表"))?;
            ensure!(
                *start <= rows.len() && *remove <= rows.len() - start,
                "撤销列表范围无效"
            );
            rows.splice(*start..start + remove, insert.iter().cloned());
        }
    }
    Ok(())
}

#[derive(Clone)]
struct UndoEntry {
    before: Rc<Patch>,
    after: Rc<Patch>,
    label: String,
    at: Option<Instant>,
}

#[derive(Default)]
pub struct History {
    anchor: Option<Value>,
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
    isolated_rule: Option<(usize, usize)>,
}

impl History {
    fn push(
        &mut self,
        before: &Config,
        after: &Config,
        label: String,
        at: Option<Instant>,
    ) -> Result<()> {
        self.record(before, after, label, at, None)?;
        Ok(())
    }

    fn record(
        &mut self,
        before: &Config,
        after: &Config,
        label: String,
        at: Option<Instant>,
        previous: Option<Rc<Patch>>,
    ) -> Result<Option<Rc<Patch>>> {
        if before == after {
            return Ok(previous);
        }
        let before_patch = match (&self.anchor, previous) {
            (Some(_), Some(known)) => known,
            (Some(base), None) => Rc::new(diff_value(base, &snapshot_config(before)?)),
            (None, _) => {
                self.anchor = Some(snapshot_config(before)?);
                Rc::new(Patch::Unchanged)
            }
        };
        let base = self
            .anchor
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("撤销栈缺少基准快照"))?;
        let after_patch = Rc::new(diff_value(base, &snapshot_config(after)?));
        self.redo.clear();
        let first_edit = self.isolated_rule.take().is_some_and(|(group, rule)| {
            let old = before.gesture.app_groups.get(group);
            let new = after.gesture.app_groups.get(group);
            matches!((old, new), (Some(left), Some(right))
                if left.name == right.name && left.match_apps == right.match_apps
                && left.rules.len() == right.rules.len()
                && left.rules.get(rule) != right.rules.get(rule))
        });
        if let Some(last) = self.undo.last_mut()
            && let (Some(now), Some(previous)) = (at, last.at)
            && last.after == before_patch
            && (first_edit
                || (last.label == label
                    && now.saturating_duration_since(previous) <= AUTO_SAVE_DELAY))
        {
            last.label = label;
            last.after = after_patch.clone();
            last.at = at;
            if last.before == last.after {
                self.undo.pop();
                if self.undo.is_empty() {
                    self.anchor = None;
                    return Ok(None);
                }
            }
            return Ok(Some(after_patch));
        }
        if self.undo.len() >= HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(UndoEntry {
            before: before_patch,
            after: after_patch.clone(),
            label,
            at,
        });
        Ok(Some(after_patch))
    }

    fn materialize(&self, patch: &Patch) -> Result<Config> {
        let anchor = self
            .anchor
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("撤销栈缺少基准快照"))?;
        let mut value = anchor.clone();
        apply_value(&mut value, patch)?;
        Ok(serde_json::from_value(value)?)
    }

    fn undo(&mut self, current: &Config) -> Result<Option<(Config, String)>> {
        let Some(entry) = self.undo.last() else {
            return Ok(None);
        };
        let before = self.materialize(&entry.before)?;
        let after = self.materialize(&entry.after)?;
        let next = config::merge_changes(&after, &before, current)?;
        let label = entry.label.clone();
        self.isolated_rule = None;
        self.redo.push(self.undo.pop().unwrap());
        Ok(Some((next, label)))
    }

    fn redo(&mut self, current: &Config) -> Result<Option<(Config, String)>> {
        let Some(entry) = self.redo.last() else {
            return Ok(None);
        };
        let before = self.materialize(&entry.before)?;
        let after = self.materialize(&entry.after)?;
        let next = config::merge_changes(&before, &after, current)?;
        let label = entry.label.clone();
        self.undo.push(self.redo.pop().unwrap());
        Ok(Some((next, label)))
    }

    fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    fn switch_storage(&mut self, mode: StorageSwitchMode) {
        if mode == StorageSwitchMode::UseExisting {
            self.clear();
        }
    }

    fn clear(&mut self) {
        self.isolated_rule = None;
        self.anchor = None;
        self.undo.clear();
        self.redo.clear();
    }

    #[cfg(test)]
    fn entry_configs(&self, index: usize) -> Result<(Config, Config)> {
        let entry = self
            .undo
            .get(index)
            .ok_or_else(|| anyhow::anyhow!("撤销记录不存在"))?;
        Ok((
            self.materialize(&entry.before)?,
            self.materialize(&entry.after)?,
        ))
    }

    #[cfg(test)]
    fn estimated_bytes(&self) -> usize {
        let value_bytes = |value: &Value| serde_json::to_vec(value).map_or(0, |bytes| bytes.len());
        fn patch_bytes(patch: &Patch) -> usize {
            match patch {
                Patch::Unchanged => 0,
                Patch::Remove => 8,
                Patch::Replace(value) => serde_json::to_vec(value).map_or(0, |bytes| bytes.len()),
                Patch::Array(edits) => edits
                    .iter()
                    .map(|(_, patch)| size_of::<(usize, Patch)>() + patch_bytes(patch))
                    .sum(),
                Patch::Splice { insert, .. } => {
                    serde_json::to_vec(insert).map_or(0, |bytes| bytes.len()) + 16
                }
                Patch::Object(changes) => changes
                    .iter()
                    .map(|(key, patch)| key.len() + patch_bytes(patch) + 24)
                    .sum(),
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut bytes = self.anchor.as_ref().map_or(0, value_bytes);
        for entry in self.undo.iter().chain(&self.redo) {
            bytes += size_of::<UndoEntry>() + entry.label.len();
            for patch in [&entry.before, &entry.after] {
                if seen.insert(Rc::as_ptr(patch)) {
                    bytes += patch_bytes(patch);
                }
            }
        }
        bytes
    }
}

#[derive(Clone)]
pub struct Toast {
    pub message: String,
    pub since: Instant,
    pub undo: bool,
}

fn history_feedback(verb: &str, change: &str) -> String {
    let subject = change
        .strip_prefix("已更新 ")
        .or_else(|| change.strip_prefix('已'))
        .unwrap_or(change);
    format!("{verb} · {subject}")
}

fn describe_change(before: &Config, after: &Config) -> String {
    let module_changes: Vec<_> = before
        .modules
        .iter()
        .filter_map(|(&id, &was)| {
            let now = *after.modules.get(&id)?;
            (was != now).then_some((id, now))
        })
        .collect();
    if let [(id, enabled)] = module_changes.as_slice() {
        return format!(
            "{} {}",
            if *enabled { "已开启" } else { "已关闭" },
            id.label()
        );
    }
    if module_changes.len() > 1 {
        return format!("已更新 {} 个模块", module_changes.len());
    }
    let added: Vec<_> = before
        .uninstalled
        .difference(&after.uninstalled)
        .copied()
        .collect();
    let removed: Vec<_> = after
        .uninstalled
        .difference(&before.uninstalled)
        .copied()
        .collect();
    if let [id] = added.as_slice() {
        return format!("已添加 {}", id.label());
    }
    if let [id] = removed.as_slice() {
        return format!("已移除 {}", id.label());
    }
    if before.theme.preset != after.theme.preset {
        return format!("已切换主题 {}", after.theme.preset.label());
    }
    if before.theme.appearance != after.theme.appearance {
        return format!("已切换为 {}", after.theme.appearance.label());
    }
    if before.drag_tools.local_only != after.drag_tools.local_only {
        return if after.drag_tools.local_only {
            "划词工具栏 · 仅复制".into()
        } else {
            "划词工具栏 · 复制和搜索".into()
        };
    }
    if before.window_enhance.snap.columns != after.window_enhance.snap.columns
        || before.window_enhance.snap.rows != after.window_enhance.snap.rows
    {
        return "已调整分屏布局".into();
    }
    if before.gesture.global_rules != after.gesture.global_rules {
        let old = &before.gesture.global_rules;
        let new = &after.gesture.global_rules;
        if old.len() != new.len() {
            return format!("已更新全局手势 · {} 条", new.len());
        }
        if let Some(index) = old.iter().zip(new).position(|(left, right)| left != right) {
            return format!("已更新全局手势 · 第 {} 条", index + 1);
        }
    }
    if before.gesture.app_groups != after.gesture.app_groups
        && let Some((old, new)) = before
            .gesture
            .app_groups
            .iter()
            .zip(&after.gesture.app_groups)
            .find(|(old, new)| old != new)
        && old.name == new.name
        && old.match_apps == new.match_apps
        && old.rules.len() == new.rules.len()
        && let Some((previous, current)) = old
            .rules
            .iter()
            .zip(&new.rules)
            .find(|(left, right)| left != right)
        && previous.valid != current.valid
    {
        let verb = if current.valid {
            "已启用"
        } else {
            "已停用"
        };
        return format!("{verb}手势 · {} · {}", new.name, current.name);
    }
    if before.gesture.excluded_apps != after.gesture.excluded_apps {
        return "已更新手势排除名单".into();
    }
    if before.app_profiles != after.app_profiles {
        return describe_app_change(before, after);
    }
    let diff = config::diff::compute_diff(before, after);
    let Some(first) = diff.first() else {
        return "已更新设置".into();
    };
    let leaf = first
        .field
        .rsplit(" · ")
        .next()
        .unwrap_or(&first.field)
        .to_owned();
    match first.after.as_str() {
        "开" => format!("已开启 {leaf}"),
        "关" => format!("已关闭 {leaf}"),
        "已添加" => format!("已添加 {leaf}"),
        "已移除" => format!("已移除 {leaf}"),
        _ => format!("已更新 {leaf}"),
    }
}

fn describe_app_change(before: &Config, after: &Config) -> String {
    let mut changed = after.app_profiles.iter().filter_map(|(name, policy)| {
        let previous = before.app_profiles.get(name);
        (previous != Some(policy)).then_some((name, previous, policy))
    });
    if let Some((name, previous, rule)) = changed.next()
        && changed.next().is_none()
    {
        if let Some(previous) = previous
            && previous.scenario != rule.scenario
        {
            return match &rule.scenario {
                Some(name) => format!("已切换到 {name}场景"),
                None => "已切换为手动场景".into(),
            };
        }
        return format!("已更新 {name} 应用规则");
    }
    format!("已更新应用规则 · {} 个应用", after.app_profiles.len())
}

fn window_backgrounded() -> bool {
    use windows::{
        Win32::UI::WindowsAndMessaging::{FindWindowW, GetForegroundWindow, IsIconic},
        core::HSTRING,
    };
    unsafe {
        let Ok(hwnd) = FindWindowW(None, &HSTRING::from(super::TITLE)) else {
            return false;
        };
        IsIconic(hwnd).as_bool() || GetForegroundWindow() != hwnd
    }
}

fn running_mouseinc() -> Option<PathBuf> {
    use windows::{
        Win32::{
            Foundation::CloseHandle,
            System::{ProcessStatus::EnumProcesses, Threading::*},
        },
        core::PWSTR,
    };
    let mut pids = vec![0u32; 2048];
    let mut needed = 0u32;
    if unsafe { EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut needed) }.is_err() {
        return None;
    }
    let count = (needed as usize / 4).min(pids.len());
    let mut buf = [0u16; 1024];
    for &pid in &pids[..count] {
        if pid == 0 {
            continue;
        }
        let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            continue;
        };
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_FORMAT(0),
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .is_ok();
        unsafe {
            let _ = CloseHandle(handle);
        }
        if ok {
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            let base = full.rsplit(['\\', '/']).next().unwrap_or("");
            if base.eq_ignore_ascii_case("MouseInc.exe") {
                return Some(PathBuf::from(full));
            }
        }
    }
    None
}

pub enum Job {
    Poll(Option<u64>),
    PreviewVolume(config::VolumeConfig),
    Preview(Box<Config>, Option<Request>),
    Demo(Request),
    Practice(practice::Kind, Box<Config>, Option<String>),
    Cancel,
    Save(Box<Config>),
    Reload,
    Pause(bool),
    TemporaryPause(ipc::TemporaryPause),
    FetchClipboard,
    ClearClipboard,
    RefreshLegacy,
    InspectStorage,
    MigrateStorage {
        target: PathBuf,
        mode: StorageSwitchMode,
    },
    ResetStorage {
        mode: StorageSwitchMode,
    },
    ClearCache,
}
#[derive(Default, PartialEq)]
pub struct Status {
    pub online: bool,
    pub version: String,
    supports_custom_colors: bool,
    pub supports_changes: bool,
    config_revision: u64,
    pub supports_pet: bool,
    pub supports_recording_privacy: bool,
    pub supports_window_layouts: bool,
    pub supports_layout_displays: bool,
    pub pet_error: Option<String>,
    pub compatibility_error: Option<String>,
    module_switches: ModuleSwitches,
    pub paused: bool,
    pub manual_paused: bool,
    pub fullscreen_paused: bool,
    pub temporary: Option<ipc::TemporaryStatus>,
    pub running: Vec<ModuleId>,
    pub hotkey_error: Option<String>,
    pub hotkey_conflicts: Vec<String>,
}
impl Status {
    pub(super) fn ready(&self) -> bool {
        self.online && self.compatibility_error.is_none()
    }
    /// 区分手动暂停、全屏自动暂停与锁存暂停；锁存/练习态在界面归入手动暂停提示。
    pub fn pause_label(&self) -> Option<&'static str> {
        self.paused.then_some({
            if self.manual_paused {
                "已暂停"
            } else if self
                .temporary
                .as_ref()
                .is_some_and(|pause| pause.minutes.is_some())
            {
                "限时暂停"
            } else if self
                .temporary
                .as_ref()
                .is_some_and(|pause| pause.in_process)
            {
                "应用暂停"
            } else if self.fullscreen_paused {
                "全屏自动暂停"
            } else {
                "已暂停"
            }
        })
    }
}
#[derive(Clone, Copy)]
enum Operation {
    Save,
    Preview,
    Exclusive,
    Other,
}

impl Job {
    fn operation(&self) -> Operation {
        match self {
            Self::Save(_) => Operation::Save,
            Self::Preview(..) => Operation::Preview,
            Self::Reload | Self::Cancel | Self::Practice(..) => Operation::Exclusive,
            _ => Operation::Other,
        }
    }
}

enum Event {
    Status(Status),
    External(u64, Box<Config>),
    Legacy {
        running: bool,
        config: Option<PathBuf>,
        issue: Option<String>,
    },
    Clipboard(Vec<String>),
    VolumeOutput(String),
    Preview,
    Practiced(Option<f64>),
    Saved(Box<Config>),
    Loaded(Box<Config>),
    Storage(StorageInfo),
    StorageFailed(String),
    StorageMigrated {
        report: MigrationReport,
        mode: StorageSwitchMode,
        config: Box<Config>,
        core_error: Option<String>,
    },
    CacheCleared(u64),
    Cancelled,
    Error(Operation, String),
}
fn send(client: &mut Client, r: Request) -> Result<Reply> {
    match client.request(r)? {
        Reply::Error(e) => bail!("{e}"),
        r => Ok(r),
    }
}
// 兼容 >= 0.1.0 的全部正式版核心（0.1.x / 0.2.x / 0.14.0+），拒绝更旧版本与预发布版本。
fn compatibility_error(version: &str) -> Option<String> {
    if Version::parse(version).is_ok_and(|v| v >= Version::new(0, 1, 0) && v.pre.is_empty()) {
        return None;
    }
    Some(format!(
        "常驻核心版本 {version} 与设置中心不兼容。请先从托盘退出旧核心，再启动新版 MouseInc-X。"
    ))
}

fn connection_error(version: &str, expected: &std::path::Path, actual: &str) -> Option<String> {
    if !storage::paths_equal(expected, std::path::Path::new(actual)) {
        return Some("常驻核心使用的是另一份配置。请关闭此窗口，从当前托盘打开设置中心。".into());
    }
    compatibility_error(version)
}

fn read_status(pipe: &mut Client, path: &std::path::Path) -> Result<Status> {
    let Reply::Status {
        version,
        config_path,
        supports_custom_colors,
        supports_changes,
        config_revision,
        supports_pet,
        supports_recording_privacy,
        supports_window_layouts,
        supports_layout_displays,
        pet_error,
        paused,
        manual_paused,
        fullscreen_paused,
        temporary,
        running,
        module_switches,
        hotkey_error,
        hotkey_conflicts,
        ..
    } = send(pipe, Request::GetStatus)?
    else {
        bail!("常驻核心状态响应异常")
    };
    let compatibility_error = connection_error(&version, path, &config_path);
    Ok(Status {
        online: true,
        version,
        supports_custom_colors,
        supports_changes,
        config_revision,
        supports_pet,
        supports_recording_privacy,
        supports_window_layouts,
        supports_layout_displays,
        pet_error,
        compatibility_error,
        module_switches,
        paused,
        manual_paused,
        fullscreen_paused,
        temporary,
        running,
        hotkey_error,
        hotkey_conflicts,
    })
}

fn legacy_event(path: &std::path::Path) -> Event {
    let running = running_mouseinc();
    let (config, issue) = legacy::detect_legacy(running.as_deref(), path);
    Event::Legacy {
        running: running.is_some(),
        config,
        issue,
    }
}

fn merge_switches(baseline: &ModuleSwitches, draft: &mut Config, latest: &ModuleSwitches) {
    for (&id, &enabled) in latest {
        if draft.installed(id) && draft.modules.get(&id) == baseline.get(&id) {
            draft.modules.insert(id, enabled);
        }
    }
}

fn pending_write(saved: &Config, draft: &Config, preview: bool) -> Result<Option<Job>> {
    if saved != draft {
        config::validate(draft)?;
        return Ok(Some(Job::Save(Box::new(draft.clone()))));
    }
    Ok(preview.then_some(Job::Cancel))
}

fn merge_draft(
    saved: &Config,
    draft: &Config,
    current: &Config,
    review_origin: Option<&mut Config>,
) -> Result<Config> {
    let next = config::merge_changes(saved, draft, current)?;
    if let Some(origin) = review_origin {
        *origin = config::resolve_changes(saved, origin, current, false)?;
    }
    Ok(next)
}

fn check_core(status: &Status, draft: &Config) -> Result<()> {
    ensure!(
        status.supports_custom_colors || !draft.has_custom_colors(),
        "旧版常驻核心不支持自定义颜色，请从托盘退出后启动新版 MouseInc-X"
    );
    ensure!(
        status.supports_window_layouts || draft.window_layouts.is_empty(),
        "常驻核心不支持窗口布局快照，请先更新核心"
    );
    ensure!(
        status.supports_layout_displays || draft.layout_displays.is_empty(),
        "常驻核心不支持布局关联显示器，请先更新核心"
    );
    ensure!(
        status.supports_recording_privacy || draft.recording_privacy.is_none(),
        "常驻核心不支持录屏隐私保护，请先更新核心"
    );
    ensure!(
        status.supports_pet || !draft.modules[&ModuleId::BongoCat],
        "请从托盘退出旧版常驻核心，再启动新版 MouseInc-X 使用桌宠"
    );
    ensure!(
        status.supports_changes
            || (draft.pet.is_default()
                && draft.pet_library.is_default()
                && draft.wheel_edge.volume.cold_start_ms == 0),
        "请先更新常驻核心，再使用新版桌宠和音量设置"
    );
    Ok(())
}

fn saved_config(pipe: &mut Client) -> Result<Box<Config>> {
    let Reply::Config(config) = send(pipe, Request::GetSavedConfig)? else {
        bail!("常驻核心配置响应异常")
    };
    Ok(config)
}

fn save_changes(
    client: Option<&mut Client>,
    path: &std::path::Path,
    base: Box<Config>,
    edited: Box<Config>,
    supports_changes: bool,
) -> Result<Event> {
    let Some(pipe) = client else {
        return config::save_changes(path, &base, &edited).map(|cfg| Event::Saved(Box::new(cfg)));
    };
    if supports_changes {
        let Reply::Config(saved) = send(pipe, Request::SaveChanges { base, edited })? else {
            bail!("常驻核心保存响应异常")
        };
        return Ok(Event::Saved(saved));
    }
    ensure!(
        matches!(send(pipe, Request::SaveConfig(edited.clone()))?, Reply::Ok),
        "常驻核心保存响应异常"
    );
    Ok(Event::Saved(edited))
}

fn is_storage_job(job: &Job) -> bool {
    matches!(
        job,
        Job::InspectStorage
            | Job::MigrateStorage { .. }
            | Job::ResetStorage { .. }
            | Job::ClearCache
    )
}

fn finish_relocation(
    report: MigrationReport,
    mode: StorageSwitchMode,
    client: Option<&mut Client>,
    path: &mut PathBuf,
) -> Result<Event> {
    *path = report.new_config_path.clone();
    let config = config::load(&report.new_config_path)?;
    let mut core_error = None;
    if let Some(pipe) = client
        && let Err(e) = send(
            pipe,
            Request::RelocateConfig(report.new_config_path.clone()),
        )
    {
        core_error = Some(format!("常驻核心重新加载配置失败：{e:#}"));
    }
    Ok(Event::StorageMigrated {
        report,
        mode,
        config: Box::new(config),
        core_error,
    })
}

fn execute(job: Job, client: Option<&mut Client>, path: &mut PathBuf) -> Result<Event> {
    match job {
        Job::InspectStorage => {
            return storage::inspect_storage(path)
                .map(Event::Storage)
                .map_err(|e| anyhow::anyhow!("{e:#}"));
        }
        Job::ClearCache => {
            return storage::clear_cache(path)
                .map(Event::CacheCleared)
                .map_err(|e| anyhow::anyhow!("{e:#}"));
        }
        Job::MigrateStorage { target, mode } => {
            let report = storage::migrate_storage(path, &target, mode)
                .map_err(|e| anyhow::anyhow!("{e:#}"))?;
            return finish_relocation(report, mode, client, path);
        }
        Job::ResetStorage { mode } => {
            let report = storage::reset_storage_to_default(path, mode)
                .map_err(|e| anyhow::anyhow!("{e:#}"))?;
            return finish_relocation(report, mode, client, path);
        }
        _ => {}
    }
    if matches!(job, Job::RefreshLegacy) {
        return Ok(legacy_event(path));
    }
    if let Job::Practice(kind, cfg, monitor) = job {
        let Some(pipe) = client else {
            return practice::run(kind, *cfg, monitor.as_deref()).map(Event::Practiced);
        };
        send(pipe, Request::SetPractice(true))?;
        let result = practice::run(kind, *cfg, monitor.as_deref());
        send(pipe, Request::SetPractice(false))?;
        return result.map(Event::Practiced);
    }
    if matches!(job, Job::Reload) {
        if let Some(pipe) = client {
            send(pipe, Request::ReloadConfig)?;
        }
        return Ok(Event::Loaded(Box::new(config::load(path)?)));
    }
    let Some(pipe) = client else {
        return match job {
            Job::PreviewVolume(options) => crate::actions::volume::preview_once(&options)
                .map(|output| Event::VolumeOutput(format!("设置中心试听 · {output}"))),
            Job::Poll(_) | Job::FetchClipboard => Ok(Event::Status(Status::default())),
            Job::Cancel => Ok(Event::Cancelled),
            _ => bail!("常驻核心已离线"),
        };
    };
    match job {
        Job::PreviewVolume(options) => {
            let Reply::VolumeOutput(output) = send(pipe, Request::PreviewVolume(options))? else {
                bail!("提示音试听响应异常");
            };
            return Ok(Event::VolumeOutput(format!("常驻核心试听 · {output}")));
        }
        Job::Demo(request) => {
            send(pipe, Request::CancelPreview)?;
            send(pipe, request)?;
        }
        Job::Preview(cfg, trigger) => {
            send(pipe, Request::ApplyPreview(cfg))?;
            if let Some(request) = trigger {
                send(pipe, request)?;
            }
            return Ok(Event::Preview);
        }
        Job::Cancel => {
            send(pipe, Request::CancelPreview)?;
            return Ok(Event::Cancelled);
        }
        Job::TemporaryPause(request) => {
            send(pipe, Request::TemporaryPause(request))?;
        }
        Job::Pause(v) => {
            send(pipe, Request::SetPaused(v))?;
        }
        Job::FetchClipboard => {
            let Reply::ClipboardHistory(items) = send(pipe, Request::GetClipboardHistory)? else {
                bail!("剪贴板历史响应异常")
            };
            return Ok(Event::Clipboard(items));
        }
        Job::ClearClipboard => {
            send(pipe, Request::ClearClipboardHistory)?;
            return Ok(Event::Clipboard(vec![]));
        }
        Job::Poll(_) => (),
        Job::Save(_)
        | Job::Reload
        | Job::Practice(..)
        | Job::RefreshLegacy
        | Job::InspectStorage
        | Job::MigrateStorage { .. }
        | Job::ResetStorage { .. }
        | Job::ClearCache => unreachable!(),
    }
    read_status(pipe, path).map(Event::Status)
}
// Worker 写完事件后显式唤醒主线程，避免空转轮询。
#[derive(Default)]
struct WakeSignal {
    state: Mutex<WakeState>,
}
#[derive(Default)]
struct WakeState {
    pending: bool,
    waker: Option<Waker>,
}
impl WakeSignal {
    fn notify(&self) {
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.pending = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
    fn register(&self, waker: &Waker) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.pending {
            state.pending = false;
            true
        } else {
            state.waker = Some(waker.clone());
            false
        }
    }
    fn clear(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).pending = false;
    }
}
struct EventSender {
    tx: Sender<Event>,
    wake: Arc<WakeSignal>,
}
impl EventSender {
    fn send(&self, event: Event) -> Result<()> {
        self.tx
            .send(event)
            .map_err(|_| anyhow::anyhow!("设置中心已关闭"))?;
        self.wake.notify();
        Ok(())
    }
    fn send_or_exit(&self, event: Event) -> bool {
        self.send(event).is_ok()
    }
}
struct WaitTick<F> {
    signal: Arc<WakeSignal>,
    timer: std::pin::Pin<Box<F>>,
}
impl<F: Future<Output = ()>> Future for WaitTick<F> {
    type Output = ();
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        if this.signal.register(cx.waker()) {
            return Poll::Ready(());
        }
        if this.timer.as_mut().poll(cx).is_ready() {
            this.signal.clear();
            return Poll::Ready(());
        }
        Poll::Pending
    }
}
fn worker(
    mut path: PathBuf,
    name: String,
    rx: Receiver<(Job, Option<Box<Config>>)>,
    tx: Sender<Event>,
    wake: Arc<WakeSignal>,
) {
    let events = EventSender { tx, wake };
    let mut conn = None;
    let mut compatible = false;
    // 旧版配置扫描只做一次启动探测，之后由 RefreshLegacy 按需触发。
    if !events.send_or_exit(legacy_event(&path)) {
        return;
    }
    while let Ok((mut job, baseline)) = rx.recv() {
        let operation = job.operation();
        if conn.is_none() {
            // 迁移后核心可能仍服务旧管道（当前进程）或重启后改绑新路径管道，两者都尝试。
            let opened = Client::open(&name).or_else(|first| match ipc::pipe_name(&path) {
                Ok(current) if current != name => Client::open(&current),
                _ => Err(first),
            });
            match opened {
                Ok(c) => {
                    conn = Some(c);
                    compatible = false;
                }
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
                Err(e) => {
                    let error = format!("连接失败 {e:#}");
                    let event = if is_storage_job(&job) {
                        Event::StorageFailed(error)
                    } else {
                        Event::Error(operation, error)
                    };
                    if !events.send_or_exit(event) {
                        break;
                    }
                    continue;
                }
            }
        }
        let background = matches!(job, Job::Poll(_) | Job::FetchClipboard);
        let storage = is_storage_job(&job);
        let result = (|| -> Result<Event> {
            if matches!(job, Job::RefreshLegacy) {
                return execute(job, None, &mut path);
            }
            if is_storage_job(&job) {
                if let Some(pipe) = conn.as_mut()
                    && !compatible
                {
                    let status = read_status(pipe, &path)?;
                    compatible = status.ready();
                    events.send(Event::Status(status))?;
                }
                let pipe = conn.as_mut().filter(|_| compatible);
                return execute(job, pipe, &mut path);
            }
            // 首次连接只发旧核心也支持的状态查询。写入前再核对一次，覆盖两次轮询之间的托盘操作。
            let mut supports_changes = false;
            if let Some(pipe) = conn.as_mut()
                && (!compatible
                    || matches!(job, Job::Poll(_) | Job::PreviewVolume(_))
                    || baseline.is_some())
            {
                let status = read_status(pipe, &path)?;
                compatible = status.ready();
                supports_changes = status.supports_changes;
                if let Job::Poll(known) = job {
                    if compatible && supports_changes && known != Some(status.config_revision) {
                        events
                            .send(Event::External(status.config_revision, saved_config(pipe)?))?;
                    }
                    return Ok(Event::Status(status));
                }
                if let Some(error) = status.compatibility_error.clone() {
                    events.send(Event::Status(status))?;
                    bail!("{error}");
                }
                if !supports_changes && matches!(job, Job::PreviewVolume(_)) {
                    return execute(job, None, &mut path);
                }
                if let Job::Save(cfg) | Job::Preview(cfg, _) = &mut job {
                    let base = baseline.as_ref().expect("变更必须有保存基线");
                    if !supports_changes {
                        merge_switches(&base.modules, cfg, &status.module_switches);
                    } else if matches!(operation, Operation::Preview) {
                        let current = saved_config(pipe)?;
                        if current != *base {
                            **cfg = config::merge_changes(base, cfg, &current)?;
                        }
                    }
                    check_core(&status, cfg)?;
                }
                events.send(Event::Status(status))?;
            }
            if let Job::Save(edited) = job {
                return save_changes(
                    conn.as_mut(),
                    &path,
                    baseline.expect("保存必须有基线"),
                    edited,
                    supports_changes,
                );
            }
            execute(job, conn.as_mut(), &mut path)
        })();
        let event = match result {
            Ok(event) => event,
            Err(e) => {
                if e.is::<std::io::Error>() {
                    conn = None;
                    let _ = events.send(Event::Status(Status::default()));
                    if background {
                        continue;
                    }
                }
                if matches!(operation, Operation::Save | Operation::Preview)
                    && let Some(pipe) = conn.as_mut()
                    && send(pipe, Request::CancelPreview).is_err()
                {
                    conn = None;
                }
                if matches!(operation, Operation::Save) && conn.is_none() && path.is_file() {
                    if !events.send_or_exit(Event::Error(operation, format!("{e:#}"))) {
                        break;
                    }
                    match config::load(&path) {
                        Ok(current) => Event::External(0, Box::new(current)),
                        Err(load) => {
                            Event::Error(Operation::Other, format!("读取配置失败 · {load:#}"))
                        }
                    }
                } else if storage {
                    Event::StorageFailed(format!("{e:#}"))
                } else {
                    Event::Error(operation, format!("{e:#}"))
                }
            }
        };
        if !events.send_or_exit(event) {
            break;
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HotkeyTarget {
    Radial,
    GlobalRule(usize),
    ActionSendKeys,
}
pub struct RunningApp {
    pub name: String,
    pub title: String,
    pub icon: Option<std::sync::Arc<RenderImage>>,
}
#[derive(Default)]
pub struct Controls {
    pub(super) agent_json_open: bool,
    pub(super) agent_tools_open: bool,
    pub(super) echo_drag: bool,
    pub(super) radial_press: Option<usize>,
    pub(super) snap_drag: Option<views::snap::DividerDrag>,
    pub(super) snap_precision: bool,
    pub(super) input_check: Option<views::diagnosis::InputCheck>,
    pub(super) repair_template: Option<(usize, usize, String)>,
    pub keyboard_chord: Option<String>,
    pub confirm_extension_delete: bool,
    pub scenario_preset: Option<String>,
    pub scenario_preview: Option<String>,
    pub template_names: HashMap<String, Entity<InputState>>,
    pub scan_apps: Option<Task<()>>,
    pub inputs: HashMap<&'static str, Entity<InputState>>,
    pub selects: HashMap<&'static str, Entity<SelectState<Vec<String>>>>,
    pub sliders: HashMap<&'static str, Entity<SliderState>>,
    pub area: Option<Entity<component::input::TextareaState>>,
}

struct PendingSave {
    submitted: Box<Config>,
    review: bool,
    setup: bool,
}

#[derive(Default)]
struct CloseIntent {
    requested: bool,
    pending: bool,
}

impl CloseIntent {
    fn request(&mut self) {
        self.requested = true;
        self.pending = true;
    }

    fn defer(&mut self) {
        self.pending = true;
    }

    fn block(&mut self, blocked: &mut bool) {
        self.pending = false;
        *blocked = self.requested;
    }

    fn resume(&mut self, blocked: &mut bool) {
        *blocked = false;
        self.pending = self.requested;
    }

    fn should_retry(&self, blocked: bool) -> bool {
        self.pending || (self.requested && !blocked)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PreferenceTab {
    Appearance,
    Scenes,
    Data,
}

pub struct Settings {
    pub echo_preview: views::presentation::Preview,
    pub(crate) pet_ui: views::bongocat::PetUiState,
    pub(crate) jump_to: Option<palette::SettingAnchor>,
    pub scheme: Option<schemes::Options>,
    pub reviewing: bool,
    review_origin: Option<Box<Config>>,
    pub maintenance: maintenance::Maintenance,
    pub path: PathBuf,
    pub saved: Config,
    pub draft: Config,
    pub status: Status,
    pub(super) starting_core: Option<Instant>,
    pub(super) foreground_watch: views::app_rules::ForegroundWatch,
    pub(super) pause_menu: bool,
    pub(super) pause_target: Option<(crate::modules::context::ProcessStamp, String)>,
    pub(super) core_issue: Option<String>,
    pub preview: bool,
    pub busy: bool,
    pub error: String,
    pub(super) save_error: Option<String>,
    pub view: usize,
    pub pos: Position,
    pub app: String,
    pub app_focus: FocusHandle,
    pub app_list: views::app_rules::AppList,
    pub foreground_app: Option<String>,
    pub overview_trial: bool,
    pub running_apps: Option<Vec<RunningApp>>,
    pub app_icons: HashMap<String, Option<std::sync::Arc<RenderImage>>>,
    pub manual_app: bool,
    pub picker_active: bool,
    pub picker_token: u64,
    pub picker_overlay: Option<crate::radial::overlay::Overlay>,
    pub picker_hwnd: Option<isize>,
    pub gesture_scope: Option<usize>,
    pub gesture_rule: Option<usize>,
    pub gesture_template: Option<usize>,
    pub gesture_action: usize,
    pub gesture_tab: usize,
    pub gesture_groups_open: bool,
    pub gesture_triggers_open: bool,
    pub radial_options_open: bool,
    pub gesture_drawing: bool,
    pub gesture_points: Vec<[f32; 2]>,
    pub trial_app: Option<String>,
    pub gesture_choice: Option<(String, crate::gesture::resolver::ResolvedRule)>,
    pub pending_global_pack: Option<schemes::Pack>,
    pub trial_details: bool,
    pub enhance_tab: Option<usize>,
    pub enhance_display: String,
    pub displays: Option<Result<Vec<(String, String)>>>,
    pub enhance_item: usize,
    pub enhance_slot: usize,
    pub enhance_action: usize,
    pub extension: usize,
    pub extension_tab: usize,
    pub clipboard_items: Vec<String>,
    pub legacy_running: bool,
    pub legacy: Option<PathBuf>,
    pub legacy_error: Option<String>,
    pub setup: Option<Setup>,
    pub setup_completion_pending: bool,
    pub show_setup_completion: bool,
    pub removing: Option<ModuleId>,
    pub managing: bool,
    pub enabled_only: bool,
    pub last_theme: ThemeConfig,
    pub gesture_advanced: bool,
    pub(super) gesture_cache: Option<views::gesture::ScopeCache>,
    pub(super) packs_open: bool,
    pub exporting: bool,
    pub gesture_gif: Option<gif_player::Source>,
    pub gif_modal_player: Option<Entity<gif_player::Player>>,
    pub recording_preview: bool,
    pub toast: Option<Toast>,
    pub echo_advanced: bool,
    pub title_dark: Option<(bool, crate::config::ThemePreset)>,
    pub(super) mica: bool,
    pub(super) appearance: Option<WindowBackgroundAppearance>,
    pub recording_hotkey: Option<HotkeyTarget>,
    pub action_advanced: bool,
    pub controls: Controls,
    pub font_fallbacks: FontFallbacks,
    pub extensions_nav_open: bool,
    pub page_scroll: ScrollHandle,
    pub focus: FocusHandle,
    pub query: Option<SearchPalette>,
    pub(super) search_cache: Option<(search::Index, Instant)>,
    pub advanced: bool,
    pub reset: bool,
    pub config_advanced: bool,
    pub(super) preference_tab: PreferenceTab,
    pub(super) backups_open: bool,
    pub json: bool,
    pub json_cache: Option<SharedString>,
    pub(super) dialog_busy: bool,
    pub(super) editor_revision: u64,
    pub(super) import_plan: Option<Box<views::profiles::ImportPlan>>,
    pub(super) path_report: Option<views::review::PathReport>,
    pub(super) path_scan: Option<Task<()>>,
    pub(super) layout_editor: Option<views::window_layouts::LayoutEditor>,
    pub hover: Option<usize>,
    pub radial_needle: f32,
    pub radial_scroll: f32,
    pub creating: bool,
    pub step: Vec<usize>,
    pub numbers: HashMap<&'static str, String>,
    pub backups: Vec<config::backup::Backup>,
    pub backup_error: Option<String>,
    pub storage: Option<StorageInfo>,
    pub storage_error: Option<String>,
    pub storage_target: Option<PathBuf>,
    pub storage_reset: bool,
    pub storage_busy: bool,
    changes: std::cell::OnceCell<Vec<config::diff::DiffEntry>>,
    tx: Sender<(Job, Option<Box<Config>>)>,
    rx: Receiver<Event>,
    wake: Arc<WakeSignal>,
    saved_revision: Option<u64>,
    saving: Option<PendingSave>,
    pub(super) conflict: Option<Box<Config>>,
    pub(super) close_blocked: bool,
    close_intent: CloseIntent,
    active_slider: Option<&'static str>,
    preview_due: Option<Instant>,
    preview_pending: usize,
    due: Option<Instant>,
    poll: Instant,
    idle_step: u8,
    was_backgrounded: bool,
    pending_drop_images: bool,
    pub(super) undo_baseline: Config,
    undo_patch: Option<Rc<Patch>>,
    history: History,
    last_change_at: Option<Instant>,
}
impl Settings {
    pub fn new(
        path: PathBuf,
        name: String,
        saved: Config,
        foreground_app: Option<String>,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (tx, jobs) = mpsc::channel();
        crate::diagnostics::record(crate::diagnostics::Event::SettingsOpened);
        let (events, rx) = mpsc::channel();
        let target = path.clone();
        let wake = Arc::new(WakeSignal::default());
        let worker_wake = wake.clone();
        let settings_wake = wake.clone();
        std::thread::spawn(move || worker(target, name, jobs, events, worker_wake));
        let settings = cx.weak_entity();
        win.on_window_should_close(cx, move |_, cx| {
            settings.update(cx, Self::request_close).unwrap_or(true)
        });
        cx.observe_window_activation(win, |settings, win, cx| {
            if !win.is_window_active() {
                settings.finish_slider();
                settings.hover = None;
                cx.notify();
            }
        })
        .detach();
        let focus = cx.focus_handle();
        win.focus(&focus, cx);
        cx.spawn(async move |this, cx| {
            loop {
                let delay = match this.update(cx, |s, _| s.wake_delay()) {
                    Ok(delay) => delay,
                    Err(_) => break,
                };
                WaitTick {
                    signal: wake.clone(),
                    timer: Box::pin(cx.background_executor().timer(delay)),
                }
                .await;
                if this.update(cx, |s, cx| s.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let app = foreground_app
            .as_deref()
            .and_then(|name| views::app_rules::profile_name(&saved, name))
            .unwrap_or_default()
            .to_owned();
        let last_theme = saved.theme.clone();
        let fonts = cx.text_system().all_font_names();
        let (_, fallback_fonts, _) = resolve_fonts(&fonts);
        let font_fallbacks = FontFallbacks::from_fonts(fallback_fonts);
        let maintenance = maintenance::Maintenance::new();
        let undo_baseline = saved.clone();
        Self {
            echo_preview: Default::default(),
            pet_ui: Default::default(),
            jump_to: None,
            scheme: None,
            reviewing: false,
            review_origin: None,
            path,
            maintenance,
            setup: saved.setup_pending.then(|| Setup::new(&saved)),
            setup_completion_pending: false,
            show_setup_completion: false,
            managing: false,
            enabled_only: false,
            removing: None,
            draft: saved.clone(),
            saved,
            status: Status::default(),
            starting_core: None,
            foreground_watch: views::app_rules::ForegroundWatch::start(),
            pause_menu: false,
            pause_target: None,
            core_issue: None,
            preview: false,
            busy: false,
            error: String::new(),
            save_error: None,
            view: 0,
            pos: Position::default(),
            app,
            app_focus: cx.focus_handle().tab_stop(true),
            app_list: Default::default(),
            foreground_app,
            overview_trial: false,
            running_apps: None,
            app_icons: HashMap::new(),
            manual_app: false,
            picker_active: false,
            picker_token: 0,
            picker_overlay: None,
            picker_hwnd: None,
            gesture_scope: Some(0),
            gesture_rule: None,
            gesture_template: None,
            gesture_action: 0,
            gesture_tab: 1,
            gesture_groups_open: false,
            gesture_triggers_open: false,
            radial_options_open: false,
            gesture_drawing: false,
            gesture_points: vec![],
            trial_app: None,
            gesture_choice: None,
            pending_global_pack: None,
            trial_details: false,
            enhance_tab: None,
            enhance_display: String::new(),
            displays: None,
            enhance_item: 0,
            enhance_slot: 0,
            enhance_action: 0,
            extension: 0,
            extension_tab: 0,
            clipboard_items: vec![],
            legacy_running: false,
            legacy: None,
            legacy_error: None,
            last_theme,
            gesture_advanced: false,
            gesture_cache: None,
            packs_open: false,
            exporting: false,
            gesture_gif: None,
            gif_modal_player: None,
            recording_preview: false,
            toast: None,
            echo_advanced: false,
            title_dark: None,
            mica: false,
            appearance: None,
            recording_hotkey: None,
            action_advanced: false,
            controls: Controls::default(),
            font_fallbacks,
            extensions_nav_open: false,
            page_scroll: ScrollHandle::new(),
            focus,
            query: None,
            search_cache: None,
            advanced: false,
            reset: false,
            config_advanced: false,
            preference_tab: PreferenceTab::Appearance,
            backups_open: false,
            json: false,
            json_cache: None,
            dialog_busy: false,
            editor_revision: 0,
            import_plan: None,
            path_report: None,
            path_scan: None,
            layout_editor: None,
            hover: None,
            radial_needle: -std::f32::consts::FRAC_PI_2,
            radial_scroll: 0.,
            creating: false,
            step: vec![],
            numbers: HashMap::new(),
            backups: vec![],
            backup_error: None,
            storage: None,
            storage_error: None,
            storage_target: None,
            storage_reset: false,
            storage_busy: false,
            changes: Default::default(),
            tx,
            rx,
            wake: settings_wake,
            saved_revision: None,
            saving: None,
            conflict: None,
            close_blocked: false,
            close_intent: CloseIntent::default(),
            active_slider: None,
            preview_due: None,
            preview_pending: 0,
            due: None,
            poll: Instant::now(),
            idle_step: 0,
            was_backgrounded: false,
            pending_drop_images: false,
            undo_baseline,
            undo_patch: None,
            history: History::default(),
            last_change_at: None,
        }
    }
    pub fn toast(&mut self, message: impl Into<String>) {
        let now = Instant::now();
        // 改动后紧跟着的显式提示（例如“请选择快捷键演示”）仍然可以撤销上一步。
        let undo = self
            .last_change_at
            .is_some_and(|at| now.saturating_duration_since(at) <= Duration::from_millis(200))
            && self.history.can_undo();
        self.toast = Some(Toast {
            message: message.into(),
            since: now,
            undo,
        });
    }
    pub fn submit(&mut self, job: Job) {
        if self.draft.recording_privacy.is_some()
            && matches!(job, Job::FetchClipboard | Job::ClearClipboard)
        {
            return;
        }
        if (self.storage_busy
            && matches!(
                job,
                Job::MigrateStorage { .. } | Job::ResetStorage { .. } | Job::ClearCache
            ))
            || (self.storage_target.is_none() && matches!(job, Job::MigrateStorage { .. }))
            || (!self.storage_reset && matches!(job, Job::ResetStorage { .. }))
        {
            return;
        }
        if let Some(message) = &self.status.compatibility_error
            && !matches!(
                job,
                Job::Poll(_)
                    | Job::RefreshLegacy
                    | Job::InspectStorage
                    | Job::MigrateStorage { .. }
                    | Job::ResetStorage { .. }
                    | Job::ClearCache
            )
        {
            self.close_intent.pending = false;
            if matches!(job, Job::Save(_)) {
                self.save_error = Some(message.clone());
            }
            self.error.clone_from(message);
            return;
        }
        let operation = job.operation();
        match &job {
            Job::Save(edited) => {
                if self.saving.is_some() {
                    return;
                }
                self.saving = Some(PendingSave {
                    submitted: edited.clone(),
                    review: self.reviewing,
                    setup: self.setup.is_some(),
                });
                self.save_error = None;
                self.busy = self.setup.is_some() || self.reviewing;
                self.due = None;
            }
            Job::Preview(..) => self.preview_pending += 1,
            Job::Reload | Job::Cancel | Job::Practice(..) => self.busy = true,
            _ => {}
        }
        if matches!(
            job,
            Job::MigrateStorage { .. } | Job::ResetStorage { .. } | Job::ClearCache
        ) {
            self.storage_busy = true;
            self.storage_error = None;
        }
        let baseline = matches!(operation, Operation::Save | Operation::Preview).then(|| {
            self.saving
                .as_ref()
                .filter(|_| matches!(operation, Operation::Preview))
                .map_or_else(
                    || Box::new(self.saved.clone()),
                    |pending| pending.submitted.clone(),
                )
        });
        if self.tx.send((job, baseline)).is_err() {
            self.storage_busy = false;
            self.operation_failed(operation, "设置通信线程已退出".into());
        }
    }
    pub fn clear_controls(&mut self) {
        self.editor_revision = self.editor_revision.wrapping_add(1);
        self.finish_slider();
        self.echo_preview.stop();
        self.cancel_picker();
        self.controls = Controls::default();
        self.numbers.clear();
        self.running_apps = None;
        self.manual_app = false;
        self.step.clear();
        self.hover = None;
        self.recording_hotkey = None;
        self.action_advanced = false;
        self.reset_idle();
        self.wake.notify();
    }
    pub fn cancel_picker(&mut self) {
        if !self.picker_active && self.picker_overlay.is_none() {
            return;
        }
        self.picker_active = false;
        self.picker_token = self.picker_token.wrapping_add(1);
        if let Some(overlay) = self.picker_overlay.take() {
            overlay.hide();
        }
        self.picker_hwnd = None;
    }
    pub fn replace(&mut self, cfg: Config) {
        self.history.clear();
        self.reset_editor(cfg);
    }
    pub(super) fn reset_editor(&mut self, cfg: Config) {
        self.review_origin = None;
        self.pet_ui.reset();
        self.active_slider = None;
        self.preview_due = None;
        self.save_error = None;
        self.conflict = None;
        self.close_blocked = false;
        self.scheme = None;
        self.pending_global_pack = None;
        self.reviewing = false;
        self.reset_baseline(cfg.clone());
        self.due = None;
        self.last_change_at = None;
        self.toast = None;
        self.query = None;
        self.invalidate_draft_views();
        self.clear_controls();
        self.pos = Position::default();
        self.app = views::app_rules::profile_name(&cfg, &self.app)
            .unwrap_or_default()
            .to_owned();
        self.overview_trial = false;
        self.gesture_scope = Some(0);
        self.gesture_rule = None;
        self.gesture_template = None;
        self.gesture_action = 0;
        self.gesture_drawing = false;
        if self.trial_app.is_none() || !cfg.installed(ModuleId::MouseGesture) {
            self.gesture_points.clear();
            self.trial_app = None;
        }
        self.gesture_tab = usize::from(self.trial_app.is_none());
        self.recording_preview = false;
        self.draft = cfg;
        self.reset = false;
        self.storage_target = None;
        self.storage_reset = false;
        if (self.preview || self.preview_pending != 0) && !self.busy {
            self.submit(Job::Cancel);
        }
        self.creating = false;
        self.removing = None;
        self.enhance_display.clear();
        self.displays = None;
        self.enhance_action = 0;
        self.enhance_item = 0;
        self.enhance_slot = 0;
        self.extension = 0;
        self.clipboard_items.clear();
        self.poll = Instant::now();
    }
    pub fn go(&mut self, view: usize) {
        self.history.isolated_rule = None;
        self.gesture_choice = None;
        self.pause_menu = false;
        self.import_plan = None;
        self.path_report = None;
        self.path_scan = None;
        self.layout_editor = None;
        self.jump_to = None;
        if view != 4 {
            self.gesture_cache = None;
            self.packs_open = false;
        }
        if self.view == search::BONGOCAT {
            self.pet_ui.reset();
        }
        if self.view == 3 && view != 3 {
            self.app_list = Default::default();
            self.pending_drop_images = true;
        }
        if view != 5 {
            self.displays = None;
            self.enhance_display.clear();
        }
        if self.view == 6 {
            self.json = false;
            self.json_cache = None;
            self.config_advanced = false;
            self.backups_open = false;
            self.backups.clear();
            self.backup_error = None;
        }
        if view != 5 || self.enhance_tab != Some(4) {
            self.clipboard_items.clear();
        }
        self.finish_slider();
        self.scheme = None;
        self.pending_global_pack = None;
        if self.view == 9 || view == 9 {
            self.enhance_action = 0;
        }
        self.view = view;
        self.overview_trial = false;
        if view == 3
            && self.app.is_empty()
            && self.draft.app_profiles.len() == 1
            && let Some((only, _)) = self.draft.app_profiles.first_key_value()
        {
            self.app.clone_from(only);
        }
        self.page_scroll.set_offset(Point::default());
        if view == 5 {
            self.enhance_tab = None;
        }
        if view == 5 && self.enhance_tab != Some(4) {
            self.clipboard_items.clear();
        }
        if view == 9 {
            self.extension_tab = 0;
        }
        if matches!(view, 7 | 9)
            || search::module_on_page(view).is_some_and(|id| search::EXTENSION_NAV.contains(&id))
        {
            self.extensions_nav_open = true;
        }
        self.preference_tab = PreferenceTab::Appearance;
        if view == search::ABOUT {
            self.maintenance.section = None;
            self.maintenance.startup = startup::inspect(&self.path);
            self.maintenance.refresh(true);
            self.poll = Instant::now();
        }
        if view == search::PRESENTATION {
            self.poll = Instant::now();
        }
        self.removing = None;
        self.managing = false;
        self.enabled_only = false;
        self.gesture_drawing = false;
        self.clear_controls();
        self.reset = false;
        self.storage_target = None;
        self.storage_reset = false;
    }

    pub(super) fn release_transient_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.pending_drop_images) {
            return;
        }
        for (_, image) in self.app_icons.drain() {
            if let Some(image) = image {
                cx.drop_image(image, Some(window));
            }
        }
    }
    pub(super) fn select_preference(&mut self, tab: PreferenceTab) {
        if self.preference_tab == tab {
            return;
        }
        self.preference_tab = tab;
        self.clear_controls();
        self.jump_to = None;
        self.page_scroll.set_offset(Point::default());
        self.reset = false;
        self.storage_reset = false;
        self.json = false;
        self.json_cache = None;
        self.config_advanced = false;
        self.backups_open = false;
        if tab == PreferenceTab::Data {
            self.refresh_backups();
            self.storage_error = None;
            self.submit(Job::RefreshLegacy);
            self.submit(Job::InspectStorage);
        }
    }

    pub fn refresh_backups(&mut self) {
        match config::backup::list(&self.path) {
            Ok(entries) => {
                self.backups = entries;
                self.backup_error = None;
            }
            Err(e) => {
                self.backups.clear();
                self.backup_error = Some(format!("读取备份失败 · {e:#}"));
            }
        }
    }
    pub fn read_backup(&self, stamp: &str) -> Result<Config> {
        self.backups
            .iter()
            .find(|backup| backup.stamp == stamp)
            .ok_or_else(|| anyhow::anyhow!("备份不存在"))?
            .read()
    }
    pub fn select_enhancement(&mut self, tab: usize) {
        self.layout_editor = None;
        self.enhance_display.clear();
        self.displays = None;
        if tab != 4 {
            self.clipboard_items.clear();
        }
        self.enhance_tab = Some(tab);
        self.page_scroll.set_offset(Point::default());
        if search::enhancement_module(tab) == Some(ModuleId::ClipboardTools) {
            self.extensions_nav_open = true;
        }
        self.enhance_item = 0;
        self.enhance_slot = 0;
        self.enhance_action = 0;
        self.clear_controls();
        if tab == 4 && self.status.online && self.draft.installed(ModuleId::ClipboardTools) {
            self.submit(Job::FetchClipboard);
        }
    }
    pub fn validation(&self) -> Result<()> {
        config::validate(&self.draft)
    }
    pub fn dirty(&self) -> bool {
        self.saved != self.draft || self.saving.is_some()
    }
    pub fn changes(&self) -> &[config::diff::DiffEntry] {
        self.changes.get_or_init(|| {
            config::diff::compute_diff(
                self.review_origin.as_deref().unwrap_or(&self.saved),
                &self.draft,
            )
        })
    }
    pub fn open_review(&mut self) {
        self.go(6);
        self.reviewing = true;
        self.due = None;
    }
    pub fn review_changes(&mut self, next: Config) -> Result<()> {
        ensure!(!self.reviewing, "请先完成变更检查");
        ensure!(self.conflict.is_none(), "请先选择要保留的配置");
        ensure!(self.save_error.is_none(), "请先重试保存");
        ensure!(next != self.draft, "配置没有变化");
        self.finish_slider();
        self.validation()?;
        let before = Box::new(self.draft.clone());
        self.reset_editor(next);
        self.review_origin = Some(before);
        self.open_review();
        Ok(())
    }
    pub(super) fn cancel_review(&mut self) {
        let before = self
            .review_origin
            .take()
            .map_or_else(|| self.saved.clone(), |cfg| *cfg);
        self.reset_editor(before);
        self.setup_completion_pending = false;
        if self.saved.setup_pending {
            self.setup = Some(Setup::new(&self.saved));
        } else if self.draft != self.saved {
            self.due = Some(Instant::now());
            self.wake.notify();
        }
    }
    pub fn save_draft(&mut self) -> Result<()> {
        self.finish_slider();
        ensure!(self.conflict.is_none(), "请先选择要保留的配置");
        if self.reviewing && self.view != 6 {
            self.open_review();
            return Ok(());
        }
        if self.busy || self.storage_busy || self.saving.is_some() || !self.dirty() {
            return Ok(());
        }
        if let Some(job) = pending_write(
            &self.saved,
            &self.draft,
            self.preview || self.preview_pending > 0,
        )? {
            self.submit(job);
        }
        Ok(())
    }
    pub(super) fn input_error(&self) -> Option<String> {
        if let Some(name) = self.numbers.keys().next() {
            if let Some(error) = self.snap_field_error() {
                return Some(error);
            }
            return Some(format!("{name} 数值无效"));
        }
        if self.active_slider.is_none() && self.draft != self.saved {
            return self.validation().err().map(|error| format!("{error:#}"));
        }
        None
    }
    fn invalidate_draft_views(&mut self) {
        self.editor_revision = self.editor_revision.wrapping_add(1);
        self.import_plan = None;
        self.path_report = None;
        self.path_scan = None;
        self.layout_editor = None;
        self.json_cache = None;
        if self.draft.recording_privacy.is_some() {
            self.clipboard_items.clear();
        }
        self.gesture_choice = None;
        self.changes.take();
        self.app_list.invalidate();
        self.search_cache = None;
        self.gesture_cache = None;
        if let Some(check) = &mut self.controls.input_check {
            check.cached = None;
        }
        if let Some(palette) = &mut self.query {
            palette.reindex(&self.draft);
        }
    }

    pub(super) fn reset_baseline(&mut self, cfg: Config) {
        self.undo_baseline = cfg;
        self.undo_patch = None;
    }

    fn record_change(&mut self, label: String, at: Option<Instant>) {
        let before = std::mem::replace(&mut self.undo_baseline, self.draft.clone());
        let result = self.history.record(
            &before,
            &self.draft,
            label.clone(),
            at,
            self.undo_patch.take(),
        );
        let now = at.unwrap_or_else(Instant::now);
        match result {
            Ok(patch) => {
                self.undo_patch = patch;
                self.after_change(Some(label), now);
            }
            Err(error) => {
                self.after_change(None, now);
                self.error = format!("记录撤销失败 · {error:#}");
            }
        }
    }

    pub(super) fn edit_isolated_rule(
        &mut self,
        app: &str,
        expected: &crate::gesture::resolver::ResolvedRule,
    ) -> Result<()> {
        let (scope, index) = schemes::isolate_rule(&mut self.draft, app, expected)?;
        self.go(4);
        self.gesture_groups_open = false;
        self.open_gesture_rule(scope, Some(index));
        if self.reviewing || self.setup.is_some() {
            self.changed();
        } else if self.draft != self.undo_baseline {
            self.record_change(format!("仅为 {app} 设置手势"), Some(Instant::now()));
            self.history.isolated_rule = Some((scope - 1, index));
        }
        Ok(())
    }

    fn clear_drag_state(&mut self) -> Option<&'static str> {
        self.controls.snap_drag = None;
        self.controls.echo_drag = false;
        self.controls.radial_press = None;
        self.preview_due = None;
        self.active_slider.take()
    }

    pub fn changed(&mut self) {
        self.clear_drag_state();
        if self.draft == self.undo_baseline {
            self.changes.take();
            return;
        }
        if self.reviewing || self.setup.is_some() {
            self.reset_baseline(self.draft.clone());
            self.invalidate_draft_views();
            return;
        }
        let label = describe_change(&self.undo_baseline, &self.draft);
        self.record_change(label, Some(Instant::now()));
    }
    pub(super) fn adjust_slider(
        &mut self,
        key: &'static str,
        value: f32,
        edit: impl FnOnce(&mut Config, f32),
    ) {
        self.preview_edit(key, |config| edit(config, value));
    }
    pub(super) fn preview_edit(&mut self, key: &'static str, edit: impl FnOnce(&mut Config)) {
        if self.active_slider.is_some_and(|active| active != key) {
            self.finish_slider();
        }
        self.active_slider = Some(key);
        edit(&mut self.draft);
        self.controls.inputs.remove(key);
        self.numbers.remove(key);
        self.invalidate_draft_views();
        if self.view == search::BONGOCAT
            && self.draft.modules[&ModuleId::BongoCat]
            && self.status.ready()
            && self.status.supports_changes
            && !self.status.paused
            && !self.reviewing
            && self.preview_due.is_none()
        {
            self.preview_due = Some(Instant::now() + PREVIEW_INTERVAL);
            self.wake.notify();
        }
    }
    pub(super) fn finish_slider(&mut self) {
        let Some(key) = self.clear_drag_state() else {
            return;
        };
        if self.reviewing || self.setup.is_some() {
            self.changed();
            return;
        }
        if self.draft == self.undo_baseline {
            if self.preview || self.preview_pending > 0 {
                self.due = Some(Instant::now());
                self.wake.notify();
            }
            return;
        }
        self.record_change(format!("已更新 {key}"), None);
    }
    fn after_change(&mut self, label: Option<String>, now: Instant) {
        self.reset_idle();
        self.invalidate_draft_views();
        self.error.clear();
        self.close_blocked = false;
        if self.conflict.is_none() {
            self.save_error = None;
        }
        if self.setup.is_none() && !self.reviewing {
            self.due = Some(now + AUTO_SAVE_DELAY);
            self.wake.notify();
            if let Some(label) = label {
                self.last_change_at = Some(now);
                let preserve = self.toast.as_ref().is_some_and(|toast| {
                    !toast.undo
                        && now.saturating_duration_since(toast.since) < Duration::from_millis(120)
                });
                if preserve {
                    if let Some(toast) = &mut self.toast {
                        toast.undo = true;
                    }
                } else {
                    self.toast = Some(Toast {
                        message: label,
                        since: now,
                        undo: true,
                    });
                }
            }
        } else {
            self.due = None;
        }
    }
    pub fn replace_batch(&mut self, cfg: Config, label: impl Into<String>) {
        let before = self.draft.clone();
        self.reset_editor(cfg);
        self.commit_replaced(before, label);
    }
    pub fn commit_replaced(&mut self, before: Config, label: impl Into<String>) {
        if self.reviewing || self.setup.is_some() {
            self.changed();
            return;
        }
        self.reset_baseline(before);
        self.record_change(label.into(), None);
    }
    fn restore_history(&mut self, cfg: Config, message: String, cx: &mut Context<Self>) {
        self.clear_controls();
        self.pet_ui.reset();
        self.pending_global_pack = None;
        if self.draft.gesture.app_groups != cfg.gesture.app_groups && self.trial_app.is_some() {
            self.gesture_scope = Some(0);
            self.choose_template(None);
        }
        self.draft = cfg;
        self.reset_baseline(self.draft.clone());
        self.sync_theme(cx);
        let now = Instant::now();
        self.last_change_at = Some(now);
        self.after_change(None, now);
        self.toast = Some(Toast {
            message,
            since: now,
            undo: false,
        });
    }
    pub(super) fn sync_theme(&mut self, cx: &mut Context<Self>) {
        if self.draft.theme != self.last_theme {
            self.last_theme = self.draft.theme.clone();
            apply_theme(&self.last_theme, cx);
        }
    }
    pub fn undo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy || self.storage_busy || self.setup.is_some() || self.reviewing {
            return false;
        }
        self.finish_slider();
        match self.history.undo(&self.draft) {
            Ok(Some((before, label))) => {
                self.restore_history(before, history_feedback("已撤销", &label), cx)
            }
            Ok(None) => return false,
            Err(error) => self.error = format!("撤销失败 · {error:#}"),
        }
        true
    }
    pub fn redo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy || self.storage_busy || self.setup.is_some() || self.reviewing {
            return false;
        }
        self.finish_slider();
        match self.history.redo(&self.draft) {
            Ok(Some((after, label))) => {
                self.restore_history(after, history_feedback("已重做", &label), cx)
            }
            Ok(None) => return false,
            Err(error) => self.error = format!("重做失败 · {error:#}"),
        }
        true
    }
    pub(crate) fn pet_command(&mut self, command: crate::bongocat::PetCommand) -> Result<()> {
        ensure!(self.status.online, "请先启动常驻核心");
        ensure!(
            self.status.supports_changes,
            "请先更新常驻核心，再使用桌宠控制"
        );
        self.demo(Request::PetCommand(command))
    }
    pub fn demo(&mut self, request: Request) -> Result<()> {
        self.finish_slider();
        ensure!(self.conflict.is_none(), "请先选择要保留的配置");
        self.validation()?;
        ensure!(self.status.online, "请先启动常驻核心");
        ensure!(
            self.status.compatibility_error.is_none(),
            "请先启动兼容版本的常驻核心"
        );
        ensure!(!self.status.paused, "请先恢复常驻核心");
        if !self.dirty() {
            self.submit(Job::Demo(request));
            return Ok(());
        }
        self.submit(Job::Preview(Box::new(self.draft.clone()), Some(request)));
        Ok(())
    }
    pub fn start_practice(&mut self, kind: practice::Kind) -> Result<()> {
        self.finish_slider();
        self.validation()?;
        self.draft.require_installed(kind.module())?;
        let mut cfg = self.draft.clone();
        if kind == practice::Kind::Radial && self.view == 1 && self.setup.is_none() {
            if let Some(name) = &self.pos.profile {
                cfg.radial.pages = cfg.radial.profiles[name].clone();
            }
            for &(page, slot) in &self.pos.parents {
                if let config::RadialItem::SubMenu { pages, .. } =
                    &cfg.radial.pages[page].items[slot]
                {
                    cfg.radial.pages = pages.clone();
                }
            }
            cfg.radial.pages.rotate_left(self.pos.page);
        }
        let monitor = (self.view == 5
            && !self.enhance_display.is_empty()
            && matches!(
                kind,
                practice::Kind::WheelEdge | practice::Kind::HotCorner | practice::Kind::Window
            ))
        .then(|| self.enhance_display.clone());
        self.submit(Job::Practice(kind, Box::new(cfg), monitor));
        Ok(())
    }
    pub(super) fn open_module(&mut self, id: ModuleId) {
        if self.setup.is_some() || !self.draft.installed(id) {
            self.toast("请完成起始配置并确认模块已添加");
            return;
        }
        self.query = None;
        let target = search::module_target(id);
        self.go(target.view());
        if let search::Target::Enhancement { tab, .. } = target {
            self.select_enhancement(tab);
        }
    }

    fn operation_failed(&mut self, operation: Operation, message: String) {
        crate::diagnostics::record(crate::diagnostics::Event::SettingsFailed);
        match operation {
            Operation::Save => {
                if self
                    .saving
                    .take()
                    .is_some_and(|pending| pending.review || pending.setup)
                {
                    self.busy = false;
                }
                self.preview = false;
                self.close_intent.block(&mut self.close_blocked);
                self.due = None;
                self.poll = Instant::now();
                self.saved_revision = None;
                self.toast = None;
                self.save_error = Some(format!("保存失败 · {message}"));
                if self.setup.is_none() {
                    return;
                }
            }
            Operation::Preview => {
                self.preview_pending = self.preview_pending.saturating_sub(1);
                self.preview = false;
            }
            Operation::Exclusive => {
                self.busy = false;
                self.close_intent.pending = false;
            }
            Operation::Other => {}
        }
        self.error = message;
    }

    fn request_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dialog_busy {
            return false;
        }
        self.close_intent.request();
        self.finish_slider();
        if self.maintenance.active() {
            self.maintenance.cancel_active();
            self.wake.notify();
            cx.notify();
            return false;
        }
        if self.setup.is_some()
            && !self.saved.setup_pending
            && !self.busy
            && let Err(error) = self.leave_setup(false)
        {
            self.error = format!("{error:#}");
            self.close_intent.pending = false;
            cx.notify();
            return false;
        }
        if self.reviewing && self.review_origin.is_some() && !self.busy {
            self.cancel_review();
        }
        if self.busy || self.saving.is_some() || self.storage_busy {
            self.close_intent.defer();
            self.wake.notify();
            return false;
        }
        if self.setup.is_some() || self.reviewing {
            return true;
        }
        let job = pending_write(
            &self.saved,
            &self.draft,
            self.preview || self.preview_pending > 0,
        );
        if job.is_err() || (self.dirty() && (self.conflict.is_some() || self.save_error.is_some()))
        {
            self.close_intent.block(&mut self.close_blocked);
            cx.notify();
            return false;
        }
        let Ok(Some(job)) = job else {
            return true;
        };
        self.close_intent.defer();
        self.submit(job);
        cx.notify();
        false
    }

    fn merge_external(&mut self, current: Box<Config>) {
        let merged = merge_draft(
            &self.saved,
            &self.draft,
            &current,
            self.review_origin.as_deref_mut(),
        );
        match merged {
            Ok(merged) => {
                if self.conflict.take().is_some() || merged == *current {
                    self.save_error = None;
                }
                self.saved = *current;
                self.adopt_merged(merged);
            }
            Err(error) => {
                self.close_intent.block(&mut self.close_blocked);
                self.due = None;
                self.toast = None;
                self.conflict = Some(current);
                self.save_error = Some(format!("{error:#}"));
                if self.preview && !self.busy {
                    self.submit(Job::Cancel);
                }
            }
        }
    }

    fn adopt_merged(&mut self, next: Config) {
        if self.draft != next {
            self.history.isolated_rule = None;
            self.draft = next;
            self.invalidate_draft_views();
            self.pet_ui.reset();
            self.clear_controls();
        }
        self.reset_baseline(self.draft.clone());
        self.changes.take();
        if self.draft != self.saved && self.setup.is_none() && !self.reviewing && self.due.is_none()
        {
            self.due = Some(Instant::now() + AUTO_SAVE_DELAY);
        }
    }

    pub(super) fn resolve_conflict(&mut self, prefer_local: bool) -> Result<()> {
        self.finish_slider();
        let Some(current) = &self.conflict else {
            return Ok(());
        };
        let next = config::resolve_changes(&self.saved, &self.draft, current, prefer_local)?;
        config::validate(&next)?;
        if let Some(origin) = self.review_origin.as_mut() {
            **origin = config::resolve_changes(&self.saved, origin, current, false)?;
        }
        self.saved = *self.conflict.take().unwrap();
        self.save_error = None;
        self.close_intent.resume(&mut self.close_blocked);
        self.adopt_merged(next);
        self.wake.notify();
        Ok(())
    }

    fn can_save(&self) -> bool {
        self.setup.is_none()
            && !self.reviewing
            && !self.busy
            && !self.storage_busy
            && self.saving.is_none()
            && self.conflict.is_none()
            && self.save_error.is_none()
    }

    fn sync_pending_changes(&mut self, now: Instant) {
        if !self.can_save() {
            return;
        }
        if self.active_slider.is_some() {
            if self.preview_pending == 0 && self.preview_due.is_some_and(|due| now >= due) {
                self.preview_due = None;
                if self.status.ready()
                    && !self.status.paused
                    && self.status.supports_changes
                    && self.validation().is_ok()
                {
                    self.submit(Job::Preview(Box::new(self.draft.clone()), None));
                }
            }
            return;
        }
        if self.due.is_some_and(|due| due <= now) {
            self.due = None;
            let preview = self.preview || self.preview_pending > 0;
            match pending_write(&self.saved, &self.draft, preview) {
                Ok(Some(job)) => self.submit(job),
                Err(_) if preview => self.submit(Job::Cancel),
                Err(_) | Ok(None) => {}
            }
        }
    }

    pub(super) fn watch_core_start(&mut self) {
        let now = Instant::now();
        self.starting_core = Some(now);
        self.poll = now + Duration::from_millis(250);
        self.wake.notify();
    }

    fn reset_idle(&mut self) {
        self.idle_step = 0;
        let next = Instant::now() + IDLE_BACKOFF[0];
        if self.poll > next {
            self.poll = next;
        }
    }

    pub(super) fn wake_maintenance(&self) {
        self.wake.notify();
    }

    fn poll_interval(step: u8, backgrounded: bool) -> Duration {
        if backgrounded {
            IDLE_BACKGROUND_TICK
        } else {
            IDLE_BACKOFF[usize::from(step).min(IDLE_BACKOFF.len() - 1)]
        }
    }

    // 空闲时按 1.5s→4s→8s 退避，窗口最小化或失焦进一步放宽到 15s；
    // 仅在防抖保存、Toast 淡出、下载进度或等待 Worker 响应时收紧到 70ms。
    // 交互与 Worker 回包都通过 WakeSignal 立即唤醒主线程，无需固定节拍轮询。
    fn wake_delay(&self) -> Duration {
        let now = Instant::now();
        let until_poll = self
            .poll
            .saturating_duration_since(now)
            .max(Duration::from_millis(1));
        let mut delay = if self.busy || self.saving.is_some() {
            IDLE_TICK
        } else {
            Self::poll_interval(self.idle_step, window_backgrounded())
        }
        .min(until_poll);
        let deadline = if self.active_slider.is_some() {
            self.preview_due.filter(|_| self.preview_pending == 0)
        } else {
            self.due
        };
        if self.can_save()
            && let Some(due) = deadline
        {
            let until_due = due
                .saturating_duration_since(now)
                .max(Duration::from_millis(1));
            delay = delay.min(until_due.min(FAST_TICK));
        }
        if self.busy
            || self.storage_busy
            || (self.close_intent.pending && self.maintenance.active())
        {
            delay = delay.min(FAST_TICK);
        }
        if self.maintenance.is_downloading() {
            delay = delay.min(DOWNLOAD_TICK);
        }
        if let Some(toast) = &self.toast {
            let elapsed = toast.since.elapsed();
            if elapsed >= TOAST_FADE_AT {
                delay = delay.min(FAST_TICK);
            } else {
                delay = delay.min(TOAST_FADE_AT - elapsed);
            }
        }
        delay
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self
            .search_cache
            .as_ref()
            .is_some_and(|(_, last_use)| last_use.elapsed() >= Duration::from_secs(60))
        {
            self.search_cache = None;
        }
        if self.maintenance.restart {
            cx.quit();
            return;
        }
        if self.maintenance.sync_download_progress() {
            cx.notify();
        }
        if let Some(toast) = &self.toast {
            let elapsed = toast.since.elapsed();
            if elapsed >= TOAST_FADE_AT {
                if elapsed >= TOAST_LIFETIME {
                    self.toast = None;
                }
                cx.notify();
            }
        }
        let active = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() };
        if !active.is_invalid()
            && !self.busy
            && let Some(id) = take_module(active)
        {
            self.open_module(id);
            cx.notify();
        }
        let mut redraw = false;
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Legacy {
                    running,
                    config,
                    issue,
                } => {
                    if self.legacy_running == running
                        && self.legacy == config
                        && self.legacy_error == issue
                    {
                        continue;
                    }
                    self.legacy_running = running;
                    self.legacy = config;
                    self.legacy_error = issue;
                    redraw = true;
                }
                Event::Status(status) => {
                    if status.online {
                        self.core_issue = None;
                        self.starting_core = None;
                    } else if self.status.online {
                        self.core_issue = Some("常驻核心连接已断开，可在左下角重新启动".into());
                    } else if self
                        .starting_core
                        .is_some_and(|start| start.elapsed() >= Duration::from_secs(10))
                    {
                        self.starting_core = None;
                        self.core_issue = Some("常驻核心启动超时，请检查配置后重试".into());
                        redraw = true;
                    }
                    let switches_changed = status.ready()
                        && !status.supports_changes
                        && self.saving.is_none()
                        && self.active_slider.is_none()
                        && status.module_switches.iter().any(|(id, enabled)| {
                            self.saved.installed(*id) && self.saved.modules.get(id) != Some(enabled)
                        });
                    if status == self.status && !switches_changed {
                        continue;
                    }
                    if self.status.compatibility_error.as_ref() == Some(&self.error) {
                        self.error.clear();
                    }
                    if !status.ready() {
                        self.pause_menu = false;
                        self.preview = false;
                        self.saved_revision = None;
                        self.clipboard_items.clear();
                    } else if switches_changed {
                        let mut current = self.saved.clone();
                        merge_switches(&self.saved.modules, &mut current, &status.module_switches);
                        self.merge_external(Box::new(current));
                    }
                    if status.ready() && !self.status.ready() && self.dirty() && !self.busy {
                        self.due = Some(Instant::now());
                    }
                    self.status = status;
                    redraw = true;
                }
                Event::External(revision, current) => {
                    if self.active_slider.is_some() || self.saving.is_some() || self.setup.is_some()
                    {
                        self.saved_revision = None;
                        continue;
                    }
                    self.saved_revision = Some(revision);
                    self.merge_external(current);
                    redraw = true;
                }
                Event::Clipboard(items) => {
                    if self.draft.installed(ModuleId::ClipboardTools)
                        && self.draft.recording_privacy.is_none()
                        && self.clipboard_items != items
                    {
                        self.clipboard_items = items;
                        redraw = true;
                    }
                }
                Event::Practiced(ratio) => {
                    self.busy = false;
                    if let Some(value) = ratio {
                        self.draft.pointer.fast_move_ratio = value;
                        self.draft.pointer.fast_move_enabled = true;
                        self.clear_controls();
                        if let Some(wizard) = &mut self.setup {
                            wizard.calibrated = true;
                        }
                        self.toast(format!("快甩阈值已调整为 {:.0}%", value * 100.));
                    }
                    if ratio.is_some() {
                        self.changed();
                    }
                    self.poll = Instant::now();
                    redraw = true;
                }
                Event::VolumeOutput(output) => {
                    self.toast(output);
                    redraw = true;
                }
                Event::Preview => {
                    self.preview_pending = self.preview_pending.saturating_sub(1);
                    self.preview = true;
                    if self.active_slider.is_none() && self.due.is_none() && self.saving.is_none() {
                        if self.can_save() {
                            self.due = Some(Instant::now() + AUTO_SAVE_DELAY);
                        } else if !self.busy {
                            self.submit(Job::Cancel);
                        }
                    }
                    redraw = true;
                }
                Event::Saved(cfg) => {
                    let pending = self.saving.take().expect("收到未提交的保存回执");
                    let setup_completed = self.setup_completion_pending
                        && !cfg.setup_pending
                        && (pending.setup || pending.review);
                    self.preview = false;
                    self.save_error = None;
                    self.close_intent.resume(&mut self.close_blocked);
                    if pending.setup || pending.review {
                        self.busy = false;
                        self.reviewing = false;
                        if let Some(origin) = self.review_origin.take()
                            && let Err(error) = self.history.push(
                                &origin,
                                &pending.submitted,
                                "批量更改".into(),
                                None,
                            )
                        {
                            self.error = format!("记录撤销失败 · {error:#}");
                        }
                    }
                    self.changes.take();
                    if pending.setup && !cfg.setup_pending {
                        self.saved = *cfg;
                        self.setup = None;
                        self.replace(self.saved.clone());
                        self.go(0);
                    } else if cfg == pending.submitted {
                        self.saved = *cfg;
                    } else {
                        self.finish_slider();
                        self.saved = *pending.submitted;
                        self.merge_external(cfg);
                    }
                    if setup_completed {
                        self.setup_completion_pending = false;
                        self.show_setup_completion = true;
                        self.go(0);
                    }
                    if self.view == 6 && self.preference_tab == PreferenceTab::Data {
                        self.refresh_backups();
                    }
                    self.poll = Instant::now();
                    if self.can_save() && self.draft != self.saved && self.due.is_none() {
                        self.due = Some(Instant::now() + AUTO_SAVE_DELAY);
                    }
                    redraw = true;
                }
                Event::Loaded(cfg) => {
                    self.finish_slider();
                    self.preview = false;
                    self.saved_revision = None;
                    self.save_error = None;
                    self.close_intent.resume(&mut self.close_blocked);
                    self.busy = false;
                    self.error.clear();
                    self.merge_external(cfg);
                    self.refresh_backups();
                    redraw = true;
                }
                Event::Storage(info) => {
                    if self.storage.as_ref() != Some(&info) {
                        self.storage = Some(info);
                        redraw = true;
                    }
                }
                Event::StorageFailed(message) => {
                    self.close_intent.pending = false;
                    self.storage_busy = false;
                    self.storage_error = Some(message);
                    redraw = true;
                }
                Event::StorageMigrated {
                    report,
                    mode,
                    config,
                    core_error,
                } => {
                    let root = report.new_root.clone();
                    self.finish_slider();
                    self.history.switch_storage(mode);
                    self.path = report.new_config_path;
                    self.saved_revision = None;
                    self.merge_external(config);
                    self.refresh_backups();
                    self.storage = None;
                    self.storage_target = None;
                    self.storage_reset = false;
                    self.storage_busy = false;
                    self.storage_error = core_error;
                    self.maintenance.reload();
                    self.submit(Job::InspectStorage);
                    self.toast(format!("已切换数据目录至 {}", root.display()));
                    redraw = true;
                }
                Event::CacheCleared(freed) => {
                    self.storage_busy = false;
                    self.storage_error = None;
                    self.submit(Job::InspectStorage);
                    self.toast(if freed == 0 {
                        "缓存已为空".to_string()
                    } else {
                        format!("已清理缓存 · {}", maintenance::format_bytes(freed))
                    });
                    redraw = true;
                }
                Event::Cancelled => {
                    self.preview = false;
                    self.busy = false;
                    redraw = true;
                }
                Event::Error(operation, error) => {
                    self.operation_failed(operation, error);
                    redraw = true;
                }
            }
        }
        if redraw {
            cx.notify();
        }
        if self.close_intent.should_retry(self.close_blocked)
            && !self.maintenance.active()
            && !self.busy
            && self.saving.is_none()
            && !self.storage_busy
        {
            if self.request_close(cx) {
                cx.quit();
            }
            return;
        }
        if self.draft.theme != self.last_theme {
            self.last_theme = self.draft.theme.clone();
            apply_theme(&self.last_theme, cx);
            cx.notify();
        }
        if !self.busy && self.saving.is_none() && Instant::now() >= self.poll {
            let backgrounded = window_backgrounded();
            if self.was_backgrounded && !backgrounded {
                self.idle_step = 0;
                if self.view == search::ABOUT {
                    let status = startup::inspect(&self.path);
                    if self.maintenance.startup != status {
                        self.maintenance.startup = status;
                        cx.notify();
                    }
                }
            }
            self.was_backgrounded = backgrounded;
            if self.draft.theme.appearance == config::ThemeAppearance::System
                && crate::theme::system_is_dark() != cx.theme().is_dark()
            {
                apply_theme(&self.draft.theme, cx);
                cx.notify();
            }
            let now = Instant::now();
            self.poll = now
                + if self.starting_core.is_some() {
                    Duration::from_millis(500)
                } else {
                    Self::poll_interval(self.idle_step, backgrounded)
                };
            if !backgrounded {
                self.idle_step = self.idle_step.saturating_add(1).min(2);
            }
            if !backgrounded && self.maintenance.refresh(self.view == search::ABOUT) {
                cx.notify();
            }
            self.submit(Job::Poll(self.saved_revision));
            if self.status.ready()
                && self.view == 5
                && self.enhance_tab == Some(4)
                && self.draft.installed(ModuleId::ClipboardTools)
            {
                self.submit(Job::FetchClipboard);
            }
        }
        self.sync_pending_changes(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CloseIntent, Config, Event, History, Job, ModuleId, Settings, Status, StorageSwitchMode,
        check_core, compatibility_error, describe_change, history_feedback, merge_draft,
        merge_switches, pending_write, save_changes,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn isolated_gesture_preserves_peers_and_undo_restores_inheritance() -> anyhow::Result<()> {
        use crate::config::{Action, GestureAppGroup};
        use crate::gesture::resolver;
        for shared in [false, true] {
            let mut original = Config::default();
            let left = original
                .gesture
                .global_rules
                .iter()
                .find(|rule| rule.sign == "LEFT")
                .unwrap()
                .clone();
            let mut disabled = left.clone();
            disabled.valid = false;
            disabled.name = "保留草稿".into();
            let mut rules = vec![disabled.clone()];
            if shared {
                rules.push(left.clone());
            }
            original.gesture.app_groups.push(GestureAppGroup {
                name: "浏览器".into(),
                match_apps: vec!["msedge.exe".into(), "chrome.exe".into()],
                ignore_global: shared,
                rules,
            });
            let mut isolated = original.clone();
            let binding = &resolver::configured(&original, "msedge.exe")["LEFT"];
            let (scope, index) =
                crate::settings::schemes::isolate_rule(&mut isolated, "MSEDGE.EXE", binding)?;
            let mut history = History::default();
            let now = Instant::now();
            history.push(&original, &isolated, "拆分".into(), Some(now))?;
            history.isolated_rule = Some((scope - 1, index));
            let mut edited = isolated.clone();
            let group = &mut edited.gesture.app_groups[scope - 1];
            assert_eq!(group.match_apps, ["msedge.exe"]);
            assert_eq!(group.ignore_global, shared);
            assert_eq!(group.rules[0], disabled);
            group.rules[index].actions = vec![Action::SendKeys {
                keys: "Ctrl+W".into(),
            }];
            history.push(
                &isolated,
                &edited,
                "编辑".into(),
                Some(now + Duration::from_secs(5)),
            )?;
            assert_eq!(
                resolver::configured(&edited, "chrome.exe")["LEFT"].rule,
                left
            );
            assert_ne!(
                resolver::configured(&edited, "msedge.exe")["LEFT"].rule,
                left
            );
            assert!(history.undo(&edited)?.unwrap().0 == original);
            assert!(history.redo(&original)?.unwrap().0 == edited);
            let before = edited.clone();
            assert!(
                crate::settings::schemes::isolate_rule(&mut edited, "msedge.exe", binding).is_err()
            );
            assert!(edited == before);
        }
        Ok(())
    }

    #[test]
    fn close_intent_resumes_after_failed_save_is_corrected() {
        let mut intent = CloseIntent::default();
        let mut blocked = false;

        intent.request();
        assert!(intent.should_retry(blocked));
        intent.block(&mut blocked);
        assert!(blocked);
        assert!(!intent.should_retry(blocked));

        intent.resume(&mut blocked);
        assert!(!blocked);
        assert!(intent.should_retry(blocked));
        intent.defer();
        assert!(intent.should_retry(blocked));
    }

    #[test]
    fn close_intent_stays_blocked_until_conflict_resolution() {
        let mut intent = CloseIntent::default();
        let mut blocked = false;

        intent.request();
        intent.block(&mut blocked);
        assert!(!intent.should_retry(blocked));

        intent.resume(&mut blocked);
        assert!(intent.should_retry(blocked));
    }

    #[test]
    fn core_must_use_the_settings_config() {
        let path = std::path::Path::new(r"D:\Tools\MouseInc-X.json");
        let version = env!("CARGO_PKG_VERSION");
        assert!(super::connection_error(version, path, r"d:\tools\MouseInc-X.json").is_none());
        assert!(super::connection_error(version, path, r"D:\Preview\MouseInc-X.json").is_some());
    }

    #[test]
    fn version_gate_accepts_supported_cores_and_rejects_legacy_cores() {
        assert!(compatibility_error("0.0.9").is_some());
        assert!(compatibility_error("0.1.0-rc.1").is_some());
        assert!(compatibility_error("0.2.0-rc.1").is_some());
        assert!(compatibility_error("0.11.0-rc.1").is_some());
        assert!(compatibility_error("unknown").is_some());
        assert!(compatibility_error("0.1.0").is_none());
        assert!(compatibility_error("0.1.1").is_none());
        assert!(compatibility_error("0.2.0").is_none());
        assert!(compatibility_error("0.9.1").is_none());
        assert!(compatibility_error("0.10.0").is_none());
        assert!(compatibility_error("0.11.0").is_none());
        assert!(compatibility_error("0.14.0").is_none());
        assert!(compatibility_error(env!("CARGO_PKG_VERSION")).is_none());
    }

    #[test]
    fn old_core_rejects_new_options_only_when_used() -> anyhow::Result<()> {
        let mut status = Status::default();
        let mut draft = Config::default();
        check_core(&status, &draft)?;
        draft.wheel_edge.volume.cold_start_ms = 80;
        assert!(check_core(&status, &draft).is_err());
        draft.wheel_edge.volume.cold_start_ms = 0;
        draft.pet.mirror = !draft.pet.mirror;
        assert!(check_core(&status, &draft).is_err());
        status.supports_changes = true;
        check_core(&status, &draft)
    }

    #[test]
    fn flush_before_close_or_after_preview_only_commits_valid_changes() -> anyhow::Result<()> {
        let saved = Config::default();
        let mut draft = saved.clone();
        assert!(pending_write(&saved, &draft, false)?.is_none());
        draft.pointer.max_scale = 3.;
        for preview in [false, true] {
            assert!(
                matches!(pending_write(&saved, &draft, preview)?, Some(Job::Save(cfg)) if *cfg == draft)
            );
        }
        draft.pointer.max_scale = saved.pointer.max_scale;
        assert!(matches!(
            pending_write(&saved, &draft, true)?,
            Some(Job::Cancel)
        ));
        draft.pointer.max_scale = 0.;
        assert!(pending_write(&saved, &draft, true).is_err());
        Ok(())
    }

    #[test]
    fn separate_slider_releases_are_separate_undo_steps() -> anyhow::Result<()> {
        let first = Config::default();
        let mut second = first.clone();
        second.pointer.max_scale = 3.;
        let mut third = second.clone();
        third.pointer.max_scale = 4.;
        let mut history = History::default();
        history.push(&first, &second, "最大倍率".into(), None)?;
        history.push(&second, &third, "最大倍率".into(), None)?;
        assert!(history.undo(&third)?.unwrap().0 == second);
        assert!(history.undo(&second)?.unwrap().0 == first);
        Ok(())
    }

    #[test]
    fn switching_to_an_existing_config_isolates_undo_and_redo() -> anyhow::Result<()> {
        let first = Config::default();
        let mut second = first.clone();
        second.pointer.max_scale = 3.;
        let mut third = second.clone();
        third.pointer.max_scale = 4.;
        let mut history = History::default();
        history.push(&first, &second, "最大倍率".into(), None)?;
        history.push(&second, &third, "最大倍率".into(), None)?;
        assert!(history.undo(&third)?.unwrap().0 == second);
        history.switch_storage(StorageSwitchMode::MigrateExisting);
        assert!(history.can_undo());
        assert_eq!(history.redo.len(), 1);
        history.switch_storage(StorageSwitchMode::UseExisting);
        assert!(history.undo(&second)?.is_none());
        assert!(history.redo(&second)?.is_none());
        Ok(())
    }

    #[test]
    fn reload_merges_a_failed_save_and_preserves_the_review_origin() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("MouseInc-X.json");
        let saved = Config::default();
        let mut draft = saved.clone();
        draft.pointer.max_scale = 3.;
        let mut external = saved.clone();
        external.pet.scale_percent = 145;
        crate::config::save(&path, &external)?;
        assert!(crate::config::save_checked(&path, &saved, &draft).is_err());
        let loaded = crate::config::load(&path)?;
        let mut origin = saved.clone();
        let next = merge_draft(&saved, &draft, &loaded, Some(&mut origin))?;
        assert!(origin == external);
        assert_eq!(next.pointer.max_scale, 3.);
        assert_eq!(next.pet.scale_percent, 145);
        assert!(matches!(
            pending_write(&loaded, &next, false)?,
            Some(Job::Save(_))
        ));
        crate::config::save_checked(&path, &loaded, &next)?;
        assert!(crate::config::load(&path)? == next);

        external.pointer.max_scale = 4.;
        assert!(merge_draft(&saved, &draft, &external, Some(&mut origin)).is_err());
        assert!(origin == loaded);
        Ok(())
    }

    #[test]
    fn save_receipt_keeps_external_changes_and_edits_during_save() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("MouseInc-X.json");
        let base = Config::default();
        let mut external = base.clone();
        external.set_enabled(ModuleId::MouseGesture, true)?;
        crate::config::save(&path, &external)?;
        let mut submitted = base.clone();
        submitted.pointer.max_scale = 3.;
        let mut draft = submitted.clone();
        draft.pointer.max_scale = 4.;
        let Event::Saved(saved) = save_changes(
            None,
            &path,
            Box::new(base),
            Box::new(submitted.clone()),
            false,
        )?
        else {
            panic!("缺少保存回执");
        };
        assert_eq!(saved.pointer.max_scale, 3.);
        assert!(saved.modules[&ModuleId::MouseGesture]);
        let next = crate::config::merge_changes(&submitted, &draft, &saved)?;
        assert_eq!(next.pointer.max_scale, 4.);
        assert!(next.modules[&ModuleId::MouseGesture]);
        save_changes(None, &path, saved, Box::new(next.clone()), false)?;
        assert!(crate::config::load(&path)? == next);
        Ok(())
    }

    #[test]
    fn undo_and_redo_preserve_external_edits_and_refuse_conflicts() -> anyhow::Result<()> {
        let before = Config::default();
        let mut after = before.clone();
        after.pet.scale_percent = 145;
        let mut history = History::default();
        history.push(&before, &after, "桌宠大小".into(), None)?;
        let mut current = after;
        current.set_enabled(ModuleId::MouseGesture, true)?;
        let (undone, _) = history.undo(&current)?.unwrap();
        assert!(undone.modules[&ModuleId::MouseGesture]);
        assert_eq!(undone.pet.scale_percent, before.pet.scale_percent);
        let (mut redone, _) = history.redo(&undone)?.unwrap();
        assert!(redone == current);
        redone.pet.scale_percent = 240;
        assert!(history.undo(&redone).is_err());
        assert!(history.can_undo());
        assert!(history.redo.is_empty());
        Ok(())
    }

    #[test]
    fn undoing_rule_removal_keeps_external_edits_and_original_order() -> anyhow::Result<()> {
        let before = Config::default();
        let mut after = before.clone();
        after.gesture.global_rules.remove(1);

        let mut history = History::default();
        history.push(&before, &after, "删除手势".into(), None)?;
        let mut current = after;
        current.gesture.global_rules[0].name = "外部名称".into();

        let (undone, _) = history.undo(&current)?.unwrap();
        let mut expected = before;
        expected.gesture.global_rules[0].name = "外部名称".into();
        assert_eq!(undone.gesture.global_rules, expected.gesture.global_rules);

        let (redone, _) = history.redo(&undone)?.unwrap();
        assert!(redone == current);
        Ok(())
    }

    #[test]
    fn tray_updates_preserve_local_module_edits_and_uninstalls() -> anyhow::Result<()> {
        let mut draft = Config::default();
        let baseline = draft.modules.clone();
        draft.set_enabled(ModuleId::LiveEcho, true)?;
        draft.set_installed(ModuleId::SelectionBar, false)?;
        draft.gesture.sensitive = 73;
        let mut latest = baseline.clone();
        latest.insert(ModuleId::MouseGesture, true);
        latest.insert(ModuleId::SelectionBar, true);
        merge_switches(&baseline, &mut draft, &latest);
        assert!(draft.modules[&ModuleId::MouseGesture]);
        assert!(draft.modules[&ModuleId::LiveEcho]);
        assert!(!draft.modules[&ModuleId::SelectionBar]);
        assert_eq!(draft.gesture.sensitive, 73);
        crate::config::validate(&draft)
    }
    #[test]
    fn history_feedback_names_the_change_without_repeating_the_status() {
        assert_eq!(
            history_feedback("已撤销", "已更新 分屏行高"),
            "已撤销 · 分屏行高"
        );
        assert_eq!(
            history_feedback("已重做", "已开启 鼠标手势"),
            "已重做 · 开启 鼠标手势"
        );
        let mut search = Config::default();
        search.drag_tools.local_only = false;
        let mut copy = search.clone();
        copy.drag_tools.local_only = true;
        assert_eq!(
            history_feedback("已撤销", &describe_change(&search, &copy)),
            "已撤销 · 划词工具栏 · 仅复制"
        );
        assert_eq!(describe_change(&copy, &search), "划词工具栏 · 复制和搜索");
    }

    #[test]
    fn history_describes_changes_merges_typing_and_round_trips_redo() {
        let base = Config::default();
        let mut toggled = base.clone();
        toggled.set_enabled(ModuleId::MouseGesture, true).unwrap();
        assert_eq!(describe_change(&base, &toggled), "已开启 鼠标手势");

        let mut themed = toggled.clone();
        themed.theme.preset = crate::config::ThemePreset::Tactile;
        assert_eq!(describe_change(&toggled, &themed), "已切换主题 素陶暖");
        let mut appearance = themed.clone();
        appearance.theme.appearance = crate::config::ThemeAppearance::Dark;
        assert_eq!(describe_change(&themed, &appearance), "已切换为 深色");
        let mut scenarised = appearance.clone();
        if let Some(rule) = scenarised.app_profiles.values_mut().next() {
            rule.scenario = Some("工作".into());
        }
        assert_eq!(
            describe_change(&appearance, &scenarised),
            "已切换到 工作场景"
        );
        let mut manual = scenarised.clone();
        if let Some(rule) = manual.app_profiles.values_mut().next() {
            rule.scenario = None;
        }
        assert_eq!(describe_change(&scenarised, &manual), "已切换为手动场景");
        let mut scaled = appearance.clone();
        scaled.pointer.max_scale = 3.0;
        assert_eq!(describe_change(&appearance, &scaled), "已更新 最大倍率");
        let mut added = base.clone();
        added
            .set_installed(ModuleId::ClipboardTools, false)
            .unwrap();
        assert_eq!(describe_change(&base, &added), "已移除 剪贴板历史");
        assert_eq!(describe_change(&added, &base), "已添加 剪贴板历史");

        let t0 = Instant::now();
        let mut history = History::default();
        let first = base.clone();
        let mut second = first.clone();
        second.pointer.max_scale = 3.0;
        let mut third = second.clone();
        third.pointer.max_scale = 3.5;
        history
            .push(&first, &second, "已更新 最大倍率".into(), Some(t0))
            .unwrap();
        history
            .push(
                &second,
                &third,
                "已更新 最大倍率".into(),
                Some(t0 + Duration::from_millis(120)),
            )
            .unwrap();
        assert_eq!(history.undo.len(), 1);
        let (entry_before, entry_after) = history.entry_configs(0).unwrap();
        assert!(entry_before == first);
        assert!(entry_after == third);

        history
            .push(
                &third,
                &toggled,
                "已开启 鼠标手势".into(),
                Some(t0 + Duration::from_secs(1)),
            )
            .unwrap();
        assert_eq!(history.undo.len(), 2);
        let (undone, _) = history.undo(&toggled).unwrap().unwrap();
        assert!(undone == third);
        assert_eq!(history.undo.len(), 1);
        assert_eq!(history.redo.len(), 1);
        let (undone, _) = history.undo(&undone).unwrap().unwrap();
        assert!(undone == first);
        let (redone, _) = history.redo(&undone).unwrap().unwrap();
        assert!(redone == third);
        assert_eq!(history.undo.len(), 1);
        assert_eq!(history.redo.len(), 1);

        // 新改动会清空重做分支。
        history
            .push(
                &first,
                &added,
                "已移除 剪贴板历史".into(),
                Some(t0 + Duration::from_secs(2)),
            )
            .unwrap();
        assert!(history.redo.is_empty());
    }

    #[test]
    fn history_is_bounded_to_thirty_steps() {
        let base = Config::default();
        let mut history = History::default();
        let mut current = base;
        let t0 = Instant::now();
        for i in 0..40 {
            let mut next = current.clone();
            next.pointer.max_scale = i as f32 + 1.0;
            history
                .push(
                    &current,
                    &next,
                    format!("step {i}"),
                    Some(t0 + Duration::from_secs(i + 1)),
                )
                .unwrap();
            current = next;
        }
        assert_eq!(history.undo.len(), 30);
        assert_eq!(history.undo.first().unwrap().label, "step 10");
        assert_eq!(history.undo.last().unwrap().label, "step 39");
        for _ in 0..30 {
            current = history.undo(&current).unwrap().unwrap().0;
        }
        assert!(history.undo(&current).unwrap().is_none());
        assert_eq!(history.redo.len(), 30);
    }

    #[test]
    fn large_rules_history_edits_only_the_selected_row() -> anyhow::Result<()> {
        let mut current = Config::default();
        current.gesture.global_rules = (0..1000)
            .map(|index| crate::config::GestureRule {
                name: format!("窗口 {index}"),
                sign: format!("GESTURE-{index}"),
                valid: true,
                actions: vec![crate::config::Action::SendKeys {
                    keys: "Ctrl+C".into(),
                }],
            })
            .collect();
        let original = current.clone();
        let mut history = History::default();
        let mut previous = None;
        let started = Instant::now();
        for index in 0..30 {
            let mut next = current.clone();
            next.gesture.global_rules[520].name = format!("新名称 {index}");
            previous = history.record(&current, &next, "编辑手势".into(), None, previous)?;
            current = next;
        }
        let elapsed = started.elapsed();
        let estimated = history.estimated_bytes();
        eprintln!("history: 1000 rules x 30 edits {elapsed:?}, estimated {estimated} bytes");
        assert_eq!(history.undo.len(), 30);
        assert!(estimated < serde_json::to_vec(&original)?.len() * 2);
        let (first, _) = history.entry_configs(0)?;
        assert!(first == original);
        let latest = history.undo(&current)?.unwrap().0;
        assert_eq!(latest.gesture.global_rules[520].name, "新名称 28");
        assert!(history.redo(&latest)?.unwrap().0 == current);
        Ok(())
    }

    #[test]
    fn history_patches_stay_compact_and_round_trip_every_step() -> anyhow::Result<()> {
        let base = Config::default();
        let mut history = History::default();
        let mut states = vec![base.clone()];
        let mut current = base.clone();
        for i in 0..30 {
            let mut next = current.clone();
            next.pointer.max_scale = 1.5 + i as f32 * 0.1;
            if i % 7 == 0 {
                next.theme.preset = if i % 14 == 0 {
                    crate::config::ThemePreset::Tactile
                } else {
                    crate::config::ThemePreset::Fluent
                };
            }
            history.push(
                &current,
                &next,
                format!("step {i}"),
                Some(Instant::now() + Duration::from_secs(i + 1)),
            )?;
            states.push(next.clone());
            current = next;
        }
        assert_eq!(history.undo.len(), 30);
        let check = |actual: &Config, expected: &Config, at: &str| {
            assert_eq!(
                serde_json::to_value(actual).unwrap(),
                serde_json::to_value(expected).unwrap(),
                "{at}"
            );
        };
        for (offset, (previous, state)) in states[..30].iter().zip(&states[1..=30]).enumerate() {
            let i = offset + 1;
            let (before, after) = history.entry_configs(i - 1)?;
            check(&before, previous, "before");
            check(&after, state, "after");
        }
        let mut restored = states[30].clone();
        for i in (0..30).rev() {
            let (next, _) = history.undo(&restored)?.unwrap();
            check(&next, &states[i], "undo");
            restored = next;
        }
        assert!(history.undo(&restored)?.is_none());
        for state in &states[1..=30] {
            let (next, _) = history.redo(&restored)?.unwrap();
            check(&next, state, "redo");
            restored = next;
        }
        let full_snapshot_bytes = serde_json::to_vec(&base)?.len() * 2 * 30;
        let patch_bytes = history.estimated_bytes();
        assert!(
            patch_bytes * 10 < full_snapshot_bytes,
            "补丁撤销栈 {patch_bytes} 字节，应远小于 60 份完整快照 {full_snapshot_bytes} 字节"
        );
        Ok(())
    }

    #[test]
    fn array_patches_round_trip_nested_edits_splices_and_reorders() -> anyhow::Result<()> {
        use serde_json::json;
        let base = json!({"rules": [{"keys": [0, 1]}, {"keys": [2, 3]}, {"keys": [4, 5]}]});
        for next in [
            json!({"rules": []}),
            json!({"rules": [{"keys": [2, 3]}, {"keys": [4, 5]}]}),
            json!({"rules": [{"keys": [0, 1]}, {"keys": [4, 5]}]}),
            json!({"rules": [{"keys": [0, 1]}, {"keys": [2, 3]}]}),
            json!({"rules": [{"keys": [4, 5]}, {"keys": [2, 3]}, {"keys": [0, 1]}]}),
            json!({"rules": [{"keys": [0, 1]}, {"keys": [2, 6, 3]}, {"extra": true}]}),
        ] {
            let mut updated = base.clone();
            super::apply_value(&mut updated, &super::diff_value(&base, &next))?;
            assert_eq!(updated, next);
            super::apply_value(&mut updated, &super::diff_value(&next, &base))?;
            assert_eq!(updated, base);
        }
        Ok(())
    }

    #[test]
    fn history_patch_round_trips_added_and_removed_fields() -> anyhow::Result<()> {
        let base = Config::default();
        let mut mid = base.clone();
        mid.theme.accent_color = Some(crate::config::AccentColor::Blue);
        mid.pointer.excluded_apps.push("game.exe".into());
        mid.set_enabled(ModuleId::LiveEcho, true)?;
        let mut next = mid.clone();
        next.theme.accent_color = None;
        next.pointer.excluded_apps.clear();
        next.set_installed(ModuleId::ClipboardTools, false)?;
        let mut history = History::default();
        history.push(&base, &mid, "一步".into(), None)?;
        history.push(&mid, &next, "二步".into(), None)?;
        let check = |actual: &Config, expected: &Config, at: &str| {
            assert_eq!(
                serde_json::to_value(actual).unwrap(),
                serde_json::to_value(expected).unwrap(),
                "{at}"
            );
        };
        let (before, after) = history.entry_configs(0)?;
        check(&before, &base, "before 0");
        check(&after, &mid, "after 0");
        let (before, after) = history.entry_configs(1)?;
        check(&before, &mid, "before 1");
        check(&after, &next, "after 1");
        let (first, _) = history.undo(&next)?.unwrap();
        check(&first, &mid, "undo 1");
        let (second, _) = history.undo(&first)?.unwrap();
        check(&second, &base, "undo 2");
        let (redone, _) = history.redo(&second)?.unwrap();
        check(&redone, &mid, "redo");
        Ok(())
    }

    #[test]
    fn scenario_commands_switch_global_modules_and_round_trip_history() -> anyhow::Result<()> {
        let mut cfg = Config::default();
        cfg.set_enabled(ModuleId::PointerLocator, false)?;
        cfg.set_enabled(ModuleId::RadialMenu, true)?;
        cfg.set_enabled(ModuleId::MouseGesture, false)?;
        cfg.set_enabled(ModuleId::Hotkeys, false)?;
        let initial = cfg.clone();
        cfg.scenarios.insert(
            "会议".into(),
            [
                (ModuleId::PointerLocator, false),
                (ModuleId::RadialMenu, true),
                (ModuleId::MouseGesture, true),
            ]
            .into_iter()
            .collect(),
        );

        let crate::search::Command::Scenario(recording) =
            crate::search::Command::Scenario("录屏".into())
        else {
            unreachable!("场景命令构造失败");
        };
        Settings::apply_named_scenario(&mut cfg, &recording)?;
        assert!(cfg.modules[&ModuleId::PointerLocator]);
        assert!(!cfg.modules[&ModuleId::RadialMenu]);
        assert!(!cfg.modules[&ModuleId::Hotkeys]);
        let recording_state = cfg.clone();

        let crate::search::Command::Scenario(meeting) =
            crate::search::Command::Scenario("会议".into())
        else {
            unreachable!("场景命令构造失败");
        };
        Settings::apply_named_scenario(&mut cfg, &meeting)?;
        assert!(!cfg.modules[&ModuleId::PointerLocator]);
        assert!(cfg.modules[&ModuleId::RadialMenu]);
        assert!(cfg.modules[&ModuleId::MouseGesture]);
        let meeting_state = cfg.clone();

        assert!(Settings::apply_named_scenario(&mut cfg, "不存在").is_err());
        assert!(cfg == meeting_state);

        let mut history = History::default();
        history.push(
            &initial,
            &recording_state,
            format!("已应用「{recording}」场景"),
            None,
        )?;
        history.push(
            &recording_state,
            &meeting_state,
            format!("已应用「{meeting}」场景"),
            None,
        )?;

        let (undone, _) = history.undo(&meeting_state)?.unwrap();
        assert!(undone == recording_state);
        let (restored, _) = history.undo(&undone)?.unwrap();
        assert!(restored == initial);
        let (redone, _) = history.redo(&restored)?.unwrap();
        assert!(redone == recording_state);
        let (redone, _) = history.redo(&redone)?.unwrap();
        assert!(redone == meeting_state);
        assert!(history.redo(&redone)?.is_none());
        Ok(())
    }

    #[test]
    fn idle_backoff_grows_and_relaxes_in_background() {
        assert_eq!(
            Settings::poll_interval(0, false),
            Duration::from_millis(1500)
        );
        assert_eq!(
            Settings::poll_interval(1, false),
            Duration::from_millis(4000)
        );
        assert_eq!(
            Settings::poll_interval(2, false),
            Duration::from_millis(8000)
        );
        assert_eq!(
            Settings::poll_interval(9, false),
            Duration::from_millis(8000)
        );
        assert!(Settings::poll_interval(0, true) >= Duration::from_secs(15));
        assert!(Settings::poll_interval(2, true) > Settings::poll_interval(2, false));
    }
}
