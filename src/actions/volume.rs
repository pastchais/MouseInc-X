mod apartment;
mod feedback;
pub(crate) mod system_keys;

use crate::{
    config::{Config, VolumeOp},
    gesture::overlay::{HudOverlay, HudSpec},
    modules::context,
    theme::BrandPalette,
};
use anyhow::{Context, Result, ensure};
use apartment::Apartment;
use feedback::Level;
#[cfg(feature = "settings-ui")]
use std::sync::OnceLock;
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
use tiny_skia::Color;
#[cfg(feature = "settings-ui")]
use windows::{
    Win32::Media::Audio::{PlaySoundA, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_SYNC},
    core::PCSTR,
};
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

pub(crate) fn adjust_process(pid: u32, steps: i16, step_percent: u8) -> Result<String> {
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
        Ok(format!("{state} {percent}"))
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

    fn level(&self) -> Result<Level> {
        let scalar =
            unsafe { self.volume.GetMasterVolumeLevelScalar() }.context("读取输出音量失败")?;
        let mute = unsafe { self.volume.GetMute() }.context("读取静音状态失败")?;
        Ok(Level {
            device: self.id.clone(),
            percent: (scalar * 100.0).round() as u8,
            muted: mute.as_bool(),
        })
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
}

#[cfg(feature = "settings-ui")]
fn play() -> Result<()> {
    // 异步播放期间 WinMM 保留内存指针，同一段 PCM 只生成一次。
    static SAMPLE: OnceLock<Vec<u8>> = OnceLock::new();
    let bytes = SAMPLE.get_or_init(feedback::wav);
    let playing = unsafe {
        PlaySoundA(
            PCSTR(bytes.as_ptr()),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        )
    };
    ensure!(
        playing.as_bool(),
        "试听播放失败，请检查默认输出设备和音频服务"
    );
    Ok(())
}

#[cfg(feature = "settings-ui")]
fn stop_playback() {
    // WinMM 的空声音请求仅停止本进程启动的异步播放。
    unsafe {
        let _ = PlaySoundA(PCSTR::null(), None, SND_SYNC);
    }
}

#[cfg(feature = "settings-ui")]
pub fn preview_once() -> Result<u8> {
    stop_playback();
    let level = Endpoint::current()?.level()?;
    ensure!(!level.muted, "默认输出已静音，解除静音后可再次试听");
    ensure!(level.percent > 0, "默认输出音量为 0%，调高后可再次试听");
    play()?;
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
    fn show(&mut self, title: &str, matched: bool, point: POINT, cfg: &Config) -> Result<()> {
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
        self.hud.as_mut().unwrap().draw(screen, dpi, &spec)?;
        self.hide_at = Some(Instant::now() + Duration::from_millis(900));
        Ok(())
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

pub fn adjust(owner: HWND, point: POINT, op: VolumeOp, cfg: &Config) -> Result<Change> {
    let options = cfg.wheel_edge.volume;
    let result = STATE.with(|cell| {
        let (before, level) = Endpoint::current()?.change(op, options.step_percent)?;
        let changed = op != VolumeOp::ToggleMute && before != level.percent;
        if options.preview_sound && changed && level.audible() {
            system_keys::queue_target(level.percent)?;
        }
        let mut state = cell.borrow_mut();
        if options.show_osd {
            let label = if level.muted {
                "已静音 ·"
            } else {
                "音量"
            };
            state.show(
                &format!("{label} {}%", level.percent),
                !level.muted,
                point,
                cfg,
            )?;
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

pub(crate) fn show_percent(owner: HWND, point: POINT, title: &str, cfg: &Config) -> Result<()> {
    if !cfg.wheel_edge.volume.show_osd {
        return Ok(());
    }
    let result = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        state.show(title, true, point, cfg)?;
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
