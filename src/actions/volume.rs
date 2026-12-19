use anyhow::{Context, Result, ensure};
use std::marker::PhantomData;
use windows::{
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Media::Audio::Endpoints::IAudioEndpointVolume,
        Media::Audio::{
            IMMDeviceEnumerator, MMDeviceEnumerator, PlaySoundA, SND_MEMORY, SND_NODEFAULT,
            SND_SYNC, eMultimedia, eRender,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
    },
    core::PCSTR,
};

const VOLUME_UP: u16 = 175;
const VOLUME_DOWN: u16 = 174;
const VOLUME_MUTE: u16 = 173;
const STEP: f32 = 0.02;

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
struct Level {
    percent: u8,
    muted: bool,
}

impl Level {
    fn audible(self) -> bool {
        !self.muted && self.percent > 0
    }
}

fn next_scalar(scalar: f32, vk: u16) -> Option<f32> {
    match vk {
        VOLUME_UP => Some((scalar + STEP).min(1.0)),
        VOLUME_DOWN => Some((scalar - STEP).max(0.0)),
        _ => None,
    }
}

fn should_play(vk: u16, before: Level, after: Level) -> bool {
    vk != VOLUME_MUTE && before.percent != after.percent && after.audible()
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
    Ok(Level {
        percent: (scalar.clamp(0.0, 1.0) * 100.0).round() as u8,
        muted,
    })
}

fn wav(percent: u8) -> Vec<u8> {
    const RATE: u32 = 24_000;
    const SAMPLES: u32 = RATE / 12;
    const BYTES: u32 = SAMPLES * 2;
    let mut out = Vec::with_capacity(44 + BYTES as usize);
    out.extend(b"RIFF");
    out.extend((36 + BYTES).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(BYTES.to_le_bytes());
    let gain = 0.25 + f32::from(percent) / 100.0 * 0.75;
    for index in 0..SAMPLES {
        let time = index as f32 / RATE as f32;
        let envelope = (time / 0.006).min(1.0) * (1.0 - time / 0.12).max(0.0).powi(2);
        let sample = (std::f32::consts::TAU * 660.0 * time).sin() * envelope * gain * 8200.0;
        out.extend((sample as i16).to_le_bytes());
    }
    out
}

fn play(percent: u8) -> Result<()> {
    let bytes = wav(percent);
    let played = unsafe {
        PlaySoundA(
            PCSTR(bytes.as_ptr()),
            None,
            SND_MEMORY | SND_SYNC | SND_NODEFAULT,
        )
    };
    ensure!(played.as_bool(), "音量反馈播放失败");
    Ok(())
}

pub(crate) fn adjust_key(vk: u16) -> Result<()> {
    ensure!(is_volume_key(vk), "无效的系统音量键");
    let _apartment = Apartment::enter()?;
    let endpoint = endpoint()?;
    let before = read_level(&endpoint)?;
    if let Some(scalar) = next_scalar(f32::from(before.percent) / 100.0, vk) {
        unsafe { endpoint.SetMasterVolumeLevelScalar(scalar, std::ptr::null()) }.context(
            if vk == VOLUME_UP {
                "增大系统音量失败"
            } else {
                "减小系统音量失败"
            },
        )?;
    } else {
        unsafe { endpoint.SetMute(!before.muted, std::ptr::null()) }.context("切换系统静音失败")?;
    }
    let after = read_level(&endpoint)?;
    if should_play(vk, before, after) {
        play(after.percent)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_only_plain_system_volume_keys() {
        assert!(is_volume_key(VOLUME_UP));
        assert!(is_volume_key(VOLUME_DOWN));
        assert!(is_volume_key(VOLUME_MUTE));
        assert!(!is_volume_key(179));
    }

    #[test]
    fn feedback_wave_scales_with_target_volume() {
        let quiet = wav(20);
        let loud = wav(80);
        assert_eq!(quiet.len(), loud.len());
        assert_ne!(quiet, loud);
    }

    #[test]
    fn muted_or_zero_levels_are_not_audible() {
        assert!(
            !Level {
                percent: 0,
                muted: false
            }
            .audible()
        );
        assert!(
            !Level {
                percent: 80,
                muted: true
            }
            .audible()
        );
        assert!(
            Level {
                percent: 80,
                muted: false
            }
            .audible()
        );
    }

    #[test]
    fn volume_feedback_skips_mute_zero_and_unchanged_levels() {
        let normal = Level {
            percent: 50,
            muted: false,
        };
        assert!(should_play(
            VOLUME_UP,
            normal,
            Level {
                percent: 52,
                ..normal
            }
        ));
        assert!(!should_play(VOLUME_UP, normal, normal));
        assert!(!should_play(
            VOLUME_MUTE,
            normal,
            Level {
                muted: true,
                ..normal
            }
        ));
        assert!(!should_play(
            VOLUME_DOWN,
            Level {
                percent: 2,
                ..normal
            },
            Level {
                percent: 0,
                ..normal
            }
        ));
        assert!(!should_play(
            VOLUME_UP,
            Level {
                percent: 100,
                ..normal
            },
            Level {
                percent: 100,
                ..normal
            }
        ));
    }

    #[test]
    fn volume_steps_clamp_at_zero_and_one() {
        assert!((next_scalar(0.4, VOLUME_UP).unwrap() - 0.42).abs() < f32::EPSILON);
        assert_eq!(next_scalar(1.0, VOLUME_UP), Some(1.0));
        assert_eq!(next_scalar(0.0, VOLUME_DOWN), Some(0.0));
        assert_eq!(next_scalar(0.5, VOLUME_MUTE), None);
        assert_eq!(next_scalar(0.5, 179), None);
    }
}
