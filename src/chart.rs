//! Server-rendered SVG response-time chart (no JavaScript needed).

use crate::time;

/// Width/height of the SVG coordinate space. The SVG is stretched to fit
/// its container; strokes use `vector-effect: non-scaling-stroke`.
const W: f64 = 1000.0;
const H: f64 = 200.0;
const TOP_PAD: f64 = 8.0;
const BUCKETS: i64 = 96;

pub struct AxisLabel {
    /// Distance from the top of the chart, in percent.
    pub top: String,
    pub text: String,
}

pub struct ResponseChart {
    pub empty: bool,
    pub line: String,
    pub area: String,
    pub y_labels: Vec<AxisLabel>,
    pub x_labels: Vec<String>,
    pub avg: String,
    pub min: String,
    pub max: String,
}

/// Build the chart from `(checked_at, response_ms)` points inside [start, end).
pub fn response_chart(points: &[(i64, i64)], start: i64, end: i64) -> ResponseChart {
    let x_labels = vec![
        time::format_short(start),
        time::format_short(start + (end - start) / 2),
        time::format_short(end),
    ];

    if points.is_empty() {
        return ResponseChart {
            empty: true,
            line: String::new(),
            area: String::new(),
            y_labels: Vec::new(),
            x_labels,
            avg: "—".into(),
            min: "—".into(),
            max: "—".into(),
        };
    }

    let values: Vec<i64> = points.iter().map(|&(_, ms)| ms).collect();
    let avg = values.iter().sum::<i64>() / values.len() as i64;
    let min = *values.iter().min().unwrap_or(&0);
    let max = *values.iter().max().unwrap_or(&0);

    // Average the points per bucket to keep the line smooth and the SVG small.
    let span = (end - start).max(1);
    let bucket_len = (span / BUCKETS).max(1);
    let mut sums = vec![(0i64, 0i64); BUCKETS as usize];
    for &(ts, ms) in points {
        let i = ((ts - start) / bucket_len).clamp(0, BUCKETS - 1) as usize;
        sums[i].0 += ms;
        sums[i].1 += 1;
    }
    let averages: Vec<Option<f64>> = sums
        .iter()
        .map(|&(sum, n)| (n > 0).then(|| sum as f64 / n as f64))
        .collect();

    let peak = averages.iter().flatten().cloned().fold(1.0_f64, f64::max);
    let y_max = nice_ceiling(peak);

    let x_of = |i: usize| (i as f64 + 0.5) / BUCKETS as f64 * W;
    let y_of = |v: f64| H - (v / y_max) * (H - TOP_PAD);

    // Split into segments wherever data is missing.
    let mut segments: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut current: Vec<(f64, f64)> = Vec::new();
    for (i, value) in averages.iter().enumerate() {
        match value {
            Some(v) => current.push((x_of(i), y_of(*v))),
            None if !current.is_empty() => segments.push(std::mem::take(&mut current)),
            None => {}
        }
    }
    if !current.is_empty() {
        segments.push(current);
    }

    let mut line = String::new();
    let mut area = String::new();
    for seg in &segments {
        for (n, (x, y)) in seg.iter().enumerate() {
            line.push_str(&format!("{}{x:.1},{y:.1} ", if n == 0 { "M" } else { "L" }));
        }
        if seg.len() == 1 {
            // A lone point: draw a tiny stroke so it shows up as a dot.
            line.push_str("h0.1 ");
        }
        let (first_x, _) = seg[0];
        let (last_x, _) = seg[seg.len() - 1];
        area.push_str(&format!("M{first_x:.1},{H} "));
        for (x, y) in seg {
            area.push_str(&format!("L{x:.1},{y:.1} "));
        }
        area.push_str(&format!("L{last_x:.1},{H} Z "));
    }

    let y_labels = [1.0, 0.5, 0.0]
        .iter()
        .map(|&f| AxisLabel {
            top: format!("{:.1}%", (H - f * (H - TOP_PAD)) / H * 100.0),
            text: format!("{} ms", (y_max * f).round() as i64),
        })
        .collect();

    ResponseChart {
        empty: false,
        line,
        area,
        y_labels,
        x_labels,
        avg: format!("{avg} ms"),
        min: format!("{min} ms"),
        max: format!("{max} ms"),
    }
}

/// Round up to 1, 2 or 5 times a power of ten (e.g. 734 -> 1000, 1600 -> 2000).
fn nice_ceiling(value: f64) -> f64 {
    let exp = value.log10().floor();
    let base = 10f64.powf(exp);
    let fraction = value / base;
    let nice = if fraction <= 1.0 {
        1.0
    } else if fraction <= 2.0 {
        2.0
    } else if fraction <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * base
}
