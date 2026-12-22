use crate::config::{VolumeConfig, VolumeSoundStyle};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};
use windows::{
    Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
    core::{PCWSTR, w},
};

const SAMPLE_RATE: u32 = 48_000;
const MAX_CUSTOM_WAV_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Level {
    pub scalar: f32,
    pub percent: u8,
    pub muted: bool,
}

impl Level {
    pub fn new(scalar: f32, muted: bool) -> Self {
        let scalar = scalar.clamp(0.0, 1.0);
        Self {
            scalar,
            percent: (scalar * 100.0).round() as u8,
            muted,
        }
    }

    pub fn audible(&self) -> bool {
        !self.muted && self.percent > 0
    }

    pub fn stepped(&self, steps: i16, step_percent: u8) -> u8 {
        let delta = i32::from(steps) * i32::from(step_percent);
        (i32::from(self.percent) + delta).clamp(0, 100) as u8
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

struct WaveData {
    data_offset: usize,
    data_size: usize,
    sample_rate: u32,
    block_align: usize,
    silence: u8,
}

fn wave_data(bytes: &[u8]) -> Result<WaveData> {
    ensure!(
        bytes.len() >= 44 && bytes.len() as u64 <= MAX_CUSTOM_WAV_BYTES,
        "WAV 文件大小需在 44 字节至 2 MiB 之间"
    );
    ensure!(
        &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
        "文件不是有效的 RIFF/WAVE 音频"
    );
    let read_u32 = |index| u32::from_le_bytes(bytes[index..index + 4].try_into().unwrap());
    ensure!(read_u32(4) as usize == bytes.len() - 8, "WAV 文件长度不符");
    let mut offset = 12;
    let mut format = None;
    let mut data = None;
    while offset < bytes.len() {
        ensure!(bytes.len() - offset >= 8, "WAV 块头不完整");
        let id = &bytes[offset..offset + 4];
        let size = read_u32(offset + 4) as usize;
        offset += 8;
        ensure!(size <= bytes.len() - offset, "WAV 块长度越界");
        if id == b"fmt " {
            ensure!(format.is_none() && size >= 16, "WAV 格式块无效");
            format = Some(&bytes[offset..offset + size]);
        } else if id == b"data" {
            ensure!(data.is_none() && size > 0, "WAV 音频数据重复或为空");
            data = Some((offset, size));
        }
        offset += size + (size & 1);
    }
    ensure!(offset == bytes.len(), "WAV 音频块缺少对齐字节");
    let format = format.context("WAV 缺少格式块")?;
    let (data_offset, data_size) = data.context("WAV 缺少音频数据")?;
    let read_u16 = |index| u16::from_le_bytes([format[index], format[index + 1]]);
    let tag = read_u16(0);
    let pcm_extensible = tag == 0xfffe
        && format.len() >= 40
        && read_u16(16) >= 22
        && format[24..40] == [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113];
    ensure!(tag == 1 || pcm_extensible, "请选择未压缩的 PCM WAV 文件");
    ensure!(
        format.len() == 16
            || (format.len() >= 18 && usize::from(read_u16(16)) + 18 <= format.len()),
        "WAV 扩展格式长度无效"
    );
    let channels = read_u16(2);
    let sample_rate = u32::from_le_bytes(format[4..8].try_into().unwrap());
    let byte_rate = u32::from_le_bytes(format[8..12].try_into().unwrap());
    let bits = read_u16(14);
    ensure!(
        matches!(channels, 1 | 2) && matches!(bits, 8 | 16 | 24 | 32),
        "仅支持 8、16、24 或 32 位单声道或双声道 PCM WAV"
    );
    let block_align = channels * (bits / 8);
    ensure!(
        (8_000..=192_000).contains(&sample_rate)
            && byte_rate == sample_rate * u32::from(block_align)
            && read_u16(12) == block_align
            && data_size.is_multiple_of(usize::from(block_align)),
        "WAV 采样率、字节率或采样帧长度无效"
    );
    Ok(WaveData {
        data_offset,
        data_size,
        sample_rate,
        block_align: usize::from(block_align),
        silence: if bits == 8 { 128 } else { 0 },
    })
}

fn prepend_silence(bytes: &[u8], lead_ms: u8) -> Result<Vec<u8>> {
    let wave = wave_data(bytes)?;
    let frames = (wave.sample_rate * u32::from(lead_ms)).div_ceil(2000) * 2;
    let length = frames as usize * wave.block_align;
    let mut out = Vec::with_capacity(bytes.len() + length);
    out.extend_from_slice(&bytes[..wave.data_offset]);
    out.resize(wave.data_offset + length, wave.silence);
    out.extend_from_slice(&bytes[wave.data_offset..]);
    let file_size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&file_size.to_le_bytes());
    out[wave.data_offset - 4..wave.data_offset]
        .copy_from_slice(&((wave.data_size + length) as u32).to_le_bytes());
    Ok(out)
}

fn system_sound_path() -> Result<PathBuf> {
    let mut path = vec![0u16; 32_768];
    let mut size = std::mem::size_of_val(path.as_slice()) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"AppEvents\Schemes\Apps\.Default\.Default\.Current"),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(path.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()
        .context("无法读取 Windows 默认提示音")?;
    }
    let end = path
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(path.len());
    ensure!(end > 0, "Windows 默认提示音已关闭");
    Ok(PathBuf::from(String::from_utf16(&path[..end])?))
}

struct CustomWavCache {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
    bytes: Arc<Vec<u8>>,
}

fn load_wav(path: &Path) -> Result<Arc<Vec<u8>>> {
    static CACHE: Mutex<Option<CustomWavCache>> = Mutex::new(None);
    let file = fs::File::open(path).context("无法打开提示音文件")?;
    let meta = file.metadata().context("无法读取提示音文件信息")?;
    ensure!(meta.is_file(), "提示音路径不是文件");
    ensure!(
        (44..=MAX_CUSTOM_WAV_BYTES).contains(&meta.len()),
        "WAV 文件大小需在 44 字节至 2 MiB 之间"
    );
    let modified = meta.modified().ok();
    let len = meta.len();
    if modified.is_some()
        && let Ok(guard) = CACHE.lock()
        && let Some(cached) = guard.as_ref()
        && cached.path == path
        && cached.modified == modified
        && cached.len == len
    {
        return Ok(cached.bytes.clone());
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(MAX_CUSTOM_WAV_BYTES + 1)
        .read_to_end(&mut bytes)?;
    wave_data(&bytes)?;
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

#[cfg(feature = "settings-ui")]
pub(crate) fn validate_custom_sound(path: &Path) -> Result<()> {
    ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav")),
        "请选择 WAV 音频文件"
    );
    load_wav(path).map(drop)
}

pub(super) fn sound_bytes(options: &VolumeConfig, cold: bool) -> Result<Arc<Vec<u8>>> {
    static BUBBLE: OnceLock<Arc<Vec<u8>>> = OnceLock::new();
    static CRISP: OnceLock<Arc<Vec<u8>>> = OnceLock::new();
    let bytes = match options.sound_style {
        VolumeSoundStyle::Bubble => BUBBLE.get_or_init(|| Arc::new(bubble_wav())).clone(),
        VolumeSoundStyle::Crisp => CRISP.get_or_init(|| Arc::new(crisp_wav())).clone(),
        VolumeSoundStyle::System => load_wav(&system_sound_path()?)?,
        VolumeSoundStyle::Custom => load_wav(
            options
                .custom_sound_path
                .as_deref()
                .context("请先选择自定义 WAV 提示音文件")?,
        )?,
    };
    if cold && options.cold_start_ms > 0 {
        return Ok(Arc::new(prepend_silence(&bytes, options.cold_start_ms)?));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_clamp_both_ends_and_keep_mute() {
        let muted = Level::new(0.56, true);
        assert_eq!(muted.stepped(1, 2), 58);
        assert_eq!(muted.stepped(-3, 5), 41);
        assert_eq!(muted.stepped(-273, 1), 0);
        assert_eq!(muted.stepped(273, 5), 100);
        assert!(!muted.audible());
        assert!(Level::new(0.01, false).audible());
        assert!(!Level::new(0., false).audible());
    }

    #[test]
    fn synthesized_presets_are_valid_distinct_waves_with_silent_edges() -> Result<()> {
        let bubble = bubble_wav();
        let crisp = crisp_wav();
        assert_ne!(bubble, crisp);
        for bytes in [&bubble, &crisp] {
            wave_data(bytes)?;
            assert_eq!(&bytes[44..46], &[0, 0]);
            assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
            assert!(bytes[46..bytes.len() - 2].iter().any(|&value| value != 0));
        }
        Ok(())
    }

    #[test]
    fn cold_lead_keeps_a_single_intact_tone_and_warm_audio_is_unchanged() -> Result<()> {
        let options = VolumeConfig {
            cold_start_ms: 80,
            sound_style: VolumeSoundStyle::Crisp,
            ..Default::default()
        };
        let warm = sound_bytes(&options, false)?;
        assert_eq!(*warm, crisp_wav());
        let cold = sound_bytes(&options, true)?;
        let extra = 48 * 80 * 2;
        assert_eq!(wave_data(&cold)?.data_size, warm.len() - 44 + extra);
        assert!(cold[44..44 + extra].iter().all(|&byte| byte == 0));
        assert_eq!(&cold[44 + extra..], &warm[44..]);
        Ok(())
    }

    #[test]
    fn wav_rejects_bad_lengths_encoding_and_alignment() {
        for index in [4, 16, 20, 22, 24, 28, 32, 34, 40] {
            let mut bytes = crisp_wav();
            bytes[index] ^= 0xff;
            assert!(wave_data(&bytes).is_err(), "invalid WAV byte {index}");
        }
        let mut bytes = crisp_wav();
        bytes[28..32].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
        bytes[32..34].copy_from_slice(&1u16.to_le_bytes());
        bytes[34..36].copy_from_slice(&8u16.to_le_bytes());
        let padded = prepend_silence(&bytes, 80).unwrap();
        assert!(padded[44..44 + 3840].iter().all(|&byte| byte == 128));
    }

    #[test]
    fn custom_wav_errors_never_substitute_another_sound() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("custom.wav");
        let mut options = VolumeConfig {
            sound_style: VolumeSoundStyle::Custom,
            ..Default::default()
        };
        assert!(sound_bytes(&options, false).is_err());
        options.custom_sound_path = Some(path.clone());
        fs::write(&path, crisp_wav())?;
        assert_eq!(*sound_bytes(&options, false)?, crisp_wav());
        fs::write(&path, b"not a wav file")?;
        assert!(sound_bytes(&options, false).is_err());
        fs::remove_file(&path)?;
        assert!(sound_bytes(&options, true).is_err());
        Ok(())
    }
}
