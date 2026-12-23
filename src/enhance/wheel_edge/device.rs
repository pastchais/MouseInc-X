use crate::actions::volume;
use anyhow::{Context, Result, ensure};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Weak,
        mpsc::{self, Receiver, Sender},
    },
    thread,
};
use windows::Win32::{
    Devices::Display::{
        DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
        GetPhysicalMonitorsFromHMONITOR, PHYSICAL_MONITOR, SetMonitorBrightness,
    },
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONULL, MonitorFromPoint},
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, PostMessageW},
};

use super::super::WHEEL_EDGE_EVENT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    Volume {
        window: isize,
        process: u32,
        step: u8,
    },
    Brightness(isize),
}

pub(super) fn brightness(point: POINT) -> Result<Command> {
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) };
    ensure!(!monitor.is_invalid(), "无法确定指针所在的显示器");
    Ok(Command::Brightness(monitor.0 as isize))
}

pub(super) struct Reply {
    pub point: POINT,
    pub result: Result<(String, Option<f32>)>,
    pub sound_device: Option<String>,
}
type Request = (Command, POINT, i16);

pub(super) struct Worker {
    requests: Sender<Request>,
    replies: Receiver<Reply>,
    pending: VecDeque<Request>,
    busy: bool,
    _lifetime: Arc<()>,
}

impl Worker {
    pub fn start(owner: HWND) -> Result<Self> {
        let (requests, inbox) = mpsc::channel::<Request>();
        let (outbox, replies) = mpsc::channel();
        let owner = owner.0 as isize;
        let lifetime = Arc::new(());
        let active = Arc::downgrade(&lifetime);
        thread::Builder::new()
            .name("MouseInc-X Wheel Device".into())
            .spawn(move || {
                while let Ok((command, point, steps)) = inbox.recv() {
                    if active.strong_count() == 0 {
                        break;
                    }
                    let (result, sound_device) = match command {
                        Command::Volume {
                            window,
                            process,
                            step,
                        } => match volume::adjust_process(process, steps, step, || {
                            let current = unsafe { GetForegroundWindow() };
                            let mut pid = 0;
                            unsafe { GetWindowThreadProcessId(current, Some(&mut pid)) };
                            active.strong_count() > 0
                                && current.0 as isize == window
                                && pid == process
                        }) {
                            Ok((title, progress, sound_device)) => {
                                (Ok((title, progress)), sound_device)
                            }
                            Err(error) => (Err(error), None),
                        },
                        Command::Brightness(monitor) => (
                            adjust_brightness(HMONITOR(monitor as _), steps, &active),
                            None,
                        ),
                    };
                    if outbox
                        .send(Reply {
                            point,
                            result,
                            sound_device,
                        })
                        .is_err()
                    {
                        break;
                    }
                    if unsafe {
                        PostMessageW(
                            Some(HWND(owner as _)),
                            WHEEL_EDGE_EVENT,
                            WPARAM(0),
                            LPARAM(0),
                        )
                    }
                    .is_err()
                    {
                        break;
                    }
                }
            })
            .context("无法启动边缘滚轮设备线程")?;
        Ok(Self {
            requests,
            replies,
            pending: VecDeque::new(),
            busy: false,
            _lifetime: lifetime,
        })
    }

    pub fn submit(&mut self, command: Command, point: POINT, steps: i16) -> Result<()> {
        // 慢速显示器上只保留一个在途请求。反向滚动独立执行，保留上下限处的回退行为。
        if self.busy {
            if let Some((last, position, count)) = self.pending.back_mut()
                && *last == command
                && count.signum() == steps.signum()
            {
                *position = point;
                *count = count.saturating_add(steps);
            } else {
                self.pending.push_back((command, point, steps));
            }
            return Ok(());
        }
        self.requests
            .send((command, point, steps))
            .map_err(|_| anyhow::anyhow!("边缘滚轮设备线程已停止"))?;
        self.busy = true;
        Ok(())
    }

    pub fn take(&mut self) -> Option<Reply> {
        let reply = self.replies.try_recv().ok()?;
        self.busy = false;
        if let Some((command, point, steps)) = self.pending.pop_front()
            && let Err(error) = self.submit(command, point, steps)
        {
            return Some(Reply {
                point,
                result: Err(error),
                sound_device: None,
            });
        }
        Some(reply)
    }
}

struct Monitors(Vec<PHYSICAL_MONITOR>);

impl Drop for Monitors {
    fn drop(&mut self) {
        let _ = unsafe { DestroyPhysicalMonitors(&self.0) };
    }
}

fn adjust_brightness(
    monitor: HMONITOR,
    steps: i16,
    active: &Weak<()>,
) -> Result<(String, Option<f32>)> {
    ensure!(steps != 0, "亮度调整步数为零");
    let mut count = 0;
    unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count) }
        .context("无法连接显示器，请检查 DDC/CI 设置")?;
    ensure!(count != 0, "显示器没有可控制的物理屏幕");
    let mut physical = vec![PHYSICAL_MONITOR::default(); count as usize];
    unsafe { GetPhysicalMonitorsFromHMONITOR(monitor, &mut physical) }
        .context("无法打开显示器，请检查 DDC/CI 设置")?;
    let monitors = Monitors(physical);
    let mut values = Vec::with_capacity(monitors.0.len());
    for physical in &monitors.0 {
        let mut minimum = 0;
        let mut current = 0;
        let mut maximum = 0;
        ensure!(
            unsafe {
                GetMonitorBrightness(
                    physical.hPhysicalMonitor,
                    &mut minimum,
                    &mut current,
                    &mut maximum,
                )
            } != 0,
            "显示器不支持 DDC/CI 亮度读取，请在显示器菜单中启用 DDC/CI"
        );
        let (next, percent) = next_brightness(minimum, current, maximum, steps)?;
        values.push((physical.hPhysicalMonitor, current, next, percent));
    }
    ensure!(active.strong_count() != 0, "亮度调节已取消");
    for (applied, (handle, current, next, _)) in values.iter().enumerate() {
        if current == next {
            continue;
        }
        if unsafe { SetMonitorBrightness(*handle, *next) } == 0 {
            let mut restored = true;
            for (rollback_handle, previous, attempted, _) in values.iter().take(applied).rev() {
                if previous != attempted {
                    restored &= unsafe { SetMonitorBrightness(*rollback_handle, *previous) } != 0;
                }
            }
            ensure!(restored, "调整亮度失败，部分显示器未能恢复原亮度");
            anyhow::bail!("调整显示器亮度失败，请在显示器菜单中启用 DDC/CI");
        }
    }
    let percentages = values.iter().map(|(_, _, _, percent)| *percent);
    let min = percentages.clone().min().context("没有可调节的显示器")?;
    let max = percentages.max().context("没有可调节的显示器")?;
    let label = if min == max {
        format!("亮度 {min}%")
    } else {
        format!("亮度 {min}%–{max}%")
    };
    Ok((label, Some(f32::from(max) / 100.0)))
}

fn next_brightness(minimum: u32, current: u32, maximum: u32, steps: i16) -> Result<(u32, u8)> {
    ensure!(
        maximum > minimum && (minimum..=maximum).contains(&current),
        "显示器返回了无效的亮度范围"
    );
    let range = i64::from(maximum - minimum);
    let delta = ((range * i64::from(steps.unsigned_abs()) + 10) / 20).max(1);
    let next = (i64::from(current) + i64::from(steps.signum()) * delta)
        .clamp(i64::from(minimum), i64::from(maximum));
    let percent = ((next - i64::from(minimum)) * 100 + range / 2) / range;
    Ok((next as u32, percent as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_scroll_batches_keep_reversals_and_stop_on_disable() -> Result<()> {
        let (requests, inbox) = mpsc::channel();
        let (outbox, replies) = mpsc::channel();
        let lifetime = Arc::new(());
        let active = Arc::downgrade(&lifetime);
        let mut worker = Worker {
            requests,
            replies,
            pending: VecDeque::new(),
            busy: false,
            _lifetime: lifetime,
        };
        let point = POINT::default();
        let target = Command::Brightness(1);
        for steps in [1, 2, 3, -1] {
            worker.submit(target, point, steps)?;
        }
        assert_eq!(inbox.try_recv()?.2, 1);
        assert!(inbox.try_recv().is_err());
        outbox
            .send(Reply {
                point,
                result: Ok(("亮度 5%".into(), Some(0.05))),
                sound_device: None,
            })
            .unwrap();
        assert!(worker.take().is_some());
        assert_eq!(inbox.try_recv()?.2, 5);
        assert_eq!(worker.pending.front().unwrap().2, -1);
        drop(worker);
        assert_eq!(active.strong_count(), 0);
        assert!(matches!(
            inbox.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        Ok(())
    }

    #[test]
    fn hardware_ranges_have_relative_steps_and_clamp_at_both_ends() -> Result<()> {
        assert_eq!(next_brightness(20, 120, 220, 2)?, (140, 60));
        assert_eq!(next_brightness(0, 249, 255, 1)?, (255, 100));
        assert_eq!(next_brightness(10, 11, 110, -10)?, (10, 0));
        assert_eq!(next_brightness(0, 0, u32::MAX, i16::MAX)?, (u32::MAX, 100));
        assert!(next_brightness(50, 50, 50, 1).is_err());
        assert!(next_brightness(50, 1, 100, 1).is_err());
        Ok(())
    }
}
