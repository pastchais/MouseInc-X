use super::*;
use crate::{
    diagnostics::{self, Bundle, LogOptions},
    update::{
        self, Check, DEFAULT_MIRRORS, DownloadProgress, DownloadStage, Options, Package, RouteMode,
        RouteProbeResult, install,
    },
};
use gpui_kit::component::Disableable;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

// update 模块仍公开同步下载入口；设置中心统一走带进度版本，这里保留其可达性。
const _: fn(&Options, &update::Release) -> Result<Package> = update::download;

// 日志诊断档位由到期时间反推：剩余 0 分钟为常规，1..=15 分钟为 15 分钟档，其余为 1 小时档。
fn active_log_mode(until: u64, now: u64) -> u64 {
    let remaining = until.saturating_sub(now);
    if remaining == 0 {
        0
    } else if remaining.div_ceil(60) <= 15 {
        15
    } else {
        60
    }
}

fn normalize_mirror(prefix: &str) -> String {
    format!("{}/", prefix.trim().trim_end_matches('/'))
}

fn mirror_label(prefix: &str) -> String {
    let trimmed = prefix.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized = normalize_mirror(trimmed);
    if let Some((label, _)) = DEFAULT_MIRRORS
        .iter()
        .find(|(_, preset)| normalize_mirror(preset) == normalized)
    {
        return (*label).to_owned();
    }
    url::Url::parse(&normalized)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or(normalized)
}

fn auto_preferred_route(options: &Options) -> Option<String> {
    if options.route_mode != RouteMode::Auto {
        return None;
    }
    let last = normalize_mirror(options.last_good_mirror.as_deref()?);
    let configured: Vec<String> = if options.mirrors.is_empty() {
        DEFAULT_MIRRORS
            .iter()
            .map(|(_, prefix)| normalize_mirror(prefix))
            .collect()
    } else {
        options
            .mirrors
            .iter()
            .map(|prefix| normalize_mirror(prefix))
            .collect()
    };
    configured.contains(&last).then(|| mirror_label(&last))
}

fn parse_mirrors(input: &str) -> Vec<String> {
    let mut mirrors: Vec<String> = Vec::new();
    for raw in input.split([';', '\n', '\r']) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !mirrors.iter().any(|mirror| mirror == trimmed) {
            mirrors.push(trimmed.to_owned());
        }
    }
    mirrors
}

pub(super) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let value = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if value < MIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{:.1} MiB", value / MIB)
    }
}

fn format_percent(downloaded: u64, total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    (downloaded.min(total) as u128 * 100 / total as u128) as u64
}

fn format_speed(bytes_per_second: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let value = bytes_per_second as f64;
    if bytes_per_second < 1024 {
        format!("{bytes_per_second} B/s")
    } else if value < MIB {
        format!("{:.1} KB/s", value / KIB)
    } else {
        format!("{:.1} MB/s", value / MIB)
    }
}

fn format_amount(downloaded: u64, total: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if total >= 1024 * 1024 {
        format!("{:.1} / {}", downloaded as f64 / MIB, format_bytes(total))
    } else if total >= 1024 {
        format!("{:.1} / {}", downloaded as f64 / KIB, format_bytes(total))
    } else {
        format!("{downloaded} / {}", format_bytes(total))
    }
}

fn progress_summary(progress: &DownloadProgress) -> String {
    let mut text = format!(
        "{} · {}%",
        format_amount(progress.downloaded, progress.total),
        format_percent(progress.downloaded, progress.total)
    );
    if progress.speed_bps > 0 {
        text.push_str(" · ");
        text.push_str(&format_speed(progress.speed_bps));
    }
    text
}

fn stage_label(stage: DownloadStage) -> &'static str {
    match stage {
        DownloadStage::Idle | DownloadStage::Checking => "准备下载",
        DownloadStage::DownloadingChecksum => "下载校验文件",
        DownloadStage::DownloadingPackage => "下载安装包",
        DownloadStage::Verifying => "校验完整性",
        DownloadStage::Done => "下载完成",
        DownloadStage::Cancelled => "已取消",
    }
}

#[derive(Default)]
pub struct Maintenance {
    pub options: Options,
    pub logs: LogOptions,
    pub restart: bool,
    check: Check,
    package: Option<Package>,
    working: bool,
    downloading: bool,
    advanced: bool,
    restore: bool,
    failed: bool,
    message: String,
    last_install: String,
    bundle: Option<Bundle>,
    progress: Arc<Mutex<DownloadProgress>>,
    progress_snapshot: DownloadProgress,
    cancel: Arc<AtomicBool>,
    probing: bool,
    probes: Option<Vec<RouteProbeResult>>,
}

impl Maintenance {
    pub fn new() -> Self {
        crate::update::install::cleanup_helper();
        let mut state = Self::default();
        if let Err(e) = state.load() {
            state.message = format!("维护设置读取失败 · {e:#}");
        }
        state
    }

    pub fn is_downloading(&self) -> bool {
        self.downloading
    }

    pub fn sync_download_progress(&mut self) -> bool {
        let snapshot = self
            .progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if snapshot == self.progress_snapshot {
            return false;
        }
        self.progress_snapshot = snapshot;
        true
    }

    fn load(&mut self) -> Result<()> {
        self.logs = diagnostics::load("logging.json")?;
        self.options = diagnostics::load("updates.json")?;
        self.check = Check::load(&self.options)?;
        self.last_install = diagnostics::load("install.json")?;
        Ok(())
    }

    pub fn reload(&mut self) {
        if self.working {
            return;
        }
        self.package = None;
        self.probes = None;
        if let Err(e) = self.load() {
            self.message = format!("维护设置读取失败 · {e:#}");
        }
    }

    pub fn refresh(&mut self) -> bool {
        if self.working || !self.options.installed {
            return false;
        }
        match Check::load(&self.options) {
            Ok(check) if check.time != self.check.time => {
                self.package = None;
                self.check = check;
                true
            }
            Err(e) => {
                self.message = format!("{e:#}");
                true
            }
            _ => false,
        }
    }

    fn configure(&mut self, change: impl FnOnce(&mut Options)) -> Result<()> {
        ensure!(!self.working, "请等待更新任务完成");
        let mut next = self.options.clone();
        change(&mut next);
        next.save()?;
        self.options = next;
        self.package = None;
        self.restore = false;
        self.failed = false;
        self.message.clear();
        self.probes = None;
        self.check = Check::load(&self.options)?;
        Ok(())
    }

    fn logging(&mut self, change: impl FnOnce(&mut LogOptions)) -> Result<()> {
        let mut next = self.logs.clone();
        change(&mut next);
        diagnostics::store("logging.json", &next)?;
        self.logs = next;
        self.bundle = None;
        Ok(())
    }
}

impl Settings {
    pub fn log_panel(&self, cx: &Context<Self>) -> Div {
        let opt = &self.maintenance.logs;
        let mut panel = card(cx).gap_2().child(
            row()
                .flex_wrap()
                .child(heading("日志诊断"))
                .child(div().flex_1())
                .child(button(
                    cx,
                    "logging",
                    if opt.enabled {
                        "停止记录"
                    } else {
                        "启用记录"
                    },
                    |s| {
                        s.maintenance.logging(|o| {
                            o.enabled = !o.enabled;
                            o.until = 0;
                        })
                    },
                ))
                .child(button(cx, "logs-open", "打开日志目录", |_| {
                    crate::actions::launcher::shell(
                        &diagnostics::directory()?.to_string_lossy(),
                        "",
                        "",
                        false,
                    )
                }))
                .child(button(cx, "logs-clear", "清理旧日志", |s| {
                    diagnostics::clear_old()?;
                    s.maintenance.bundle = None;
                    s.toast("已清理轮转日志");
                    Ok(())
                })),
        );
        if opt.enabled {
            let now = diagnostics::now();
            let active = active_log_mode(opt.until, now);
            let mut modes = segment_group(cx);
            for (minutes, label) in [(0, "常规"), (15, "诊断 15 分钟"), (60, "诊断 1 小时")]
            {
                modes = modes.child(segment(
                    cx,
                    format!("logging-{minutes}"),
                    label,
                    active == minutes,
                    move |s| {
                        s.maintenance
                            .logging(|o| o.until = diagnostics::now() + minutes * 60)
                    },
                ));
            }
            let left = opt.until.saturating_sub(now).div_ceil(60);
            panel = panel.child(row().flex_wrap().child(modes).when(left > 0, |r| {
                r.child(note(format!("诊断将在 {left} 分钟内关闭"), cx))
            }));
        }
        if let Some(bundle) = &self.maintenance.bundle {
            panel = panel
                .child(note(bundle.manifest.clone(), cx))
                .child(
                    div()
                        .id("bundle-preview")
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .child(note(bundle.preview.clone(), cx)),
                )
                .child(
                    row()
                        .child(
                            button(cx, "bundle-save", "确认导出到日志目录", |s| {
                                let Some(bundle) = s.maintenance.bundle.as_ref() else {
                                    bail!("请重新预览")
                                };
                                let file = bundle.export()?;
                                s.maintenance.bundle = None;
                                s.toast(format!("已导出至 {}", file.display()));
                                Ok(())
                            })
                            .primary(),
                        )
                        .child(button(cx, "bundle-cancel", "取消", |s| {
                            s.maintenance.bundle = None;
                            Ok(())
                        })),
                );
        } else {
            panel = panel.child(row().flex_wrap().child(button(
                cx,
                "bundle-review",
                "导出诊断包…",
                |s| {
                    let m = &mut s.maintenance;
                    let status = if !m.options.installed {
                        "uninstalled"
                    } else if m.options.offline {
                        "offline"
                    } else if m.working {
                        "checking_or_downloading"
                    } else if m.package.is_some() {
                        "verified"
                    } else if m.check.error.is_some() {
                        "failed"
                    } else if let Some(r) = &m.check.release {
                        if r.newer()? { "available" } else { "current" }
                    } else {
                        "unchecked"
                    };
                    m.bundle = Some(Bundle::review(&s.saved, status)?);
                    Ok(())
                },
            )));
        }
        panel
    }

    pub fn maintenance_modules(&self, cx: &Context<Self>) -> Div {
        let mut panel = card(cx).child(heading("本机维护工具"));
        for (update, label, on) in [
            (true, "自动更新", self.maintenance.options.installed),
            (false, "日志诊断", self.maintenance.logs.installed),
        ] {
            panel = panel.child(row().justify_between().child(label).child(button(
                cx,
                format!("maintenance-{update}"),
                if on { "移除" } else { "添加" },
                move |s| {
                    if update {
                        s.maintenance.configure(|opt| {
                            opt.installed = !on;
                            opt.hours = 0;
                            opt.offline = true;
                        })
                    } else {
                        s.maintenance.logging(|opt| {
                            opt.installed = !on;
                            opt.enabled = false;
                            opt.until = 0;
                        })
                    }
                },
            )));
        }
        panel
    }

    fn probe_button(&self, cx: &Context<Self>) -> Button {
        let probing = self.maintenance.probing;
        Button::new("probe-routes")
            .compact()
            .label(if probing {
                "检测中…"
            } else {
                "检测线路"
            })
            .disabled(
                probing
                    || self.maintenance.working
                    || self.maintenance.options.offline
                    || !self.maintenance.options.installed,
            )
            .on_click(cx.listener(|s, _, _, cx| {
                let state = &mut s.maintenance;
                if state.probing || state.working || state.options.offline {
                    return;
                }
                let options = state.options.clone();
                state.probing = true;
                state.probes = None;
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_spawn(async move { update::probe_routes(&options) })
                        .await;
                    let _ = this.update(cx, |s, cx| {
                        let state = &mut s.maintenance;
                        state.probing = false;
                        state.probes = Some(result);
                        cx.notify();
                    });
                })
                .detach();
            }))
    }

    fn mirror_input(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Div, String, Entity<InputState>) {
        let initial = self.maintenance.options.mirrors.join("; ");
        let field = self
            .controls
            .inputs
            .entry("update-mirrors")
            .or_insert_with(|| {
                let field = cx.new(|cx| {
                    InputState::new(w, cx)
                        .placeholder("镜像前缀，分号或换行分隔")
                        .default_value(initial)
                });
                cx.subscribe(&field, |_, _, _: &InputEvent, cx| cx.notify())
                    .detach();
                field
            });
        let value = field.read(cx).value().trim().to_owned();
        (
            div().flex_1().min_w_0().child(Input::new(field)),
            value,
            field.clone(),
        )
    }

    fn update_task(&self, download: bool, cx: &Context<Self>) -> Button {
        Button::new(if download { "download" } else { "check" })
            .compact()
            .label(if download {
                "下载并校验"
            } else {
                "检查更新"
            })
            .on_click(cx.listener(move |s, _, _, cx| {
                let state = &mut s.maintenance;
                if state.working || state.options.offline {
                    return;
                }
                let options = state.options.clone();
                let release = state.check.release.clone();
                state.working = true;
                state.failed = false;
                state.package = None;
                state.message = if download {
                    String::new()
                } else {
                    "正在检查版本…".into()
                };
                if download {
                    state.downloading = true;
                    state.cancel.store(false, Ordering::Relaxed);
                    *state.progress.lock().unwrap_or_else(|e| e.into_inner()) =
                        DownloadProgress::default();
                    state.progress_snapshot = DownloadProgress::default();
                }
                let progress = state.progress.clone();
                let cancel = state.cancel.clone();
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_spawn(async move {
                            if download {
                                let release =
                                    release.ok_or_else(|| anyhow::anyhow!("请先检查更新"))?;
                                update::download_with_progress(&options, &release, progress, cancel)
                                    .map(|p| (None, Some(p)))
                            } else {
                                update::check(&options).map(|c| (Some(c), None))
                            }
                        })
                        .await;
                    let _ = this.update(cx, |s, cx| {
                        let state = &mut s.maintenance;
                        state.working = false;
                        state.downloading = false;
                        state.failed = false;
                        state.message.clear();
                        match result {
                            Ok((check, package)) => {
                                if let Some(check) = check {
                                    state.check = check;
                                }
                                if let Some(package) = package {
                                    state.package = Some(package);
                                    if let Ok(saved) = diagnostics::load::<Options>("updates.json")
                                    {
                                        state.options.last_good_mirror = saved.last_good_mirror;
                                    }
                                }
                            }
                            Err(e) => {
                                if state.cancel.load(Ordering::Relaxed) {
                                    state.message = "已取消下载".into();
                                } else {
                                    diagnostics::record(diagnostics::Event::UpdateFailed);
                                    state.failed = true;
                                    state.message = format!("{e:#}");
                                }
                            }
                        }
                        s.update_available = super::state::update_release_available(&s.maintenance);
                        cx.notify();
                    });
                })
                .detach();
            }))
    }

    fn confirm_update(&mut self, restore: bool) -> Result<()> {
        ensure!(!self.dirty() && !self.preview, "请等待当前更改保存完成");
        let state = &mut self.maintenance;
        ensure!(!state.working, "请等待后台任务完成");
        let package = if restore {
            None
        } else {
            Some(
                state
                    .package
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("请重新下载"))?,
            )
        };
        install::prepare(&self.path, self.status.online, package)?;
        state.restart = true;
        self.busy = true;
        Ok(())
    }

    pub fn update_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let danger_color = cx.theme().danger;
        let border = cx.theme().border;
        let state = &self.maintenance;
        let opt = &state.options;
        let mut bar = row()
            .flex_wrap()
            .gap_2()
            .child(heading("软件更新"))
            .child(note(format!("当前 v{}", env!("CARGO_PKG_VERSION")), cx))
            .child(div().flex_1());
        if !state.working && !opt.offline {
            bar = bar.child(self.update_task(false, cx));
        }
        bar = bar.child(button(
            cx,
            "update-options",
            if state.advanced {
                "收起选项"
            } else {
                "更新选项"
            },
            |s| {
                s.maintenance.advanced = !s.maintenance.advanced;
                Ok(())
            },
        ));
        let mut panel = card(cx).gap_3().child(bar);
        if opt.offline {
            panel = panel.child(note("离线模式，所有更新检查已暂停", cx));
        }
        if !state.last_install.is_empty() {
            panel = panel.child(note(state.last_install.clone(), cx));
        }
        if state.failed && !state.message.is_empty() {
            let retry_download = state
                .check
                .release
                .as_ref()
                .and_then(|release| release.newer().ok())
                .unwrap_or(false);
            panel = panel.child(
                row()
                    .items_start()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(danger_color.opacity(0.35))
                    .bg(danger_color.opacity(0.10))
                    .child(
                        div()
                            .mt(px(6.))
                            .size(px(6.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(danger_color),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(danger_color)
                                    .child(if retry_download {
                                        "下载失败"
                                    } else {
                                        "检查更新失败"
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(cx.theme().foreground)
                                    .child(state.message.clone()),
                            ),
                    )
                    .child(self.update_task(retry_download, cx)),
            );
        } else if !state.message.is_empty() {
            panel = panel.child(note(state.message.clone(), cx));
        }
        if let Some(error) = &state.check.error {
            panel = panel.child(
                row()
                    .items_start()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(danger_color.opacity(0.35))
                    .bg(danger_color.opacity(0.10))
                    .child(
                        div()
                            .mt(px(6.))
                            .size(px(6.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(danger_color),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(danger_color)
                                    .child("检查更新失败"),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(cx.theme().foreground)
                                    .child(error.clone()),
                            ),
                    )
                    .when(!state.working && !opt.offline, |d| {
                        d.child(self.update_task(false, cx))
                    }),
            );
        }
        if let Some(release) = &state.check.release {
            match release.newer() {
                Ok(newer) => {
                    let accent = cx.theme().primary;
                    let muted = cx.theme().muted_foreground;
                    let tag_color = if newer { accent } else { muted };
                    panel = panel.child(
                        col()
                            .gap_2()
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(heading(format!("最新版本 {}", release.tag_name)))
                                    .child(
                                        div()
                                            .px_2()
                                            .py(px(3.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(tag_color.opacity(0.32))
                                            .bg(tag_color.opacity(0.12))
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(tag_color)
                                            .child(if newer {
                                                "可更新"
                                            } else {
                                                "已是最新"
                                            }),
                                    )
                                    .child(note(
                                        release
                                            .published_at
                                            .as_deref()
                                            .unwrap_or("日期未知")
                                            .to_owned(),
                                        cx,
                                    )),
                            )
                            .when_some(release.body.as_ref(), |d, notes| {
                                let notes: String = notes.chars().take(3000).collect();
                                let mut box_el = div()
                                    .id("release-notes")
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .p_3()
                                    .rounded(px(8.))
                                    .bg(cx.theme().background)
                                    .border_1()
                                    .border_color(border)
                                    .max_h(px(220.))
                                    .overflow_y_scroll()
                                    .text_size(px(13.))
                                    .text_color(cx.theme().muted_foreground);
                                for line in notes.lines() {
                                    let trimmed = line.trim_end();
                                    if trimmed.is_empty() {
                                        box_el = box_el.child(div().h(px(4.)));
                                        continue;
                                    }
                                    let heading = trimmed.starts_with('#');
                                    let text = if let Some(rest) = trimmed.strip_prefix('#') {
                                        rest.trim_start_matches('#').trim().to_owned()
                                    } else if let Some(rest) = trimmed
                                        .strip_prefix("- ")
                                        .or_else(|| trimmed.strip_prefix("* "))
                                    {
                                        format!("· {rest}")
                                    } else {
                                        trimmed.to_owned()
                                    };
                                    let text = text.replace("**", "");
                                    let line_el = if heading {
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(cx.theme().foreground)
                                            .child(text)
                                    } else {
                                        div().child(text)
                                    };
                                    box_el = box_el.child(line_el);
                                }
                                d.child(box_el)
                            }),
                    );
                    if newer && !state.working && !opt.offline && state.package.is_none() {
                        panel = panel.child(row().child(self.update_task(true, cx).primary()));
                    }
                }
                Err(e) => panel = panel.child(note(format!("版本格式错误 · {e}"), cx)),
            }
        }
        if state.downloading {
            let progress = &state.progress_snapshot;
            let fraction = if progress.total == 0 {
                0.0
            } else {
                (progress.downloaded as f32 / progress.total as f32).clamp(0.0, 1.0)
            };
            let mut track = div()
                .h(px(8.))
                .w_full()
                .rounded_full()
                .bg(cx.theme().border)
                .overflow_hidden();
            if fraction > 0.0 {
                track = track.child(
                    div()
                        .h_full()
                        .w(relative(fraction.max(0.01)))
                        .rounded_full()
                        .bg(cx.theme().primary),
                );
            }
            let mut detail = stage_label(progress.stage).to_owned();
            if !progress.route_label.is_empty() {
                detail.push_str(" · ");
                detail.push_str(&progress.route_label);
            }
            panel = panel.child(
                col()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .bg(cx.theme().background)
                    .border_1()
                    .border_color(border)
                    .child(
                        row()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(detail),
                            )
                            .child(div().flex_1())
                            .child(note(progress_summary(progress), cx)),
                    )
                    .child(track)
                    .child(row().justify_end().child(button(
                        cx,
                        "cancel-download",
                        "取消下载",
                        |s| {
                            s.maintenance.cancel.store(true, Ordering::Relaxed);
                            s.maintenance.message = "正在取消下载…".into();
                            Ok(())
                        },
                    ))),
            );
        }
        if let Some(package) = &state.package {
            panel = panel
                .child(note(
                    if package.signed {
                        "SHA-256 和 Windows 签名已验证"
                    } else {
                        "SHA-256 已验证，发布文件未签名"
                    },
                    cx,
                ))
                .child(
                    row()
                        .gap_2()
                        .child(
                            button(cx, "apply-update", "确认安装并重启", |s| {
                                s.confirm_update(false)
                            })
                            .primary(),
                        )
                        .child(button(cx, "drop-package", "取消", |s| {
                            s.maintenance.package = None;
                            Ok(())
                        })),
                );
        } else if install::backup_available() {
            panel = panel.child(
                row()
                    .gap_2()
                    .child(button(
                        cx,
                        "restore-update",
                        if state.restore {
                            "确认恢复并重启"
                        } else {
                            "恢复上一版本"
                        },
                        |s| {
                            if s.maintenance.restore {
                                return s.confirm_update(true);
                            }
                            s.maintenance.restore = true;
                            Ok(())
                        },
                    ))
                    .when(state.restore, |r| {
                        r.child(button(cx, "cancel-restore", "取消", |s| {
                            s.maintenance.restore = false;
                            Ok(())
                        }))
                    }),
            );
        }
        if !state.advanced {
            return panel;
        }
        panel = panel
            .child(div().h(px(1.)).bg(border))
            .child(heading("更新选项"));
        let route_mode = opt.route_mode;
        let probing = state.probing;
        let probes = state.probes.clone();
        let preferred = auto_preferred_route(opt);
        let mut frequency = segment_group(cx);
        for (hours, label) in [(0, "仅手动"), (24, "每天"), (168, "每周")] {
            frequency = frequency.child(segment(
                cx,
                format!("frequency-{hours}"),
                label,
                opt.hours == hours,
                move |s| s.maintenance.configure(|o| o.hours = hours),
            ));
        }
        panel = panel.child(
            row()
                .flex_wrap()
                .child("启动时检查")
                .child(frequency)
                .child(button(
                    cx,
                    "channel",
                    if opt.beta {
                        "通道 · 含测试版"
                    } else {
                        "通道 · 稳定版"
                    },
                    |s| s.maintenance.configure(|o| o.beta = !o.beta),
                ))
                .child(button(
                    cx,
                    "offline",
                    if opt.offline {
                        "恢复联网"
                    } else {
                        "切换离线"
                    },
                    |s| s.maintenance.configure(|o| o.offline = !o.offline),
                )),
        );
        let mut routes = segment_group(cx);
        for (mode, id, label) in [
            (RouteMode::Auto, "route-auto", "智能优选"),
            (RouteMode::OfficialOnly, "route-official", "仅官方"),
            (RouteMode::Custom, "route-custom", "自定义"),
        ] {
            routes = routes.child(segment(cx, id, label, route_mode == mode, move |s| {
                s.maintenance.configure(|o| o.route_mode = mode)
            }));
        }
        let mut route_row = row().flex_wrap().child("线路策略").child(routes);
        if !opt.offline {
            route_row = route_row.child(self.probe_button(cx));
        }
        if let Some(label) = preferred {
            route_row = route_row.child(note(format!("首选 · {label}"), cx));
        }
        panel = panel.child(route_row);
        if probing {
            panel = panel.child(note("正在检测线路…", cx));
        } else if let Some(results) = &probes {
            let ok_color = cx.theme().primary;
            let danger = cx.theme().danger;
            let mut list = col().gap_1();
            for result in results {
                let (dot, detail) = if result.ok {
                    (
                        ok_color,
                        result
                            .latency_ms
                            .map(|ms| format!("{ms} ms"))
                            .unwrap_or_else(|| "可用".to_owned()),
                    )
                } else {
                    (
                        danger,
                        result.error.clone().unwrap_or_else(|| "不可用".to_owned()),
                    )
                };
                let mut detail = note(detail, cx);
                if !result.ok {
                    detail = detail.text_color(danger);
                }
                list = list.child(
                    row()
                        .flex_wrap()
                        .gap_2()
                        .child(div().size(px(6.)).rounded_full().bg(dot))
                        .child(result.label.clone())
                        .child(detail),
                );
            }
            panel = panel.child(list);
        }
        panel = panel
            .child(note(
                format!("版本源 · {} · 官方 GitHub 自动回退", opt.source),
                cx,
            ))
            .child(note(
                format!(
                    "代理 · {}",
                    if opt.proxy.is_empty() {
                        "跟随环境"
                    } else {
                        &opt.proxy
                    }
                ),
                cx,
            ));
        let (source, url) = self.new_name("HTTPS Releases 地址，可用分号分隔线路", w, cx);
        let (proxy, address) = self.new_name("代理地址，留空跟随环境", w, cx);
        let mirrors = if route_mode == RouteMode::Custom {
            Some(self.mirror_input(w, cx))
        } else {
            None
        };
        panel = panel
            .child(
                row()
                    .child(source)
                    .child(button(cx, "set-source", "更换来源", move |s| {
                        s.maintenance.configure(|o| o.source = url.clone())
                    }))
                    .child(button(cx, "default-source", "恢复默认源", |s| {
                        s.maintenance
                            .configure(|o| o.source = update::SOURCE.into())
                    })),
            )
            .child(
                row()
                    .child(proxy)
                    .child(button(cx, "set-proxy", "应用代理", move |s| {
                        s.maintenance.configure(|o| o.proxy = address.clone())
                    })),
            );
        if let Some((input, text, field)) = mirrors {
            panel = panel.child(
                row()
                    .child(input)
                    .child(button(cx, "save-mirrors", "保存", move |s| {
                        let mirrors = parse_mirrors(&text);
                        s.maintenance.configure(|o| o.mirrors = mirrors)
                    }))
                    .child(
                        Button::new("default-mirrors")
                            .compact()
                            .label("重置默认")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                let defaults: Vec<String> = DEFAULT_MIRRORS
                                    .iter()
                                    .map(|(_, prefix)| (*prefix).to_owned())
                                    .collect();
                                if let Err(e) =
                                    s.maintenance.configure(|o| o.mirrors = defaults.clone())
                                {
                                    s.error = format!("{e:#}");
                                } else {
                                    let text = defaults.join("; ");
                                    field.update(cx, |state, cx| state.set_value(text, w, cx));
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DownloadProgress, DownloadStage, Options, RouteMode, active_log_mode, auto_preferred_route,
        format_amount, format_bytes, format_percent, format_speed, parse_mirrors, progress_summary,
        stage_label,
    };

    #[test]
    fn log_mode_follows_remaining_duration() {
        assert_eq!(active_log_mode(0, 100), 0);
        assert_eq!(active_log_mode(100, 100), 0);
        assert_eq!(active_log_mode(50, 100), 0);
        assert_eq!(active_log_mode(101, 100), 15);
        assert_eq!(active_log_mode(100 + 900, 100), 15);
        assert_eq!(active_log_mode(100 + 901, 100), 60);
        assert_eq!(active_log_mode(100 + 3600, 100), 60);
    }

    #[test]
    fn download_progress_formats_bytes_percent_speed_and_stages() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(13_002_342), "12.4 MiB");
        assert_eq!(format_bytes(36_805_018), "35.1 MiB");
        assert_eq!(format_amount(13_002_342, 36_805_018), "12.4 / 35.1 MiB");
        assert_eq!(format_amount(512, 1024), "0.5 / 1.0 KiB");
        assert_eq!(format_amount(0, 0), "0 / 0 B");
        assert_eq!(format_percent(0, 100), 0);
        assert_eq!(format_percent(50, 100), 50);
        assert_eq!(format_percent(1, 3), 33);
        assert_eq!(format_percent(200, 100), 100);
        assert_eq!(format_percent(10, 0), 0);
        assert_eq!(format_speed(0), "0 B/s");
        assert_eq!(format_speed(512), "512 B/s");
        assert_eq!(format_speed(1536), "1.5 KB/s");
        assert_eq!(format_speed(4_404_019), "4.2 MB/s");
        let progress = DownloadProgress {
            downloaded: 13_002_342,
            total: 36_805_018,
            route_label: "GH-Proxy 主线".into(),
            stage: DownloadStage::DownloadingPackage,
            speed_bps: 4_404_019,
        };
        assert_eq!(
            progress_summary(&progress),
            "12.4 / 35.1 MiB · 35% · 4.2 MB/s"
        );
        assert_eq!(
            stage_label(DownloadStage::DownloadingChecksum),
            "下载校验文件"
        );
        assert_eq!(stage_label(DownloadStage::DownloadingPackage), "下载安装包");
        assert_eq!(stage_label(DownloadStage::Verifying), "校验完整性");
    }

    #[test]
    fn custom_mirrors_parse_semicolons_and_newlines() {
        assert_eq!(
            parse_mirrors(" https://a.example/ ; https://b.example/\n\nhttps://a.example/ \r\n"),
            vec![
                "https://a.example/".to_owned(),
                "https://b.example/".to_owned()
            ]
        );
        assert!(parse_mirrors(" ; \n ").is_empty());
    }

    #[test]
    fn auto_preferred_route_only_matches_configured_mirrors() {
        let auto = Options {
            last_good_mirror: Some("https://ghproxy.net".into()),
            ..Default::default()
        };
        assert_eq!(auto_preferred_route(&auto).as_deref(), Some("GHProxy.net"));

        let stale = Options {
            last_good_mirror: Some("https://not-configured.example/".into()),
            ..Default::default()
        };
        assert_eq!(auto_preferred_route(&stale), None);

        let custom = Options {
            route_mode: RouteMode::Custom,
            last_good_mirror: Some("https://ghproxy.net".into()),
            ..Default::default()
        };
        assert_eq!(auto_preferred_route(&custom), None);

        let official = Options {
            route_mode: RouteMode::OfficialOnly,
            last_good_mirror: Some("https://ghproxy.net".into()),
            ..Default::default()
        };
        assert_eq!(auto_preferred_route(&official), None);
    }
}
