use crate::config::GestureTemplate;

#[derive(Clone, Debug, PartialEq)]
pub struct MatchCandidate {
    pub sign: String,
    pub score: f32,
}

/// Map user sensitivity (`0..=100`, default `50`) to minimum acceptance score.
/// Higher sensitivity = slightly more permissive threshold.
pub fn threshold(sensitive: u8) -> f32 {
    0.90 - (sensitive.min(100) as f32 / 100.0) * 0.24
}

#[cfg(any(feature = "settings-ui", test))]
pub fn best_match(
    points: &[[f32; 2]],
    templates: &[GestureTemplate],
    sensitive: u8,
) -> Option<MatchCandidate> {
    let min_score = threshold(sensitive);
    recognize(points, templates)
        .into_iter()
        .next()
        .filter(|c| c.score >= min_score)
}

const N: usize = 64;

#[derive(Clone, Copy)]
struct Segment {
    dir: [f32; 2],
    frac: f32,
}

struct Shape {
    points: [[f32; 2]; N],
    lengths: [f32; N - 1],
    segments: Vec<Segment>,
}

fn seg_len(a: [f32; 2], b: [f32; 2]) -> f32 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

/// 微滤抬笔回钩：仅当轨迹较长且末尾不足 8% 弧长的末段出现 >84° 急转折时裁掉末段。
fn trim_hook(input: &[[f32; 2]]) -> &[[f32; 2]] {
    if input.len() < 4 {
        return input;
    }
    let total: f32 = input.windows(2).map(|w| seg_len(w[0], w[1])).sum();
    if total < 40.0 {
        return input;
    }
    let max_trim = total * 0.08;
    let mut end = input.len();
    let mut trimmed = 0.0f32;
    while end >= 4 {
        let tip = input[end - 1];
        let prev = input[end - 2];
        let tail = seg_len(prev, tip);
        if trimmed + tail > max_trim {
            break;
        }
        // 回溯寻找足够稳定的主干参考点，避免单像素抖动影响方向判定。
        let anchor_idx = (0..=end - 3)
            .rev()
            .find(|&i| seg_len(input[i], prev) >= (total * 0.08).max(8.0))
            .unwrap_or(end - 3);
        let anchor = input[anchor_idx];
        let main_len = seg_len(anchor, prev);
        if tail < 1e-4 || main_len < 1e-4 {
            end -= 1;
            trimmed += tail;
            continue;
        }
        let main_dir = [
            (prev[0] - anchor[0]) / main_len,
            (prev[1] - anchor[1]) / main_len,
        ];
        let tail_dir = [(tip[0] - prev[0]) / tail, (tip[1] - prev[1]) / tail];
        let dot = main_dir[0] * tail_dir[0] + main_dir[1] * tail_dir[1];
        if dot < 0.10 {
            end -= 1;
            trimmed += tail;
        } else {
            break;
        }
    }
    &input[..end]
}

fn point_line_dist(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = dx.hypot(dy);
    if len < 1e-6 {
        return seg_len(p, a);
    }
    ((p[0] - a[0]) * dy - (p[1] - a[1]) * dx).abs() / len
}

fn dp_indices(points: &[[f32; 2]], start: usize, end: usize, eps: f32, out: &mut Vec<usize>) {
    if end <= start + 1 {
        return;
    }
    let mut max_d = 0.0f32;
    let mut split = start;
    for i in (start + 1)..end {
        let d = point_line_dist(points[i], points[start], points[end]);
        if d > max_d {
            max_d = d;
            split = i;
        }
    }
    if max_d > eps {
        dp_indices(points, start, split, eps, out);
        out.push(split);
        dp_indices(points, split, end, eps, out);
    }
}

/// 在归一化坐标上提取主方向段序列，用于容忍 2:1 / 3:1 不等长折线（如 DOWN-RIGHT / UP-RIGHT）。
fn extract_segments(points: &[[f32; 2]; N]) -> Vec<Segment> {
    let mut indices = vec![0usize];
    dp_indices(points, 0, N - 1, 0.09, &mut indices);
    indices.push(N - 1);

    let mut raw: Vec<([f32; 2], f32)> = Vec::new();
    let mut total = 0.0f32;
    for pair in indices.windows(2) {
        let a = points[pair[0]];
        let b = points[pair[1]];
        let len = seg_len(a, b);
        if len < 1e-4 {
            continue;
        }
        let dir = [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
        total += len;
        if let Some((prev_dir, prev_len)) = raw.last_mut() {
            let dot = prev_dir[0] * dir[0] + prev_dir[1] * dir[1];
            if dot > 0.85 {
                let wx = prev_dir[0] * *prev_len + dir[0] * len;
                let wy = prev_dir[1] * *prev_len + dir[1] * len;
                let wl = wx.hypot(wy).max(1e-4);
                *prev_dir = [wx / wl, wy / wl];
                *prev_len += len;
                continue;
            }
        }
        raw.push((dir, len));
    }
    if total < 1e-4 {
        return vec![];
    }
    let mut out = Vec::with_capacity(raw.len());
    for (dir, len) in raw {
        let frac = len / total;
        if frac < 0.08 && !out.is_empty() {
            continue;
        }
        out.push(Segment { dir, frac });
    }
    out
}

fn normalize(raw_input: &[[f32; 2]]) -> Option<Shape> {
    let input = trim_hook(raw_input);
    if input.len() < 2 {
        return None;
    }
    let mut lengths = Vec::with_capacity(input.len());
    lengths.push(0.);
    for pair in input.windows(2) {
        lengths.push(lengths.last().unwrap() + seg_len(pair[0], pair[1]));
    }
    let total = *lengths.last().unwrap();
    if total < 1e-5 {
        return None;
    }
    let mut points = [[0.; 2]; N];
    for (i, point) in points.iter_mut().enumerate() {
        let d = total * i as f32 / (N - 1) as f32;
        let j = lengths
            .partition_point(|v| *v < d)
            .clamp(1, input.len() - 1);
        let span = lengths[j] - lengths[j - 1];
        let t = if span < 1e-5 {
            0.
        } else {
            (d - lengths[j - 1]) / span
        };
        *point = [
            input[j - 1][0] + (input[j][0] - input[j - 1][0]) * t,
            input[j - 1][1] + (input[j][1] - input[j - 1][1]) * t,
        ];
    }
    let min_x = points.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min);
    let max_x = points
        .iter()
        .map(|p| p[0])
        .fold(f32::NEG_INFINITY, f32::max);
    let min_y = points.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
    let max_y = points
        .iter()
        .map(|p| p[1])
        .fold(f32::NEG_INFINITY, f32::max);
    let scale = 1.0 / (max_x - min_x).max(max_y - min_y).max(1e-3);
    let center = [
        points.iter().map(|p| p[0]).sum::<f32>() / N as f32,
        points.iter().map(|p| p[1]).sum::<f32>() / N as f32,
    ];
    points.iter_mut().for_each(|p| {
        p[0] = (p[0] - center[0]) * scale;
        p[1] = (p[1] - center[1]) * scale;
    });
    let lengths = std::array::from_fn(|i| seg_len(points[i], points[i + 1]));
    let segments = extract_segments(&points);
    Some(Shape {
        points,
        lengths,
        segments,
    })
}

fn score(input: &Shape, shape: &Shape) -> f32 {
    let rms = (input
        .points
        .iter()
        .zip(&shape.points)
        .map(|(a, b)| (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2))
        .sum::<f32>()
        / N as f32)
        .sqrt();
    let shape_score = (1. - rms / 0.85).clamp(0., 1.);
    let tangent = (input
        .points
        .windows(2)
        .zip(shape.points.windows(2))
        .enumerate()
        .map(|(i, (a, b))| {
            let denom = input.lengths[i] * shape.lengths[i];
            if denom < 1e-8 {
                return 0.;
            }
            let x = [a[1][0] - a[0][0], a[1][1] - a[0][1]];
            let y = [b[1][0] - b[0][0], b[1][1] - b[0][1]];
            (x[0] * y[0] + x[1] * y[1]) / denom
        })
        .sum::<f32>()
        / (N - 1) as f32
        + 1.)
        * 0.5;
    let base = 0.62 * shape_score + 0.38 * tangent.clamp(0., 1.);

    let k_in = input.segments.len();
    let k_tmpl = shape.segments.len();
    // 2~3 段折线（L 形、Z/N 等）当主方向段数与各段方向高度一致时，融合主方向段分容忍 2:1 / 3:1 不等长臂。
    if k_in == k_tmpl && (2..=3).contains(&k_in) {
        let mut dir_sum = 0.0f32;
        let mut min_dot = 1.0f32;
        let mut min_frac = 1.0f32;
        for (a, b) in input.segments.iter().zip(&shape.segments) {
            let dot = (a.dir[0] * b.dir[0] + a.dir[1] * b.dir[1]).clamp(-1.0, 1.0);
            min_dot = min_dot.min(dot);
            min_frac = min_frac.min(a.frac);
            dir_sum += (dot + 1.0) * 0.5;
        }
        if min_dot >= 0.72 && min_frac >= 0.14 {
            let dir_score = dir_sum / k_in as f32;
            let mut turn_sum = 0.0f32;
            for i in 0..(k_in - 1) {
                let d_in = input.segments[i].dir[0] * input.segments[i + 1].dir[0]
                    + input.segments[i].dir[1] * input.segments[i + 1].dir[1];
                let d_tmpl = shape.segments[i].dir[0] * shape.segments[i + 1].dir[0]
                    + shape.segments[i].dir[1] * shape.segments[i + 1].dir[1];
                turn_sum += (1.0 - (d_in - d_tmpl).abs() * 0.5).clamp(0.0, 1.0);
            }
            let turn_score = turn_sum / (k_in - 1) as f32;
            let seg_score = 0.72 * dir_score + 0.28 * turn_score;
            let blended = 0.42 * base + 0.58 * seg_score;
            return base.max(blended).clamp(0.0, 1.0);
        }
    }
    // 输入明显包含两段且有显著转角时，轻微压制单段直线模板，避免 3:1 L 形被误判为直线。
    if k_tmpl == 1 && k_in == 2 {
        let s0 = input.segments[0];
        let s1 = input.segments[1];
        let turn_dot = s0.dir[0] * s1.dir[0] + s0.dir[1] * s1.dir[1];
        if s0.frac.min(s1.frac) >= 0.18 && turn_dot <= 0.45 {
            return (base * 0.88).clamp(0.0, 1.0);
        }
    }
    base
}

/// The daemon only needs the winner. Keep the first template on ties, as in
/// the editor's stable sort, and clone only the winning sign.
pub(super) struct PreparedTemplates(Vec<(String, Shape)>);

impl PreparedTemplates {
    pub(super) fn new(templates: &[GestureTemplate]) -> Self {
        Self(
            templates
                .iter()
                .filter_map(|t| Some((t.sign.clone(), normalize(&t.points)?)))
                .collect(),
        )
    }

    #[cfg(test)]
    fn best_match(&self, points: &[[f32; 2]], sensitive: u8) -> Option<MatchCandidate> {
        self.prefer_bound(points, sensitive, |_| true)
    }

    pub(super) fn prefer_bound<F>(
        &self,
        points: &[[f32; 2]],
        sensitive: u8,
        is_bound: F,
    ) -> Option<MatchCandidate>
    where
        F: Fn(&str) -> bool,
    {
        let input = normalize(points)?;
        let minimum = threshold(sensitive);
        let best = |bound| {
            self.0
                .iter()
                .filter(|(sign, _)| is_bound(sign) == bound)
                .map(|(sign, shape)| (sign, score(&input, shape)))
                .min_by(|left, right| right.1.total_cmp(&left.1))
                .filter(|(_, score)| *score >= minimum)
        };
        let (sign, score) = best(true).or_else(|| best(false))?;
        Some(MatchCandidate {
            sign: sign.clone(),
            score,
        })
    }
}

pub fn recognize(points: &[[f32; 2]], templates: &[GestureTemplate]) -> Vec<MatchCandidate> {
    let Some(input) = normalize(points) else {
        return vec![];
    };
    let mut matches: Vec<_> = templates
        .iter()
        .filter_map(|t| {
            let shape = normalize(&t.points)?;
            Some(MatchCandidate {
                sign: t.sign.clone(),
                score: score(&input, &shape),
            })
        })
        .collect();
    matches.sort_by(|a, b| b.score.total_cmp(&a.score));
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GestureConfig;

    fn dense_polyline(vertices: &[[f32; 2]], step: f32) -> Vec<[f32; 2]> {
        let mut out = Vec::new();
        for w in vertices.windows(2) {
            let len = seg_len(w[0], w[1]);
            let count = (len / step).ceil().max(1.0) as usize;
            for i in 0..count {
                let t = i as f32 / count as f32;
                out.push([
                    w[0][0] + (w[1][0] - w[0][0]) * t,
                    w[0][1] + (w[1][1] - w[0][1]) * t,
                ]);
            }
        }
        if let Some(&last) = vertices.last() {
            out.push(last);
        }
        out
    }

    #[test]
    fn prepared_match_respects_ties_degenerate_paths_and_sensitivity() {
        let line = [[0., 0.], [100., 0.]];
        let templates = [
            GestureTemplate {
                sign: "empty".into(),
                points: vec![[1., 1.]; 3],
            },
            GestureTemplate {
                sign: "first".into(),
                points: line.to_vec(),
            },
            GestureTemplate {
                sign: "second".into(),
                points: line.to_vec(),
            },
        ];
        let prepared = PreparedTemplates::new(&templates);
        assert_eq!(prepared.best_match(&line, 0).unwrap().sign, "first");
        assert_eq!(prepared.best_match(&[[1., 2.]; 3], 100), None);
        assert_eq!(PreparedTemplates::new(&[]).best_match(&line, 100), None);
        let diagonal = [[0., 0.], [100., 70.]];
        assert_eq!(prepared.best_match(&diagonal, 0), None);
        assert_eq!(prepared.best_match(&diagonal, 100).unwrap().sign, "first");
    }

    #[test]
    fn filtered_matching_prevents_unbound_diagonals_from_stealing_curved_lines() {
        let cfg = GestureConfig::default();
        let prepared = PreparedTemplates::new(&cfg.templates);
        // 带有约 20° 偏斜弧度的向上直线，只绑定 UP/DOWN/LEFT/RIGHT 时绝不被未绑定斜线抢走。
        let mut arc_up = Vec::new();
        for i in 0..=24 {
            let t = i as f32 / 24.0;
            let angle = 20.0f32.to_radians();
            let y = 200.0 * (1.0 - t);
            let x = 200.0 * t * angle.sin() + (t * std::f32::consts::PI).sin() * 10.0;
            arc_up.push([x, y]);
        }
        let bound = |s: &str| matches!(s, "UP" | "DOWN" | "LEFT" | "RIGHT");
        let hit = prepared.prefer_bound(&arc_up, 50, bound).unwrap();
        assert_eq!(hit.sign, "UP");

        // 同样检验 -20° 向左偏斜的向上弧线。
        let arc_up_left: Vec<[f32; 2]> = arc_up.iter().map(|p| [-p[0], p[1]]).collect();
        let hit = prepared.prefer_bound(&arc_up_left, 50, bound).unwrap();
        assert_eq!(hit.sign, "UP");
    }

    #[test]
    fn unequal_l_shapes_and_lift_off_hooks_recognize_reliably() {
        let cfg = GestureConfig::default();
        let prepared = PreparedTemplates::new(&cfg.templates);
        // 2:1 与 3:1 不等长 DOWN-RIGHT 和 UP-RIGHT
        for (expected, verts) in [
            ("DOWN-RIGHT", vec![[0., 0.], [0., 200.], [100., 200.]]),
            ("DOWN-RIGHT", vec![[0., 0.], [0., 300.], [100., 300.]]),
            ("DOWN-RIGHT", vec![[0., 0.], [0., 100.], [300., 100.]]),
            ("UP-RIGHT", vec![[0., 200.], [0., 0.], [100., 0.]]),
            ("UP-RIGHT", vec![[0., 300.], [0., 0.], [100., 0.]]),
            ("UP-RIGHT", vec![[0., 100.], [0., 0.], [300., 0.]]),
        ] {
            let stroke = dense_polyline(&verts, 8.0);
            let hit = prepared.best_match(&stroke, 50).unwrap();
            assert_eq!(hit.sign, expected, "failed for {verts:?}");
        }

        // 抬笔回钩微滤：220px 向下直线末端附带 10px 反向回钩，仍准确识别为 DOWN。
        let mut with_hook = dense_polyline(&[[0., 0.], [0., 220.]], 8.0);
        with_hook.push([6., 212.]);
        let hit = prepared.best_match(&with_hook, 50).unwrap();
        assert_eq!(hit.sign, "DOWN");
    }

    #[test]
    fn scribbles_and_tiny_jitter_are_rejected() {
        let cfg = GestureConfig::default();
        let prepared = PreparedTemplates::new(&cfg.templates);
        // 乱划涂鸦
        let scribble: Vec<[f32; 2]> = (0..60)
            .map(|i| {
                let t = i as f32 * 0.45;
                [t.cos() * (20.0 + i as f32), (t * 2.3).sin() * 70.0]
            })
            .collect();
        assert!(prepared.best_match(&scribble, 50).is_none());

        // 零位移抖动
        let tiny = [[10., 10.], [10., 10.], [10., 10.]];
        assert!(prepared.best_match(&tiny, 100).is_none());
    }

    #[test]
    fn all_legacy_templates_recognize_after_uniform_scaling_and_jitter() {
        let data: &[(&str, &[f32])] = &[
            ("UP", &[0., 100., 0., 0.]),
            ("DOWN", &[0., 0., 0., 100.]),
            ("LEFT", &[100., 0., 0., 0.]),
            ("RIGHT", &[0., 0., 100., 0.]),
            ("\\ UP", &[100., 100., 0., 0.]),
            ("\\ DOWN", &[0., 0., 100., 100.]),
            ("/ UP", &[0., 100., 100., 0.]),
            ("/ DOWN", &[100., 0., 0., 100.]),
            ("UP-DOWN", &[40., 100., 50., 0., 60., 105.]),
            ("DOWN-UP", &[40., 0., 50., 100., 60., -5.]),
            ("LEFT-RIGHT", &[100., 40., 0., 50., 105., 60.]),
            ("RIGHT-LEFT", &[0., 40., 100., 50., -5., 60.]),
            ("UP-LEFT", &[100., 100., 100., 0., 0., 0.]),
            ("UP-RIGHT", &[0., 100., 0., 0., 100., 0.]),
            ("DOWN-LEFT", &[100., 0., 100., 100., 0., 100.]),
            ("DOWN-RIGHT", &[0., 0., 0., 100., 100., 100.]),
            ("LEFT-UP", &[100., 100., 0., 100., 0., 0.]),
            ("LEFT-DOWN", &[100., 0., 0., 0., 0., 100.]),
            ("RIGHT-UP", &[0., 100., 100., 100., 100., 0.]),
            ("RIGHT-DOWN", &[0., 0., 100., 0., 100., 100.]),
            ("UP-RIGHT-UP", &[0., 100., 0., 50., 50., 50., 50., -5.]),
            ("DOWN-RIGHT-DOWN", &[0., 0., 0., 50., 50., 50., 50., 105.]),
            ("SQUARE", &[0., 0., 0., 100., 100., 100., 100., 0., 5., 0.]),
            (
                "SQUARE 2",
                &[100., 0., 100., 100., 0., 100., 0., 0., 95., 0.],
            ),
            ("M", &[0., 100., 25., 0., 50., 100., 75., 0., 100., 105.]),
            ("W", &[0., 0., 25., 100., 50., 0., 75., 100., 100., -5.]),
            (
                "C",
                &[
                    50., 0., 30., 4., 16., 13., 6., 25., 2., 34., 0., 50., 2., 66., 6., 75., 16.,
                    87., 30., 96., 55., 100.,
                ],
            ),
            (
                "O",
                &[
                    50., 0., 30., 4., 16., 13., 6., 25., 2., 34., 0., 50., 2., 66., 6., 75., 16.,
                    87., 30., 96., 50., 100., 70., 96., 84., 87., 94., 75., 98., 66., 100., 50.,
                    98., 34., 94., 25., 84., 13., 70., 4., 55., 0.,
                ],
            ),
            ("P", &[30., 100., 30., 0., 70., 0., 70., 50., 40., 50.]),
            (
                "R",
                &[30., 100., 30., 0., 70., 0., 70., 50., 40., 50., 70., 105.],
            ),
            (
                "B",
                &[
                    30., 100., 30., 0., 70., 0., 70., 45., 40., 50., 70., 55., 70., 100., 35., 100.,
                ],
            ),
            (
                "h",
                &[30., 0., 30., 100., 30., 50., 50., 50., 70., 50., 70., 105.],
            ),
            ("N", &[0., 100., 0., 0., 70., 100., 70., -5.]),
            (
                "S",
                &[70., 0., 0., 0., 0., 50., 70., 50., 70., 100., -5., 100.],
            ),
            ("Z", &[0., 0., 70., 0., 0., 100., 75., 100.]),
            ("3", &[0., 0., 50., 20., 0., 40., 50., 60., -5., 80.]),
        ];
        let ts: Vec<_> = data
            .iter()
            .map(|(s, v)| GestureTemplate {
                sign: (*s).into(),
                points: v.as_chunks::<2>().0.to_vec(),
            })
            .collect();
        assert_eq!(ts.len(), 36);
        let prepared = PreparedTemplates::new(&ts);
        for t in &ts {
            let points: Vec<_> = t
                .points
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    [
                        p[0] * 2.4 + 30. + (i % 3) as f32 * 0.2,
                        p[1] * 2.4 - 90. - (i % 2) as f32 * 0.15,
                    ]
                })
                .collect();
            let winner = best_match(&points, &ts, 50).unwrap();
            assert_eq!(winner.sign, t.sign);
            assert_eq!(prepared.best_match(&points, 50), Some(winner));
        }
    }
}
