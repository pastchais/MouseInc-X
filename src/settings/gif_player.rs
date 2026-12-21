use super::*;
use crate::gesture::gif_export::{self, FRAME_COUNT, SIZE};
use anyhow::Context as _;
use gpui_kit::component::Disableable;
use std::{
    path::Path as FilePath,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone, PartialEq)]
pub struct Source {
    pub sign: String,
    pub label: String,
    pub points: Vec<[f32; 2]>,
    pub theme: ThemeConfig,
}

struct Clip {
    image: Arc<RenderImage>,
    ends_ms: Vec<u32>,
    file: Option<(PathBuf, usize)>,
}

#[derive(Default)]
struct Frames {
    pixels: Vec<image::Frame>,
    ends_ms: Vec<u32>,
}
impl Frames {
    fn push(&mut self, mut rgba: Vec<u8>, delay: u16) -> Result<()> {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let pixels = image::RgbaImage::from_raw(SIZE, SIZE, rgba).context("手势动画帧大小异常")?;
        self.pixels.push(image::Frame::new(pixels));
        let start = self.ends_ms.last().copied().unwrap_or(0);
        self.ends_ms.push(start + u32::from(delay) * 10);
        Ok(())
    }
    fn finish(self, file: Option<(PathBuf, usize)>) -> Result<Clip> {
        ensure!(self.pixels.len() == FRAME_COUNT, "手势动画帧不完整");
        Ok(Clip {
            image: Arc::new(RenderImage::new(self.pixels)),
            ends_ms: self.ends_ms,
            file,
        })
    }
}
impl Clip {
    fn live(source: &Source) -> Result<Self> {
        let mut frames = Frames::default();
        gif_export::render_frames(
            &source.points,
            &source.sign,
            Some(&source.label),
            &BrandPalette::resolve(&source.theme),
            |pix, delay| frames.push(pix.take(), delay),
        )?;
        frames.finish(None)
    }
    fn read(path: &FilePath) -> Result<Self> {
        let data = std::fs::read(path).with_context(|| format!("读取 {}", path.display()))?;
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options.read_info(data.as_slice())?;
        ensure!(
            decoder.width() == SIZE as u16 && decoder.height() == SIZE as u16,
            "导出文件尺寸异常"
        );
        let mut frames = Frames::default();
        while let Some(frame) = decoder.read_next_frame()? {
            ensure!(
                frames.pixels.len() < FRAME_COUNT && frame.delay > 0,
                "导出文件帧数据异常"
            );
            frames.push(frame.buffer.to_vec(), frame.delay)?;
        }
        frames.finish(Some((path.to_owned(), data.len())))
    }
}

fn frame_timing(ends_ms: &[u32], elapsed_ms: f64, speed: f64) -> (usize, Duration) {
    let pos = elapsed_ms % f64::from(*ends_ms.last().unwrap());
    let index = ends_ms.partition_point(|end| f64::from(*end) <= pos);
    let wait_ms = (f64::from(ends_ms[index]) - pos) / speed;
    (index, Duration::from_millis(wait_ms.ceil().max(1.) as u64))
}

static NEXT_PLAYER_ID: AtomicU64 = AtomicU64::new(1);

pub struct Player {
    id: u64,
    source: Option<Source>,
    clip: Option<Clip>,
    error: Option<String>,
    loading: Option<Task<()>>,
    ticker: Option<Task<()>>,
    speed: f64,
    elapsed_ms: f64,
    index: usize,
    last_tick: Instant,
}
impl Player {
    pub fn new() -> Self {
        Self {
            id: NEXT_PLAYER_ID.fetch_add(1, Ordering::Relaxed),
            source: None,
            clip: None,
            error: None,
            loading: None,
            ticker: None,
            speed: 1.,
            elapsed_ms: 0.,
            index: 0,
            last_tick: Instant::now(),
        }
    }
    fn reset(&mut self, win: &mut Window, cx: &mut Context<Self>) {
        self.ticker = None;
        self.loading = None;
        self.error = None;
        if let Some(old) = self.clip.take() {
            cx.drop_image(old.image, Some(win));
        }
        self.index = 0;
        self.elapsed_ms = 0.;
    }
    pub fn select(&mut self, source: Option<Source>, win: &mut Window, cx: &mut Context<Self>) {
        if self.source == source {
            return;
        }
        self.reset(win, cx);
        self.source = source.clone();
        cx.notify();
        let Some(source) = source else { return };
        if source.points.len() < 2 {
            self.error = Some(format!("{} 没有可播放的轨迹", source.sign));
            return;
        }
        self.loading = Some(cx.spawn(async move |this, cx| {
            // Coalesce rapid pointer crossings before rasterizing a complete clip.
            cx.background_executor()
                .timer(Duration::from_millis(32))
                .await;
            let result = cx
                .background_spawn(async move { Clip::live(&source) })
                .await;
            let _ = this.update(cx, |player, cx| {
                match result {
                    Ok(clip) => {
                        player.clip = Some(clip);
                        player.play(cx);
                    }
                    Err(e) => player.error = Some(format!("预览失败 · {e:#}")),
                }
                cx.notify();
            });
        }));
    }
    fn advance(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        let clip = self.clip.as_ref()?;
        let now = Instant::now();
        self.elapsed_ms += (now - self.last_tick).as_secs_f64() * 1000. * self.speed;
        self.last_tick = now;
        let (index, wait) = frame_timing(&clip.ends_ms, self.elapsed_ms, self.speed);
        if index != self.index {
            self.index = index;
            cx.notify();
        }
        Some(wait)
    }
    fn play(&mut self, cx: &mut Context<Self>) {
        self.last_tick = Instant::now();
        let Some(mut wait) = self.advance(cx) else {
            return;
        };
        self.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                // 完成帧会停留 900ms，直接等到下一帧边界。
                cx.background_executor().timer(wait).await;
                let Ok(Some(next)) = this.update(cx, Self::advance) else {
                    break;
                };
                wait = next;
            }
        }));
    }
}
impl Render for Player {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = col().gap_2();
        let Some(clip) = &self.clip else {
            return panel
                .h(px(218.))
                .items_center()
                .justify_center()
                .child(note(
                    self.error.clone().unwrap_or_else(|| {
                        if self.source.is_some() {
                            "正在绘制…".into()
                        } else {
                            "未选择手势".into()
                        }
                    }),
                    cx,
                ));
        };
        let index = self.index;
        let image = clip.image.clone();
        let mut meta = format!("{SIZE} × {SIZE} · {} 帧", image.frame_count());
        if let Some((_, size)) = &clip.file {
            meta.push_str(&format!(" · GIF89a · {:.1} KiB", *size as f64 / 1024.));
        }
        let stage = canvas(
            |_, _, _| (),
            move |bounds, _, win, _| {
                if let Err(error) =
                    win.paint_image(bounds, bounds, Corners::all(px(6.)), image, index, false)
                {
                    eprintln!("绘制手势动画失败 {error:#}");
                }
            },
        )
        .size(px(208.));
        panel = panel.child(
            div()
                .flex()
                .justify_center()
                .bg(cx.theme().background)
                .rounded_md()
                .child(stage),
        );
        let mut speeds = segment_group(cx);
        for (speed, label) in [(0.5, "0.5×"), (1., "1×"), (1.5, "1.5×")] {
            speeds = speeds.child(
                segment_item(
                    format!("gif-speed-{}-{label}", self.id),
                    label,
                    self.speed == speed,
                    cx,
                )
                .on_click(cx.listener(move |s, _, _, cx| {
                    if s.speed == speed {
                        return;
                    }
                    let playing = s.ticker.take().is_some();
                    if playing {
                        s.advance(cx);
                    }
                    s.speed = speed;
                    if playing {
                        s.play(cx);
                    }
                    cx.notify();
                })),
            );
        }
        let mut controls = row()
            .gap_2()
            .flex_wrap()
            .child(
                Button::new(SharedString::from(format!("gif-play-{}", self.id)))
                    .compact()
                    .label(if self.ticker.is_some() {
                        "暂停"
                    } else {
                        "播放"
                    })
                    .on_click(cx.listener(|s, _, _, cx| {
                        if s.ticker.take().is_some() {
                            s.advance(cx);
                        } else {
                            s.play(cx);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("gif-replay-{}", self.id)))
                    .compact()
                    .label("重播")
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.ticker = None;
                        s.elapsed_ms = 0.;
                        s.index = 0;
                        s.last_tick = Instant::now();
                        s.play(cx);
                        cx.notify();
                    })),
            )
            .child(speeds);
        if let Some((path, _)) = &clip.file {
            let path = path.clone();
            controls = controls.child(
                Button::new(SharedString::from(format!("gif-dir-{}", self.id)))
                    .compact()
                    .label("打开目录")
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let arg = format!("/select,\"{}\"", path.display());
                        if let Err(e) =
                            crate::actions::launcher::shell("explorer.exe", &arg, "", false)
                        {
                            s.error = Some(format!("打开目录失败 · {e:#}"));
                            cx.notify();
                        }
                    })),
            );
        }
        panel
            .child(controls)
            .child(note(self.error.clone().unwrap_or(meta), cx))
    }
}
impl Settings {
    pub(in crate::settings) fn stop_gesture_preview(
        &mut self,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.gesture_gif = None;
        if let Some(player) = self.gif_modal_player.clone() {
            player.update(cx, |player, cx| {
                player.source = None;
                player.reset(win, cx);
            });
        }
        if self.player.read(cx).source.is_none() {
            return;
        }
        self.player.update(cx, |player, cx| {
            // 导出任务可以继续写盘，清空来源可阻止它在离开后重新启动播放。
            player.source = None;
            player.reset(win, cx);
        });
    }

    pub(in crate::settings) fn close_gesture_gif(
        &mut self,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.gesture_gif = None;
        if let Some(player) = self.gif_modal_player.clone() {
            player.update(cx, |player, cx| {
                player.source = None;
                player.reset(win, cx);
            });
        }
        cx.notify();
    }

    pub fn gif_panel(
        &mut self,
        source: Option<Source>,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.gif_panel_for(self.player.clone(), "gif", source, win, cx)
    }

    pub(in crate::settings) fn gif_panel_for(
        &mut self,
        player: Entity<gif_player::Player>,
        id_prefix: &'static str,
        source: Option<Source>,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let available = source.as_ref().is_some_and(|s| s.points.len() >= 2);
        player.update(cx, |player, cx| player.select(source, win, cx));
        let export_player = player.clone();
        let export =
            Button::new(SharedString::from(format!("{id_prefix}-export")))
                .compact()
                .primary()
                .disabled(!available || self.exporting)
                .label(if self.exporting {
                    "正在导出…"
                } else {
                    "导出 GIF"
                })
                .on_click(cx.listener(move |s, _, win, cx| {
                    s.export_clip_from(export_player.clone(), win, cx)
                }));
        col()
            .gap_2()
            .child(
                row()
                    .justify_between()
                    .child(heading("手势预览"))
                    .child(export),
            )
            .child(player)
    }
    fn export_clip_from(
        &mut self,
        player: Entity<gif_player::Player>,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = player.read(cx).source.clone() else {
            return;
        };
        if self.exporting {
            return;
        }
        let path = gif_export::default_gif_path(&self.path, &source.sign);
        let job = source.clone();
        self.exporting = true;
        cx.notify();
        cx.spawn_in(win, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    gif_export::export_to_file(
                        &path,
                        &job.points,
                        &job.sign,
                        Some(&job.label),
                        &BrandPalette::resolve(&job.theme),
                    )?;
                    Clip::read(&path)
                })
                .await;
            let _ = this.update_in(cx, |s, win, cx| {
                s.exporting = false;
                match result {
                    Ok(clip) => {
                        let (path, _) = clip.file.as_ref().unwrap();
                        s.toast(format!("GIF 已导出 · {}", path.display()));
                        player.update(cx, |player, cx| {
                            if player.source.as_ref() == Some(&source) {
                                player.reset(win, cx);
                                player.clip = Some(clip);
                                player.play(cx);
                                cx.notify();
                            }
                        });
                    }
                    Err(e) => s.error = format!("导出或回读 GIF 失败 · {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, frame_timing};

    #[test]
    fn preview_sleeps_until_frame_boundary_and_wraps_at_playback_speed() {
        let ends = [40, 940, 1000];
        assert_eq!(
            frame_timing(&ends, 40., 1.),
            (1, Duration::from_millis(900))
        );
        assert_eq!(
            frame_timing(&ends, 640., 1.5),
            (1, Duration::from_millis(200))
        );
        assert_eq!(
            frame_timing(&ends, 999.8, 1.),
            (2, Duration::from_millis(1))
        );
        assert_eq!(
            frame_timing(&ends, 1000., 0.5),
            (0, Duration::from_millis(80))
        );
    }
}
