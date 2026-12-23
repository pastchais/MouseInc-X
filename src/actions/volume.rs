mod apartment;
mod feedback;
pub(crate) mod system_keys;

use crate::{
    config::{Config, VolumeConfig, VolumeOp, VolumeOsdMode},
    diagnostics::{Event, record},
    gesture::overlay::{HudOverlay, HudSpec},
    modules::context,
    theme::BrandPalette,
};
use anyhow::{Context, Result, ensure};
use apartment::Apartment;
use feedback::Level;
#[cfg(feature = "settings-ui")]
pub(crate) use feedback::validate_custom_sound;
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
    still_active: impl FnOnce() -> bool,
) -> Result<(String, Option<f32>, Option<String>)> {
    ensure!(pid != 0, "无法确定前台进程");
    let _apartment = Apartment::enter()?;
    unsafe {
        let device = default_output()?;
        let raw_id = device.GetId().context("无法获取默认输出设备标识")?;
        let device_id = raw_id.to_string();
        CoTaskMemFree(Some(raw_id.0.cast()));
        let device_id = device_id?;
        let manager: IAudioSessionManager2 = device
            .Activate(CLSCTX_ALL, None)
            .context("无法访问默认输出设备的音频会话")?;
        let sessions = manager.GetSessionEnumerator()?;
        let mut targets = Vec::new();
        for index in 0..sessions.GetCount()? {
            let control = sessions.GetSession(index)?;
            if control.cast::<IAudioSessionControl2>()?.GetProcessId()? == pid {
                let target = control.cast::<ISimpleAudioVolume>()?;
                let scalar = target.GetMasterVolume()?;
                let before = (scalar * 100.0).round() as i32;
                let after = (before + i32::from(steps) * i32::from(step_percent)).clamp(0, 100);
                targets.push((target, scalar, after as u8));
            }
        }
        ensure!(still_active(), "前台应用已变化，已取消音量调节");
        if targets.is_empty() {
            crate::diagnostics::record(crate::diagnostics::Event::VolumeNoSession);
            return Ok(("前台应用在默认输出上暂无音频会话".into(), None, None));
        }
        let mut muted = true;
        let mut min = 100;
        let mut max = 0;
        let mut changed = false;
        for (index, (target, original, after)) in targets.iter().enumerate() {
            let scalar = f32::from(*after) / 100.0;
            let result = (|| -> Result<Level> {
                if *original != scalar {
                    target.SetMasterVolume(scalar, std::ptr::null())?;
                }
                Ok(Level::new(
                    target.GetMasterVolume()?,
                    target.GetMute()?.as_bool(),
                ))
            })();
            let level = match result {
                Ok(level) => level,
                Err(error) => {
                    let mut restored = true;
                    for (previous, level, _) in targets[..=index].iter().rev() {
                        restored &= previous.SetMasterVolume(*level, std::ptr::null()).is_ok();
                    }
                    ensure!(restored, "调整前台进程音量失败，部分会话未能恢复原音量");
                    return Err(error).context("调整前台进程音量失败");
                }
            };
            changed |= *original != scalar;
            muted &= level.muted;
            min = min.min(level.percent);
            max = max.max(level.percent);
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
        Ok((
            format!("{state} {percent}"),
            progress,
            changed.then_some(device_id),
        ))
    }
}

impl Endpoint {
    // 默认设备可能在两次滚动之间变化，禁止长期缓存终端接口。
    fn current() -> Result<Self> {
        Self::open(None)
    }

    fn open(output: Option<&mut String>) -> Result<Self> {
        let apartment = Apartment::enter()?;
        unsafe {
            let device = default_output()?;
            if let Some(output) = output {
                *output = output_name(&device).unwrap_or_else(|_| "默认输出（名称不可用）".into());
            }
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
        Ok(Level::new(scalar, mute.as_bool()))
    }

    fn change(&self, before: Level, op: VolumeOp, step_percent: u8) -> Result<Level> {
        let steps = match op {
            VolumeOp::Up => 1,
            VolumeOp::Down => -1,
            VolumeOp::WheelSteps(steps) => steps,
            VolumeOp::ToggleMute => {
                unsafe { self.volume.SetMute(!before.muted, std::ptr::null()) }
                    .context("切换系统静音失败")?;
                return self.level();
            }
        };
        let percent = before.stepped(steps, step_percent);
        if percent == before.percent {
            return Ok(before);
        }
        unsafe {
            self.volume
                .SetMasterVolumeLevelScalar(f32::from(percent) / 100.0, std::ptr::null())
        }
        .context("调整系统音量失败")?;
        self.level()
    }
}

fn output_name(device: &IMMDevice) -> Result<String> {
    use windows::Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        System::Com::{
            STGM_READ,
            StructuredStorage::{PropVariantClear, PropVariantToString},
        },
    };
    let mut name = [0_u16; 512];
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        let mut value = store.GetValue(&PKEY_Device_FriendlyName)?;
        let result = PropVariantToString(&value, &mut name);
        PropVariantClear(&mut value)?;
        result?;
    }
    let length = name
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(name.len());
    ensure!(length > 0, "默认设备未提供名称");
    Ok(String::from_utf16(&name[..length])?)
}

pub fn preview_once(options: &VolumeConfig) -> Result<String> {
    ensure!(options.preview_sound, "音量提示音已关闭");
    ensure!(
        matches!(options.cold_start_ms, 0 | 80 | 160),
        "提示音前导时长无效"
    );
    let mut output = String::new();
    let endpoint =
        Endpoint::open(Some(&mut output)).inspect_err(|_| record(Event::VolumeEndpointFailed))?;
    let level = endpoint
        .level()
        .inspect_err(|_| record(Event::VolumeReadFailed))?;
    ensure!(!level.muted, "{output} 已静音，解除静音后可再次试听");
    ensure!(level.percent > 0, "{output} 音量为 0%，调高后可再次试听");
    system_keys::play_preview_immediate(options, &endpoint.id)?;
    record(Event::VolumePlayStarted);
    Ok(format!("{output} · {}%", level.percent))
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

pub fn adjust(owner: HWND, point: POINT, op: VolumeOp, cfg: &Config) -> Result<Option<Change>> {
    let options = &cfg.wheel_edge.volume;
    let osd_mode = options.effective_osd_mode();
    let result = STATE.with(|cell| {
        let endpoint = Endpoint::current().inspect_err(|_| record(Event::VolumeEndpointFailed))?;
        let before = endpoint
            .level()
            .inspect_err(|_| record(Event::VolumeReadFailed))?;
        if osd_mode == VolumeOsdMode::Native {
            system_keys::send_native_volume_key(op)?;
            system_keys::queue_feedback(endpoint.id, before, op, None, options)?;
            let mut state = cell.borrow_mut();
            state.hide_now();
            state.schedule(owner)?;
            return Ok(None);
        }
        let level = endpoint.change(before, op, options.step_percent)?;
        system_keys::queue_feedback(endpoint.id, before, op, Some(level), options)?;
        let mut state = cell.borrow_mut();
        if osd_mode != VolumeOsdMode::Off {
            let label = if level.muted { "已静音" } else { "音量" };
            state.show(
                &format!("{label} {}%", level.percent),
                !level.muted,
                Some(level.scalar),
                point,
                cfg,
            )?;
        } else {
            state.hide_now();
        }
        state.schedule(owner)?;
        Ok(Some(Change {
            before: before.percent,
            after: level.percent,
            muted: level.muted,
        }))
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
    sound_device: Option<&str>,
    cfg: &Config,
) -> Result<()> {
    if let Some(device) = sound_device
        && cfg.wheel_edge.volume.preview_sound
        && let Err(error) =
            system_keys::queue_sound_feedback(device.to_owned(), &cfg.wheel_edge.volume)
    {
        record(Event::VolumePlayFailed);
        eprintln!("音量提示音播放失败：{error:#}");
    }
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
    system_keys::cancel_feedback();
    hide_overlay(owner);
}

pub fn hide_overlay(owner: HWND) {
    STATE.with(|cell| {
        let old = cell.take();
        if old.timer.is_some() {
            unsafe {
                let _ = KillTimer(Some(owner), TIMER);
            }
        }
    });
}
