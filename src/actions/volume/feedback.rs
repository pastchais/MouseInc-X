use crate::config::{VolumeConfig, VolumeSoundStyle};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

const SAMPLE_RATE: u32 = 48_000;
const MAX_CUSTOM_WAV_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Level {
    pub device: String,
    pub percent: u8,
    pub muted: bool,
}

impl Level {
    pub fn audible(&self) -> bool {
        !self.muted && self.percent > 0
    }

    pub fn stepped(&self, steps: i16, step_percent: u8) -> u8 {
        let delta = i32::from(steps) * i32::from(step_percent);
        (i32::from(self.percent) + delta).clamp(0, 100) as u8
    }
}

#[derive(Clone, Debug)]
pub(crate) enum SoundPayload {
    Static(&'static [u8]),
    Owned(Arc<Vec<u8>>),
    SystemAlias,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SoundSpec {
    pub style: VolumeSoundStyle,
    pub custom_path: Option<PathBuf>,
}

impl SoundSpec {
    pub fn from_config(cfg: &VolumeConfig) -> Self {
        Self {
            style: cfg.sound_style,
            custom_path: cfg.custom_sound_path.clone(),
        }
    }
}

fn encode_mono_pcm_wav(samples: &[i16]) -> Vec<u8> {
    let data_bytes = std::mem::size_of_val(samples) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// 泡泡（默认）：约 68ms 柔和共振水滴滑音，圆润无刺耳纯正弦感，起止归零无咔哒声。
pub(crate) fn bubble_wav() -> Vec<u8> {
    const SAMPLES: usize = (SAMPLE_RATE as usize * 68) / 1000;
    let duration = SAMPLES as f32 / SAMPLE_RATE as f32;
    let mut pcm = Vec::with_capacity(SAMPLES);
    let mut phase = 0.0f32;
    for index in 0..SAMPLES {
        let t = index as f32 / SAMPLE_RATE as f32;
        let progress = t / duration;
        // 频率从 ~450Hz 平滑上扬至 ~870Hz，形成柔和泡泡共振感。
        let freq = 450.0 + 420.0 * (1.0 - (-t / 0.020).exp());
        phase += std::f32::consts::TAU * freq / SAMPLE_RATE as f32;
        let attack = if t < 0.003 {
            let x = t / 0.003;
            0.5 - 0.5 * (std::f32::consts::PI * x).cos()
        } else {
            1.0
        };
        let release = if progress > 0.78 {
            let x = ((1.0 - progress) / 0.22).clamp(0.0, 1.0);
            0.5 - 0.5 * (std::f32::consts::PI * x).cos()
        } else {
            1.0
        };
        let decay = (-t / 0.022).exp();
        let body = phase.sin() + 0.16 * (2.0 * phase).sin();
        let sample = body * attack * decay * release * 13_200.0;
        let clamped = sample.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        pcm.push(clamped);
    }
    if let Some(first) = pcm.first_mut() {
        *first = 0;
    }
    if let Some(last) = pcm.last_mut() {
        *last = 0;
    }
    encode_mono_pcm_wav(&pcm)
}

/// 清脆：约 44ms 紧致木质/轻嗒谐波，干脆利落不拖尾，适合高频连续滚动。
pub(crate) fn crisp_wav() -> Vec<u8> {
    const SAMPLES: usize = (SAMPLE_RATE as usize * 44) / 1000;
    let duration = SAMPLES as f32 / SAMPLE_RATE as f32;
    let mut pcm = Vec::with_capacity(SAMPLES);
    for index in 0..SAMPLES {
        let t = index as f32 / SAMPLE_RATE as f32;
        let progress = t / duration;
        let attack = if t < 0.0015 {
            let x = t / 0.0015;
            0.5 - 0.5 * (std::f32::consts::PI * x).cos()
        } else {
            1.0
        };
        let release = if progress > 0.75 {
            let x = ((1.0 - progress) / 0.25).clamp(0.0, 1.0);
            0.5 - 0.5 * (std::f32::consts::PI * x).cos()
        } else {
            1.0
        };
        let p1 = (std::f32::consts::TAU * 960.0 * t).sin() * (-t / 0.011).exp();
        let p2 = (std::f32::consts::TAU * 1920.0 * t).sin() * (-t / 0.0065).exp() * 0.34;
        let p3 = (std::f32::consts::TAU * 2880.0 * t).sin() * (-t / 0.0038).exp() * 0.14;
        let sample = (p1 + p2 + p3) * attack * release * 12_800.0;
        let clamped = sample.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        pcm.push(clamped);
    }
    if let Some(first) = pcm.first_mut() {
        *first = 0;
    }
    if let Some(last) = pcm.last_mut() {
        *last = 0;
    }
    encode_mono_pcm_wav(&pcm)
}

pub(crate) fn validate_wav_bytes(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() >= 44 && bytes.len() as u64 <= MAX_CUSTOM_WAV_BYTES,
        "WAV 文件大小无效（需在 44 字节至 2 MiB 之间）"
    );
    ensure!(
        &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
        "文件不是有效的 RIFF/WAVE 音频"
    );
    let mut offset = 12usize;
    let mut has_fmt = false;
    let mut has_data = false;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        offset += 8;
        ensure!(offset.saturating_add(size) <= bytes.len(), "WAV 块长度越界");
        if id == b"fmt " {
            ensure!(size >= 16, "WAV 格式块不完整");
            has_fmt = true;
        } else if id == b"data" {
            ensure!(size > 0, "WAV 音频数据为空");
            has_data = true;
        }
        offset = offset.saturating_add(size + (size & 1));
    }
    ensure!(has_fmt && has_data, "WAV 缺少 fmt 或 data 音频块");
    Ok(())
}

fn cached_bubble() -> &'static [u8] {
    static BUBBLE: OnceLock<Vec<u8>> = OnceLock::new();
    BUBBLE.get_or_init(bubble_wav).as_slice()
}

fn cached_crisp() -> &'static [u8] {
    static CRISP: OnceLock<Vec<u8>> = OnceLock::new();
    CRISP.get_or_init(crisp_wav).as_slice()
}

fn cached_system_wav() -> Option<&'static [u8]> {
    static SYSTEM: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    SYSTEM
        .get_or_init(|| {
            let root = std::env::var_os("SystemRoot")?;
            let path = PathBuf::from(root)
                .join("Media")
                .join("Windows Background.wav");
            let meta = fs::metadata(&path).ok()?;
            if meta.len() > MAX_CUSTOM_WAV_BYTES {
                return None;
            }
            let bytes = fs::read(&path).ok()?;
            validate_wav_bytes(&bytes).ok()?;
            Some(bytes)
        })
        .as_deref()
}

struct CustomWavCache {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
    bytes: Arc<Vec<u8>>,
}

fn load_custom_wav(path: &Path) -> Result<Arc<Vec<u8>>> {
    static CACHE: Mutex<Option<CustomWavCache>> = Mutex::new(None);
    let meta =
        fs::metadata(path).with_context(|| format!("找不到自定义音效文件：{}", path.display()))?;
    ensure!(meta.is_file(), "自定义音效路径不是文件：{}", path.display());
    ensure!(
        meta.len() > 0 && meta.len() <= MAX_CUSTOM_WAV_BYTES,
        "自定义 WAV 文件过大（上限 2 MiB）"
    );
    let modified = meta.modified().ok();
    let len = meta.len();
    if let Ok(guard) = CACHE.lock()
        && let Some(cached) = guard.as_ref()
        && cached.path == path
        && cached.modified == modified
        && cached.len == len
    {
        return Ok(cached.bytes.clone());
    }
    let bytes =
        fs::read(path).with_context(|| format!("读取自定义音效失败：{}", path.display()))?;
    validate_wav_bytes(&bytes)?;
    let shared = Arc::new(bytes);
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some(CustomWavCache {
            path: path.to_path_buf(),
            modified,
            len,
            bytes: shared.clone(),
        });
    }
    Ok(shared)
}

pub(crate) fn resolve_payload(spec: &SoundSpec, strict_custom: bool) -> Result<SoundPayload> {
    match spec.style {
        VolumeSoundStyle::Bubble => Ok(SoundPayload::Static(cached_bubble())),
        VolumeSoundStyle::Crisp => Ok(SoundPayload::Static(cached_crisp())),
        VolumeSoundStyle::System => Ok(match cached_system_wav() {
            Some(bytes) => SoundPayload::Static(bytes),
            None => SoundPayload::SystemAlias,
        }),
        VolumeSoundStyle::Custom => {
            let Some(path) = spec.custom_path.as_deref() else {
                if strict_custom {
                    anyhow::bail!("请先选择自定义 WAV 提示音文件");
                }
                return Ok(SoundPayload::Static(cached_bubble()));
            };
            match load_custom_wav(path) {
                Ok(bytes) => Ok(SoundPayload::Owned(bytes)),
                Err(err) if strict_custom => Err(err),
                Err(_) => Ok(SoundPayload::Static(cached_bubble())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(percent: u8) -> Level {
        Level {
            device: "speaker".into(),
            percent,
            muted: false,
        }
    }

    #[test]
    fn steps_clamp_both_ends_and_keep_mute() {
        let muted = Level {
            muted: true,
            ..level(56)
        };
        assert_eq!(muted.stepped(1, 2), 58);
        assert_eq!(muted.stepped(-3, 5), 41);
        assert_eq!(muted.stepped(-273, 1), 0);
        assert_eq!(muted.stepped(273, 5), 100);
        assert!(!muted.audible());
        assert!(level(1).audible());
        assert!(!level(0).audible());
    }

    #[test]
    fn synthesized_presets_are_valid_distinct_waves_with_silent_edges() -> Result<()> {
        let bubble = bubble_wav();
        let crisp = crisp_wav();
        validate_wav_bytes(&bubble)?;
        validate_wav_bytes(&crisp)?;
        assert_ne!(bubble, crisp);
        for bytes in [&bubble, &crisp] {
            assert_eq!(&bytes[44..46], &[0, 0]);
            assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
            assert!(bytes[46..bytes.len() - 2].iter().any(|&v| v != 0));
        }
        Ok(())
    }

    #[test]
    fn custom_wav_validation_accepts_valid_file_and_rejects_corrupt() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let valid = dir.path().join("custom.wav");
        let invalid = dir.path().join("broken.wav");
        fs::write(&valid, bubble_wav())?;
        fs::write(&invalid, b"not a wav file")?;

        let ok = resolve_payload(
            &SoundSpec {
                style: VolumeSoundStyle::Custom,
                custom_path: Some(valid),
            },
            true,
        )?;
        assert!(matches!(ok, SoundPayload::Owned(_)));

        let bad_strict = resolve_payload(
            &SoundSpec {
                style: VolumeSoundStyle::Custom,
                custom_path: Some(invalid.clone()),
            },
            true,
        );
        assert!(bad_strict.is_err());

        // 运行时自定义音频损坏或缺失时优雅回退到内置泡泡音，不中断音量调节。
        let bad_fallback = resolve_payload(
            &SoundSpec {
                style: VolumeSoundStyle::Custom,
                custom_path: Some(invalid),
            },
            false,
        )?;
        assert!(matches!(bad_fallback, SoundPayload::Static(_)));
        Ok(())
    }
}
