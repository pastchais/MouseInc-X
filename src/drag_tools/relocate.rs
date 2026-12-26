use super::stage::{Stage, same_path};
use crate::native_dialog;
use anyhow::{Context, Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
};
use windows::core::w;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Change {
    pub id: u64,
    pub from: PathBuf,
    pub to: PathBuf,
}

pub(super) struct Request {
    missing: Vec<(u64, PathBuf)>,
    occupied: Vec<PathBuf>,
    single: bool,
}

impl Request {
    pub fn collect(
        stage: &Stage,
        visible: &[u64],
        selected: &HashSet<u64>,
        row: u64,
        single: bool,
    ) -> Self {
        let mut missing = Vec::new();
        let mut occupied = Vec::new();
        let subset = selected.contains(&row) && selected.len() > 1;
        for item in stage.items() {
            let Some(path) = item.path() else { continue };
            let included = if single {
                item.id == row
            } else {
                visible.contains(&item.id) && (!subset || selected.contains(&item.id))
            };
            if item.missing && included {
                missing.push((item.id, path.to_owned()));
            }
            occupied.push(path.to_owned());
        }
        Self {
            missing,
            occupied,
            single,
        }
    }

    fn parent(&self) -> Result<&Path> {
        let mut base = self
            .missing
            .first()
            .and_then(|(_, path)| path.parent())
            .context("没有失效的文件引用")?;
        for (_, path) in &self.missing {
            while !path.starts_with(base) {
                base = base.parent().context("文件跨多个磁盘，请分组选中后重试")?;
            }
        }
        Ok(base)
    }

    fn plan(
        &self,
        target: &Path,
        exists: impl Fn(&Path) -> std::io::Result<bool>,
    ) -> Result<(Vec<Change>, Vec<String>)> {
        let base = self.parent()?;
        let mut counts = HashMap::new();
        let key = |path: &Path| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
        };
        for (_, path) in &self.missing {
            *counts.entry(key(path)).or_insert(0usize) += 1;
        }
        let mut changes = Vec::new();
        let mut rows = Vec::new();
        for (id, path) in &self.missing {
            let relative = path.strip_prefix(base)?;
            ensure!(
                !relative.as_os_str().is_empty()
                    && relative
                        .components()
                        .all(|part| matches!(part, Component::Normal(_))),
                "不支持的相对路径：{}",
                relative.display()
            );
            let candidate = if self.single {
                target.to_owned()
            } else {
                target.join(relative)
            };
            let status = if counts[&key(path)] > 1 {
                "重名待选"
            } else if self
                .occupied
                .iter()
                .any(|existing| same_path(existing, &candidate))
            {
                "已暂存"
            } else if !exists(&candidate)
                .with_context(|| format!("无法核对 {}", candidate.display()))?
            {
                "未找到"
            } else if exists(path).with_context(|| format!("无法核对 {}", path.display()))? {
                "原位置已恢复"
            } else {
                changes.push(Change {
                    id: *id,
                    from: path.clone(),
                    to: candidate,
                });
                "匹配"
            };
            rows.push(format!("{status}　{}", relative.display()));
        }
        Ok((changes, rows))
    }

    pub fn run(self, owner: isize, current: impl Fn() -> bool) -> Result<Vec<Change>> {
        let base = self.parent()?;
        let target = if self.single {
            native_dialog::choose_file(owner, w!("所有文件\0*.*\0\0"), None)?
        } else {
            native_dialog::choose_folder(owner)?
        };
        let Some(target) = target else {
            return Ok(Vec::new());
        };
        ensure!(current(), "暂存内容已变化");
        let (changes, rows) = self.plan(&target, Path::try_exists)?;
        let total = changes.len();
        let pages = rows.chunks(8);
        let count = pages.len();
        for (index, lines) in pages.enumerate() {
            ensure!(current(), "暂存内容已变化");
            let action = if index + 1 == count && total > 0 {
                format!("仅更新 {total} 条暂存引用，不移动原文件。确认更新？")
            } else if index + 1 == count {
                "没有可更新的唯一匹配。此预览不会修改暂存引用。关闭？".to_owned()
            } else {
                "继续查看下一页？".to_owned()
            };
            let message = format!(
                "原目录：{}\n新位置：{}\n\n{}\n\n{action}",
                base.display(),
                target.display(),
                lines.join("\n")
            );
            let title = format!("重新定位 · {}/{}", index + 1, count);
            if native_dialog::confirm(owner, &title, &message)?.is_none() {
                return Ok(Vec::new());
            }
        }
        if total == 0 {
            return Ok(Vec::new());
        }
        ensure!(current(), "暂存内容已变化");
        for change in &changes {
            ensure!(
                !change.from.try_exists()? && change.to.try_exists()?,
                "文件位置已变化，请重新预览"
            );
        }
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drag_tools::stage::ItemKind;

    fn staged() -> Stage {
        let mut stage = Stage::new();
        stage.push_many_unchecked(
            [
                r"C:\old\doc\a.txt",
                r"C:\old\docs\b.txt",
                r"C:\old\dup.txt",
                r"C:\old\sub\DUP.txt",
                r"C:\old\gone.txt",
                r"D:\new\docs\b.txt",
            ]
            .map(|path| ItemKind::File(path.into())),
        );
        stage.apply_missing(&[(1, true), (2, true), (3, true), (4, true), (5, true)]);
        stage.toggle_lock(1);
        stage
    }

    #[test]
    fn relocation_keeps_order_locks_and_unresolved_paths_and_undo_restores_all() -> Result<()> {
        let mut stage = staged();
        let before = stage.items().to_vec();
        let request = Request::collect(&stage, &[1, 2, 3, 4, 5, 6], &HashSet::new(), 1, false);
        let (changes, rows) = request.plan(Path::new(r"D:\new"), |path| {
            Ok(path.starts_with(r"D:\new") && !path.ends_with("gone.txt"))
        })?;
        assert_eq!(changes.len(), 1);
        assert_eq!(
            rows.iter().filter(|line| line.starts_with("重名")).count(),
            2
        );
        assert!(rows.iter().any(|line| line.starts_with("已暂存")));
        assert!(rows.iter().any(|line| line.starts_with("未找到")));
        stage.relocate(changes)?;
        assert!(stage.get(1).unwrap().locked);
        assert_eq!(
            stage.get(1).unwrap().path(),
            Some(Path::new(r"D:\new\doc\a.txt"))
        );
        assert_eq!(stage.items()[1..], before[1..]);
        stage.undo_relocation()?;
        assert_eq!(stage.items(), before);
        assert!(!stage.can_undo_relocation());
        Ok(())
    }

    #[test]
    fn stale_batch_and_duplicate_destinations_fail_atomically() -> Result<()> {
        let mut stage = staged();
        let request = Request::collect(&stage, &[1, 2, 3], &HashSet::from([1, 2]), 1, false);
        let (mut changes, _) = request.plan(Path::new(r"D:\target"), |path| {
            Ok(path.starts_with(r"D:\target"))
        })?;
        assert_eq!(changes.len(), 2);
        let before = stage.items().to_vec();
        let mut duplicate = changes.clone();
        duplicate[1].to = duplicate[0].to.clone();
        assert!(stage.relocate(duplicate).is_err());
        changes[1].id = 100;
        assert!(stage.relocate(changes).is_err());
        assert_eq!(stage.items(), before);
        let manual = Request::collect(&stage, &[3, 4], &HashSet::new(), 3, true);
        let target = Path::new(r"D:\renamed.txt");
        let (single, _) = manual.plan(target, |path| Ok(path == target))?;
        stage.relocate(single)?;
        assert_eq!(stage.get(3).unwrap().path(), Some(target));
        assert!(stage.get(4).unwrap().missing);
        Ok(())
    }

    #[test]
    fn unresolved_batch_keeps_a_read_only_status_preview() -> Result<()> {
        let stage = staged();
        let request = Request::collect(&stage, &[1, 2, 3, 4, 5], &HashSet::new(), 1, false);
        let (changes, rows) = request.plan(Path::new(r"D:missing"), |_| Ok(false))?;
        assert!(changes.is_empty());
        assert_eq!(rows.len(), 5);
        assert!(
            rows.iter()
                .all(|row| { row.starts_with("未找到") || row.starts_with("重名") })
        );
        Ok(())
    }
}
