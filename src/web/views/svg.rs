//! SVG geometry computed in Rust (skill radar, trace timeline) and emitted as attributes, so the
//! CSP needs no inline-style exception.

use crate::gaps::{GapResult, Item};
use crate::llm::Span;

const SIZE: f64 = 360.0;
const CENTER: f64 = SIZE / 2.0;
const RADIUS: f64 = 118.0;
const MAX: f64 = 5.0;

pub struct Axis {
    pub x2: String,
    pub y2: String,
    pub lx: String,
    pub ly: String,
    pub anchor: &'static str,
    pub label: String,
    pub title: String,
}

pub struct Dot {
    pub cx: String,
    pub cy: String,
    pub class: String,
    pub title: String,
}

pub struct Radar {
    pub rings: Vec<String>,
    pub axes: Vec<Axis>,
    pub target: String,
    pub current: String,
    pub dots: Vec<Dot>,
}

fn f1(v: f64) -> String {
    format!("{v:.1}")
}

pub fn truncate_runes(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        s.chars().take(n - 1).collect::<String>() + "…"
    } else {
        s.into()
    }
}

/// Current vs target for the goal's explicit requirements; needs at least three axes.
pub fn radar(r: &GapResult) -> Option<Radar> {
    let items: Vec<&Item> = r.items.iter().filter(|i| !i.implied).take(12).collect();
    let n = items.len();
    if n < 3 {
        return None;
    }
    let pt = |i: usize, level: f64| {
        let a = -std::f64::consts::FRAC_PI_2 + 2.0 * std::f64::consts::PI * i as f64 / n as f64;
        let d = RADIUS * level / MAX;
        (CENTER + d * a.cos(), CENTER + d * a.sin())
    };
    let poly = |level: &dyn Fn(usize) -> f64| {
        (0..n)
            .map(|i| pt(i, level(i)))
            .map(|(x, y)| format!("{x:.1},{y:.1}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let rings = (1..=5).map(|l| poly(&|_| l as f64)).collect();
    let target = poly(&|i| f64::from(items[i].target.0));
    let current = poly(&|i| f64::from(items[i].current.0.min(items[i].target.0 + 1)));
    let mut axes = Vec::new();
    let mut dots = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let (x, y) = pt(i, MAX);
        let (lx, ly) = pt(i, MAX + 1.15);
        let anchor = if lx < CENTER - 8.0 {
            "end"
        } else if lx > CENTER + 8.0 {
            "start"
        } else {
            "middle"
        };
        let title = format!("{}: {} of {}", it.name, it.current, it.target);
        axes.push(Axis {
            x2: f1(x),
            y2: f1(y),
            lx: f1(lx),
            ly: f1(ly + 4.0),
            anchor,
            label: truncate_runes(&it.name, 16),
            title: title.clone(),
        });
        let (cx, cy) = pt(i, f64::from(it.current.0));
        dots.push(Dot {
            cx: f1(cx),
            cy: f1(cy),
            class: format!("radar-dot {}", it.status.as_str()),
            title,
        });
    }
    Some(Radar {
        rings,
        axes,
        target,
        current,
        dots,
    })
}

pub fn radar_description(r: &GapResult) -> String {
    r.items
        .iter()
        .filter(|i| !i.implied)
        .map(|i| format!("{} {} of {}", i.name, i.current, i.target))
        .collect::<Vec<_>>()
        .join("; ")
}

pub const RADAR_CENTER: &str = "180.0";

pub struct TraceRow {
    pub y: i64,
    pub text_y: i64,
    pub x: String,
    pub w: String,
    pub label: String,
    pub duration: String,
    pub class: String,
    pub title: String,
}

const ROW_H: i64 = 22;
const LABEL_W: f64 = 220.0;
const BAR_W: f64 = 300.0;

/// Spans on a shared time axis.
pub fn trace_rows(spans: &[Span]) -> Vec<TraceRow> {
    let total = spans
        .iter()
        .map(|s| s.start_ms + s.duration_ms)
        .max()
        .unwrap_or(1)
        .max(1) as f64;
    spans
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let x = LABEL_W + BAR_W * s.start_ms as f64 / total;
            let w = (BAR_W * s.duration_ms as f64 / total).max(2.0);
            let mut class = format!("span-{}", s.kind);
            if !s.ok {
                class.push_str(" span-fail");
            }
            let label = if s.kind == "attempt" {
                format!("  ↳ {} · {}", s.detail, s.name)
            } else {
                format!("{} · {}", s.kind, s.name)
            };
            let mut title = format!("{} {}: {} ms", s.kind, s.name, s.duration_ms);
            if !s.error.is_empty() {
                title.push_str(&format!(" — {}", s.error));
            } else if !s.detail.is_empty() {
                title.push_str(&format!(" — {}", s.detail));
            }
            TraceRow {
                y: i as i64 * ROW_H + 4,
                text_y: i as i64 * ROW_H + 17,
                x: f1(x),
                w: f1(w),
                label: truncate_runes(&label, 34),
                duration: format!("{} ms", s.duration_ms),
                class,
                title,
            }
        })
        .collect()
}

pub fn trace_height(spans: &[Span]) -> String {
    (spans.len() as i64 * ROW_H + 8).to_string()
}

pub fn trace_total(spans: &[Span]) -> String {
    format!(
        "{} ms",
        spans
            .iter()
            .map(|s| s.start_ms + s.duration_ms)
            .max()
            .unwrap_or(0)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaps::{Item, Status};
    use crate::skills::Level;

    fn item(id: i32, cur: i16, tgt: i16) -> Item {
        Item {
            skill_id: id,
            name: format!("S{id}"),
            current: Level(cur),
            target: Level(tgt),
            status: Status::Partial,
            implied: false,
            required_by: vec![],
            prerequisites: vec![],
            depth: 0,
        }
    }

    #[test]
    fn radar_needs_three_axes() {
        let mut r = GapResult {
            items: vec![item(1, 1, 3), item(2, 2, 4)],
            ..Default::default()
        };
        assert!(radar(&r).is_none());
        r.items.push(item(3, 0, 5));
        let m = radar(&r).unwrap();
        assert_eq!((m.rings.len(), m.axes.len(), m.dots.len()), (5, 3, 3));
        assert_eq!(m.axes[0].anchor, "middle");
        assert!(m.target.split(' ').count() == 3);
    }

    #[test]
    fn trace_layout() {
        let s = |kind: &str, start, dur, ok| Span {
            kind: kind.into(),
            name: "m".into(),
            start_ms: start,
            duration_ms: dur,
            ok,
            error: String::new(),
            detail: "attempt 1".into(),
        };
        let rows = trace_rows(&[s("llm", 0, 100, true), s("attempt", 0, 100, false)]);
        assert_eq!(rows[1].class, "span-attempt span-fail");
        assert!(rows[1].label.contains("↳"));
        assert_eq!(trace_total(&[s("llm", 10, 90, true)]), "100 ms");
    }
}
