use super::feedback::{SoundPayload, SoundSpec, resolve_payload};
use crate::{
    config::{VolumeConfig, VolumeOp},
    pointer::down,
};
use anyhow::{Context, Result, ensure};
use std::{
    marker::PhantomData,
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Media::Audio::Endpoints::IAudioEndpointVolume,
        Media::Audio::{
            IMMDeviceEnumerator, MMDeviceEnumerator, PlaySoundA, PlaySoundW, SND_ALIAS, SND_ASYNC,
            SND_MEMORY, SND_NODEFAULT, SND_SYNC, eMultimedia, eRender,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
        UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
            KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
        },
    },
    core::{PCSTR, w},
};

pub(crate) const VOLUME_UP: u16 = 175;
pub(crate) const VOLUME_DOWN: u16 = 174;
pub(crate) const VOLUME_MUTE: u16 = 173;
const MIN_FEEDBACK_GAP: Duration = Duration::from_millis(65);

struct Apartment(PhantomData<*mut ()>);

impl Apartment {
    fn enter() -> Result<Option<Self>> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            return Ok(None);
        }
        hr.ok().context("初始化 Windows 音频组件失败")?;
        Ok(Some(Self(PhantomData)))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Level {
    pub(crate) scalar: f32,
    pub(crate) percent: u8,
    pub(crate) muted: bool,
}

impl Level {
    pub(crate) fn audible(self) -> bool {
        !self.muted && self.percent > 0 && self.scalar > 0.0
    }
}

pub(crate) fn should_play(vk: u16, before: Level, after: Level, mute_sound: bool) -> bool {
    if vk == VOLUME_MUTE {
        return mute_sound && !after.muted && after.audible();
    }
    before.scalar != after.scalar
        && (after.audible() || (mute_sound && after.muted && after.percent > 0))
}

pub(crate) fn is_volume_key(vk: u16) -> bool {
    matches!(vk, VOLUME_UP | VOLUME_DOWN | VOLUME_MUTE)
}

fn endpoint() -> Result<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .context("无法连接 Windows 音频服务")?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .context("默认音频输出设备不可用")?;
        device
            .Activate(CLSCTX_ALL, None)
            .context("默认输出设备不支持系统音量控制")
    }
}

fn read_level(endpoint: &IAudioEndpointVolume) -> Result<Level> {
    let scalar = unsafe {
        endpoint
            .GetMasterVolumeLevelScalar()
            .context("读取输出音量失败")?
    };
    let muted = unsafe { endpoint.GetMute().context("读取静音状态失败")? }.as_bool();
    let scalar = scalar.clamp(0.0, 1.0);
    Ok(Level {
        scalar,
        percent: (scalar * 100.0).round() as u8,
        muted,
    })
}

fn key_input(vk: u16, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS::default();
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if matches!(vk, 173..=179 | 91 | 92 | 163 | 165) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

/// 注入原生媒体音量键，唤醒 Windows 原生音量变化条。
/// 发送前先释放当前按下的修饰键，避免热键场景下壳层忽略带修饰的音量键。
pub(crate) fn send_native_volume_key(vk: u16, repeat: usize) -> Result<()> {
    ensure!(is_volume_key(vk), "无效的系统音量键");
    let count = repeat.clamp(1, 25);
    let mut events = Vec::with_capacity(8 + count * 2);
    for (generic, left, right) in [(18, 164, 165), (17, 162, 163), (16, 160, 161), (0, 91, 92)] {
        let start = events.len();
        for mod_vk in [left, right] {
            if down(mod_vk) {
                events.push(key_input(mod_vk, true));
            }
        }
        if generic != 0 && events.len() == start && down(generic) {
            events.push(key_input(generic, true));
        }
    }
    for _ in 0..count {
        events.push(key_input(vk, false));
        events.push(key_input(vk, true));
    }
    let sent = unsafe { SendInput(&events, size_of::<INPUT>() as i32) };
    ensure!(sent as usize == events.len(), "发送系统音量按键失败");
    Ok(())
}

fn expects_level_change(vk: u16, before: Level) -> bool {
    match vk {
        VOLUME_UP => before.percent < 100 || before.muted,
        VOLUME_DOWN => before.percent > 0 || before.muted,
        VOLUME_MUTE => true,
        _ => false,
    }
}

fn poll_after_level(endpoint: &IAudioEndpointVolume, vk: u16, before: Level) -> Result<Level> {
    if !expects_level_change(vk, before) {
        return read_level(endpoint);
    }
    let start = Instant::now();
    loop {
        let after = read_level(endpoint)?;
        if after.percent != before.percent || after.muted != before.muted {
            return Ok(after);
        }
        if start.elapsed() >= Duration::from_millis(32) {
            return Ok(after);
        }
        thread::sleep(Duration::from_millis(4));
    }
}

/// 异步抢占式播放：停止/覆盖上一帧音频避免叠加，同时保证 `Owned` 缓冲区在播放结束前绝不被释放。
struct Player {
    owned: Option<Arc<Vec<u8>>>,
}

impl Player {
    fn new() -> Self {
        Self { owned: None }
    }

    fn stop_if_owned_changes(&mut self, incoming: Option<&Arc<Vec<u8>>>) {
        let must_stop = match (&self.owned, incoming) {
            (Some(prev), Some(next)) => !Arc::ptr_eq(prev, next),
            (Some(_), None) => true,
            (None, _) => false,
        };
        if must_stop {
            unsafe {
                let _ = PlaySoundA(PCSTR::null(), None, SND_SYNC);
            }
            self.owned = None;
        }
    }

    fn play_payload(&mut self, payload: SoundPayload) -> bool {
        match payload {
            SoundPayload::Static(bytes) => {
                self.stop_if_owned_changes(None);
                unsafe {
                    PlaySoundA(
                        PCSTR(bytes.as_ptr()),
                        None,
                        SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
                    )
                    .as_bool()
                }
            }
            SoundPayload::Owned(bytes) => {
                self.stop_if_owned_changes(Some(&bytes));
                let ptr = bytes.as_ptr();
                self.owned = Some(bytes);
                unsafe {
                    PlaySoundA(PCSTR(ptr), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT).as_bool()
                }
            }
            SoundPayload::SystemAlias => {
                self.stop_if_owned_changes(None);
                unsafe {
                    PlaySoundW(
                        w!("SystemDefault"),
                        None,
                        SND_ALIAS | SND_ASYNC | SND_NODEFAULT,
                    )
                    .as_bool()
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum FeedbackTask {
    Play(SoundSpec),
    VerifyNative {
        vk: u16,
        before: Level,
        spec: SoundSpec,
        mute_sound: bool,
    },
}

/// 单槽最新值合并：连续滚动覆盖旧帧，绝不积压拖尾连响。
struct FeedbackSlot {
    latest: Mutex<Option<FeedbackTask>>,
    wake: Condvar,
}

impl FeedbackSlot {
    fn new() -> Self {
        Self {
            latest: Mutex::new(None),
            wake: Condvar::new(),
        }
    }

    fn push(&self, task: FeedbackTask) -> Result<()> {
        let mut slot = self
            .latest
            .lock()
            .map_err(|_| anyhow::anyhow!("音量反馈锁异常"))?;
        *slot = Some(task);
        self.wake.notify_one();
        Ok(())
    }

    fn take_blocking(&self) -> Option<FeedbackTask> {
        let mut slot = self.latest.lock().ok()?;
        while slot.is_none() {
            slot = self.wake.wait(slot).ok()?;
        }
        slot.take()
    }

    fn try_take(&self) -> Option<FeedbackTask> {
        self.latest.lock().ok()?.take()
    }
}

fn resolve_task(task: FeedbackTask) -> Option<SoundSpec> {
    match task {
        FeedbackTask::Play(spec) => Some(spec),
        FeedbackTask::VerifyNative {
            vk,
            before,
            spec,
            mute_sound,
        } => {
            let _apartment = Apartment::enter().ok()?;
            let ep = endpoint().ok()?;
            let after = poll_after_level(&ep, vk, before).ok()?;
            should_play(vk, before, after, mute_sound).then_some(spec)
        }
    }
}

fn playback_slot() -> Result<&'static Arc<FeedbackSlot>> {
    static PLAYBACK: OnceLock<std::result::Result<Arc<FeedbackSlot>, String>> = OnceLock::new();
    match PLAYBACK.get_or_init(|| {
        let slot = Arc::new(FeedbackSlot::new());
        let worker_slot = slot.clone();
        thread::Builder::new()
            .name("MouseInc-X volume feedback".into())
            .spawn(move || {
                let mut player = Player::new();
                let mut last_played: Option<Instant> = None;
                while let Some(mut task) = worker_slot.take_blocking() {
                    if let Some(last) = last_played {
                        let elapsed = last.elapsed();
                        if elapsed < MIN_FEEDBACK_GAP {
                            thread::sleep(MIN_FEEDBACK_GAP - elapsed);
                            if let Some(newer) = worker_slot.try_take() {
                                task = newer;
                            }
                        }
                    }
                    let Some(spec) = resolve_task(task) else {
                        continue;
                    };
                    let Ok(payload) = resolve_payload(&spec, false) else {
                        continue;
                    };
                    last_played = Some(Instant::now());
                    if !player.play_payload(payload) {
                        crate::diagnostics::record(crate::diagnostics::Event::DispatchFailed);
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(slot)
    }) {
        Ok(slot) => Ok(slot),
        Err(error) => anyhow::bail!("无法启动音量反馈播放线程：{error}"),
    }
}

pub(crate) fn queue_feedback(options: &VolumeConfig) -> Result<()> {
    playback_slot()?.push(FeedbackTask::Play(SoundSpec::from_config(options)))
}

pub(crate) fn queue_native_verify(
    op: VolumeOp,
    before: Level,
    options: &VolumeConfig,
) -> Result<()> {
    let vk = match op {
        VolumeOp::Up | VolumeOp::WheelSteps(1..) => VOLUME_UP,
        VolumeOp::Down | VolumeOp::WheelSteps(..=-1) => VOLUME_DOWN,
        VolumeOp::ToggleMute => VOLUME_MUTE,
        VolumeOp::WheelSteps(0) => return Ok(()),
    };
    playback_slot()?.push(FeedbackTask::VerifyNative {
        vk,
        before,
        spec: SoundSpec::from_config(options),
        mute_sound: options.mute_sound,
    })
}

#[cfg(feature = "settings-ui")]
pub(crate) fn play_preview_immediate(options: &VolumeConfig) -> Result<()> {
    static PREVIEW_PLAYER: OnceLock<Mutex<Player>> = OnceLock::new();
    let payload = resolve_payload(&SoundSpec::from_config(options), true)?;
    let mutex = PREVIEW_PLAYER.get_or_init(|| Mutex::new(Player::new()));
    let mut player = mutex
        .lock()
        .map_err(|_| anyhow::anyhow!("音量试听播放器状态异常"))?;
    ensure!(
        player.play_payload(payload),
        "试听播放失败，请检查默认输出设备和音频服务"
    );
    Ok(())
}

pub(crate) fn adjust_key(vk: u16) -> Result<()> {
    ensure!(is_volume_key(vk), "无效的系统音量键");
    let _apartment = Apartment::enter()?;
    let ep = endpoint()?;
    let before = read_level(&ep)?;
    send_native_volume_key(vk, 1)?;
    let defaults = VolumeConfig::default();
    if expects_level_change(vk, before) {
        playback_slot()?.push(FeedbackTask::VerifyNative {
            vk,
            before,
            spec: SoundSpec::from_config(&defaults),
            mute_sound: defaults.mute_sound,
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VolumeSoundStyle;

    #[test]
    fn recognizes_only_plain_system_volume_keys() {
        assert!(is_volume_key(VOLUME_UP));
        assert!(is_volume_key(VOLUME_DOWN));
        assert!(is_volume_key(VOLUME_MUTE));
        assert!(!is_volume_key(179));
    }

    #[test]
    fn muted_or_zero_levels_are_not_audible() {
        assert!(
            !Level {
                scalar: 0.0,
                percent: 0,
                muted: false
            }
            .audible()
        );
        assert!(
            !Level {
                scalar: 0.8,
                percent: 80,
                muted: true
            }
            .audible()
        );
        assert!(
            Level {
                scalar: 0.8,
                percent: 80,
                muted: false
            }
            .audible()
        );
    }

    #[test]
    fn volume_feedback_skips_mute_zero_and_unchanged_levels_unless_mute_sound_enabled() {
        let normal = Level {
            scalar: 0.5,
            percent: 50,
            muted: false,
        };
        assert!(should_play(
            VOLUME_UP,
            normal,
            Level {
                scalar: 0.52,
                percent: 52,
                ..normal
            },
            false,
        ));
        assert!(!should_play(VOLUME_UP, normal, normal, false));
        assert!(!should_play(
            VOLUME_MUTE,
            normal,
            Level {
                scalar: 0.5,
                muted: true,
                ..normal
            },
            false,
        ));
        assert!(should_play(
            VOLUME_MUTE,
            Level {
                muted: true,
                ..normal
            },
            normal,
            true,
        ));
        assert!(!should_play(
            VOLUME_DOWN,
            Level {
                scalar: 0.02,
                percent: 2,
                ..normal
            },
            Level {
                scalar: 0.0,
                percent: 0,
                ..normal
            },
            false,
        ));
        assert!(!should_play(
            VOLUME_UP,
            Level {
                scalar: 1.0,
                percent: 100,
                ..normal
            },
            Level {
                scalar: 1.0,
                percent: 100,
                ..normal
            },
            false,
        ));
        assert!(!should_play(
            VOLUME_UP,
            Level {
                scalar: 0.4,
                percent: 40,
                muted: true,
            },
            Level {
                scalar: 0.42,
                percent: 42,
                muted: true,
            },
            false,
        ));
        assert!(should_play(
            VOLUME_UP,
            Level {
                scalar: 0.4,
                percent: 40,
                muted: true,
            },
            Level {
                scalar: 0.42,
                percent: 42,
                muted: true,
            },
            true,
        ));
    }

    #[test]
    fn raw_scalar_detects_changes_hidden_by_rounded_percent() {
        let before = Level {
            scalar: 0.995,
            percent: 100,
            muted: false,
        };
        let after = Level {
            scalar: 1.0,
            percent: 100,
            muted: false,
        };
        assert!(should_play(VOLUME_UP, before, after, false));
        assert!(!should_play(VOLUME_UP, after, after, false));
    }

    #[test]
    fn single_slot_coalesces_rapid_requests_to_latest_value() -> Result<()> {
        let slot = FeedbackSlot::new();
        for style in [
            VolumeSoundStyle::Bubble,
            VolumeSoundStyle::Crisp,
            VolumeSoundStyle::System,
        ] {
            slot.push(FeedbackTask::Play(SoundSpec {
                style,
                custom_path: None,
            }))?;
        }
        assert_eq!(
            slot.try_take(),
            Some(FeedbackTask::Play(SoundSpec {
                style: VolumeSoundStyle::System,
                custom_path: None,
            }))
        );
        assert_eq!(slot.try_take(), None);
        Ok(())
    }
}
