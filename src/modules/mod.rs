pub mod context;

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
    Keycast,
}

impl ModuleId {
    pub const AVAILABLE: [Self; 8] = [
        Self::PointerLocator,
        Self::RadialMenu,
        Self::MouseGesture,
        Self::Hotkeys,
        Self::WheelEdge,
        Self::HotCorner,
        Self::WindowEnhance,
        Self::ClipboardTools,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::PointerLocator => "指针定位",
            Self::RadialMenu => "灵控圆盘",
            Self::MouseGesture => "鼠标手势",
            Self::Hotkeys => "全局热键",
            Self::WheelEdge => "边缘滚轮",
            Self::HotCorner => "触发角",
            Self::WindowEnhance => "窗口增强",
            Self::ClipboardTools => "剪贴板历史",
            Self::Keycast => "演示回显",
        }
    }
    pub fn defaults() -> BTreeMap<Self, bool> {
        // 旧版配置包含预留的 Keycast，继续保留该键以便旧版读取。
        Self::AVAILABLE
            .into_iter()
            .chain([Self::Keycast])
            .map(|id| (id, matches!(id, Self::PointerLocator | Self::RadialMenu)))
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
