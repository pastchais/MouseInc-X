mod apartment;
mod feedback;
pub(crate) mod system_keys;

#[cfg(feature = "settings-ui")]
use crate::config::VolumeConfig;
use crate::{
    config::{Config, VolumeOp, VolumeOsdMode},
    gesture::overlay::{HudOverlay, HudSpec},
    modules::context,
    theme::BrandPalette,
};
use anyhow::{Context, Result, ensure};
use apartment::Apartment;
use feedback::Level;
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
use tiny_skia::Color;
use windows::{
    Win32::{
        Foundation::{HWND, POINT},
        Media::Audio::{
            Endpoints::IAudioEndpointVolume, IAudioSessionControl2, IAudioSessionManager2,
            IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eMultimedia,
            eRender,
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        UI::WindowsAndMessaging::{KillTimer, SetTimer},
    },
    core::Interface,
};

pub const TIMER: usize = 18;

#[derive(Clone, Copy, Debug)]
pub struct Change {
    pub before: u8,
    pub after: u8,
    pub muted: bool,
}

struct Endpoint {
    id: String,
    volume: IAudioEndpointVolume,
    // Rust 按声明顺序销毁字段，终端接口必须先于 COM 作用域释放。
    _apartment: Option<Apartment>,
}

fn default_output() -> Result<IMMDevice> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .context("无法连接 Windows 音频服务")?;
        enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .context("默认音频输出设备不可用，请检查扬声器或耳机")
    }
}

pub(crate) fn adjust_process(
    pid: u32,
    steps: i16,
    step_percent: u8,
) -> Result<(String, Option<f32>)> {
    ensure!(pid != 0, "无法确定前台进程");
    let _apartment = Apartment::enter()?;
    unsafe {
        let manager: IAudioSessionManager2 = default_output()?
            .Activate(CLSCTX_ALL, None)
            .context("无法访问默认输出设备的音频会话")?;
        let sessions = manager.GetSessionEnumerator()?;
        let mut targets = Vec::new();
        let mut muted = true;
        for index in 0..sessions.GetCount()? {
            let control = sessions.GetSession(index)?;
            if control.cast::<IAudioSessionControl2>()?.GetProcessId()? == pid {
                let target = control.cast::<ISimpleAudioVolume>()?;
                let scalar = target.GetMasterVolume()?;
                let before = (scalar * 100.0).round() as i32;
                let after = (before + i32::from(steps) * i32::from(step_percent)).clamp(0, 100);
                muted &= target.GetMute()?.as_bool();
                targets.push((target, scalar, after as u8));
            }
        }
        ensure!(!targets.is_empty(), "前台进程在默认输出设备上没有音频会话");
        let mut min = 100;
        let mut max = 0;
        for (index, (target, original, after)) in targets.iter().enumerate() {
            let scalar = f32::from(*after) / 100.0;
            if *original != scalar
                && let Err(error) = target.SetMasterVolume(scalar, std::ptr::null())
            {
                let mut restored = true;
                for (previous, level, _) in targets[..index].iter().rev() {
                    restored &= previous.SetMasterVolume(*level, std::ptr::null()).is_ok();
                }
                ensure!(restored, "调整前台进程音量失败，部分会话未能恢复原音量");
                return Err(error).context("调整前台进程音量失败");
            }
            min = min.min(*after);
            max = max.max(*after);
        }
        let percent = if min == max {
            format!("{max}%")
        } else {
            format!("{min}%–{max}%")
        };
        let state = if muted {
            "应用已静音"
        } else {
            "应用音量"
        };
        let progress = Some(f32::from(max) / 100.0);
        Ok((format!("{state} {percent}"), progress))
    }
}

impl Endpoint {
    // 默认设备可能在两次滚动之间变化，禁止长期缓存终端接口。
    fn current() -> Result<Self> {
        let apartment = Apartment::enter()?;
        unsafe {
            let device = default_output()?;
            let raw_id = device.GetId().context("无法获取默认输出设备标识")?;
            let id = raw_id.to_string();
            CoTaskMemFree(Some(raw_id.0.cast()));
            let volume = device
                .Activate(CLSCTX_ALL, None)
                .context("默认输出设备不支持系统音量控制")?;
            Ok(Self {
                id: id?,
                volume,
                _apartment: apartment,
            })
        }
    }

    fn raw_level(&self) -> Result<(f32, Level)> {
        let scalar =
            unsafe { self.volume.GetMasterVolumeLevelScalar() }.context("读取输出音量失败")?;
        let mute = unsafe { self.volume.GetMute() }.context("读取静音状态失败")?;
        let clamped = scalar.clamp(0.0, 1.0);
        Ok((
            clamped,
            Level {
                device: self.id.clone(),
                percent: (clamped * 100.0).round() as u8,
                muted: mute.as_bool(),
            },
        ))
    }

    fn level(&self) -> Result<Level> {
        Ok(self.raw_level()?.1)
    }

    fn change(&self, op: VolumeOp, step_percent: u8) -> Result<(u8, Level)> {
        let before = self.level()?;
        let steps = match op {
            VolumeOp::Up => 1,
            VolumeOp::Down => -1,
            VolumeOp::WheelSteps(steps) => steps,
            VolumeOp::ToggleMute => {
                unsafe { self.volume.SetMute(!before.muted, std::ptr::null()) }
                    .context("切换系统静音失败")?;
                return Ok((before.percent, self.level()?));
            }
        };
        let percent = before.stepped(steps, step_percent);
        if percent == before.percent {
            return Ok((before.percent, before));
        }
        unsafe {
            self.volume
                .SetMasterVolumeLevelScalar(f32::from(percent) / 100.0, std::ptr::null())
        }
        .context("调整系统音量失败")?;
        Ok((before.percent, self.level()?))
    }

    /// 注入系统原生音量按键，绝不在主线程阻塞等待音量回读；实际变化校验与提示音由后台音频线程异步完成。
    fn trigger_native(&self, op: VolumeOp) -> Result<(system_keys::Level, Change, bool)> {
        let (scalar, before) = self.raw_level()?;
        let before_key = system_keys::Level {
            scalar,
            percent: before.percent,
            muted: before.muted,
        };
        let (vk, repeat, predicted_after, predicted_muted, expects_change) = match op {
            VolumeOp::Up => (
                system_keys::VOLUME_UP,
                1,
                before.stepped(1, 2),
                false,
                before.percent < 100 || before.muted,
            ),
            VolumeOp::Down => (
                system_keys::VOLUME_DOWN,
                1,
                before.stepped(-1, 2),
                before.muted && before.percent == 0,
                before.percent > 0 || before.muted,
            ),
            VolumeOp::ToggleMute => (
                system_keys::VOLUME_MUTE,
                1,
                before.percent,
                !before.muted,
                true,
            ),
            VolumeOp::WheelSteps(steps) if steps > 0 => (
                system_keys::VOLUME_UP,
                steps.unsigned_abs().min(25) as usize,
                before.stepped(steps, 2),
                false,
                before.percent < 100 || before.muted,
            ),
            VolumeOp::WheelSteps(steps) if steps < 0 => (
                system_keys::VOLUME_DOWN,
                steps.unsigned_abs().min(25) as usize,
                before.stepped(steps, 2),
                before.muted && before.percent == 0,
                before.percent > 0 || before.muted,
            ),
            VolumeOp::WheelSteps(_) => {
                return Ok((
                    before_key,
                    Change {
                        before: before.percent,
                        after: before.percent,
                        muted: before.muted,
                    },
                    false,
                ));
            }
        };
        system_keys::send_native_volume_key(vk, repeat)?;
        Ok((
            before_key,
            Change {
                before: before.percent,
                after: predicted_after,
                muted: predicted_muted,
            },
            expects_change,
        ))
    }
}

#[cfg(feature = "settings-ui")]
pub fn preview_once(options: &VolumeConfig) -> Result<u8> {
    let level = Endpoint::current()?.level()?;
    ensure!(!level.muted, "默认输出已静音，解除静音后可再次试听");
    ensure!(level.percent > 0, "默认输出音量为 0%，调高后可再次试听");
    system_keys::play_preview_immediate(options)?;
    Ok(level.percent)
}

#[derive(Default)]
struct Feedback {
    hud: Option<HudOverlay>,
    hide_at: Option<Instant>,
    timer: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<Feedback> = RefCell::new(Feedback::default());
}

impl Feedback {
    fn show(
        &mut self,
        title: &str,
        matched: bool,
        progress: Option<f32>,
        point: POINT,
        cfg: &Config,
    ) -> Result<()> {
        let (screen, dpi) = context::screen(point)?;
        let [r, g, b, a] = BrandPalette::radial(cfg).radial_active;
        let spec = HudSpec {
            title,
            subtitle: None,
            matched,
            accent: Color::from_rgba8(r, g, b, a),
            font_size: 21.0,
            direction: None,
            cancelled: false,
            cursor: Some(point),
            opacity: 1.0,
        };
        if self.hud.is_none() {
            self.hud = Some(HudOverlay::new()?);
        }
        self.hud
            .as_mut()
            .unwrap()
            .draw_with_progress(screen, dpi, &spec, progress)?;
        self.hide_at = Some(Instant::now() + Duration::from_millis(900));
        Ok(())
    }

    fn hide_now(&mut self) {
        self.hud = None;
        self.hide_at = None;
    }

    fn schedule(&mut self, owner: HWND) -> Result<()> {
        let next = self.hide_at;
        if self.timer == next {
            return Ok(());
        }
        if let Some(deadline) = next {
            let ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u32
                + 1;
            ensure!(
                unsafe { SetTimer(Some(owner), TIMER, ms, None) } != 0,
                "音量反馈定时器启动失败"
            );
        } else {
            unsafe { KillTimer(Some(owner), TIMER)? };
        }
        self.timer = next;
        Ok(())
    }

    fn tick(&mut self, owner: HWND) -> Result<()> {
        // WM_TIMER 为周期定时器，早到或旧消息也要按剩余时间重新计算下一次截止点。
        if self.timer.is_some() {
            unsafe { KillTimer(Some(owner), TIMER)? };
            self.timer = None;
        }
        let now = Instant::now();
        if self.hide_at.is_some_and(|hide| now >= hide) {
            self.hud = None;
            self.hide_at = None;
        }
        self.schedule(owner)
    }
}

fn should_play_tone(
    op: VolumeOp,
    before: u8,
    after: &Level,
    preview_sound: bool,
    mute_sound: bool,
) -> bool {
    if !preview_sound {
        return false;
    }
    if op == VolumeOp::ToggleMute {
        return mute_sound && after.audible();
    }
    before != after.percent && (after.audible() || (mute_sound && after.muted && after.percent > 0))
}

pub fn adjust(owner: HWND, point: POINT, op: VolumeOp, cfg: &Config) -> Result<Change> {
    let options = &cfg.wheel_edge.volume;
    let osd_mode = options.effective_osd_mode();
    let use_native = osd_mode == VolumeOsdMode::Native
        && (op == VolumeOp::ToggleMute || options.step_percent == 2);
    let result = STATE.with(|cell| {
        let endpoint = Endpoint::current()?;
        if use_native {
            let (before_key, change, expects_change) = endpoint.trigger_native(op)?;
            if options.preview_sound
                && expects_change
                && (op != VolumeOp::ToggleMute || options.mute_sound)
            {
                system_keys::queue_native_verify(op, before_key, options)?;
            }
            let mut state = cell.borrow_mut();
            state.hide_now();
            state.schedule(owner)?;
            return Ok(change);
        }
        let (before, level) = endpoint.change(op, options.step_percent)?;
        if should_play_tone(
            op,
            before,
            &level,
            options.preview_sound,
            options.mute_sound,
        ) {
            system_keys::queue_feedback(options)?;
        }
        let mut state = cell.borrow_mut();
        if osd_mode != VolumeOsdMode::Off {
            let label = if level.muted { "已静音" } else { "音量" };
            state.show(
                &format!("{label} {}%", level.percent),
                !level.muted,
                Some(f32::from(level.percent) / 100.0),
                point,
                cfg,
            )?;
        } else {
            state.hide_now();
        }
        state.schedule(owner)?;
        Ok(Change {
            before,
            after: level.percent,
            muted: level.muted,
        })
    });
    if result.is_err() {
        reset(owner);
    }
    result
}

pub(crate) fn show_percent(
    owner: HWND,
    point: POINT,
    title: &str,
    progress: Option<f32>,
    cfg: &Config,
) -> Result<()> {
    if cfg.wheel_edge.volume.effective_osd_mode() == VolumeOsdMode::Off {
        return Ok(());
    }
    let result = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.show(title, true, progress, point, cfg)?;
        state.schedule(owner)
    });
    if result.is_err() {
        reset(owner);
    }
    result
}

pub fn tick(owner: HWND) -> Result<()> {
    let result = STATE.with(|cell| cell.borrow_mut().tick(owner));
    if result.is_err() {
        reset(owner);
    }
    result
}

pub fn reset(owner: HWND) {
    STATE.with(|cell| {
        let old = cell.take();
        if old.timer.is_some() {
            unsafe {
                let _ = KillTimer(Some(owner), TIMER);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lvl(percent: u8, muted: bool) -> Level {
        Level {
            device: "test".into(),
            percent,
            muted,
        }
    }

    #[test]
    fn tone_triggers_only_on_real_audible_change_or_explicit_mute_sound() {
        assert!(should_play_tone(
            VolumeOp::Up,
            50,
            &lvl(52, false),
            true,
            false
        ));
        assert!(!should_play_tone(
            VolumeOp::Up,
            50,
            &lvl(52, false),
            false,
            false
        ));
        assert!(!should_play_tone(
            VolumeOp::Up,
            100,
            &lvl(100, false),
            true,
            false
        ));
        assert!(!should_play_tone(
            VolumeOp::Down,
            0,
            &lvl(0, false),
            true,
            false
        ));
        assert!(!should_play_tone(
            VolumeOp::Down,
            2,
            &lvl(0, false),
            true,
            false
        ));
        assert!(!should_play_tone(
            VolumeOp::Up,
            50,
            &lvl(52, true),
            true,
            false
        ));
        assert!(should_play_tone(
            VolumeOp::Up,
            50,
            &lvl(52, true),
            true,
            true
        ));
        assert!(!should_play_tone(
            VolumeOp::ToggleMute,
            50,
            &lvl(52, false),
            true,
            false
        ));
        assert!(should_play_tone(
            VolumeOp::ToggleMute,
            50,
            &lvl(52, false),
            true,
            true
        ));
    }
}
