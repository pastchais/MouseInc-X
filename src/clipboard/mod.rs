use crate::{
    actions::selection,
    config::{Action, Config, Internal, Page, RadialItem, item},
    modules::{ModuleId, context},
};
use anyhow::Result;
use std::{collections::VecDeque, sync::Arc};
use windows::Win32::{
    Foundation::HWND,
    System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener},
    UI::WindowsAndMessaging::GetForegroundWindow,
};

pub struct ClipboardHistory {
    hwnd: HWND,
    listening: bool,
    entries: VecDeque<Arc<String>>,
}

impl ClipboardHistory {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            listening: false,
            entries: VecDeque::new(),
        }
    }

    pub fn enable(&mut self, on: bool) -> Result<()> {
        if on && !self.listening {
            unsafe {
                AddClipboardFormatListener(self.hwnd)?;
            }
            self.listening = true;
        } else if !on {
            self.disable();
        }
        Ok(())
    }

    pub fn suspend(&mut self) -> Result<()> {
        if self.listening {
            unsafe { RemoveClipboardFormatListener(self.hwnd)? };
            self.listening = false;
        }
        Ok(())
    }

    pub fn disable(&mut self) {
        if self.listening {
            unsafe {
                let _ = RemoveClipboardFormatListener(self.hwnd);
            }
            self.listening = false;
        }
        self.entries.clear();
    }

    pub fn listening(&self) -> bool {
        self.listening
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn items(&self, cfg: &Config) -> Vec<String> {
        if cfg.recording_privacy.is_some() {
            return Vec::new();
        }
        self.entries
            .iter()
            .map(|entry| entry.as_ref().clone())
            .collect()
    }

    pub fn snapshot(&self, cfg: &Config) -> Vec<Arc<String>> {
        if cfg.recording_privacy.is_some() {
            return Vec::new();
        }
        self.entries.iter().cloned().collect()
    }

    pub fn trim_to(&mut self, max_items: usize) {
        self.entries.truncate(max_items);
    }

    pub fn push_text(&mut self, text: String, max_items: usize, max_chars: usize) -> bool {
        if text.trim().is_empty() || text.chars().count() > max_chars {
            return false;
        }
        let entry = self
            .entries
            .iter()
            .position(|entry| entry.as_ref() == &text)
            .and_then(|index| self.entries.remove(index))
            .unwrap_or_else(|| Arc::new(text));
        self.entries.push_front(entry);
        self.entries.truncate(max_items);
        true
    }

    pub fn on_update(&mut self, cfg: &Config) {
        if !self.listening
            || cfg.recording_privacy.is_some()
            || selection::is_internal_op()
            || selection::is_internal_sequence(selection::current_sequence())
        {
            return;
        }
        let fg = unsafe { GetForegroundWindow() };
        let proc_name = context::process_name(fg);
        if !cfg
            .module_policy(ModuleId::ClipboardTools, &proc_name)
            .effective
        {
            return;
        }
        if let Ok(Some(text)) =
            selection::clipboard_history_candidate(self.hwnd, cfg.clipboard.max_chars)
        {
            self.push_text(text, cfg.clipboard.max_items, cfg.clipboard.max_chars);
        }
    }
}

impl Drop for ClipboardHistory {
    fn drop(&mut self) {
        self.disable();
    }
}

fn preview_label(index: usize, text: &str) -> String {
    let mut out = format!("#{} ", index + 1);
    let mut printed = 0;
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            space = printed > 0;
            continue;
        }
        if space && printed < 12 {
            out.push(' ');
            printed += 1;
        }
        if printed == 12 {
            out.push('…');
            break;
        }
        out.push(ch);
        printed += 1;
        space = false;
    }
    out
}

const PAGE_SIZE: usize = 6;

pub fn fill_page(page: &mut Page, number: usize, entries: &[Arc<String>]) {
    if !page.items.is_empty() {
        return;
    }
    page.items = entries
        .iter()
        .enumerate()
        .skip(number * PAGE_SIZE)
        .take(PAGE_SIZE)
        .map(|(index, text)| RadialItem::Clipboard {
            label: preview_label(index, text),
            index,
        })
        .collect();
}

pub fn to_radial_pages(entries: &[Arc<String>], enabled: bool) -> Vec<Page> {
    if entries.is_empty() {
        let hint = if !enabled {
            item(
                "开启剪贴板",
                Action::ToggleModule {
                    module: ModuleId::ClipboardTools,
                },
            )
        } else {
            item(
                "暂无记录",
                Action::Internal {
                    command: Internal::OpenSettings,
                },
            )
        };
        return vec![Page {
            name: "剪贴板历史".into(),
            sectors: 6,
            items: vec![hint],
        }];
    }
    let total = entries.len().div_ceil(PAGE_SIZE);
    let mut pages: Vec<_> = (0..total)
        .map(|index| Page {
            sectors: PAGE_SIZE as u8,
            name: if total > 1 {
                format!("剪贴板 {}/{total}", index + 1)
            } else {
                "剪贴板历史".into()
            },
            items: Vec::new(),
        })
        .collect();
    fill_page(&mut pages[0], 0, entries);
    pages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_normalizes_only_the_visible_prefix() {
        assert_eq!(preview_label(2, "  一\n 二\t  三 "), "#3 一 二 三");
        assert_eq!(preview_label(0, "123456789012  "), "#1 123456789012");
        assert_eq!(preview_label(0, "12345678901  后续"), "#1 12345678901 …");
        assert_eq!(preview_label(0, "12345678901😺猫"), "#1 12345678901😺…");
    }

    #[test]
    fn recording_privacy_hides_without_erasing_clipboard() -> Result<()> {
        let mut history = ClipboardHistory::new(HWND::default());
        let mut config = Config::default();
        history.push_text("保留".into(), 10, 100);
        history.suspend()?;
        config.recording_privacy = Some(Default::default());
        history.on_update(&config);
        assert!(history.snapshot(&config).is_empty());
        assert!(history.items(&config).is_empty());
        assert!(
            crate::actions::dynamic(
                crate::config::DynamicMenuKind::ClipboardHistory,
                &config,
                &[Arc::new("隐藏".into())],
                true
            )
            .is_err()
        );
        config.recording_privacy = None;
        assert_eq!(history.items(&config), ["保留"]);
        Ok(())
    }

    #[test]
    fn dedup_evict_filter_and_paginate() {
        let cfg = Config::default();
        let mut hist = ClipboardHistory::new(HWND::default());
        assert!(!hist.push_text("   \n\t ".into(), 8, 100));
        assert!(!hist.push_text("x".repeat(101), 8, 100));
        for i in 1..=8 {
            assert!(hist.push_text(format!("条目 {i}"), 7, 100));
        }
        // Entry 1 evicted, Entry 8 at top
        assert_eq!(hist.items(&cfg).len(), 7);
        assert_eq!(hist.items(&cfg)[0], "条目 8");
        assert_eq!(hist.items(&cfg)[6], "条目 2");

        // Re-copying Entry 3 promotes it to front without duplicating
        assert!(hist.push_text("条目 3".into(), 7, 100));
        assert_eq!(hist.items(&cfg).len(), 7);
        assert_eq!(hist.items(&cfg)[0], "条目 3");

        let snapshot = hist.snapshot(&cfg);
        let mut pages = to_radial_pages(&snapshot, true);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].items.len(), 6);
        assert!(pages[1].items.is_empty());
        assert!(Arc::ptr_eq(&snapshot[0], &hist.entries[0]));
        hist.push_text("另一条".into(), 7, 100);
        fill_page(&mut pages[1], 1, &snapshot);
        assert_eq!(pages[1].items.len(), 1);
        assert_eq!(pages[1].items[0].label(), "#7 条目 2");
        assert!(matches!(
            pages[1].items[0],
            RadialItem::Clipboard { index: 6, .. }
        ));
        assert!(pages[0].items[0].label().contains("条目 3"));

        // Empty disabled hint offers toggle
        let empty = to_radial_pages(&[], false);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].items[0].label(), "开启剪贴板");
    }
}
