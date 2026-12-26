//! 暂存舱的内存模型：只保存路径、链接或文本引用，不复制原文件。
use super::relocate::Change;
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use url::Url;

/// 单次拖入最多展开 128 个文件，暂存舱上限 64 条，避免拖入整个磁盘目录撑爆内存。
pub(super) const MAX_ITEMS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ItemKind {
    File(PathBuf),
    Link(Url),
    Text(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Files,
    Links,
    Text,
}

impl Filter {
    pub const CHOICES: [Self; 4] = [Self::All, Self::Files, Self::Links, Self::Text];

    pub const fn content_mask(self) -> u8 {
        match self {
            Self::Files => 1,
            Self::Links => 2,
            Self::Text => 4,
            Self::All => 0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Files => "文件",
            Self::Links => "链接",
            Self::Text => "文本",
        }
    }
}

fn starts_with_non_http_uri(value: &str) -> bool {
    if value.starts_with("\\\\") {
        return true;
    }
    let first_token = value.split_whitespace().next().unwrap_or(value);
    if let Some((scheme, _)) = first_token.split_once("://") {
        let valid_scheme = !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        if valid_scheme
            && !scheme.eq_ignore_ascii_case("http")
            && !scheme.eq_ignore_ascii_case("https")
        {
            return true;
        }
    }
    let lower = first_token.to_ascii_lowercase();
    ["javascript:", "vbscript:", "file:", "data:"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

impl ItemKind {
    pub fn category(&self) -> Filter {
        match self {
            Self::File(_) => Filter::Files,
            Self::Link(_) => Filter::Links,
            Self::Text(_) => Filter::Text,
        }
    }

    pub fn from_dropped_text(text: String, link: bool) -> Result<Self> {
        let value = text.trim();
        ensure!(!value.is_empty(), "拖拽内容为空");
        let is_standalone_http = !value.contains(char::is_whitespace)
            && (value
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
                || value
                    .get(..8)
                    .is_some_and(|s| s.eq_ignore_ascii_case("https://")));
        if link || is_standalone_http {
            ensure!(!value.contains(char::is_whitespace), "链接中含有空白字符");
            let url = Url::parse(value).context("链接格式有误")?;
            ensure!(
                matches!(url.scheme(), "http" | "https")
                    && url.has_host()
                    && url[url::Position::BeforeUsername..url::Position::BeforeHost].is_empty(),
                "请选择 HTTP 或 HTTPS 网页链接"
            );
            return Ok(Self::Link(url));
        }
        ensure!(
            !starts_with_non_http_uri(value),
            "请投放文字、网页链接或文件"
        );
        Ok(Self::Text(text))
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File(left), Self::File(right)) => same_path(left, right),
            _ => self == other,
        }
    }
}

pub(super) fn same_path(left: &Path, right: &Path) -> bool {
    let left = left.to_string_lossy();
    let right = right.to_string_lossy();
    left.eq_ignore_ascii_case(&right)
        || ((!left.is_ascii() || !right.is_ascii()) && left.to_lowercase() == right.to_lowercase())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StagedItem {
    pub id: u64,
    pub kind: ItemKind,
    pub missing: bool,
    pub locked: bool,
}

impl StagedItem {
    pub fn path(&self) -> Option<&Path> {
        match &self.kind {
            ItemKind::File(path) => Some(path),
            _ => None,
        }
    }

    pub fn is_file(&self) -> bool {
        matches!(self.kind, ItemKind::File(_))
    }

    #[cfg(test)]
    pub fn refresh_missing_item(&mut self) -> bool {
        let missing = match &self.kind {
            ItemKind::File(path) => !path.exists(),
            _ => false,
        };
        let changed = self.missing != missing;
        self.missing = missing;
        changed
    }

    pub fn title(&self) -> String {
        match &self.kind {
            ItemKind::File(path) => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
            ItemKind::Link(url) => url
                .host_str()
                .map(str::to_owned)
                .unwrap_or_else(|| url.as_str().to_owned()),
            ItemKind::Text(text) => {
                let line = text.lines().next().unwrap_or_default().trim();
                if line.is_empty() {
                    "文本".into()
                } else {
                    line.to_owned()
                }
            }
        }
    }

    pub fn detail(&self) -> String {
        if self.missing {
            return "原文件已不存在".into();
        }
        match &self.kind {
            ItemKind::File(path) => path.to_string_lossy().into_owned(),
            ItemKind::Link(url) => url.as_str().to_owned(),
            ItemKind::Text(text) => text.split_whitespace().collect::<Vec<_>>().join(" "),
        }
    }

    pub fn plain_text(&self) -> String {
        match &self.kind {
            ItemKind::File(path) => path.to_string_lossy().into_owned(),
            ItemKind::Link(url) => url.as_str().to_owned(),
            ItemKind::Text(text) => text.clone(),
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PushOutcome {
    Added,
    Duplicate,
    Full,
}

#[derive(Default)]
pub(super) struct PushReport {
    pub added: Vec<u64>,
    pub duplicates: usize,
    pub full: usize,
}

#[derive(Default)]
pub(super) struct Stage {
    items: Vec<StagedItem>,
    next_id: u64,
    relocated: Vec<Change>,
}

impl Stage {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            next_id: 1,
            relocated: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn items(&self) -> &[StagedItem] {
        &self.items
    }

    pub fn get(&self, id: u64) -> Option<&StagedItem> {
        self.items.iter().find(|item| item.id == id)
    }

    #[cfg(test)]
    pub fn push(&mut self, kind: ItemKind) -> PushOutcome {
        if self.items.iter().any(|item| item.kind.same(&kind)) {
            return PushOutcome::Duplicate;
        }
        if self.items.len() >= MAX_ITEMS {
            return PushOutcome::Full;
        }
        let missing = match &kind {
            ItemKind::File(path) => !path.exists(),
            _ => false,
        };
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.items.push(StagedItem {
            id,
            kind,
            missing,
            locked: false,
        });
        PushOutcome::Added
    }

    pub fn toggle_lock(&mut self, id: u64) {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.locked = !item.locked;
        }
    }

    pub fn remove(&mut self, id: u64) -> Option<StagedItem> {
        let index = self
            .items
            .iter()
            .position(|item| item.id == id && !item.locked)?;
        self.relocated.retain(|change| change.id != id);
        Some(self.items.remove(index))
    }

    pub fn clear(&mut self) -> Vec<StagedItem> {
        self.relocated.clear();
        std::mem::take(&mut self.items)
    }

    /// 异步投放路径：不阻塞主线程调用 `Path::exists()`，由后台线程异步核对存在性。
    pub fn push_many_unchecked(&mut self, kinds: impl IntoIterator<Item = ItemKind>) -> PushReport {
        let mut report = PushReport::default();
        for kind in kinds {
            if self.items.iter().any(|item| item.kind.same(&kind)) {
                report.duplicates += 1;
                continue;
            }
            if self.items.len() >= MAX_ITEMS {
                report.full += 1;
                continue;
            }
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            self.items.push(StagedItem {
                id,
                kind,
                missing: false,
                locked: false,
            });
            report.added.push(id);
        }
        report
    }

    pub fn file_paths(&self) -> Vec<(u64, PathBuf)> {
        self.items
            .iter()
            .filter_map(|item| item.path().map(|p| (item.id, p.to_path_buf())))
            .collect()
    }

    pub fn can_undo_relocation(&self) -> bool {
        !self.relocated.is_empty()
    }

    pub fn relocate(&mut self, changes: Vec<Change>) -> Result<()> {
        self.update_paths(&changes, false)?;
        self.relocated = changes;
        Ok(())
    }

    pub fn undo_relocation(&mut self) -> Result<()> {
        let changes = std::mem::take(&mut self.relocated);
        if let Err(error) = self.update_paths(&changes, true) {
            self.relocated = changes;
            return Err(error);
        }
        Ok(())
    }

    fn update_paths(&mut self, changes: &[Change], undo: bool) -> Result<()> {
        ensure!(!changes.is_empty(), "没有可更新的引用");
        let mut updates = Vec::with_capacity(changes.len());
        for change in changes {
            let (before, after) = if undo {
                (&change.to, &change.from)
            } else {
                (&change.from, &change.to)
            };
            let index = self
                .items
                .iter()
                .position(|item| {
                    item.id == change.id
                        && (undo || item.missing)
                        && item.path() == Some(before.as_path())
                })
                .context("暂存内容已变化，请重新预览")?;
            ensure!(
                !self
                    .items
                    .iter()
                    .filter_map(StagedItem::path)
                    .any(|path| same_path(path, after))
                    && !updates
                        .iter()
                        .any(|(slot, path): &(usize, &PathBuf)| *slot == index
                            || same_path(path, after)),
                "新路径已暂存，请重新选择"
            );
            updates.push((index, after));
        }
        for (index, path) in updates {
            self.items[index].kind = ItemKind::File(path.clone());
            self.items[index].missing = undo;
        }
        Ok(())
    }

    /// 应用后台线程返回的文件存在性检查结果，返回是否有状态变化。
    pub fn apply_missing(&mut self, statuses: &[(u64, bool)]) -> bool {
        let mut changed = false;
        for &(id, missing) in statuses {
            if let Some(item) = self.items.iter_mut().find(|item| item.id == id)
                && item.missing != missing
            {
                item.missing = missing;
                changed = true;
            }
        }
        changed
    }

    /// 只对文件条目做存在性检查，并返回是否有条目状态发生变化。
    #[cfg(test)]
    pub fn refresh_missing(&mut self) -> bool {
        let mut changed = false;
        for item in &mut self.items {
            changed |= item.refresh_missing_item();
        }
        changed
    }
}

#[derive(Default)]
pub(super) struct ItemList {
    pub query: String,
    pub filter: Filter,
    pub visible: Vec<u64>,
    pub selected: HashSet<u64>,
    anchor: Option<u64>,
}

impl ItemList {
    pub fn filtered(&self) -> bool {
        self.filter != Filter::All || !self.query.trim().is_empty()
    }

    pub fn refresh(&mut self, stage: &Stage) {
        let needle = self.query.trim().to_lowercase();
        self.visible = stage
            .items()
            .iter()
            .filter(|item| self.filter == Filter::All || item.kind.category() == self.filter)
            .filter(|item| needle.is_empty() || item.plain_text().to_lowercase().contains(&needle))
            .map(|item| item.id)
            .collect();
        self.selected.retain(|id| self.visible.contains(id));
        self.anchor = self.anchor.filter(|id| self.visible.contains(id));
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
    }

    pub fn select(&mut self, id: u64, ctrl: bool, shift: bool) {
        let Some(index) = self.visible.iter().position(|&value| value == id) else {
            return;
        };
        if !ctrl {
            self.selected.clear();
        }
        if shift
            && let Some(anchor) = self.anchor
            && let Some(start) = self.visible.iter().position(|&value| value == anchor)
        {
            self.selected
                .extend(&self.visible[start.min(index)..=start.max(index)]);
            return;
        }
        self.anchor = Some(id);
        if !self.selected.insert(id) {
            self.selected.remove(&id);
        }
    }

    pub fn targets<'stage>(
        &self,
        stage: &'stage Stage,
        row: Option<u64>,
    ) -> Vec<&'stage StagedItem> {
        self.transfer(stage, row).0
    }

    pub fn transfer<'stage>(
        &self,
        stage: &'stage Stage,
        row: Option<u64>,
    ) -> (Vec<&'stage StagedItem>, Option<u64>) {
        let mut missing = None;
        let single = row.filter(|id| !self.selected.contains(id));
        let items = self
            .visible
            .iter()
            .copied()
            .filter(|id| match single {
                Some(target) => target == *id,
                None => self.selected.is_empty() || self.selected.contains(id),
            })
            .filter_map(|id| stage.get(id))
            .filter(|item| {
                if item.missing {
                    missing.get_or_insert(item.id);
                }
                !item.missing
            })
            .collect();
        (items, missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: impl Into<PathBuf>) -> ItemKind {
        ItemKind::File(path.into())
    }

    #[test]
    fn filters_and_selection_limit_every_transfer_in_stage_order() {
        let mut stage = Stage::new();
        let ids = stage
            .push_many_unchecked([
                file(r"C:\报告\OVERVIEW.pdf"),
                ItemKind::Text("会议记录\nOverview".into()),
                ItemKind::from_dropped_text("https://example.org/overview".into(), false).unwrap(),
                file(r"D:\图\overview.JPG"),
                file(r"C:\报告\note.txt"),
            ])
            .added;
        let mut list = ItemList::default();
        list.refresh(&stage);
        let transfer = |list: &ItemList, row| {
            list.targets(&stage, row)
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(transfer(&list, None), ids);
        list.select(ids[3], false, false);
        list.select(ids[0], true, false);
        assert_eq!(transfer(&list, Some(ids[0])), [ids[0], ids[3]]);
        assert_eq!(transfer(&list, Some(ids[2])), [ids[2]]);
        list.select(ids[0], true, false);
        assert_eq!(transfer(&list, None), [ids[3]]);
        list.select(ids[2], false, true);
        assert_eq!(transfer(&list, None), ids[..3]);
        list.query = "  OVERview ".into();
        list.refresh(&stage);
        assert_eq!(list.visible, ids[..4]);
        list.filter = Filter::Files;
        list.refresh(&stage);
        assert_eq!(list.visible, [ids[0], ids[3]]);
        assert_eq!(transfer(&list, None), [ids[0]]);
        assert!(transfer(&list, Some(ids[1])).is_empty());
        list.select(ids[3], false, true);
        assert_eq!(transfer(&list, None), [ids[0], ids[3]]);
        list.filter = Filter::Links;
        list.refresh(&stage);
        assert!(list.selected.is_empty());
        assert_eq!(transfer(&list, None), [ids[2]]);
        list.filter = Filter::Text;
        list.refresh(&stage);
        assert_eq!(transfer(&list, None), [ids[1]]);
        list.filter = Filter::All;
        list.query = "报告".into();
        list.refresh(&stage);
        assert_eq!(transfer(&list, None), [ids[0], ids[4]]);
        list.query = "没有匹配".into();
        list.refresh(&stage);
        assert!(transfer(&list, None).is_empty());
    }

    #[test]
    fn missing_selected_item_does_not_fall_back_to_unselected_items() {
        let mut stage = Stage::new();
        let ids = stage
            .push_many_unchecked([file(r"\\offline\docs\item"), file("local")])
            .added;
        let mut list = ItemList::default();
        list.refresh(&stage);
        list.select(ids[0], true, false);
        assert!(stage.apply_missing(&[(ids[0], true)]));
        assert!(list.targets(&stage, None).is_empty());
        assert!(list.targets(&stage, Some(ids[0])).is_empty());
        assert_eq!(list.transfer(&stage, None).1, Some(ids[0]));
        assert_eq!(list.transfer(&stage, Some(ids[1])).1, None);
        list.select(ids[1], true, false);
        let (live, missing) = list.transfer(&stage, None);
        assert_eq!(missing, Some(ids[0]));
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].id, ids[1]);
        list.select(ids[1], true, false);
        assert_eq!(list.targets(&stage, Some(ids[1]))[0].id, ids[1]);
        assert!(stage.apply_missing(&[(ids[0], false)]));
        assert_eq!(list.targets(&stage, None)[0].id, ids[0]);
    }

    #[test]
    fn lock_blocks_removal_and_allows_reuse_until_explicit_unlock() {
        let mut stage = Stage::new();
        let ids = stage
            .push_many_unchecked([file("first"), file("second")])
            .added;
        stage.toggle_lock(ids[0]);
        assert!(stage.remove(ids[0]).is_none());
        assert!(stage.remove(ids[1]).is_some());
        let mut list = ItemList::default();
        list.refresh(&stage);
        assert_eq!(list.targets(&stage, None)[0].id, ids[0]);
        stage.toggle_lock(ids[0]);
        assert!(stage.remove(ids[0]).is_some());
        assert!(stage.is_empty());
    }

    #[test]
    fn duplicates_are_ignored_case_insensitively_for_files() {
        let mut stage = Stage::new();
        assert_eq!(stage.push(file(r"C:\Temp\a.txt")), PushOutcome::Added);
        assert_eq!(stage.push(file(r"c:\temp\A.TXT")), PushOutcome::Duplicate);
        assert_eq!(
            stage.push(ItemKind::Text("same".into())),
            PushOutcome::Added
        );
        assert_eq!(
            stage.push(ItemKind::Text("same".into())),
            PushOutcome::Duplicate
        );
        assert_eq!(stage.len(), 2);
    }

    #[test]
    fn stage_caps_item_count() {
        let mut stage = Stage::new();
        for i in 0..MAX_ITEMS {
            assert_eq!(
                stage.push(ItemKind::Text(format!("item-{i}"))),
                PushOutcome::Added
            );
        }
        assert_eq!(
            stage.push(ItemKind::Text("overflow".into())),
            PushOutcome::Full
        );
        assert_eq!(stage.len(), MAX_ITEMS);
    }

    #[test]
    fn bulk_push_reports_duplicates_and_capacity_rejections() {
        let mut stage = Stage::new();
        for index in 0..MAX_ITEMS - 1 {
            assert_eq!(
                stage.push(ItemKind::Text(format!("item-{index}"))),
                PushOutcome::Added
            );
        }
        let report = stage.push_many_unchecked([
            ItemKind::Text("item-0".into()),
            ItemKind::Text("accepted".into()),
            ItemKind::Text("rejected".into()),
        ]);
        assert_eq!(report.added.len(), 1);
        assert_eq!(report.duplicates, 1);
        assert_eq!(report.full, 1);
        assert_eq!(stage.len(), MAX_ITEMS);
    }

    #[test]
    fn missing_files_are_detected_after_external_delete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone.txt");
        std::fs::write(&path, b"x").unwrap();
        let mut stage = Stage::new();
        assert_eq!(stage.push(file(&path)), PushOutcome::Added);
        assert!(!stage.items()[0].missing);
        assert!(!stage.refresh_missing());
        std::fs::remove_file(&path).unwrap();
        assert!(stage.refresh_missing());
        assert!(stage.items()[0].missing);
        assert_eq!(stage.items()[0].detail(), "原文件已不存在");
        assert!(!stage.refresh_missing());
    }

    #[test]
    fn clear_releases_all_items_and_ids_continue() {
        let mut stage = Stage::new();
        stage.push(ItemKind::Text("a".into()));
        let first_id = stage.items()[0].id;
        let dropped = stage.clear();
        assert_eq!(dropped.len(), 1);
        assert!(stage.is_empty());
        stage.push(ItemKind::Text("b".into()));
        assert!(stage.items()[0].id > first_id);
    }

    #[test]
    fn link_and_text_are_distinct_and_unsafe_schemes_are_rejected() {
        assert!(matches!(
            ItemKind::from_dropped_text("普通文字".into(), false),
            Ok(ItemKind::Text(_))
        ));
        assert!(matches!(
            ItemKind::from_dropped_text("https://example.org/".into(), false),
            Ok(ItemKind::Link(_))
        ));
        // 正文包含网页链接必须允许作为普通文本投放
        assert!(matches!(
            ItemKind::from_dropped_text("详见 https://example.org/docs 了解详情".into(), false),
            Ok(ItemKind::Text(_))
        ));
        assert!(matches!(
            ItemKind::from_dropped_text("https://example.org/ 是项目主页".into(), false),
            Ok(ItemKind::Text(_))
        ));
        for value in [
            "file:///C:/a.exe",
            "javascript:alert(0)",
            "https://user@example.org",
            "custom:foo",
        ] {
            assert!(ItemKind::from_dropped_text(value.into(), true).is_err());
        }
        for value in [
            "file:///C:/a.exe",
            "ftp://example.org/file.zip",
            "javascript:alert(0)",
            r"\\server\share\a.txt",
        ] {
            assert!(ItemKind::from_dropped_text(value.into(), false).is_err());
        }
    }
}
