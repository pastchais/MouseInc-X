use super::{BAR_DURATION, Command, EVENT, Origin};
use anyhow::{Context, Result, ensure};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize, SAFEARRAY,
        },
        Ole::{
            SafeArrayDestroy, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetElemsize,
            SafeArrayGetLBound, SafeArrayGetUBound,
        },
    },
    UI::{
        Accessibility::{
            CUIAutomation8, IUIAutomation2, IUIAutomationTextPattern, IUIAutomationTextRange,
            TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start, UIA_TextPatternId,
        },
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, PostMessageW},
    },
};

pub(super) enum Response {
    Show { point: POINT, bounds: Option<RECT> },
    Run(Command, String),
}

pub(super) struct Reply {
    pub generation: u64,
    pub result: Result<Option<Response>>,
}

struct Request {
    generation: u64,
    window: isize,
    start: POINT,
    end: POINT,
    command: Option<Command>,
}

impl Request {
    fn current(&self, generation: &AtomicU64) -> bool {
        generation.load(Ordering::Acquire) == self.generation
            && unsafe { GetForegroundWindow() }.0 as isize == self.window
    }
}

pub(super) struct Worker {
    jobs: Sender<Request>,
    replies: Receiver<Reply>,
    generation: Arc<AtomicU64>,
}

impl Worker {
    pub fn new(owner: HWND) -> Result<Self> {
        let (jobs, inbox) = mpsc::channel::<Request>();
        let (results, replies) = mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let token = generation.clone();
        let hwnd = owner.0 as isize;
        thread::Builder::new()
            .name("MouseInc-X Selection".into())
            .spawn(move || {
                let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let automation = com.ok().and_then(|()| automation());
                let mut previous = None;
                while let Ok(request) = inbox.recv() {
                    if !request.current(&token) {
                        continue;
                    }
                    // Let the source application process WM_LBUTTONUP before querying its selection.
                    if request.command.is_none() {
                        thread::sleep(Duration::from_millis(45));
                    }
                    if !request.current(&token) {
                        continue;
                    }
                    let result = match &automation {
                        Ok(automation) => respond(automation, &request, &mut previous, &token),
                        Err(error) => Err(anyhow::anyhow!("启动系统划词接口失败：{error}")),
                    };
                    if request.current(&token) {
                        if results
                            .send(Reply {
                                generation: request.generation,
                                result,
                            })
                            .is_err()
                        {
                            break;
                        }
                        if unsafe {
                            PostMessageW(Some(HWND(hwnd as _)), EVENT, WPARAM(0), LPARAM(0))
                        }
                        .is_err()
                        {
                            break;
                        }
                    }
                }
                drop(previous);
                drop(automation);
                if com.is_ok() {
                    unsafe { CoUninitialize() };
                }
            })
            .context("无法启动划词线程")?;
        Ok(Self {
            jobs,
            replies,
            generation,
        })
    }

    pub fn request(
        &self,
        generation: u64,
        origin: Origin,
        end: POINT,
        command: Option<Command>,
    ) -> Result<()> {
        self.generation.store(generation, Ordering::Release);
        self.jobs
            .send(Request {
                generation,
                window: origin.window.0 as isize,
                start: origin.start,
                end,
                command,
            })
            .map_err(|_| anyhow::anyhow!("划词线程已停止"))
    }

    pub fn take(&self) -> Option<Reply> {
        self.replies.try_recv().ok()
    }

    pub fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

fn automation() -> windows_core::Result<IUIAutomation2> {
    unsafe {
        let uia: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        uia.SetConnectionTimeout(400)?;
        uia.SetTransactionTimeout(400)?;
        Ok(uia)
    }
}

struct Selection {
    generation: u64,
    range: IUIAutomationTextRange,
    seen: Instant,
}

fn respond(
    uia: &IUIAutomation2,
    request: &Request,
    previous: &mut Option<Selection>,
    generation: &AtomicU64,
) -> Result<Option<Response>> {
    let before = previous.take();
    let Some(range) = focused_range(uia, request) else {
        return Ok(None);
    };
    let Some(command) = request.command else {
        let (hit, bounds) = geometry(&range, request.start, request.end);
        if !hit {
            return Ok(None);
        }
        *previous = Some(Selection {
            generation: request.generation,
            range,
            seen: Instant::now(),
        });
        return Ok(Some(Response::Show {
            point: request.end,
            bounds,
        }));
    };
    let Some(before) = before else {
        return Ok(None);
    };
    if before.generation != request.generation
        || before.seen.elapsed() > BAR_DURATION
        || !unsafe { range.Compare(&before.range)? }.as_bool()
        || !request.current(generation)
    {
        return Ok(None);
    }
    let text = unsafe { range.GetText(32_769)? };
    ensure!(text.len() <= 32_768, "选中文字过长，请缩短选区");
    let text = text.to_string();
    ensure!(
        !text.trim().is_empty() && !text.contains('\0'),
        "所选内容不是有效文字"
    );
    Ok(Some(Response::Run(command, text)))
}

// TextPattern and geometry are optional. Unsupported controls don't receive a synthetic Copy.
fn focused_range(uia: &IUIAutomation2, request: &Request) -> Option<IUIAutomationTextRange> {
    unsafe {
        let mut process = 0;
        GetWindowThreadProcessId(HWND(request.window as _), Some(&mut process));
        let element = uia.GetFocusedElement().ok()?;
        if process == 0
            || element.CurrentProcessId().ok()? as u32 != process
            || element.CurrentIsPassword().ok()?.as_bool()
        {
            return None;
        }
        let pattern: IUIAutomationTextPattern =
            element.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
        let selection = pattern.GetSelection().ok()?;
        if selection.Length().ok()? != 1 {
            return None;
        }
        let range = selection.GetElement(0).ok()?;
        if range
            .CompareEndpoints(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            )
            .ok()?
            == 0
            || range
                .GetEnclosingElement()
                .ok()?
                .CurrentIsPassword()
                .ok()?
                .as_bool()
        {
            return None;
        }
        Some(range)
    }
}

struct Bounds(*mut SAFEARRAY);

impl Drop for Bounds {
    fn drop(&mut self) {
        unsafe {
            let _ = SafeArrayDestroy(self.0);
        }
    }
}

fn geometry(range: &IUIAutomationTextRange, start: POINT, end: POINT) -> (bool, Option<RECT>) {
    let Ok(raw) = (unsafe { range.GetBoundingRectangles() }) else {
        return (false, None);
    };
    if raw.is_null() {
        return (false, None);
    }
    let bounds = Bounds(raw);
    unsafe {
        if SafeArrayGetDim(bounds.0) != 1
            || SafeArrayGetElemsize(bounds.0) as usize != size_of::<f64>()
        {
            return (false, None);
        }
        let (Ok(first), Ok(last)) = (
            SafeArrayGetLBound(bounds.0, 1),
            SafeArrayGetUBound(bounds.0, 1),
        ) else {
            return (false, None);
        };
        let len = i64::from(last) - i64::from(first) + 1;
        if !(4..=4096).contains(&len) || len % 4 != 0 {
            return (false, None);
        }
        let mut start_hit = false;
        let mut end_hit = false;
        let mut union: Option<RECT> = None;
        for index in (first..=last).step_by(4) {
            let mut rect = [0f64; 4];
            for (offset, value) in rect.iter_mut().enumerate() {
                let i = index + offset as i32;
                if SafeArrayGetElement(bounds.0, &i, std::ptr::from_mut(value).cast()).is_err() {
                    return (false, None);
                }
            }
            let [left, top, width, height] = rect;
            if width > 0. && height > 0. {
                let r = RECT {
                    left: left.floor() as i32,
                    top: top.floor() as i32,
                    right: (left + width).ceil() as i32,
                    bottom: (top + height).ceil() as i32,
                };
                union = Some(match union {
                    Some(u) => RECT {
                        left: u.left.min(r.left),
                        top: u.top.min(r.top),
                        right: u.right.max(r.right),
                        bottom: u.bottom.max(r.bottom),
                    },
                    None => r,
                });
            }
            start_hit |= near(rect, start);
            end_hit |= near(rect, end);
        }
        (start_hit && end_hit, union)
    }
}

fn near([left, top, width, height]: [f64; 4], point: POINT) -> bool {
    let gap = height.clamp(8., 32.);
    height > 0.
        && width > 0.
        && (left - gap..=left + width + gap).contains(&f64::from(point.x))
        && (top - gap..=top + height + gap).contains(&f64::from(point.y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_geometry_accepts_drag_endpoints_on_a_left_hand_monitor() {
        let rect = [-620., 240., 60., 20.];
        assert!(near(rect, POINT { x: -622, y: 250 }));
        assert!(near(rect, POINT { x: -550, y: 256 }));
        assert!(!near(rect, POINT { x: -115, y: 250 }));
    }
}
