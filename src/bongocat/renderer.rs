use super::{
    Message, PetCommand, Placement, Session,
    cadence::{Cadence, INPUT_PROBE},
    models::{self, AnimationTimes},
    placement,
};
use crate::config::{PetConfig, PetInteractionKey, PetPosition, PetRandomBehavior};
use anyhow::{Context, Result, bail, ensure};
use bongocat_audio::MotionAudioService;
use bongocat_live2d_render::KeyImageInventory;
use bongocat_model::CommittedModel;
use bongocat_overlay::{
    OverlayInteractionSinks, OverlayResizeOutcome, OverlaySessionOptions, OverlayWindowBounds,
    ProductOverlaySession,
};
use bongocat_render::{GLOBE_KEY_USAGE, KeyIdentity, KeySide};
use bongocat_runtime::{
    ExpressionId, FramePacer, FrameScheduling, GamepadButton, HandSide, InputBindings,
    ModelSettings, ModifierKey, MotionId, OverlaySettings, PhysicalKey, PlatformInputServiceStatus,
    RandomBehaviorMode, RandomBehaviorSettings, RuntimeClient, RuntimeCommand, RuntimeOwner,
    frame_interval_for_runtime,
};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufRead, BufReader, Write},
    os::windows::io::AsHandle,
    path::Path,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_LBUTTONDOWN,
    WM_NCLBUTTONDOWN, WM_QUIT,
};

const TIMEOUT: Duration = Duration::from_secs(3);

fn bindings(model: &CommittedModel) -> InputBindings {
    let images = KeyImageInventory::read(model.root());
    let mut keys = BTreeMap::new();
    for usage in (0x04..=0x73).chain(0xe0..=0xe7).chain([GLOBE_KEY_USAGE]) {
        let (side, hand) = if (0x4f..=0x52).contains(&usage) {
            (KeySide::Right, HandSide::Right)
        } else {
            (KeySide::Left, HandSide::Left)
        };
        if images.can_draw(side, usage) {
            keys.insert(PhysicalKey::from_hid_usage(usage), hand);
        }
    }
    let mut buttons = BTreeMap::new();
    for button in GamepadButton::ALL {
        let key = KeyIdentity::Gamepad(button);
        if images.can_draw_key(KeySide::Left, key) {
            buttons.insert(button, HandSide::Left);
        } else if images.can_draw_key(KeySide::Right, key) {
            buttons.insert(button, HandSide::Right);
        }
    }
    InputBindings::with_gamepad_hands(keys, buttons)
}

struct ActiveModel {
    generation: u64,
    times: AnimationTimes,
    _package: Option<tempfile::TempDir>,
}

fn prepare_model(client: &RuntimeClient, models: &Path, session: &Session) -> Result<ActiveModel> {
    let (model, package) = models::load(models, &session.options)?;
    let times = AnimationTimes::read(&model)?;
    let generation = activate(client, model)?;
    Ok(ActiveModel {
        generation,
        times,
        _package: package,
    })
}

fn activate(client: &RuntimeClient, model: CommittedModel) -> Result<u64> {
    let id = model.id().as_str().to_owned();
    let sequence = client.send(RuntimeCommand::ActivateModelWithBindings {
        input_bindings: Arc::new(bindings(&model)),
        model: Arc::new(model),
    })?;
    let snapshot = client
        .wait_for_model_preparation(sequence, TIMEOUT)
        .context("BongoCat 模型准备超时")?;
    if let Some(failure) = snapshot.last_command_failure {
        bail!("BongoCat 模型 {id} 准备失败，{}", failure.code);
    }
    let pending = snapshot
        .pending_model
        .filter(|pending| pending.token.command_sequence == sequence)
        .context("BongoCat 未能生成模型首帧")?;
    Ok(pending.token.model_generation)
}

#[cfg(any(feature = "settings-ui", test))]
pub(super) fn validate_model(model: CommittedModel) -> Result<()> {
    AnimationTimes::read(&model)?;
    let (runtime, _frames) = RuntimeOwner::start_with_rendering(false, 8);
    let result = activate(&runtime.client(), model);
    let shutdown = runtime.shutdown(TIMEOUT);
    result?;
    shutdown?;
    Ok(())
}

fn send(client: &RuntimeClient, command: RuntimeCommand) -> Result<()> {
    let sequence = client.send(command)?;
    let snapshot = client
        .wait_for_command(sequence, TIMEOUT)
        .context("BongoCat 应用设置超时")?;
    if let Some(failure) = snapshot.last_command_failure {
        bail!("BongoCat 应用设置失败，{}", failure.code);
    }
    Ok(())
}

fn apply_schedule(client: &RuntimeClient, desired: FrameScheduling) -> Result<bool> {
    let active = client.frame_scheduling();
    if !desired.overlay_visible && active.overlay_visible {
        send(client, RuntimeCommand::SetOverlayVisible(false))?;
    }
    if active.maximum_fps != desired.maximum_fps {
        send(client, RuntimeCommand::SetMaximumFps(desired.maximum_fps))?;
    }
    if desired.overlay_visible && !active.overlay_visible {
        send(client, RuntimeCommand::SetOverlayVisible(true))?;
    }
    Ok(active != desired)
}

fn overlay_settings(options: &PetConfig) -> OverlaySettings {
    let hold_modifier_to_interact = match options.interaction_key {
        PetInteractionKey::None => None,
        PetInteractionKey::LeftShift => Some(ModifierKey::LeftShift),
        PetInteractionKey::RightShift => Some(ModifierKey::RightShift),
        PetInteractionKey::LeftCtrl => Some(ModifierKey::LeftControl),
        PetInteractionKey::RightCtrl => Some(ModifierKey::RightControl),
        PetInteractionKey::LeftAlt => Some(ModifierKey::LeftAlt),
        PetInteractionKey::RightAlt => Some(ModifierKey::RightAlt),
    };
    OverlaySettings {
        hold_modifier_to_interact,
        always_on_top: options.always_on_top,
        click_through: options.click_through,
        scale_percent: options.scale_percent,
        opacity_percent: options.opacity_percent,
        hide_on_pointer_hover: options.hide_on_pointer_hover,
        hide_on_pointer_hover_delay_seconds: options.hover_delay_seconds,
        hide_on_idle: options.hide_on_idle,
        hide_on_idle_delay_seconds: options.hide_on_idle_delay_seconds,
        ..Default::default()
    }
}

fn configure(client: &RuntimeClient, options: &PetConfig) -> Result<OverlaySettings> {
    options.validate()?;
    let overlay = overlay_settings(options);
    let model = ModelSettings {
        mirror: options.mirror,
        mirror_pointer_tracking_horizontal: options.mirror_pointer_x,
        mirror_pointer_tracking_vertical: options.mirror_pointer_y,
        ignore_pointer: !options.pointer,
        ignore_keyboard: !options.keyboard,
        ignore_gamepad: !options.gamepad,
        show_all_pressed_keys: options.show_all_pressed_keys,
        toggle_repeated_expression: true,
        ..Default::default()
    };
    let random = RandomBehaviorSettings {
        mode: match options.random_behavior {
            PetRandomBehavior::Off => RandomBehaviorMode::Off,
            PetRandomBehavior::Expressions => RandomBehaviorMode::Expressions,
            PetRandomBehavior::Motions => RandomBehaviorMode::Motions,
            PetRandomBehavior::Both => RandomBehaviorMode::MotionsAndExpressions,
        },
        interval_seconds: options.random_interval_seconds,
    };
    let active = client.snapshot();
    if active.maximum_fps != options.maximum_fps {
        send(client, RuntimeCommand::SetMaximumFps(options.maximum_fps))?;
    }
    if active.overlay_settings != overlay {
        send(client, RuntimeCommand::SetOverlaySettings(overlay))?;
    }
    if active.model_settings != model {
        send(client, RuntimeCommand::SetModelSettings(model))?;
    }
    if active.random_behavior_settings != random {
        send(client, RuntimeCommand::SetRandomBehaviorSettings(random))?;
    }
    if active.motion_audio_enabled != options.motion_sound {
        send(
            client,
            RuntimeCommand::SetMotionAudioEnabled(options.motion_sound),
        )?;
    }
    Ok(overlay)
}

#[derive(Default)]
struct WindowEvents {
    quit: bool,
    dragged: bool,
}

fn pump_messages() -> WindowEvents {
    let mut events = WindowEvents::default();
    let mut message = MSG::default();
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            match message.message {
                WM_QUIT => {
                    events.quit = true;
                    break;
                }
                WM_NCLBUTTONDOWN | WM_LBUTTONDOWN => events.dragged = true,
                _ => {}
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    events
}

fn present(
    overlay: &mut ProductOverlaySession,
    client: &RuntimeClient,
    generation: u64,
    visible: bool,
) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let delay = overlay.tick()?.retry_after();
        let input = client.snapshot().platform_input.service_status;
        ensure!(
            matches!(
                input,
                PlatformInputServiceStatus::Running | PlatformInputServiceStatus::NotStarted
            ),
            "BongoCat 输入服务启动失败，{input:?}"
        );
        if delay.is_none()
            && input == PlatformInputServiceStatus::Running
            && overlay.is_visible() == visible
            && overlay.model_generation() == generation
        {
            ensure!(
                !overlay.taskbar_icon_is_visible(),
                "BongoCat 任务栏图标隐藏失败"
            );
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "BongoCat 窗口或模型首帧未就绪");
        thread::sleep(
            delay
                .unwrap_or(Duration::from_millis(10))
                .min(Duration::from_millis(50)),
        );
        ensure!(
            !pump_messages().quit && !overlay.system_termination_requested(),
            "桌宠窗口已退出"
        );
    }
}

fn write_placement(output: &mut File, change: &Placement) -> Result<()> {
    writeln!(output, "PLACEMENT {}", serde_json::to_string(change)?)?;
    Ok(())
}

struct Scene<'a> {
    client: &'a RuntimeClient,
    overlay: &'a mut ProductOverlaySession,
    models: &'a Path,
    output: &'a mut File,
    current: Session,
    model: ActiveModel,
    resizes: mpsc::Receiver<OverlayResizeOutcome>,
}

impl Scene<'_> {
    fn configure(&mut self, session: Session, model_changed: bool) -> Result<()> {
        let before = &self.current.options;
        let options = &session.options;
        let reposition = model_changed
            || before.scale_percent != options.scale_percent
            || before.position != options.position
            || before.monitor != options.monitor
            || before.x_percent != options.x_percent
            || before.y_percent != options.y_percent;
        if before != options {
            configure(self.client, options)?;
        }
        if self.client.frame_scheduling().overlay_visible != session.visible {
            send(
                self.client,
                RuntimeCommand::SetOverlayVisible(session.visible),
            )?;
        }
        let replacement = if model_changed {
            Some(prepare_model(self.client, self.models, &session)?)
        } else {
            None
        };
        let generation = replacement.as_ref().unwrap_or(&self.model).generation;
        present(self.overlay, self.client, generation, session.visible)?;
        if reposition {
            placement::place(self.overlay, options)?;
        }
        if let Some(model) = replacement {
            self.resizes.try_iter().for_each(drop);
            self.model = model;
        }
        self.current = session;
        Ok(())
    }

    fn command(&mut self, command: PetCommand) -> Result<()> {
        match command {
            PetCommand::Expression(name) => expression(self.client, name),
            PetCommand::Motion { group, index } => motion(self.client, group, index),
            PetCommand::Recenter => {
                let mut centered = self.current.options.clone();
                centered.position = PetPosition::Center;
                centered.monitor.clear();
                placement::place(self.overlay, &centered)?;
                let change = Placement {
                    monitor: String::new(),
                    position: PetPosition::Center,
                    x_percent: centered.x_percent,
                    y_percent: centered.y_percent,
                    scale_percent: centered.scale_percent,
                    revision: self.current.revision,
                };
                write_placement(self.output, &change)?;
                self.current.options = centered;
                Ok(())
            }
            PetCommand::Retry => bail!("桌宠重试须由常驻核心处理"),
        }
    }

    fn handle(&mut self, request: Message) -> Result<()> {
        match request {
            Message::Configure(session) => {
                let previous = &self.current.options;
                let changed = session.options.model != previous.model
                    || session.options.custom_model != previous.custom_model;
                let visible = session.visible;
                if let Err(error) = self.configure(session, changed) {
                    if !changed
                        || self.overlay.model_generation() != self.model.generation
                        || self.client.snapshot().pending_model.is_some()
                    {
                        return Err(error);
                    }
                    configure(self.client, &self.current.options)?;
                    send(self.client, RuntimeCommand::SetOverlayVisible(visible))?;
                    present(self.overlay, self.client, self.model.generation, visible)?;
                    placement::place(self.overlay, &self.current.options)?;
                    self.current.visible = visible;
                    let message = format!("{error:#}").replace(['\r', '\n'], " ");
                    writeln!(self.output, "MODEL_ERROR 已保留原模型，{message}")?;
                    return Ok(());
                }
            }
            Message::Command(command) => {
                if let Err(error) = self.command(command) {
                    let message = format!("{error:#}").replace(['\r', '\n'], " ");
                    writeln!(self.output, "COMMAND_ERROR {message}")?;
                    return Ok(());
                }
            }
        }
        writeln!(self.output, "OK")?;
        Ok(())
    }

    fn capture(&mut self, dragged: bool, previous: OverlayWindowBounds) -> Result<()> {
        let resized = self.resizes.try_iter().last();
        if resized.is_none() && (!dragged || previous == self.overlay.window_bounds()?) {
            return Ok(());
        }
        let scale = resized
            .as_ref()
            .map_or(self.current.options.scale_percent, |event| {
                event.scale_percent
            });
        let change = placement::capture(self.overlay, &self.current, scale)?;
        write_placement(self.output, &change)?;
        change.apply(&mut self.current.options);
        if resized.is_some() {
            send(
                self.client,
                RuntimeCommand::SetOverlaySettings(overlay_settings(&self.current.options)),
            )?;
        }
        Ok(())
    }

    fn render(&mut self, requests: mpsc::Receiver<Result<Message>>) -> Result<()> {
        let mut screen = placement::Screen::selected(&self.current.options.monitor)?;
        let mut last_check = Instant::now();
        placement::place(self.overlay, &self.current.options)?;
        send(
            self.client,
            RuntimeCommand::SetOverlayVisible(self.current.visible),
        )?;
        present(
            self.overlay,
            self.client,
            self.model.generation,
            self.current.visible,
        )?;
        writeln!(self.output, "OK")?;
        let mut pacer = FramePacer::new(Instant::now(), Duration::ZERO);
        let mut cadence = Cadence::new(self.client, Instant::now());
        let mut retry = None;
        loop {
            let active = self.client.frame_scheduling();
            let interval = frame_interval_for_runtime(active.maximum_fps, active.overlay_visible)
                .context("BongoCat 帧率无效")?;
            let wait = pacer.wait(Instant::now(), interval);
            let probing = self.current.visible
                && retry.is_none()
                && (!active.overlay_visible
                    || active.maximum_fps < self.current.options.maximum_fps)
                && wait > INPUT_PROBE;
            let timeout = retry
                .take()
                .unwrap_or(if probing { INPUT_PROBE } else { wait });
            let next = match requests.recv_timeout(timeout) {
                Ok(request) => Some(request?),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            };
            let now = Instant::now();
            let input = self.current.visible && cadence.poll_input(now);
            if probing && !input && next.is_none() {
                continue;
            }
            let previous = self.overlay.window_bounds()?;
            let events = pump_messages();
            if events.quit || self.overlay.system_termination_requested() {
                return Ok(());
            }
            self.capture(events.dragged, previous)?;
            if let Some(message) = next {
                let generation = self.model.generation;
                self.handle(message)?;
                if self.model.generation != generation {
                    cadence = Cadence::new(self.client, Instant::now());
                } else {
                    cadence.wake(Instant::now());
                }
            } else if self.current.visible {
                if events.dragged {
                    cadence.wake(now);
                }
                let desired = cadence.schedule(
                    self.client,
                    &self.current.options,
                    &self.model.times,
                    previous,
                    now,
                )?;
                let changed = apply_schedule(self.client, desired)?;
                if desired.overlay_visible || changed {
                    retry = self.overlay.tick()?.retry_after();
                }
            }
            if last_check.elapsed() >= Duration::from_secs(2) {
                let next = placement::Screen::selected(&self.current.options.monitor)?;
                if next != screen {
                    placement::place(self.overlay, &self.current.options)?;
                    screen = next;
                }
                last_check = Instant::now();
            }
            pacer.frame_produced(Instant::now(), interval);
        }
    }
}

fn expression(client: &RuntimeClient, name: String) -> Result<()> {
    send(
        client,
        RuntimeCommand::SetExpression(ExpressionId::new(name)?),
    )
}

fn motion(client: &RuntimeClient, group: String, index: usize) -> Result<()> {
    send(
        client,
        RuntimeCommand::PreviewMotion(MotionId::new(group, index)?),
    )
}

pub(crate) fn run() -> Result<()> {
    let mut output = File::from(io::stdout().as_handle().try_clone_to_owned()?);
    let result = run_session(&mut output);
    if let Err(error) = &result {
        let message = format!("{error:#}").replace(['\r', '\n'], " ");
        writeln!(output, "ERROR {message}")?;
    }
    result
}

fn run_session(output: &mut File) -> Result<()> {
    let input = File::from(io::stdin().as_handle().try_clone_to_owned()?);
    let (sender, requests) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("pet-settings".into())
        .spawn(move || {
            for line in BufReader::new(input).lines() {
                let request = line.context("读取 BongoCat 设置失败").and_then(|line| {
                    serde_json::from_str::<Message>(&line).context("BongoCat 设置无效")
                });
                if sender.send(request).is_err() {
                    break;
                }
            }
        })?;
    let Message::Configure(initial) = requests.recv().context("未收到 BongoCat 初始设置")??
    else {
        bail!("请先发送 BongoCat 初始设置");
    };
    let models = super::extract_models()?;
    let audio = MotionAudioService::start(32).context("无法启动桌宠动作音效服务")?;
    let (runtime, frames) = RuntimeOwner::start_with_rendering_and_audio(
        false,
        initial.options.motion_sound,
        64,
        audio.client(),
    );
    let client = runtime.client();
    client
        .wait_for_revision(1, TIMEOUT)
        .context("BongoCat 启动超时")?;
    let settings = configure(&client, &initial.options)?;
    let model = prepare_model(&client, models.path(), &initial)?;
    let options = OverlaySessionOptions {
        taskbar_icon_visible: false,
        maximum_fps: initial.options.maximum_fps,
        ..Default::default()
    };
    let (resize_sender, resizes) = mpsc::sync_channel(8);
    let mut overlay = ProductOverlaySession::start_with_interaction_sinks(
        client.clone(),
        runtime.input_producer(),
        runtime.cursor_producer(),
        runtime.gamepad_axis_producer(),
        frames,
        options.with_runtime_settings(settings),
        OverlayInteractionSinks {
            context_menu_sender: None,
            resize_sender: Some(resize_sender),
            hud_consumer: None,
            hud_interaction_sender: None,
            hud_viewport_reporter: None,
        },
    )
    .context("BongoCat 窗口创建失败")?;
    let mut scene = Scene {
        client: &client,
        overlay: &mut overlay,
        models: models.path(),
        output,
        current: initial,
        model,
        resizes,
    };
    let result = scene.render(requests);
    let stop = overlay.stop_input();
    let shutdown = runtime.shutdown(TIMEOUT);
    let audio_shutdown = audio.shutdown(TIMEOUT);
    let finish = overlay.finish_after_runtime_shutdown();
    result?;
    stop?;
    shutdown?;
    audio_shutdown?;
    finish?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bongocat_render::{ModelCommitFeedback, ModelCommitOutcome};
    use bongocat_runtime::{InputControl, InputEdge, InputEvent, InputSource, MonotonicMillis};

    #[test]
    fn idle_cadence_respects_the_cap_and_wakes_on_input() -> Result<()> {
        let runtime = RuntimeOwner::start(true, 16);
        let client = runtime.client();
        let options = PetConfig {
            maximum_fps: 90,
            hide_on_idle: true,
            hide_on_idle_delay_seconds: 4,
            ..Default::default()
        };
        let now = Instant::now();
        let mut cadence = Cadence::new(&client, now);
        let bounds = OverlayWindowBounds::new(0, 0, 320, 240);
        let times = AnimationTimes::default();
        let at = |cadence: &mut Cadence, seconds| {
            cadence.schedule(
                &client,
                &options,
                &times,
                bounds,
                now + Duration::from_secs(seconds),
            )
        };
        assert_eq!(at(&mut cadence, 1)?.maximum_fps, 90);
        let idle = at(&mut cadence, 2)?;
        assert!(idle.overlay_visible);
        assert_eq!(idle.maximum_fps, 15);
        assert!(apply_schedule(&client, idle)?);
        assert!(!apply_schedule(&client, idle)?);
        assert!(at(&mut cadence, 4)?.overlay_visible);
        let hidden = at(&mut cadence, 5)?;
        assert!(!hidden.overlay_visible);
        assert!(apply_schedule(&client, hidden)?);
        client.input_producer().publish(InputEvent::Edge {
            control: InputControl::Key(PhysicalKey::KEY_A),
            edge: InputEdge::Down,
            source: InputSource::Capture,
            at: MonotonicMillis::new(5_000),
        })?;
        assert!(cadence.poll_input(now + Duration::from_secs(5)));
        assert!(!cadence.poll_input(now + Duration::from_secs(5)));
        let awake = at(&mut cadence, 5)?;
        assert!(awake.overlay_visible);
        assert_eq!(awake.maximum_fps, options.maximum_fps);
        assert!(apply_schedule(&client, awake)?);
        assert_eq!(client.frame_scheduling(), awake);
        runtime.shutdown(TIMEOUT)?;
        Ok(())
    }

    #[test]
    fn model_previews_commit_without_opening_a_window() -> Result<()> {
        let models = super::super::extract_models()?;
        let (runtime, frames) = RuntimeOwner::start_with_rendering(false, 32);
        let client = runtime.client();
        let options = PetConfig::default();
        configure(&client, &options)?;
        let (expressions, motions) = models::behaviors(&options)?;
        let session = Session {
            options,
            visible: true,
            revision: 2,
        };
        let model = prepare_model(&client, models.path(), &session)?;
        let token = frames
            .take_model_commit()
            .and_then(|frame| frame.model_commit)
            .context("未收到模型首帧")?;
        assert_eq!(token.model_generation, model.generation);
        frames.report_model_commit(ModelCommitFeedback {
            token,
            outcome: ModelCommitOutcome::Prepared,
        })?;
        client
            .wait_for_command(token.command_sequence, TIMEOUT)
            .context("模型切换超时")?;
        send(&client, RuntimeCommand::SetOverlayVisible(true))?;
        let start = Instant::now();
        let mut cadence = Cadence::new(&client, start);
        let schedule = |cadence: &mut Cadence, elapsed| {
            cadence.schedule(
                &client,
                &session.options,
                &model.times,
                OverlayWindowBounds::new(0, 0, 320, 240),
                start + elapsed,
            )
        };
        let count_frames = || {
            let before = frames.diagnostics().published;
            let measured = Instant::now();
            thread::sleep(Duration::from_millis(400));
            (frames.diagnostics().published - before, measured.elapsed())
        };
        let active = count_frames();
        let idle = schedule(&mut cadence, Duration::from_secs(2))?;
        assert_eq!(idle.maximum_fps, 15);
        apply_schedule(&client, idle)?;
        let reduced = count_frames();
        apply_schedule(
            &client,
            FrameScheduling {
                overlay_visible: false,
                ..idle
            },
        )?;
        let hidden = count_frames();
        println!("桌宠实际产帧 · 活跃 {active:?} · 静止 {reduced:?} · 隐藏 {hidden:?}");
        assert!(active.0 > 0 && reduced.0 > 0);
        assert_eq!(hidden.0, 0);
        apply_schedule(
            &client,
            FrameScheduling {
                maximum_fps: session.options.maximum_fps,
                ..idle
            },
        )?;
        let name = &expressions[0];
        expression(&client, name.clone())?;
        assert_eq!(
            client
                .snapshot()
                .active_expression
                .unwrap()
                .expression
                .name(),
            name
        );
        expression(&client, name.clone())?;
        assert!(client.snapshot().active_expression.is_none());
        let (group, index) = &motions[0];
        motion(&client, group.clone(), *index)?;
        assert_eq!(client.snapshot().active_motions[0].motion.group(), group);
        assert!(motion(&client, group.clone(), usize::MAX).is_err());
        motion(&client, group.clone(), *index)?;
        let (group, index) = motions.last().unwrap();
        motion(&client, group.clone(), *index)?;
        let launched = Duration::from_secs(3);
        cadence.wake(start + launched);
        let active = schedule(&mut cadence, launched)?;
        assert_eq!(active.maximum_fps, session.options.maximum_fps);
        let duration = model.times.motions[group][*index];
        assert!(duration > Duration::from_secs(2));
        assert_eq!(
            schedule(&mut cadence, launched + Duration::from_secs(2))?,
            active
        );
        assert_eq!(schedule(&mut cadence, launched + duration)?, idle);
        runtime.shutdown(TIMEOUT)?;
        Ok(())
    }

    #[test]
    fn runtime_receives_every_interaction_option_and_can_disable_it_again() -> Result<()> {
        let runtime = RuntimeOwner::start(false, 16);
        let client = runtime.client();
        let options = PetConfig {
            interaction_key: PetInteractionKey::RightCtrl,
            click_through: true,
            hide_on_pointer_hover: true,
            hover_delay_seconds: 5,
            keyboard: false,
            gamepad: false,
            pointer: false,
            mirror_pointer_x: true,
            mirror_pointer_y: true,
            random_behavior: PetRandomBehavior::Both,
            random_interval_seconds: 15,
            motion_sound: true,
            ..Default::default()
        };
        configure(&client, &options)?;
        let state = client.snapshot();
        assert_eq!(
            state.overlay_settings.hold_modifier_to_interact,
            Some(ModifierKey::RightControl)
        );
        assert_eq!(
            state.overlay_settings.hide_on_pointer_hover_delay_seconds,
            5
        );
        assert!(
            state.overlay_settings.click_through && state.overlay_settings.hide_on_pointer_hover
        );
        assert!(state.model_settings.ignore_keyboard && state.model_settings.ignore_gamepad);
        assert!(
            state.model_settings.ignore_pointer
                && state.model_settings.mirror_pointer_tracking_horizontal
        );
        assert!(state.model_settings.mirror_pointer_tracking_vertical);
        assert_eq!(
            state.random_behavior_settings.mode,
            RandomBehaviorMode::MotionsAndExpressions
        );
        assert_eq!(state.random_behavior_settings.interval_seconds, 15);
        assert!(state.motion_audio_enabled);
        configure(&client, &PetConfig::default())?;
        let state = client.snapshot();
        assert!(!state.model_settings.ignore_gamepad && !state.motion_audio_enabled);
        assert_eq!(state.random_behavior_settings.mode, RandomBehaviorMode::Off);
        runtime.shutdown(TIMEOUT)?;
        Ok(())
    }
}
