pub mod context;
pub mod pause;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum ModuleId {
    PointerLocator,
    RadialMenu,
    MouseGesture,
    Hotkeys,
    WheelEdge,
    HotCorner,
    WindowEnhance,
    ClipboardTools,
    LiveEcho,
    BongoCat,
    SuperDrag,
    SelectionBar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductGroup {
    MouseCore,
    DesktopInteraction,
    OptionalExtension,
    FeedbackIntegration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleMetadata {
    pub label: &'static str,
    pub group: ProductGroup,
    pub default_enabled: bool,
    pub built_in: bool,
}

impl ModuleId {
    pub const AVAILABLE: [Self; 12] = [
        Self::PointerLocator,
        Self::RadialMenu,
        Self::MouseGesture,
        Self::Hotkeys,
        Self::WheelEdge,
        Self::HotCorner,
        Self::WindowEnhance,
        Self::ClipboardTools,
        Self::LiveEcho,
        Self::BongoCat,
        Self::SuperDrag,
        Self::SelectionBar,
    ];

    pub fn builtins() -> impl Iterator<Item = Self> {
        Self::AVAILABLE.into_iter().filter(|id| id.is_builtin())
    }

    pub const fn metadata(self) -> ModuleMetadata {
        match self {
            Self::PointerLocator => ModuleMetadata {
                label: "指针定位",
                group: ProductGroup::MouseCore,
                default_enabled: true,
                built_in: true,
            },
            Self::RadialMenu => ModuleMetadata {
                label: "灵控圆盘",
                group: ProductGroup::MouseCore,
                default_enabled: true,
                built_in: true,
            },
            Self::MouseGesture => ModuleMetadata {
                label: "鼠标手势",
                group: ProductGroup::MouseCore,
                default_enabled: false,
                built_in: true,
            },
            Self::Hotkeys => ModuleMetadata {
                label: "全局热键",
                group: ProductGroup::DesktopInteraction,
                default_enabled: false,
                built_in: true,
            },
            Self::WheelEdge => ModuleMetadata {
                label: "边缘滚轮",
                group: ProductGroup::DesktopInteraction,
                default_enabled: false,
                built_in: true,
            },
            Self::HotCorner => ModuleMetadata {
                label: "触发角",
                group: ProductGroup::DesktopInteraction,
                default_enabled: false,
                built_in: true,
            },
            Self::WindowEnhance => ModuleMetadata {
                label: "窗口增强",
                group: ProductGroup::DesktopInteraction,
                default_enabled: false,
                built_in: true,
            },
            Self::ClipboardTools => ModuleMetadata {
                label: "剪贴板历史",
                group: ProductGroup::DesktopInteraction,
                default_enabled: false,
                built_in: true,
            },
            Self::LiveEcho => ModuleMetadata {
                label: "键鼠回显",
                group: ProductGroup::FeedbackIntegration,
                default_enabled: false,
                built_in: true,
            },
            Self::BongoCat => ModuleMetadata {
                label: "BongoCat 桌宠",
                group: ProductGroup::FeedbackIntegration,
                default_enabled: false,
                built_in: false,
            },
            Self::SuperDrag => ModuleMetadata {
                label: "拖拽暂存",
                group: ProductGroup::OptionalExtension,
                default_enabled: false,
                built_in: true,
            },
            Self::SelectionBar => ModuleMetadata {
                label: "划词工具栏",
                group: ProductGroup::OptionalExtension,
                default_enabled: false,
                built_in: true,
            },
        }
    }

    pub const fn supports_scenario(self) -> bool {
        self.is_builtin() || matches!(self, Self::BongoCat)
    }

    pub const fn is_builtin(self) -> bool {
        self.metadata().built_in
    }

    pub const fn label(self) -> &'static str {
        self.metadata().label
    }
    pub fn defaults() -> BTreeMap<Self, bool> {
        Self::AVAILABLE
            .into_iter()
            .map(|id| (id, id.metadata().default_enabled))
            .collect()
    }
}

#[derive(Default)]
pub struct FeatureModule {
    pub running: bool,
}

impl FeatureModule {
    pub fn sync(
        &mut self,
        enabled: bool,
        paused: bool,
        apply: impl FnOnce(bool) -> Result<()>,
    ) -> Result<()> {
        let wanted = enabled && !paused;
        if wanted != self.running {
            apply(wanted)?;
            self.running = wanted;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pause_resume_and_failed_transition() {
        let mut module = FeatureModule::default();
        let mut events = vec![];
        for (enabled, paused) in [
            (true, false),
            (true, false),
            (true, true),
            (true, false),
            (false, false),
        ] {
            module
                .sync(enabled, paused, |on| {
                    events.push(on);
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(events, [true, false, true, false]);
        assert!(module.sync(true, false, |_| anyhow::bail!("fail")).is_err());
        assert!(!module.running);
    }
}
