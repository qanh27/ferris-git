//! History list spike: 1,000,000-row virtualized history list with a
//! canvas-drawn transit graph. Auto-scrolls and prints frame statistics.
//!
//! cargo run --release -p ferris-app --example spike_list
//! Set SPIKE_INTERACTIVE=1 to scroll by hand instead.

use std::rc::Rc;
use std::time::{Duration, Instant};

use ferris_core::Oid;
use ferris_graph::{EdgeKind, GraphLayout, RowLayout};
use gpui_kit::*;

const ROWS: usize = 1_000_000;
const ROW_H: f32 = 30.;
const LANE_W: f32 = 15.;
const GRAPH_PAD: f32 = 18.;
const FRAMES: usize = 900;
const ROWS_PER_FRAME: usize = 7; // ~ a fast trackpad fling

const INKS: [u32; 3] = [0xE21D2D, 0xFFC20E, 0x22B14C];

fn oid(n: u32) -> Oid {
    let mut b = [0u8; 20];
    b[..4].copy_from_slice(&n.to_be_bytes());
    Oid::from_bytes_or_panic(&b)
}

/// Deterministic synthetic history: mostly linear with side branches that
/// fork and merge back, a few lanes alive at once (like a busy repo).
fn synthetic_layout() -> Vec<RowLayout> {
    let mut g = GraphLayout::new();
    let mut rows = Vec::with_capacity(ROWS);
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    for i in 0..ROWS as u32 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let remaining = ROWS as u32 - 1 - i;
        let mut parents = Vec::new();
        if remaining > 0 {
            parents.push(oid(i + 1 + (seed % 3) as u32 % remaining.max(1)));
            if seed.is_multiple_of(11) && remaining > 20 {
                let p = oid(i + 2 + (seed >> 8) as u32 % 18);
                if !parents.contains(&p) {
                    parents.push(p);
                }
            }
        }
        rows.push(g.push(oid(i), &parents));
    }
    rows
}

struct SpikeList {
    rows: Rc<Vec<RowLayout>>,
    scroll: UniformListScrollHandle,
    top: usize,
    frames: Vec<Duration>,
    last: Option<Instant>,
    started: Instant,
    auto: bool,
    build_ms: u128,
}

impl Render for SpikeList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.auto {
            let now = Instant::now();
            if let Some(last) = self.last {
                self.frames.push(now - last);
            }
            self.last = Some(now);
            if self.frames.len() >= FRAMES {
                report(&self.frames, self.build_ms, self.started);
                cx.quit();
            } else {
                self.top = (self.top + ROWS_PER_FRAME) % (ROWS - 100);
                self.scroll.scroll_to_item(self.top, ScrollStrategy::Top);
                window.request_animation_frame();
            }
        }

        let rows = self.rows.clone();
        div()
            .size_full()
            .bg(rgb(0x101A3C))
            .text_color(rgb(0xF4F3EE))
            .text_size(px(13.5))
            .child(
                uniform_list("history", ROWS, move |range, _window, _cx| {
                    range
                        .map(|ix| row(ix, rows[ix].clone()))
                        .collect::<Vec<_>>()
                })
                .track_scroll(&self.scroll)
                .size_full(),
            )
    }
}

fn row(ix: usize, layout: RowLayout) -> impl IntoElement {
    // SPIKE_NO_GRAPH=1 isolates the list cost from the canvas cost.
    let draw = std::env::var_os("SPIKE_NO_GRAPH").is_none();
    let graph_w = GRAPH_PAD + LANE_W * layout.width.max(3) as f32;
    div()
        .id(ix)
        .h(px(ROW_H))
        .flex()
        .items_center()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    if draw {
                        paint_graph(bounds, &layout, window)
                    }
                },
            )
            .w(px(graph_w))
            .h(px(ROW_H)),
        )
        .child(div().flex_1().child(format!(
            "Commit message number {ix} with a realistic length"
        )))
        .child(
            div()
                .w(px(140.))
                .text_color(rgb(0xA9B3CC))
                .child("Mai Tran"),
        )
        .child(
            div()
                .w(px(110.))
                .text_color(rgb(0xA9B3CC))
                .child("2 hours ago"),
        )
        .child(
            div()
                .w(px(80.))
                .text_color(rgb(0xA9B3CC))
                .child(format!("{:07x}", ix * 2_654_435_761 % 0xFFFFFFF)),
        )
}

fn lane_x(bounds: Bounds<Pixels>, lane: u16) -> Pixels {
    bounds.origin.x + px(GRAPH_PAD / 2. + 4. + LANE_W * lane as f32)
}

fn paint_graph(bounds: Bounds<Pixels>, layout: &RowLayout, window: &mut Window) {
    let top = bounds.origin.y;
    let mid = top + px(ROW_H / 2.);
    let bottom = top + px(ROW_H);
    let node_x = lane_x(bounds, layout.node_lane);
    for e in &layout.edges {
        let (a, b) = match e.kind {
            EdgeKind::Pass => (
                point(lane_x(bounds, e.from), top),
                point(lane_x(bounds, e.to), bottom),
            ),
            EdgeKind::In => (point(lane_x(bounds, e.from), top), point(node_x, mid)),
            EdgeKind::Out => (point(node_x, mid), point(lane_x(bounds, e.to), bottom)),
        };
        let mut b2 = PathBuilder::stroke(px(4.));
        b2.move_to(a);
        b2.line_to(b);
        if let Ok(path) = b2.build() {
            window.paint_path(path, rgb(INKS[e.color as usize % INKS.len()]));
        }
    }
    // Station tick.
    let r = px(4.5);
    window.paint_quad(quad(
        Bounds::new(point(node_x - r, mid - r), size(r * 2., r * 2.)),
        r,
        rgb(0xF4F3EE),
        px(2.),
        rgb(0x101A3C),
        Default::default(),
    ));
}

fn rss_mb() -> f64 {
    std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<f64>()
                .ok()
        })
        .map_or(0., |kb| kb / 1024.)
}

fn report(frames: &[Duration], build_ms: u128, started: Instant) {
    let mut ms: Vec<f64> = frames
        .iter()
        .skip(30)
        .map(|d| d.as_secs_f64() * 1000.)
        .collect();
    ms.sort_by(|a, b| a.total_cmp(b));
    let avg = ms.iter().sum::<f64>() / ms.len() as f64;
    let p = |q: f64| ms[((ms.len() - 1) as f64 * q) as usize];
    println!(
        "spike_a rows={ROWS} layout_build_ms={build_ms} frames={} avg_frame_ms={avg:.2} fps={:.1} p50_ms={:.2} p95_ms={:.2} p99_ms={:.2} max_ms={:.2} rss_mb={:.0} elapsed_s={:.1}",
        ms.len(),
        1000. / avg,
        p(0.5),
        p(0.95),
        p(0.99),
        p(1.0),
        rss_mb(),
        started.elapsed().as_secs_f64()
    );
}

fn main() {
    let t = Instant::now();
    let rows = Rc::new(synthetic_layout());
    let build_ms = t.elapsed().as_millis();
    let auto = std::env::var_os("SPIKE_INTERACTIVE").is_none();
    application().run(move |cx| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let rows = rows.clone();
        if let Err(e) = open_window(options, cx, move |_, cx| {
            cx.new(|_| SpikeList {
                rows,
                scroll: UniformListScrollHandle::new(),
                top: 0,
                frames: Vec::with_capacity(FRAMES),
                last: None,
                started: Instant::now(),
                auto,
                build_ms,
            })
        }) {
            eprintln!("{e:#}");
            cx.quit();
        }
        cx.activate(true);
    });
}
