use super::*;
use crate::config::{
    CornerBinding, DisplayOverrides, EdgeBinding, HotCornerConfig, WheelEdgeConfig,
};
use crate::enhance::window_enhance::SnapConfig;

pub(super) fn wheel_mut<'a>(cfg: &'a mut Config, display: &str) -> &'a mut WheelEdgeConfig {
    if display.is_empty() {
        return &mut cfg.wheel_edge;
    }
    cfg.displays
        .entry(display.to_owned())
        .or_default()
        .wheel_edge
        .get_or_insert_with(|| WheelEdgeConfig {
            volume: Default::default(),
            excluded_apps: Vec::new(),
            ..cfg.wheel_edge.clone()
        })
}

fn corners_mut<'a>(cfg: &'a mut Config, display: &str) -> &'a mut HotCornerConfig {
    if display.is_empty() {
        return &mut cfg.hot_corner;
    }
    cfg.displays
        .entry(display.to_owned())
        .or_default()
        .hot_corner
        .get_or_insert_with(|| HotCornerConfig {
            excluded_apps: Vec::new(),
            ..cfg.hot_corner.clone()
        })
}

pub(super) fn snap_mut<'a>(cfg: &'a mut Config, display: &str) -> &'a mut SnapConfig {
    if display.is_empty() {
        return &mut cfg.window_enhance.snap;
    }
    cfg.displays
        .entry(display.to_owned())
        .or_default()
        .snap
        .get_or_insert_with(|| cfg.window_enhance.snap.clone())
}

pub(super) fn reset(cfg: &mut Config, display: &str, module: ModuleId) {
    let Some(options) = cfg.displays.get_mut(display) else {
        return;
    };
    match module {
        ModuleId::WheelEdge => options.wheel_edge = None,
        ModuleId::HotCorner => options.hot_corner = None,
        ModuleId::WindowEnhance => options.snap = None,
        _ => return,
    }
    if *options == DisplayOverrides::default() {
        cfg.displays.remove(display);
    }
}

impl Settings {
    pub(super) fn display_selector(
        &mut self,
        module: ModuleId,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        const FIELD: &str = "编辑显示器";
        let mut options = vec![(String::new(), "全局设置".to_owned())];
        let mut panel = row().flex_wrap().child("显示器");
        match self.displays.get_or_insert_with(crate::bongocat::monitors) {
            Ok(connected) => options.extend(connected.iter().cloned()),
            Err(error) => panel = panel.child(note(format!("读取失败 · {error}"), cx)),
        }
        for id in self
            .draft
            .displays
            .keys()
            .chain(std::iter::once(&self.enhance_display))
        {
            if !options.iter().any(|(name, _)| name == id) {
                options.push((id.clone(), format!("{id}（已断开）")));
            }
        }
        let index = options
            .iter()
            .position(|(id, _)| *id == self.enhance_display)
            .unwrap_or_default();
        let labels = options.iter().map(|(_, name)| name.clone()).collect();
        let select = self.select(FIELD, labels, index, win, cx, move |settings, selected| {
            settings.finish_slider();
            settings.enhance_display.clone_from(&options[selected].0);
            settings.enhance_action = 0;
            settings.clear_controls();
        });
        panel = panel.child(div().w(px(200.)).child(select)).child(
            button(cx, "refresh-displays", "刷新", |settings| {
                settings.displays = None;
                settings.controls.selects.remove(FIELD);
                Ok(())
            })
            .ghost(),
        );
        if self.enhance_display.is_empty() {
            return panel;
        }
        let customized = self
            .draft
            .displays
            .get(&self.enhance_display)
            .is_some_and(|options| match module {
                ModuleId::WheelEdge => options.wheel_edge.is_some(),
                ModuleId::HotCorner => options.hot_corner.is_some(),
                ModuleId::WindowEnhance => options.snap.is_some(),
                _ => false,
            });
        if !customized {
            return panel.child(note("跟随全局", cx));
        }
        panel.child(link_btn(
            cx,
            "reset-display",
            "恢复跟随全局",
            move |settings| {
                reset(&mut settings.draft, &settings.enhance_display, module);
                settings.clear_controls();
                Ok(())
            },
        ))
    }

    pub(super) fn wheel_mut(&mut self) -> &mut WheelEdgeConfig {
        wheel_mut(&mut self.draft, &self.enhance_display)
    }

    pub(super) fn edge_mut(&mut self, index: usize) -> &mut EdgeBinding {
        let wheel = self.wheel_mut();
        match index {
            0 => &mut wheel.left,
            1 => &mut wheel.right,
            2 => &mut wheel.top,
            _ => &mut wheel.bottom,
        }
    }

    pub(super) fn corners_mut(&mut self) -> &mut HotCornerConfig {
        corners_mut(&mut self.draft, &self.enhance_display)
    }

    pub(super) fn corner_mut(&mut self, index: usize) -> &mut CornerBinding {
        let corners = self.corners_mut();
        match index {
            0 => &mut corners.top_left,
            1 => &mut corners.top_right,
            2 => &mut corners.bottom_left,
            _ => &mut corners.bottom_right,
        }
    }

    pub(super) fn snap(&self) -> &SnapConfig {
        self.draft
            .displays
            .get(&self.enhance_display)
            .and_then(|options| options.snap.as_ref())
            .unwrap_or(&self.draft.window_enhance.snap)
    }

    pub(super) fn snap_mut(&mut self) -> &mut SnapConfig {
        snap_mut(&mut self.draft, &self.enhance_display)
    }
}

#[::core::prelude::v1::test]
fn display_edits_inherit_global_values_and_reset_independently() -> Result<()> {
    let mut cfg = Config::default();
    cfg.wheel_edge.edge_width_dp = 10;
    let monitor = "secondary";
    let wheel = wheel_mut(&mut cfg, monitor);
    assert_eq!(wheel.edge_width_dp, 10);
    wheel.edge_width_dp = 4;
    corners_mut(&mut cfg, monitor).dwell_ms = 300;
    assert_eq!(cfg.wheel_edge.edge_width_dp, 10);
    assert_eq!(
        crate::enhance::wheel_edge::for_display(&cfg, monitor).edge_width_dp,
        4
    );
    assert_eq!(
        crate::enhance::hot_corner::for_display(&cfg, monitor).dwell_ms,
        300
    );
    let mut loaded: Config = serde_json::from_slice(&serde_json::to_vec(&cfg)?)?;
    assert!(loaded == cfg);
    config::validate(&loaded)?;
    wheel_mut(&mut loaded, monitor).edge_width_dp = 0;
    assert!(config::validate(&loaded).is_err());
    reset(&mut loaded, monitor, ModuleId::WheelEdge);
    assert_eq!(
        crate::enhance::wheel_edge::for_display(&loaded, monitor).edge_width_dp,
        10
    );
    assert!(loaded.displays.contains_key(monitor));
    reset(&mut loaded, monitor, ModuleId::HotCorner);
    assert!(loaded.displays.is_empty());
    Ok(())
}
