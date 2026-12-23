use super::{
    Endpoint,
    feedback::{Level, sound_bytes},
};
use crate::{
    actions::input_sim,
    config::{VolumeConfig, VolumeOp},
    diagnostics::{Event, record},
};
use anyhow::{Result, ensure};
use std::{
    sync::{Arc, Condvar, LazyLock, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::Media::Audio::{PlaySoundA, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_SYNC},
    core::PCSTR,
};

pub(crate) const VOLUME_UP: u16 = 175;
pub(crate) const VOLUME_DOWN: u16 = 174;
pub(crate) const VOLUME_MUTE: u16 = 173;
const MIN_FEEDBACK_GAP: Duration = Duration::from_millis(65);
const COLD_AFTER: Duration = Duration::from_secs(5);
const VERIFY_LIMIT: Duration = Duration::from_millis(120);
const VERIFY_INTERVAL: Duration = Duration::from_millis(4);

fn native_key(op: VolumeOp) -> (u16, usize) {
    match op {
        VolumeOp::Up => (VOLUME_UP, 1),
        VolumeOp::Down => (VOLUME_DOWN, 1),
        VolumeOp::ToggleMute => (VOLUME_MUTE, 1),
        VolumeOp::WheelSteps(steps) => {
            let key = if steps > 0 { VOLUME_UP } else { VOLUME_DOWN };
            (key, usize::from(steps.unsigned_abs().min(25)))
        }
    }
}

pub(super) fn send_native_volume_key(op: VolumeOp) -> Result<()> {
    let (key, count) = native_key(op);
    if count != 0 {
        input_sim::media_key(key, count)?;
    }
    Ok(())
}

fn expects_change(op: VolumeOp, before: Level) -> bool {
    match op {
        VolumeOp::Up | VolumeOp::WheelSteps(1..) => before.scalar < 1.0 || before.muted,
        VolumeOp::Down | VolumeOp::WheelSteps(..=-1) => before.scalar > 0.0 || before.muted,
        VolumeOp::ToggleMute => true,
        VolumeOp::WheelSteps(0) => false,
    }
}

fn should_play(op: VolumeOp, before: Level, after: Level, on_unmute: bool) -> bool {
    if !after.audible() {
        return false;
    }
    if op == VolumeOp::ToggleMute || before.muted && before.scalar == after.scalar {
        return on_unmute && before.muted;
    }
    before.scalar != after.scalar
}

fn verify_native(
    before: Level,
    mut read: impl FnMut() -> Result<Level>,
    elapsed: impl Fn() -> Duration,
    mut wait: impl FnMut(Duration) -> bool,
) -> Result<Level, Event> {
    loop {
        let after = read().map_err(|_| Event::VolumeReadFailed)?;
        if after.scalar != before.scalar || after.muted != before.muted {
            return Ok(after);
        }
        let remaining = VERIFY_LIMIT.saturating_sub(elapsed());
        if remaining.is_zero() {
            return Err(Event::VolumeVerifyTimeout);
        }
        if wait(VERIFY_INTERVAL.min(remaining)) {
            return Err(Event::VolumeCancelled);
        }
    }
}

static PLAYER: LazyLock<Mutex<Player>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct Player {
    playing: Option<Arc<Vec<u8>>>,
    last_start: Option<Instant>,
    audible_at: Option<Instant>,
    device: String,
}

impl Player {
    fn stop(&mut self) -> Result<()> {
        if self.playing.is_some() {
            ensure!(
                unsafe { PlaySoundA(PCSTR::null(), None, SND_SYNC) }.as_bool(),
                "无法停止上次提示音"
            );
            self.playing = None;
        }
        self.audible_at = None;
        Ok(())
    }

    fn cold(&self, device: &str, now: Instant) -> bool {
        self.device != device
            || self
                .last_start
                .is_none_or(|start| now.duration_since(start) >= COLD_AFTER)
    }

    fn play(&mut self, device: &str, bytes: Arc<Vec<u8>>, lead_ms: u8) -> Result<()> {
        if self
            .playing
            .as_ref()
            .is_some_and(|previous| !Arc::ptr_eq(previous, &bytes))
        {
            self.stop()?;
        }
        let started = unsafe {
            PlaySoundA(
                PCSTR(bytes.as_ptr()),
                None,
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            )
        };
        ensure!(
            started.as_bool(),
            "提示音播放失败，请检查默认输出设备和音频服务"
        );
        self.playing = Some(bytes);
        self.device = device.to_owned();
        let now = Instant::now();
        self.last_start = Some(now);
        self.audible_at = Some(now + Duration::from_millis(u64::from(lead_ms)));
        Ok(())
    }
}

struct VolumeTask {
    device: String,
    before: Level,
    op: VolumeOp,
    after: Option<Level>,
    options: VolumeConfig,
}

struct SoundTask {
    device: String,
    options: VolumeConfig,
}

enum FeedbackTask {
    Volume(VolumeTask),
    Sound(SoundTask),
}

#[derive(Default)]
struct Pending {
    latest: Option<Arc<FeedbackTask>>,
    stop: bool,
}

impl Pending {
    fn current(&self, task: &Arc<FeedbackTask>) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|last| Arc::ptr_eq(last, task))
    }

    fn push(&mut self, mut task: FeedbackTask) {
        if let (Some(FeedbackTask::Volume(previous)), FeedbackTask::Volume(current)) =
            (self.latest.as_deref(), &mut task)
            && previous.device == current.device
            && previous.options == current.options
            && current.op != VolumeOp::ToggleMute
            && native_key(previous.op).0 == native_key(current.op).0
        {
            current.before = previous.before;
        }
        self.latest = Some(Arc::new(task));
    }
}

#[derive(Default)]
struct FeedbackSlot {
    pending: Mutex<Pending>,
    wake: Condvar,
}

impl FeedbackSlot {
    fn push(&self, task: FeedbackTask) {
        let mut pending = self.pending.lock().unwrap();
        pending.push(task);
        self.wake.notify_one();
    }

    fn cancel(&self) {
        let mut pending = self.pending.lock().unwrap();
        pending.latest = None;
        pending.stop = true;
        self.wake.notify_one();
    }

    fn wait(&self) -> Option<Arc<FeedbackTask>> {
        let pending = self.pending.lock().unwrap();
        let next = self
            .wake
            .wait_while(pending, |queue| !queue.stop && queue.latest.is_none())
            .unwrap();
        if next.stop {
            return None;
        }
        next.latest.clone()
    }

    fn take_stop(&self) -> bool {
        std::mem::take(&mut self.pending.lock().unwrap().stop)
    }

    fn clear_for_preview(&self) {
        *self.pending.lock().unwrap() = Pending::default();
        self.wake.notify_one();
    }

    fn interrupted(&self, task: &Arc<FeedbackTask>, timeout: Duration) -> bool {
        let pending = self.pending.lock().unwrap();
        let (pending, _) = self
            .wake
            .wait_timeout_while(pending, timeout, |queue| queue.current(task))
            .unwrap();
        !pending.current(task)
    }

    fn finish(&self, task: &Arc<FeedbackTask>) -> bool {
        let mut pending = self.pending.lock().unwrap();
        if !pending.current(task) {
            return false;
        }
        pending.latest = None;
        true
    }
}

fn check_device(expected: &str, current: &str) -> Result<(), Event> {
    if current != expected {
        return Err(Event::VolumeEndpointChanged);
    }
    Ok(())
}

fn current_level(expected_device: &str) -> Result<Level, Event> {
    let endpoint = Endpoint::current().map_err(|_| Event::VolumeEndpointFailed)?;
    check_device(expected_device, &endpoint.id)?;
    endpoint.level().map_err(|_| Event::VolumeReadFailed)
}

fn wait_for_feedback_gap(
    device: &str,
    task: &Arc<FeedbackTask>,
    slot: &FeedbackSlot,
) -> Result<bool, Event> {
    let (cold, audible_at) = {
        let player = PLAYER.lock().unwrap();
        (player.cold(device, Instant::now()), player.audible_at)
    };
    if !cold && let Some(audible) = audible_at {
        let now = Instant::now();
        if now < audible
            || slot.interrupted(
                task,
                (audible + MIN_FEEDBACK_GAP).saturating_duration_since(now),
            )
        {
            return Err(Event::VolumeCancelled);
        }
    }
    Ok(cold)
}

fn play_volume_task(
    task: &Arc<FeedbackTask>,
    volume: &VolumeTask,
    slot: &FeedbackSlot,
) -> Result<(), Event> {
    let start = Instant::now();
    let after = match volume.after {
        Some(level) => Ok(level),
        None => {
            let endpoint = Endpoint::current().map_err(|_| Event::VolumeEndpointFailed)?;
            check_device(&volume.device, &endpoint.id)?;
            verify_native(
                volume.before,
                || endpoint.level(),
                || start.elapsed(),
                |wait| slot.interrupted(task, wait),
            )
        }
    };
    record(Event::VolumeReadback {
        mode: volume.options.effective_osd_mode(),
        elapsed_ms: start.elapsed().as_millis() as u32,
    });
    let after = after?;
    if !should_play(volume.op, volume.before, after, volume.options.mute_sound) {
        return Err(Event::VolumeUnchanged);
    }
    let cold = wait_for_feedback_gap(&volume.device, task, slot)?;
    let bytes = sound_bytes(&volume.options, cold).map_err(|_| Event::VolumeSoundInvalid)?;
    let level = current_level(&volume.device)?;
    if !should_play(volume.op, volume.before, level, volume.options.mute_sound) {
        return Err(Event::VolumeUnchanged);
    }
    let mut player = PLAYER.lock().unwrap();
    if !slot.finish(task) {
        return Err(Event::VolumeCancelled);
    }
    let lead_ms = if cold {
        volume.options.cold_start_ms
    } else {
        0
    };
    player
        .play(&volume.device, bytes, lead_ms)
        .map_err(|_| Event::VolumePlayFailed)
}

fn play_sound_task(
    task: &Arc<FeedbackTask>,
    sound: &SoundTask,
    slot: &FeedbackSlot,
) -> Result<(), Event> {
    let endpoint = Endpoint::current().map_err(|_| Event::VolumeEndpointFailed)?;
    check_device(&sound.device, &endpoint.id)?;
    let cold = wait_for_feedback_gap(&sound.device, task, slot)?;
    let bytes = sound_bytes(&sound.options, cold).map_err(|_| Event::VolumeSoundInvalid)?;
    let mut player = PLAYER.lock().unwrap();
    if !slot.finish(task) {
        return Err(Event::VolumeCancelled);
    }
    let lead_ms = if cold { sound.options.cold_start_ms } else { 0 };
    player
        .play(&sound.device, bytes, lead_ms)
        .map_err(|_| Event::VolumePlayFailed)
}

fn play_task(task: &Arc<FeedbackTask>, slot: &FeedbackSlot) -> Result<(), Event> {
    match task.as_ref() {
        FeedbackTask::Volume(volume) => play_volume_task(task, volume, slot),
        FeedbackTask::Sound(sound) => play_sound_task(task, sound, slot),
    }
}

static PLAYBACK: OnceLock<Result<Arc<FeedbackSlot>, String>> = OnceLock::new();

fn playback_slot() -> Result<&'static FeedbackSlot> {
    match PLAYBACK.get_or_init(|| {
        let slot = Arc::new(FeedbackSlot::default());
        let worker_slot = slot.clone();
        thread::Builder::new()
            .name("MouseInc-X volume feedback".into())
            .spawn(move || {
                loop {
                    let Some(task) = worker_slot.wait() else {
                        let mut player = PLAYER.lock().unwrap();
                        if worker_slot.take_stop() && player.stop().is_err() {
                            record(Event::VolumePlayFailed);
                        }
                        continue;
                    };
                    match play_task(&task, &worker_slot) {
                        Ok(()) => record(Event::VolumePlayStarted),
                        Err(event) => {
                            let mut player = PLAYER.lock().unwrap();
                            if worker_slot.finish(&task)
                                && event == Event::VolumeEndpointChanged
                                && player.stop().is_err()
                            {
                                record(Event::VolumePlayFailed);
                            }
                            drop(player);
                            record(event);
                        }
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

pub(super) fn cancel_feedback() {
    if let Some(Ok(slot)) = PLAYBACK.get() {
        slot.cancel();
    } else if PLAYER.lock().unwrap().stop().is_err() {
        record(Event::VolumePlayFailed);
    }
}

pub(super) fn queue_feedback(
    device: String,
    before: Level,
    op: VolumeOp,
    after: Option<Level>,
    options: &VolumeConfig,
) -> Result<()> {
    if !options.preview_sound
        || op == VolumeOp::ToggleMute && (!options.mute_sound || !before.muted)
    {
        cancel_feedback();
        return Ok(());
    }
    if after.is_some_and(|level| !should_play(op, before, level, options.mute_sound))
        || !expects_change(op, before)
    {
        record(Event::VolumeUnchanged);
        if !after.unwrap_or(before).audible() {
            cancel_feedback();
        }
        return Ok(());
    }
    playback_slot()?.push(FeedbackTask::Volume(VolumeTask {
        device,
        before,
        op,
        after,
        options: options.clone(),
    }));
    Ok(())
}

pub(super) fn queue_sound_feedback(device: String, options: &VolumeConfig) -> Result<()> {
    if !options.preview_sound {
        return Ok(());
    }
    playback_slot()?.push(FeedbackTask::Sound(SoundTask {
        device,
        options: options.clone(),
    }));
    Ok(())
}

pub(super) fn play_preview_immediate(options: &VolumeConfig, device: &str) -> Result<()> {
    let cold = PLAYER.lock().unwrap().cold(device, Instant::now());
    let bytes = sound_bytes(options, cold).inspect_err(|_| record(Event::VolumeSoundInvalid))?;
    let level = current_level(device).map_err(|event| {
        record(event);
        anyhow::anyhow!("默认输出设备已变化或不可用，请重新试听")
    })?;
    ensure!(level.audible(), "默认输出已静音或音量为零");
    let mut player = PLAYER.lock().unwrap();
    if let Some(Ok(slot)) = PLAYBACK.get() {
        slot.clear_for_preview();
    }
    player
        .play(device, bytes, if cold { options.cold_start_ms } else { 0 })
        .inspect_err(|_| record(Event::VolumePlayFailed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn native_readback_handles_delayed_changes_and_times_out_without_playing() {
        let before = Level::new(0.5, false);
        let after = Level::new(0.52, false);
        for delay in [0, 8, 24, 32, 36, 60, 100, 120, 124] {
            let now = Cell::new(Duration::ZERO);
            let result = verify_native(
                before,
                || {
                    Ok(if now.get() >= Duration::from_millis(delay) {
                        after
                    } else {
                        before
                    })
                },
                || now.get(),
                |step| {
                    now.set(now.get() + step);
                    false
                },
            );
            if delay > 120 {
                assert_eq!(result, Err(Event::VolumeVerifyTimeout));
            } else {
                assert_eq!(result, Ok(after));
            }
            assert_eq!(now.get(), Duration::from_millis(delay.min(120)));
        }
    }

    #[test]
    fn native_readback_compares_raw_level_and_mute_and_stops_on_new_requests() {
        let before = Level::new(0.995, false);
        let full = Level::new(1.0, false);
        let muted = Level {
            muted: true,
            ..before
        };
        assert_eq!(before.percent, full.percent);
        assert!(expects_change(VolumeOp::Up, before));
        assert!(!expects_change(VolumeOp::Up, full));
        assert!(should_play(VolumeOp::Up, before, full, false));
        for after in [full, muted] {
            assert_eq!(
                verify_native(before, || Ok(after), || Duration::ZERO, |_| panic!()),
                Ok(after)
            );
        }
        assert_eq!(
            verify_native(before, || Ok(before), || Duration::ZERO, |_| true),
            Err(Event::VolumeCancelled)
        );
        assert_eq!(
            verify_native(
                before,
                || anyhow::bail!("read"),
                || Duration::ZERO,
                |_| panic!()
            ),
            Err(Event::VolumeReadFailed)
        );
        assert_eq!(
            check_device("speaker", "headset"),
            Err(Event::VolumeEndpointChanged)
        );
    }

    #[test]
    fn both_paths_require_an_audible_change_and_unmute_is_opt_in() {
        let normal = Level::new(0.5, false);
        let muted = Level::new(0.5, true);
        for sound in [true, false] {
            assert!(!should_play(VolumeOp::ToggleMute, normal, muted, sound));
            assert_eq!(
                should_play(VolumeOp::ToggleMute, muted, normal, sound),
                sound
            );
            assert!(!should_play(
                VolumeOp::Down,
                normal,
                Level::new(0., false),
                sound
            ));
            assert!(!should_play(VolumeOp::Up, normal, normal, sound));
            assert!(!should_play(
                VolumeOp::Up,
                muted,
                Level::new(0.6, true),
                sound
            ));
            assert!(should_play(
                VolumeOp::Up,
                normal,
                Level::new(0.6, false),
                sound
            ));
        }
        assert_eq!(native_key(VolumeOp::WheelSteps(-2)), (VOLUME_DOWN, 2));
        assert_eq!(native_key(VolumeOp::WheelSteps(90)), (VOLUME_UP, 25));
    }

    fn task(op: VolumeOp, percent: u8) -> FeedbackTask {
        FeedbackTask::Volume(VolumeTask {
            device: "speaker".into(),
            before: Level::new(f32::from(percent) / 100.0, false),
            op,
            after: None,
            options: VolumeConfig::default(),
        })
    }

    #[test]
    fn latest_task_preserves_first_level_even_during_verification() {
        let slot = FeedbackSlot::default();
        slot.push(task(VolumeOp::Up, 94));
        let first = slot.wait().unwrap();
        slot.push(task(VolumeOp::WheelSteps(2), 96));
        slot.push(task(VolumeOp::Up, 98));
        assert!(slot.interrupted(&first, VERIFY_INTERVAL));
        assert!(!slot.finish(&first));
        let final_step = slot.wait().unwrap();
        let FeedbackTask::Volume(final_volume) = final_step.as_ref() else {
            panic!();
        };
        assert_eq!(final_volume.before.percent, 94);
        let full = Level::new(1.0, false);
        assert!(should_play(
            final_volume.op,
            final_volume.before,
            full,
            false
        ));
        assert!(!expects_change(VolumeOp::Up, full));
        assert!(slot.finish(&final_step));
        assert!(!slot.finish(&final_step));
    }

    #[test]
    fn reversal_starts_a_new_batch_and_stop_precedes_resumed_audio() {
        let slot = FeedbackSlot::default();
        slot.push(task(VolumeOp::Up, 94));
        slot.push(task(VolumeOp::Down, 96));
        let latest = slot.wait().unwrap();
        let FeedbackTask::Volume(latest_volume) = latest.as_ref() else {
            panic!();
        };
        assert_eq!(latest_volume.op, VolumeOp::Down);
        assert_eq!(latest_volume.before.percent, 96);
        slot.cancel();
        slot.push(task(VolumeOp::Up, 80));
        assert!(slot.interrupted(&latest, VERIFY_INTERVAL));
        assert!(!slot.finish(&latest));
        assert!(slot.wait().is_none());
        assert!(slot.take_stop());
        let active = slot.wait().unwrap();
        let FeedbackTask::Volume(active_volume) = active.as_ref() else {
            panic!();
        };
        assert_eq!(active_volume.before.percent, 80);
        assert!(slot.finish(&active));
    }

    #[test]
    fn preview_supersedes_queued_and_in_flight_feedback_and_stale_stops() {
        let slot = FeedbackSlot::default();
        slot.push(task(VolumeOp::Up, 50));
        let old = slot.wait().unwrap();
        slot.clear_for_preview();
        assert!(!slot.finish(&old));
        slot.cancel();
        assert!(slot.wait().is_none());
        slot.clear_for_preview();
        assert!(!slot.take_stop());
    }

    #[test]
    fn cold_lead_only_follows_idle_or_a_new_device() {
        let now = Instant::now();
        let player = Player {
            last_start: Some(now),
            device: "speaker".into(),
            ..Player::default()
        };
        assert!(!player.cold("speaker", now + MIN_FEEDBACK_GAP));
        assert!(player.cold("speaker", now + COLD_AFTER));
        assert!(player.cold("headset", now));
    }
}
