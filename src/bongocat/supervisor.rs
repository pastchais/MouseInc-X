use super::{Message, PetCommand, Report, Session};
use anyhow::{Context, Result, bail};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
        UI::WindowsAndMessaging::FindWindowW,
    },
    core::w,
};

pub(super) enum Request {
    Configure(Option<Session>, bool),
    Command(PetCommand),
}

fn enqueue(pending: &mut VecDeque<Request>, request: Request) {
    if let Request::Configure(next, restart) = request {
        let restart = restart
            || pending.iter().any(|previous| {
                matches!(
                    previous,
                    Request::Configure(None, _) | Request::Configure(_, true)
                )
            });
        pending.clear();
        pending.push_back(Request::Configure(next, restart));
    } else {
        pending.push_back(request);
    }
}

struct Renderer {
    child: Child,
    responses: Receiver<Result<String>>,
    kept_previous: bool,
}

impl Renderer {
    fn start(reports: Sender<Report>) -> Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg(super::RENDERER_ARG)
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("无法启动桌宠渲染进程")?;
        let output = child.stdout.take().context("桌宠响应管道不可用")?;
        let (sender, responses) = mpsc::channel();
        let renderer = Self {
            child,
            responses,
            kept_previous: false,
        };
        thread::Builder::new()
            .name("pet-responses".into())
            .spawn(move || {
                for response in BufReader::new(output).lines() {
                    let result = match response {
                        Ok(line) => match line.strip_prefix("PLACEMENT ") {
                            Some(event) => match serde_json::from_str(event) {
                                Ok(change) => {
                                    if reports.send(Report::Moved(change)).is_err() {
                                        break;
                                    }
                                    continue;
                                }
                                Err(error) => Err(error.into()),
                            },
                            None => Ok(line),
                        },
                        Err(error) => Err(error.into()),
                    };
                    if sender.send(result).is_err() {
                        break;
                    }
                }
            })?;
        Ok(renderer)
    }

    fn apply(&mut self, message: &Message) -> Result<Option<String>> {
        let input = self.child.stdin.as_mut().context("桌宠进程已关闭")?;
        let mut data = serde_json::to_vec(message)?;
        data.push(b'\n');
        input.write_all(&data).context("发送桌宠设置失败")?;
        let response = self
            .responses
            .recv_timeout(Duration::from_secs(10))
            .context("桌宠渲染进程未响应")??;
        if response == "OK" {
            self.kept_previous = false;
            return Ok(None);
        }
        if let Some(reason) = response.strip_prefix("MODEL_ERROR ") {
            self.kept_previous = true;
            return Ok(Some(reason.to_owned()));
        }
        if let Some(reason) = response.strip_prefix("COMMAND_ERROR ") {
            return Ok(Some(reason.to_owned()));
        }
        bail!("{}", response.trim_start_matches("ERROR "))
    }

    fn check(&mut self) -> Result<()> {
        if let Some(status) = self.child.try_wait()? {
            if let Ok(response) = self.responses.try_recv() {
                bail!("{}", response?.trim_start_matches("ERROR "));
            }
            bail!("桌宠进程已退出（{status}）");
        }
        Ok(())
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.child.stdin.take();
        let handle = HANDLE(self.child.as_raw_handle());
        if unsafe { WaitForSingleObject(handle, 3500) } != WAIT_OBJECT_0
            && let Err(error) = self.child.kill()
        {
            eprintln!("停止桌宠进程失败，{error}");
        }
        if let Err(error) = self.child.wait() {
            eprintln!("等待桌宠退出失败，{error}");
        }
    }
}

#[derive(Default)]
struct Retries {
    attempts: usize,
    started: Option<Instant>,
}

impl Retries {
    fn delay(&mut self) -> Option<Duration> {
        if self
            .started
            .take()
            .is_some_and(|start| start.elapsed() >= Duration::from_secs(30))
        {
            self.attempts = 0;
        }
        let seconds = [1, 2, 5].get(self.attempts)?;
        self.attempts += 1;
        Some(Duration::from_secs(*seconds))
    }
}

pub(super) fn supervise(requests: Receiver<Request>, reports: Sender<Report>) {
    let mut child: Option<Renderer> = None;
    let mut desired: Option<Session> = None;
    let mut retries = Retries::default();
    let mut waiting_for_exit = false;
    let mut wake_after = None;
    let mut pending = VecDeque::new();
    loop {
        if pending.is_empty() {
            let request = match wake_after {
                Some(duration) => requests.recv_timeout(duration),
                None => requests.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match request {
                Ok(request) => pending.push_back(request),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        for request in requests.try_iter() {
            enqueue(&mut pending, request);
        }
        let mut command = None;
        let changed = match pending.pop_front() {
            Some(Request::Configure(next, restart)) => {
                retries = Retries::default();
                if restart
                    && !child
                        .as_ref()
                        .is_some_and(|renderer| renderer.kept_previous)
                {
                    child = None;
                }
                desired = next;
                true
            }
            Some(Request::Command(action)) => {
                command = Some(action);
                false
            }
            None => false,
        };
        let Some(session) = &desired else {
            child = None;
            wake_after = None;
            waiting_for_exit = false;
            continue;
        };
        let report = |state| reports.send(Report::State(session.revision, state));
        if command.is_some()
            && child
                .as_ref()
                .is_some_and(|renderer| renderer.kept_previous)
        {
            continue;
        }
        if child.is_none() && command.is_some() {
            let _ = reports.send(Report::CommandError(
                session.revision,
                "桌宠尚未启动，请稍后重试".into(),
            ));
            continue;
        }
        wake_after = Some(Duration::from_secs(1));
        if unsafe { FindWindowW(w!("BongoCatProductionSingleInstanceOwnerWindow"), None) }.is_ok() {
            child = None;
            if !waiting_for_exit || changed {
                let _ = report(Err("请退出独立版 BongoCat，桌宠将自动接管".into()));
            }
            waiting_for_exit = true;
            continue;
        }
        waiting_for_exit = false;
        let result = match child.as_mut() {
            Some(renderer) if changed => renderer.apply(&Message::Configure(session.clone())),
            Some(renderer) => match command {
                Some(action) => renderer.apply(&Message::Command(action)),
                None => match renderer.check() {
                    Ok(()) => continue,
                    Err(error) => Err(error),
                },
            },
            None => Renderer::start(reports.clone()).and_then(|mut renderer| {
                if let Some(reason) = renderer.apply(&Message::Configure(session.clone()))? {
                    bail!("{reason}");
                }
                child = Some(renderer);
                retries.started = Some(Instant::now());
                Ok(None)
            }),
        };
        match result {
            Err(error) => {
                child = None;
                wake_after = retries.delay();
                let _ = report(Err(format!("{error:#}")));
            }
            Ok(Some(reason)) if changed => {
                let _ = report(Err(reason));
            }
            Ok(Some(reason)) => {
                let _ = reports.send(Report::CommandError(session.revision, reason));
            }
            Ok(None) => {
                let _ = report(Ok(session.visible));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_restarts_survive_coalescing_without_replaying_old_previews() {
        let session = Session {
            options: Default::default(),
            visible: true,
            revision: 4,
        };
        let mut pending = VecDeque::new();
        enqueue(
            &mut pending,
            Request::Configure(Some(session.clone()), true),
        );
        enqueue(
            &mut pending,
            Request::Command(PetCommand::Expression("unused".into())),
        );
        enqueue(
            &mut pending,
            Request::Configure(Some(session.clone()), false),
        );
        enqueue(&mut pending, Request::Command(PetCommand::Recenter));
        assert!(
            matches!(pending.pop_front(), Some(Request::Configure(Some(next), true)) if next == session)
        );
        assert!(matches!(
            pending.pop_front(),
            Some(Request::Command(PetCommand::Recenter))
        ));
        enqueue(&mut pending, Request::Configure(Some(session), false));
        enqueue(&mut pending, Request::Configure(None, false));
        assert!(matches!(
            pending.pop_front(),
            Some(Request::Configure(None, _))
        ));
        assert!(pending.is_empty());
    }

    #[test]
    fn retry_budget_survives_a_crashing_startup_and_resets_after_stability() {
        let mut retries = Retries::default();
        for seconds in [1, 2, 5] {
            retries.started = Some(Instant::now());
            assert_eq!(retries.delay(), Some(Duration::from_secs(seconds)));
        }
        assert_eq!(retries.delay(), None);
        retries.started = Some(Instant::now() - Duration::from_secs(31));
        assert_eq!(retries.delay(), Some(Duration::from_secs(1)));
    }
}
