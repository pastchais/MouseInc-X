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

#[cfg(any(feature = "settings-ui", test))]
pub(super) fn wav() -> Vec<u8> {
    const RATE: u32 = 24_000;
    const SAMPLES: u32 = RATE / 10;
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
    for i in 0..SAMPLES {
        let time = i as f32 / RATE as f32;
        let envelope = (time / 0.006).min(1.0) * (1.0 - time / 0.1).powi(2);
        let sample = (std::f32::consts::TAU * 660.0 * time).sin() * envelope * 8200.0;
        out.extend((sample as i16).to_le_bytes());
    }
    out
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
    fn sample_is_a_fixed_100_ms_pcm_wave_with_silent_edges() {
        let bytes = wav();
        assert_eq!(bytes.len(), 44 + 4800);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(&bytes[44..46], &[0, 0]);
        assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
        assert!(bytes[46..].iter().any(|&value| value != 0));
        assert_eq!(bytes, wav());
    }
}
