use super::*;
use crate::{
    actions::launcher,
    config::{DisplayCombination, WindowSlot},
    modules::context::{self, ProcessStamp},
};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Screen {
    pub name: String,
    pub work: RECT,
    identity: Option<String>,
    primary: bool,
}

fn monitor_identity(name: &str) -> Option<String> {
    let adapter = windows::core::HSTRING::from(name);
    let mut ids = BTreeSet::new();
    for index in 0.. {
        let mut monitor = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !unsafe {
            EnumDisplayDevicesW(&adapter, index, &mut monitor, EDD_GET_DEVICE_INTERFACE_NAME)
        }
        .as_bool()
        {
            break;
        }
        if monitor.StateFlags.0 & DISPLAY_DEVICE_ACTIVE.0 == 0 {
            continue;
        }
        let len = monitor.DeviceID.iter().position(|&unit| unit == 0)?;
        let id = String::from_utf16(&monitor.DeviceID[..len]).ok()?;
        if id.is_empty() {
            return None;
        }
        ids.insert(id.to_ascii_lowercase());
    }
    (!ids.is_empty()).then(|| ids.into_iter().collect::<Vec<_>>().join("|"))
}

pub(crate) fn combination(screens: &[Screen]) -> Option<DisplayCombination> {
    let mut identities = BTreeSet::new();
    let mut group = DisplayCombination::new();
    for screen in screens {
        let id = screen.identity.as_ref()?;
        if !identities.insert(id) {
            return None;
        }
        group.insert(screen.name.clone(), id.clone());
    }
    (!screens.is_empty() && group.len() == screens.len()).then_some(group)
}

pub(crate) fn recommended<'a>(
    cfg: &'a crate::config::Config,
    screens: &[Screen],
) -> Option<&'a str> {
    let current = combination(screens)?;
    cfg.layout_displays.iter().find_map(|(name, saved)| {
        (saved.len() == current.len()
            && saved
                .values()
                .all(|id| current.values().any(|value| value.eq_ignore_ascii_case(id))))
        .then_some(name.as_str())
    })
}

pub(crate) fn map_screens(
    slots: &[WindowSlot],
    linked: &DisplayCombination,
    screens: &[Screen],
    choices: &mut [Assignment],
) {
    for (slot, choice) in slots.iter().zip(choices) {
        if let Some(identity) = linked.get(&slot.monitor) {
            choice.screen = screens
                .iter()
                .position(|screen| {
                    screen
                        .identity
                        .as_ref()
                        .is_some_and(|id| id.eq_ignore_ascii_case(identity))
                })
                .or_else(|| screens.iter().position(|screen| screen.primary))
                .unwrap_or(0);
        }
    }
}

pub(crate) fn screens() -> Result<Vec<Screen>> {
    let mut screens = Vec::new();
    for handle in context::monitor_handles()? {
        let (name, monitor) = context::monitor_device(handle)?;
        let work = monitor.rcWork;
        ensure!(
            work.right > work.left && work.bottom > work.top,
            "显示器工作区无效"
        );
        screens.push(Screen {
            identity: monitor_identity(&name),
            name,
            work,
            primary: monitor.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    ensure!(!screens.is_empty(), "未检测到可用显示器");
    screens.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(screens)
}

#[derive(Debug)]
pub(crate) struct Candidate {
    hwnd: isize,
    stamp: ProcessStamp,
    thread: u32,
    program: String,
    class: String,
    pub title: String,
}

fn class_name(hwnd: HWND) -> Result<String> {
    let mut buffer = [0; 256];
    let count = unsafe { GetClassNameW(hwnd, &mut buffer) } as usize;
    ensure!(count > 0, "窗口已关闭");
    Ok(String::from_utf16(&buffer[..count])?)
}

fn title(hwnd: HWND) -> String {
    let mut buffer = [0; 256];
    let count = unsafe { GetWindowTextW(hwnd, &mut buffer) } as usize;
    String::from_utf16_lossy(&buffer[..count])
}

fn placement(hwnd: HWND) -> Result<WINDOWPLACEMENT> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(hwnd, &mut placement)? };
    Ok(placement)
}

impl Candidate {
    fn read(hwnd: HWND) -> Result<Self> {
        let mut pid = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let stamp = ProcessStamp::read(pid)?;
        Ok(Self {
            hwnd: hwnd.0 as isize,
            stamp,
            thread,
            program: context::query_process_path_by_pid(pid)?,
            class: class_name(hwnd)?,
            title: title(hwnd),
        })
    }

    fn verify(&self) -> Result<HWND> {
        let hwnd = HWND(self.hwnd as *mut _);
        let mut pid = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        ensure!(
            thread == self.thread
                && thread != 0
                && pid == self.stamp.pid
                && self.stamp.current()
                && !context::shell_window(hwnd)
                && unsafe { IsWindowVisible(hwnd).as_bool() }
                && class_name(hwnd)? == self.class
                && title(hwnd) == self.title,
            "窗口已变化，请刷新后重新选择"
        );
        ensure!(
            !unsafe { IsHungAppWindow(hwnd).as_bool() },
            "目标窗口未响应"
        );
        Ok(hwnd)
    }

    pub fn label(&self, private: bool) -> String {
        let program = self.program.rsplit('\\').next().unwrap_or(&self.program);
        let caption = if private { "" } else { &self.title };
        format!("{program} · {:X}  {caption}", self.hwnd)
    }

    pub fn matches(&self, slot: &WindowSlot) -> bool {
        self.program.eq_ignore_ascii_case(&slot.program) && self.class == slot.class_name
    }

    fn capture(&self, choose_window: bool) -> Result<WindowSlot> {
        let hwnd = self.verify()?;
        let handle = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let (monitor, info) = context::monitor_device(handle)?;
        let work = info.rcWork;
        let current = placement(hwnd)?;
        let minimized = unsafe { IsIconic(hwnd).as_bool() };
        let maximized = unsafe { IsZoomed(hwnd).as_bool() }
            || minimized && current.flags.contains(WPF_RESTORETOMAXIMIZED);
        let rect = current.rcNormalPosition;
        Ok(WindowSlot {
            program: self.program.clone(),
            class_name: self.class.clone(),
            monitor,
            work: [work.right - work.left, work.bottom - work.top],
            offset: [
                rect.left - info.rcMonitor.left,
                rect.top - info.rcMonitor.top,
            ],
            size: [rect.right - rect.left, rect.bottom - rect.top],
            maximized,
            choose_window,
        })
    }
}

pub(crate) fn candidates() -> Result<Vec<Candidate>> {
    let mut windows = Vec::new();
    for hwnd in launcher::windows()? {
        if let Ok(candidate) = Candidate::read(hwnd) {
            windows.push(candidate);
        }
    }
    Ok(windows)
}

pub(crate) fn capture(
    windows: &[Candidate],
    selected: &BTreeSet<usize>,
) -> Result<Vec<WindowSlot>> {
    ensure!(!selected.is_empty(), "请先选择要保存的窗口");
    selected
        .iter()
        .map(|&index| {
            let window = windows.get(index).context("窗口列表已变化")?;
            let multiple = windows
                .iter()
                .filter(|other| other.program.eq_ignore_ascii_case(&window.program))
                .nth(1)
                .is_some();
            window.capture(multiple)
        })
        .collect()
}

#[derive(Debug)]
pub(crate) struct Assignment {
    pub window: Option<usize>,
    pub screen: usize,
}

pub(crate) fn assignments(
    slots: &[WindowSlot],
    windows: &[Candidate],
    screens: &[Screen],
) -> Vec<Assignment> {
    slots
        .iter()
        .map(|slot| {
            let screen = screens
                .iter()
                .position(|screen| screen.name == slot.monitor)
                .or_else(|| screens.iter().position(|screen| screen.primary))
                .unwrap_or(0);
            let mut matching = windows
                .iter()
                .enumerate()
                .filter(|(_, window)| window.program.eq_ignore_ascii_case(&slot.program));
            let window = matching.next().and_then(|(index, candidate)| {
                (!slot.choose_window
                    && matching.next().is_none()
                    && candidate.matches(slot)
                    && slots
                        .iter()
                        .filter(|other| other.program.eq_ignore_ascii_case(&slot.program))
                        .nth(1)
                        .is_none())
                .then_some(index)
            });
            Assignment { window, screen }
        })
        .collect()
}

pub(crate) fn destination(slot: &WindowSlot, screen: &Screen) -> RECT {
    let work = screen.work;
    let axis = |index: usize, origin: i32, available: i32| {
        let relative = |value: i32| {
            (f64::from(value) * f64::from(available) / f64::from(slot.work[index])).round() as i32
        };
        let extent = relative(slot.size[index]).clamp(1, available);
        let offset = relative(slot.offset[index]).clamp(0, available - extent);
        (origin + offset, origin + offset + extent)
    };
    let (left, right) = axis(0, work.left, work.right - work.left);
    let (top, bottom) = axis(1, work.top, work.bottom - work.top);
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

pub(crate) fn restore(
    slots: &[WindowSlot],
    windows: &[Candidate],
    displays: &[Screen],
    choices: &[Assignment],
) -> Result<usize> {
    ensure!(screens()? == displays, "显示器已变化，请重新预览布局");
    ensure!(slots.len() == choices.len(), "布局已变化，请重新预览");
    let mut seen = BTreeSet::new();
    let mut moves = Vec::new();
    for (slot, choice) in slots.iter().zip(choices) {
        let Some(index) = choice.window else { continue };
        let window = windows.get(index).context("目标窗口已变化")?;
        ensure!(seen.insert(window.hwnd), "不能把一个窗口分配到多个位置");
        ensure!(window.matches(slot), "窗口所属程序或类型不匹配");
        let hwnd = window.verify()?;
        let screen = displays.get(choice.screen).context("请选择目标显示器")?;
        moves.push((
            window,
            placement(hwnd)?,
            destination(slot, screen),
            slot.maximized,
        ));
    }
    ensure!(!moves.is_empty(), "请先为布局选择已打开的窗口");
    for (index, (window, _, rect, maximized)) in moves.iter().enumerate() {
        let result = (|| -> Result<()> {
            let hwnd = window.verify()?;
            layout::restore_outer(hwnd, *rect)?;
            if *maximized {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
                }
                ensure!(unsafe { IsZoomed(hwnd).as_bool() }, "窗口不支持最大化");
            }
            Ok(())
        })();
        if let Err(error) = result {
            let mut errors = Vec::new();
            for (previous, saved, _, _) in moves[..=index].iter().rev() {
                let restored = previous.verify().and_then(|hwnd| {
                    unsafe { SetWindowPlacement(hwnd, saved)? };
                    Ok(())
                });
                if let Err(failure) = restored {
                    errors.push(format!("{}：{failure:#}", previous.label(true)));
                }
            }
            ensure!(
                errors.is_empty(),
                "恢复布局失败：{error:#}；回滚失败：{}",
                errors.join("；")
            );
            return Err(error).context("未能应用布局，已还原原有窗口位置");
        }
    }
    Ok(moves.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, validate};

    fn slot() -> WindowSlot {
        WindowSlot {
            program: r"D:\Editor\edit.exe".into(),
            class_name: "EditFrame".into(),
            monitor: "secondary".into(),
            work: [1920, 1080],
            offset: [960, 0],
            size: [960, 1080],
            maximized: false,
            choose_window: false,
        }
    }

    fn primary() -> Screen {
        Screen {
            name: "primary".into(),
            identity: Some("built-in".into()),
            work: RECT {
                left: -1366,
                top: 30,
                right: 0,
                bottom: 750,
            },
            primary: true,
        }
    }

    #[test]
    fn disconnected_display_uses_primary_and_clamps_every_edge() {
        let screen = primary();
        let mut saved = slot();
        let mapping = assignments(
            &[saved.clone()],
            &[],
            &[
                Screen {
                    name: "another".into(),
                    identity: Some("another".into()),
                    primary: false,
                    work: screen.work,
                },
                screen.clone(),
            ],
        );
        assert_eq!(mapping[0].screen, 1);
        assert_eq!(mapping[0].window, None);
        assert_eq!(
            destination(&saved, &screen),
            RECT {
                left: -683,
                top: 30,
                right: 0,
                bottom: 750
            }
        );
        for offset in [[-4096, -5000], [5000, 5000], [300, 400]] {
            for size in [[1, 1], [3840, 2160], [401, 607]] {
                saved.offset = offset;
                saved.size = size;
                let rect = destination(&saved, &screen);
                assert!(rect.left >= screen.work.left && rect.top >= screen.work.top);
                assert!(rect.right <= screen.work.right && rect.bottom <= screen.work.bottom);
                assert!(rect.right > rect.left && rect.bottom > rect.top);
            }
        }
    }

    #[test]
    fn recommendations_match_exact_devices_not_enumeration_order_or_gdi_names() -> Result<()> {
        let mut cfg = Config::default();
        let mut external = primary();
        external.name = "secondary".into();
        external.identity = Some("external".into());
        external.primary = false;
        let screens = [primary(), external.clone()];
        cfg.window_layouts.insert("工作".into(), vec![slot()]);
        cfg.layout_displays
            .insert("工作".into(), combination(&screens).unwrap());
        validate(&cfg)?;
        assert_eq!(recommended(&cfg, &screens), Some("工作"));
        assert_eq!(recommended(&cfg, &[primary()]), None);
        external.name = "new-number".into();
        let moved = [external.clone(), primary()];
        assert_eq!(recommended(&cfg, &moved), Some("工作"));
        let mut choices = assignments(&[slot()], &[], &moved);
        map_screens(
            &[slot()],
            &cfg.layout_displays["工作"],
            &moved,
            &mut choices,
        );
        assert_eq!(choices[0].screen, 0);
        external.identity = None;
        assert_eq!(recommended(&cfg, &[external.clone(), primary()]), None);
        external.identity = Some("other".into());
        assert_eq!(recommended(&cfg, &[external, primary()]), None);
        cfg.layout_displays
            .insert("未知".into(), combination(&screens).unwrap());
        assert!(validate(&cfg).is_err());
        cfg.window_layouts.insert("未知".into(), vec![slot()]);
        assert!(validate(&cfg).is_err());
        Ok(())
    }

    #[test]
    fn ambiguous_windows_require_selection_even_with_identical_titles() -> Result<()> {
        let mut saved = slot();
        let candidate = |hwnd| -> Result<Candidate> {
            Ok(Candidate {
                hwnd,
                stamp: ProcessStamp::read(std::process::id())?,
                thread: 1,
                program: saved.program.to_uppercase(),
                class: saved.class_name.clone(),
                title: "同名文档".into(),
            })
        };
        let mut windows = vec![candidate(1)?, candidate(2)?];
        let screen = [primary()];
        assert_eq!(
            assignments(&[saved.clone()], &windows, &screen)[0].window,
            None
        );
        windows.pop();
        assert_eq!(
            assignments(&[saved.clone()], &windows, &screen)[0].window,
            Some(0)
        );
        assert!(
            assignments(&[saved.clone(), saved.clone()], &windows, &screen)
                .iter()
                .all(|mapping| mapping.window.is_none())
        );
        saved.choose_window = true;
        assert_eq!(
            assignments(&[saved.clone()], &windows, &screen)[0].window,
            None
        );
        saved.choose_window = false;
        windows[0].program = r"D:\Other\edit.exe".into();
        assert_eq!(assignments(&[saved], &windows, &screen)[0].window, None);
        Ok(())
    }

    #[test]
    fn snapshots_are_optional_and_reject_invalid_dimensions() -> Result<()> {
        let mut cfg = Config::default();
        assert!(serde_json::to_value(&cfg)?.get("window_layouts").is_none());
        cfg.window_layouts.insert("工作区".into(), vec![slot()]);
        validate(&cfg)?;
        let encoded = serde_json::to_vec(&cfg)?;
        let restored: Config = serde_json::from_slice(&encoded)?;
        assert!(cfg == restored);
        cfg.window_layouts.get_mut("工作区").unwrap()[0].work[0] = 0;
        assert!(validate(&cfg).is_err());
        Ok(())
    }
}
