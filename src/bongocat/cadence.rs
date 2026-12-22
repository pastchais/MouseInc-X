use super::models::AnimationTimes;
use crate::config::{PetConfig, PetRandomBehavior};
use anyhow::{Context, Result};
use bongocat_overlay::OverlayWindowBounds;
use bongocat_runtime::{
    CursorProducer, FrameScheduling, GamepadAxisProducer, InputProducer, MINIMUM_FPS,
    PlatformInputServiceStatus, RuntimeClient, RuntimeSnapshot,
};
use std::time::{Duration, Instant};

const IDLE_AFTER: Duration = Duration::from_secs(2);
const FADE_SETTLE: Duration = Duration::from_millis(500);
const ANIMATION_PROBE: Duration = Duration::from_millis(60);
pub(super) const INPUT_PROBE: Duration = Duration::from_millis(16);

pub(super) struct Cadence {
    buttons: InputProducer,
    cursor: CursorProducer,
    axes: GamepadAxisProducer,
    input: (u64, u64, u64),
    last_input: Instant,
    active_until: Instant,
    hover_since: Option<Instant>,
    motion: Option<u64>,
    expression: Option<u64>,
    next_probe: Option<Instant>,
}

impl Cadence {
    pub fn new(client: &RuntimeClient, now: Instant) -> Self {
        Self {
            buttons: client.input_producer(),
            cursor: client.cursor_producer(),
            axes: client.gamepad_axis_producer(),
            input: (0, 0, 0),
            last_input: now,
            active_until: now + IDLE_AFTER,
            hover_since: None,
            motion: None,
            expression: None,
            next_probe: Some(now),
        }
    }

    pub fn wake(&mut self, now: Instant) {
        self.last_input = now;
        self.active_until = self.active_until.max(now + IDLE_AFTER);
        self.hover_since = None;
        self.next_probe = Some(now);
    }

    pub fn poll_input(&mut self, now: Instant) -> bool {
        let input = (
            self.buttons.diagnostics().enqueued,
            self.cursor.diagnostics().published,
            self.axes.diagnostics().published,
        );
        if input == self.input {
            return false;
        }
        self.input = input;
        self.last_input = now;
        self.active_until = self.active_until.max(now + IDLE_AFTER);
        if self.hover_since.is_some() {
            self.next_probe = Some(now);
        }
        true
    }

    fn observe_animation(
        &mut self,
        state: &RuntimeSnapshot,
        times: &AnimationTimes,
        now: Instant,
    ) -> Result<()> {
        let motion = state.active_motion.as_ref();
        let sequence = motion.map(|active| active.command_sequence);
        if self.motion != sequence {
            self.motion = sequence;
            if let Some(active) = motion {
                let clip = &active.motion;
                let duration = times
                    .motions
                    .get(clip.group())
                    .and_then(|clips| clips.get(clip.index()))
                    .context("桌宠动作时长缺失")?;
                let end = now
                    .checked_add((*duration).max(IDLE_AFTER))
                    .context("桌宠动作时长无效")?;
                self.active_until = self.active_until.max(end);
            }
        }
        let expression = state
            .active_expression
            .as_ref()
            .map(|active| active.command_sequence);
        if self.expression != expression {
            self.expression = expression;
            let end = now
                .checked_add(times.fade.max(IDLE_AFTER))
                .context("桌宠表情时长无效")?;
            self.active_until = self.active_until.max(end);
        }
        Ok(())
    }

    fn observe_hover(
        &mut self,
        state: &RuntimeSnapshot,
        bounds: OverlayWindowBounds,
        now: Instant,
    ) {
        let held = state
            .overlay_settings
            .hold_modifier_to_interact
            .is_some_and(|key| state.input.pressed_modifiers.holds(key));
        let inside = state.cursor.sample.is_some_and(|sample| {
            let left = f64::from(bounds.x);
            let top = f64::from(bounds.y);
            (left..left + f64::from(bounds.width)).contains(&sample.pointer.x)
                && (top..top + f64::from(bounds.height)).contains(&sample.pointer.y)
        });
        if inside
            && !held
            && state.platform_input.service_status == PlatformInputServiceStatus::Running
        {
            self.hover_since.get_or_insert(now);
        } else {
            self.hover_since = None;
        }
    }

    pub fn schedule(
        &mut self,
        client: &RuntimeClient,
        options: &PetConfig,
        times: &AnimationTimes,
        bounds: OverlayWindowBounds,
        now: Instant,
    ) -> Result<FrameScheduling> {
        if self.next_probe.is_some_and(|due| now >= due) {
            let state = client.snapshot();
            if state.pending_model.is_none() {
                self.observe_animation(&state, times, now)?;
            }
            if options.hide_on_pointer_hover {
                self.observe_hover(&state, bounds, now);
            }
            let recurring = state.pending_model.is_some()
                || options.hide_on_pointer_hover
                || options.random_behavior != PetRandomBehavior::Off;
            self.next_probe = recurring.then_some(now + ANIMATION_PROBE);
        }
        let faded = |since: Instant, delay: u32| {
            now.duration_since(since) >= Duration::from_secs(u64::from(delay)) + FADE_SETTLE
        };
        let idle_hidden =
            options.hide_on_idle && faded(self.last_input, options.hide_on_idle_delay_seconds);
        let hover_hidden = options.hide_on_pointer_hover
            && self
                .hover_since
                .is_some_and(|since| faded(since, options.hover_delay_seconds));
        let interactive = now < self.active_until;
        Ok(FrameScheduling {
            overlay_visible: !idle_hidden && !hover_hidden,
            maximum_fps: if interactive {
                options.maximum_fps
            } else {
                options.maximum_fps.min(MINIMUM_FPS)
            },
        })
    }
}
