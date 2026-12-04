//! Diff view spike: a 20,000-line diff, syntax highlighted off the UI thread
//! with syntect, with line selection (click, shift-click, drag).
//!
//! cargo run --release -p ferris-app --example spike_diff
//! Auto mode prints highlight time and scroll/selection frame stats, then quits.
//! Set SPIKE_INTERACTIVE=1 to scroll and select by hand.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;
use syntect::highlighting::{Style, ThemeSet};
use syntect::parsing::SyntaxSet;

const LINES: usize = 20_000;
const ROW_H: f32 = 22.;
const FRAMES: usize = 600;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Ctx,
    Add,
    Del,
}

struct Line {
    kind: Kind,
    text: SharedString,
}

type Spans = Vec<(Range<usize>, Rgba)>;

/// Synthetic but realistic Rust source, with every 7th line added and every
/// 11th deleted, like a large refactor.
fn make_diff() -> Vec<Line> {
    let src = include_str!("spike_list.rs");
    let lines: Vec<&str> = src.lines().collect();
    (0..LINES)
        .map(|i| Line {
            kind: if i % 7 == 0 {
                Kind::Add
            } else if i % 11 == 0 {
                Kind::Del
            } else {
                Kind::Ctx
            },
            text: lines[i % lines.len()].to_owned().into(),
        })
        .collect()
}

/// Highlight every line. Runs on a background thread.
fn highlight(lines: &[SharedString]) -> Vec<Spans> {
    let ss = SyntaxSet::load_defaults_newlines();
    let ts = ThemeSet::load_defaults();
    let syntax = ss
        .find_syntax_by_extension("rs")
        .unwrap_or_else(|| ss.find_syntax_plain_text());
    let theme = &ts.themes["base16-ocean.dark"];
    let mut h = syntect::easy::HighlightLines::new(syntax, theme);
    lines
        .iter()
        .map(|line| {
            let with_nl = format!("{line}\n");
            let mut spans = Vec::new();
            let mut at = 0;
            if let Ok(regions) = h.highlight_line(&with_nl, &ss) {
                for (style, piece) in regions {
                    let len = piece.len();
                    let end = (at + len).min(line.len());
                    if at < end {
                        spans.push((at..end, color(style)));
                    }
                    at += len;
                }
            }
            spans
        })
        .collect()
}

fn color(s: Style) -> Rgba {
    rgb(((s.foreground.r as u32) << 16) | ((s.foreground.g as u32) << 8) | s.foreground.b as u32)
}

struct SpikeDiff {
    lines: Arc<Vec<Line>>,
    spans: Option<Arc<Vec<Spans>>>,
    highlight_ms: Option<u128>,
    selection: Option<(usize, usize)>,
    dragging: bool,
    scroll: UniformListScrollHandle,
    auto: bool,
    frame: usize,
    frames: Vec<Duration>,
    last: Option<Instant>,
    started: Instant,
}

impl SpikeDiff {
    fn new(cx: &mut Context<Self>, auto: bool) -> Self {
        let lines = Arc::new(make_diff());
        let texts: Vec<SharedString> = lines.iter().map(|l| l.text.clone()).collect();
        let t = Instant::now();
        let task = cx
            .background_executor()
            .spawn(async move { highlight(&texts) });
        cx.spawn(async move |this, cx| {
            let spans = task.await;
            let ms = t.elapsed().as_millis();
            this.update(cx, |this, cx| {
                this.spans = Some(Arc::new(spans));
                this.highlight_ms = Some(ms);
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            lines,
            spans: None,
            highlight_ms: None,
            selection: None,
            dragging: false,
            scroll: UniformListScrollHandle::new(),
            auto,
            frame: 0,
            frames: Vec::with_capacity(FRAMES),
            last: None,
            started: Instant::now(),
        }
    }

    fn select(&mut self, ix: usize, extend: bool, cx: &mut Context<Self>) {
        self.selection = match (self.selection, extend) {
            (Some((anchor, _)), true) => Some((anchor, ix)),
            _ => Some((ix, ix)),
        };
        cx.notify();
    }
}

impl Render for SpikeDiff {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.auto && self.spans.is_some() {
            let now = Instant::now();
            if let Some(last) = self.last {
                self.frames.push(now - last);
            }
            self.last = Some(now);
            self.frame += 1;
            if self.frames.len() >= FRAMES {
                report(&self.frames, self.highlight_ms.unwrap_or(0), self.started);
                cx.quit();
            } else {
                // Scroll and grow a selection every frame: worst case for re-render.
                let top = (self.frame * 9) % (LINES - 60);
                self.scroll.scroll_to_item(top, ScrollStrategy::Top);
                self.selection = Some((top + 5, top + 5 + self.frame % 20));
                window.request_animation_frame();
            }
        }

        let lines = self.lines.clone();
        let spans = self.spans.clone();
        let sel = self.selection.map(|(a, b)| a.min(b)..=a.max(b));
        let entity = cx.entity();
        div()
            .size_full()
            .bg(rgb(0x101A3C))
            .text_color(rgb(0xDDE1EA))
            .font_family("Menlo")
            .text_size(px(12.))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .child(
                uniform_list("diff", LINES, move |range, _window, _cx| {
                    range
                        .map(|ix| {
                            let line = &lines[ix];
                            let picked = sel.as_ref().is_some_and(|s| s.contains(&ix));
                            let bg = match (picked, line.kind) {
                                (true, _) => rgba(0x1E5BFF61),
                                (false, Kind::Add) => rgba(0x22B14C29),
                                (false, Kind::Del) => rgba(0xE21D2D33),
                                (false, Kind::Ctx) => rgba(0x00000000),
                            };
                            let sign = match line.kind {
                                Kind::Add => "+",
                                Kind::Del => "-",
                                Kind::Ctx => " ",
                            };
                            let text = StyledText::new(line.text.clone()).with_highlights(
                                spans
                                    .as_ref()
                                    .map(|s| s[ix].clone())
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(|(r, c)| {
                                        (
                                            r,
                                            HighlightStyle {
                                                color: Some(c.into()),
                                                ..Default::default()
                                            },
                                        )
                                    }),
                            );
                            let down = entity.clone();
                            let moved = entity.clone();
                            div()
                                .id(ix)
                                .h(px(ROW_H))
                                .flex()
                                .bg(bg)
                                .child(
                                    div()
                                        .w(px(52.))
                                        .text_color(rgb(0x8792AE))
                                        .child(format!("{:>6}", ix + 1)),
                                )
                                .child(div().w(px(18.)).child(sign))
                                .child(text)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |e: &MouseDownEvent, _, cx| {
                                        down.update(cx, |this, cx| {
                                            this.dragging = true;
                                            this.select(ix, e.modifiers.shift, cx);
                                        });
                                    },
                                )
                                .on_mouse_move(move |_: &MouseMoveEvent, _, cx| {
                                    moved.update(cx, |this, cx| {
                                        if this.dragging {
                                            this.select(ix, true, cx);
                                        }
                                    });
                                })
                        })
                        .collect::<Vec<_>>()
                })
                .track_scroll(&self.scroll)
                .size_full(),
            )
    }
}

fn report(frames: &[Duration], highlight_ms: u128, started: Instant) {
    let mut ms: Vec<f64> = frames
        .iter()
        .skip(30)
        .map(|d| d.as_secs_f64() * 1000.)
        .collect();
    ms.sort_by(|a, b| a.total_cmp(b));
    let avg = ms.iter().sum::<f64>() / ms.len() as f64;
    let p = |q: f64| ms[((ms.len() - 1) as f64 * q) as usize];
    let rss = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<f64>()
                .ok()
        })
        .map_or(0., |kb| kb / 1024.);
    println!(
        "spike_b lines={LINES} highlight_ms={highlight_ms} frames={} avg_frame_ms={avg:.2} fps={:.1} p95_ms={:.2} p99_ms={:.2} max_ms={:.2} rss_mb={rss:.0} elapsed_s={:.1}",
        ms.len(),
        1000. / avg,
        p(0.95),
        p(0.99),
        p(1.0),
        started.elapsed().as_secs_f64()
    );
}

fn main() {
    let auto = std::env::var_os("SPIKE_INTERACTIVE").is_none();
    application().run(move |cx| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        if let Err(e) = open_window(options, cx, move |_, cx| {
            cx.new(|cx| SpikeDiff::new(cx, auto))
        }) {
            eprintln!("{e:#}");
            cx.quit();
        }
        cx.activate(true);
    });
}
