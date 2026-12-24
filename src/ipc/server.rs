use super::*;
use std::{
    fs::File,
    io::BufReader,
    os::windows::io::{AsRawHandle, FromRawHandle},
    sync::mpsc::{self, Receiver, Sender},
    thread,
};
use windows::{
    Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{Pipes::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
    core::{HSTRING, PWSTR},
};
pub const WAKE: u32 = WM_APP + 17;
pub struct Call {
    pub owner: u64,
    pub request: Request,
    pub reply: Sender<Reply>,
}
fn user_acl() -> Result<HSTRING> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let _guard = crate::Instance(token);
        let mut buf = [0usize; 32];
        let mut len = 0;
        GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            &mut len,
        )?;
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid)?;
        let text = sid.to_string();
        LocalFree(Some(HLOCAL(sid.0.cast())));
        Ok(HSTRING::from(format!("D:P(A;;GA;;;{})", text?)))
    }
}
fn create(name: &HSTRING, acl: &HSTRING, first: bool) -> Result<File> {
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(acl, SDDL_REVISION_1, &mut sd, None)?;
        let attr = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            ..Default::default()
        };
        let mut flags = PIPE_ACCESS_DUPLEX;
        if first {
            flags |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let handle = CreateNamedPipeW(
            name,
            flags,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            65536,
            65536,
            1000,
            Some(&attr),
        );
        let result = if handle.is_invalid() {
            Err(windows::core::Error::from_thread())
        } else {
            Ok(File::from_raw_handle(handle.0))
        };
        LocalFree(Some(HLOCAL(sd.0)));
        Ok(result?)
    }
}
fn serve(file: File, owner: u64, hwnd: usize, queue: Sender<Call>) -> Result<()> {
    let dispatch = |request| -> Result<Reply> {
        let (reply, rx) = mpsc::channel();
        queue
            .send(Call {
                owner,
                request,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("主线程已结束"))?;
        unsafe {
            PostMessageW(Some(HWND(hwnd as _)), WAKE, WPARAM(0), LPARAM(0))?;
        }
        Ok(rx.recv()?)
    };
    let mut reader = BufReader::new(file);
    let mut preview = false;
    let mut practice = false;
    let result = (|| -> Result<()> {
        while let Some(bytes) = read_frame(&mut reader)? {
            let msg = match serde_json::from_slice::<Message<Request>>(&bytes) {
                Ok(msg) => msg,
                Err(error) => {
                    let envelope: Message<serde::de::IgnoredAny> = serde_json::from_slice(&bytes)?;
                    let reason = if envelope.version != VERSION {
                        "不支持的协议版本".to_owned()
                    } else {
                        format!(
                            "设置请求格式不兼容（第 {} 列）。请关闭旧设置窗口，从当前托盘重新打开设置中心。",
                            error.column()
                        )
                    };
                    write(reader.get_mut(), envelope.request_id, Reply::Error(reason))?;
                    continue;
                }
            };
            let exiting = matches!(msg.body, Request::ExitForUpdate(_));
            let next_practice = match &msg.body {
                Request::SetPractice(active) => *active,
                _ => practice,
            };
            let next = match msg.body {
                Request::ApplyPreview(_) => true,
                Request::CancelPreview
                | Request::SaveConfig(_)
                | Request::SaveChanges { .. }
                | Request::ReloadConfig => false,
                _ => preview,
            };
            let answer = if msg.version == VERSION {
                dispatch(msg.body)?
            } else {
                Reply::Error("不支持的协议版本".into())
            };
            if matches!(answer, Reply::Ok | Reply::Config(_)) {
                preview = next;
                practice = next_practice;
            }
            write(reader.get_mut(), msg.request_id, &answer)?;
            if exiting && matches!(answer, Reply::Ok) {
                // The update helper needs the acknowledgement before the core exits.
                unsafe {
                    PostMessageW(Some(HWND(hwnd as _)), WM_CLOSE, WPARAM(0), LPARAM(0))?;
                }
                break;
            }
        }
        Ok(())
    })();
    let mut cleanup_errors = Vec::new();
    if practice && let Err(error) = dispatch(Request::SetPractice(false)) {
        cleanup_errors.push(format!("实践模式清理失败：{error:#}"));
    }
    if preview && let Err(error) = dispatch(Request::CancelPreview) {
        cleanup_errors.push(format!("预览清理失败：{error:#}"));
    }
    match result {
        Ok(()) if cleanup_errors.is_empty() => Ok(()),
        Ok(()) => Err(anyhow::anyhow!(
            "管道断开后的清理失败：{}",
            cleanup_errors.join("；")
        )),
        Err(error) if cleanup_errors.is_empty() => Err(error),
        Err(error) => Err(anyhow::anyhow!("{error:#}；{}", cleanup_errors.join("；"))),
    }
}
pub fn start(path: &Path, hwnd: HWND) -> Result<Receiver<Call>> {
    let name = HSTRING::from(pipe_name(path)?);
    let hwnd = hwnd.0 as usize;
    let acl = user_acl()?;
    let mut file = create(&name, &acl, true)?;
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("settings-pipe".into())
        .spawn(move || {
            let mut owner = 1u64;
            loop {
                let connected = unsafe { ConnectNamedPipe(HANDLE(file.as_raw_handle()), None) };
                let next = loop {
                    match create(&name, &acl, false) {
                        Ok(next) => break next,
                        Err(e) => {
                            crate::diagnostics::record(crate::diagnostics::Event::PipeFailed);
                            eprintln!("{e:#}");
                            thread::sleep(std::time::Duration::from_millis(100));
                        }
                    }
                };
                let stream = std::mem::replace(&mut file, next);
                owner = owner.wrapping_add(1).max(1);
                if let Err(e) = connected
                    && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
                {
                    continue;
                }
                let queue = tx.clone();
                thread::spawn(move || {
                    if let Err(e) = serve(stream, owner, hwnd, queue)
                        && !e
                            .downcast_ref::<std::io::Error>()
                            .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
                    {
                        crate::diagnostics::record(crate::diagnostics::Event::PipeFailed);
                        eprintln!("设置管道: {e:#}");
                    }
                });
            }
        })?;
    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Seek, time::Duration};
    use windows::core::w;

    #[test]
    fn disconnect_cleanup_preserves_the_request_error_and_attempts_every_cleanup() -> Result<()> {
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("MouseInc-X cleanup regression"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<()> {
            let mut input = tempfile::tempfile()?;
            write(&mut input, 1, Request::ApplyPreview(Box::default()))?;
            write(&mut input, 2, Request::SetPractice(true))?;
            std::io::Write::write_all(&mut input, b"truncated original request")?;
            input.rewind()?;
            let (sender, receiver) = mpsc::channel::<Call>();
            let responder = thread::spawn(move || {
                let mut requests = Vec::new();
                while let Ok(call) = receiver.recv_timeout(Duration::from_secs(5)) {
                    match call.request {
                        Request::ApplyPreview(_) => {
                            requests.push("preview-on");
                            call.reply.send(Reply::Ok).unwrap();
                        }
                        Request::SetPractice(true) => {
                            requests.push("practice-on");
                            call.reply.send(Reply::Ok).unwrap();
                        }
                        Request::SetPractice(false) => {
                            requests.push("practice-off");
                            drop(call.reply);
                        }
                        Request::CancelPreview => {
                            requests.push("preview-off");
                            drop(call.reply);
                        }
                        _ => panic!("unexpected cleanup request"),
                    }
                }
                requests
            });
            let error = serve(input, 1, window.0 as usize, sender)
                .expect_err("the malformed request and cleanup errors must be reported");
            let requests = responder.join().unwrap();
            assert_eq!(
                requests,
                ["preview-on", "practice-on", "practice-off", "preview-off"]
            );
            let details = format!("{error:#}");
            assert!(
                details.contains("缺少换行"),
                "original error lost: {details}"
            );
            assert!(
                details.contains("receiving on a closed channel"),
                "practice cleanup error lost: {details}"
            );
            assert!(
                details.contains("receiving on a closed channel"),
                "preview cleanup error lost: {details}"
            );
            Ok(())
        })();
        unsafe { DestroyWindow(window)? };
        result
    }
}
