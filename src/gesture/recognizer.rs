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

struct Shape {
    points: [[f32; 2]; N],
    lengths: [f32; N - 1],
}

fn normalize(input: &[[f32; 2]]) -> Option<Shape> {
    if input.len() < 2 {
        return None;
    }
    let mut lengths = Vec::with_capacity(input.len());
    lengths.push(0.);
    for pair in input.windows(2) {
        lengths.push(
            lengths.last().unwrap() + (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]),
        );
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
    let lengths = std::array::from_fn(|i| {
        (points[i + 1][0] - points[i][0]).hypot(points[i + 1][1] - points[i][1])
    });
    Some(Shape { points, lengths })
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
    0.62 * shape_score + 0.38 * tangent.clamp(0., 1.)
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

    pub(super) fn best_match(&self, points: &[[f32; 2]], sensitive: u8) -> Option<MatchCandidate> {
        let input = normalize(points)?;
        let (sign, score) = self
            .0
            .iter()
            .map(|(sign, shape)| (sign, score(&input, shape)))
            .min_by(|a, b| b.1.total_cmp(&a.1))?;
        (score >= threshold(sensitive)).then(|| MatchCandidate {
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
