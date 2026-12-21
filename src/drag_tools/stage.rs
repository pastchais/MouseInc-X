//! 暂存舱的内存模型：只保存路径、链接或文本引用，不复制原文件。
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use url::Url;

/// 单次拖入最多展开 128 个文件，暂存舱上限 64 条，避免拖入整个磁盘目录撑爆内存。
pub(super) const MAX_ITEMS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ItemKind {
    File(PathBuf),
    Link(Url),
    Text(String),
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

    fn key(&self) -> String {
        match self {
            Self::File(path) => format!("f:{}", path.as_os_str().to_string_lossy().to_lowercase()),
            Self::Link(url) => format!("l:{}", url.as_str()),
            Self::Text(text) => format!("t:{text}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StagedItem {
    pub id: u64,
    pub kind: ItemKind,
    pub missing: bool,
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

    pub fn path_text(&self) -> String {
        match &self.kind {
            ItemKind::File(path) => path.to_string_lossy().into_owned(),
            ItemKind::Link(url) => url.as_str().to_owned(),
            ItemKind::Text(text) => text.clone(),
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
pub(super) struct Stage {
    items: Vec<StagedItem>,
    next_id: u64,
}

impl Stage {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            next_id: 1,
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
        let key = kind.key();
        if self.items.iter().any(|item| item.kind.key() == key) {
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
        self.items.push(StagedItem { id, kind, missing });
        PushOutcome::Added
    }

    pub fn remove(&mut self, id: u64) -> Option<StagedItem> {
        let index = self.items.iter().position(|item| item.id == id)?;
        Some(self.items.remove(index))
    }

    pub fn clear(&mut self) -> Vec<StagedItem> {
        std::mem::take(&mut self.items)
    }

    /// 异步投放路径：不阻塞主线程调用 `Path::exists()`，由后台线程异步核对存在性。
    pub fn push_many_unchecked(&mut self, kinds: impl IntoIterator<Item = ItemKind>) -> Vec<u64> {
        let mut added = Vec::new();
        for kind in kinds {
            let key = kind.key();
            if self.items.iter().any(|item| item.kind.key() == key) || self.items.len() >= MAX_ITEMS
            {
                continue;
            }
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            self.items.push(StagedItem {
                id,
                kind,
                missing: false,
            });
            added.push(id);
        }
        added
    }

    pub fn file_paths(&self) -> Vec<(u64, PathBuf)> {
        self.items
            .iter()
            .filter_map(|item| item.path().map(|p| (item.id, p.to_path_buf())))
            .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: impl Into<PathBuf>) -> ItemKind {
        ItemKind::File(path.into())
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
