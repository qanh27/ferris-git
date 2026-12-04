//! Dev aid: render the main window to a PNG and quit.
//!
//! `FERRIS_SNAPSHOT=/tmp/shot.png cargo run -p ferris-app --features snapshot`
//! Works without screen-recording permission because it renders GPUI's scene
//! offscreen. Used to check UI work by eye.
//!
//! `FERRIS_SNAPSHOT_SELECT=3` selects that history row halfway through the
//! wait, so the details pane shows in the shot.
//!
//! `FERRIS_SNAPSHOT_KEYS="cmd-1 tab tab"` types those keystrokes (one per
//! frame, as real key events, so focus rings show) halfway through the wait.
//! Snapshot runs don't bring the app to the front, so they can run while
//! someone is using the Mac.
//!
//! `FERRIS_OPEN_BENCH=1` selects that history row once loaded, then prints
//! frame times for the next 300 frames (the diff loading and highlighting).
//!
//! `FERRIS_SCROLL_BENCH=900` instead moves the history selection 7 rows per
//! frame (a fast fling) for that many frames and prints frame times. Keep the
//! window in front: macOS throttles background windows.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::{InputEvent, KeyDownEvent, KeyUpEvent, Keystroke, Window};

use crate::actions::SelectNext;

/// If `FERRIS_SNAPSHOT` is set, save the window after it has settled, then quit.
/// `FERRIS_SCREEN=settings`: snapshot the Settings window instead.
pub fn settings_screen() -> bool {
    std::env::var("FERRIS_SCREEN").as_deref() == Ok("settings")
}

pub fn schedule(window: &mut Window) {
    if let Some(frames) = std::env::var("FERRIS_SCROLL_BENCH")
        .ok()
        .and_then(|f| f.parse().ok())
    {
        // Let the history load first.
        settle(window, 120, move |window| {
            scroll_frame(window, frames, Vec::new(), None)
        });
        return;
    }
    if let Some(row) = std::env::var("FERRIS_OPEN_BENCH")
        .ok()
        .and_then(|r| r.parse::<usize>().ok())
    {
        settle(window, 120, move |window| {
            window.on_next_frame(move |window, cx| {
                for _ in 0..=row {
                    window.dispatch_action(Box::new(SelectNext), cx);
                }
                // No moves: just time frames while the diff opens.
                idle_frames(window, 300, Vec::new(), Some(Instant::now()));
            });
        });
        return;
    }
    let Some(path) = std::env::var_os("FERRIS_SNAPSHOT").map(PathBuf::from) else {
        return;
    };
    // Wait for fonts, layout and background loads to settle.
    // FERRIS_SNAPSHOT_FRAMES raises the wait for slower loads (default 3).
    let frames = std::env::var("FERRIS_SNAPSHOT_FRAMES")
        .ok()
        .and_then(|f| f.parse().ok())
        .unwrap_or(3);
    if let Some(row) = std::env::var("FERRIS_SNAPSHOT_SELECT")
        .ok()
        .and_then(|r| r.parse::<usize>().ok())
    {
        let half = frames / 2;
        settle(window, half, move |window| {
            window.on_next_frame(move |window, cx| {
                // The first SelectNext selects row 0.
                for _ in 0..=row {
                    window.dispatch_action(Box::new(SelectNext), cx);
                }
                wait_frames(window, frames - half, path);
            });
        });
        return;
    }
    if let Ok(spec) = std::env::var("FERRIS_SNAPSHOT_KEYS") {
        // Keystroke::parse wants 'static text; this runs once per snapshot.
        let spec: &'static str = Box::leak(spec.into_boxed_str());
        let mut keys = Vec::new();
        for k in spec.split_whitespace() {
            match Keystroke::parse(k) {
                Ok(key) => keys.push(key),
                Err(err) => eprintln!("FERRIS_SNAPSHOT_KEYS: can't read {k}: {err}"),
            }
        }
        let half = frames / 2;
        settle(window, half, move |window| {
            type_keys(window, keys, frames - half, path)
        });
        return;
    }
    wait_frames(window, frames, path);
}

/// Each key on its own frame: GPUI clicks on key-up only for an element that
/// was focused when last painted.
fn type_keys(window: &mut Window, mut keys: Vec<Keystroke>, frames: u32, path: PathBuf) {
    window.refresh();
    window.on_next_frame(move |window, cx| {
        if keys.is_empty() {
            wait_frames(window, frames, path);
            return;
        }
        let key = keys.remove(0);
        window.dispatch_event(
            KeyDownEvent {
                keystroke: key.clone(),
                is_held: false,
                prefer_character_input: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(KeyUpEvent { keystroke: key }.to_platform_input(), cx);
        type_keys(window, keys, frames, path);
    });
}

fn wait_frames(window: &mut Window, remaining: u32, path: PathBuf) {
    // on_next_frame schedules a frame itself; request_animation_frame may only
    // be called while painting.
    window.refresh();
    window.on_next_frame(move |window, cx| {
        if remaining > 0 {
            wait_frames(window, remaining - 1, path);
            return;
        }
        match window.render_to_image() {
            Ok(image) => match image.save(&path) {
                Ok(()) => eprintln!("snapshot saved to {}", path.display()),
                Err(err) => eprintln!("failed to save snapshot: {err}"),
            },
            Err(err) => eprintln!("failed to render snapshot: {err:#}"),
        }
        cx.quit();
    });
}

fn settle(window: &mut Window, frames: u32, then: impl FnOnce(&mut Window) + 'static) {
    window.refresh();
    window.on_next_frame(move |window, _| {
        if frames == 0 {
            then(window);
        } else {
            settle(window, frames - 1, then);
        }
    });
}

fn scroll_frame(window: &mut Window, left: usize, mut gaps: Vec<Duration>, last: Option<Instant>) {
    window.refresh();
    window.on_next_frame(move |window, cx| {
        let now = Instant::now();
        if let Some(last) = last {
            gaps.push(now - last);
        }
        if left == 0 {
            report(&mut gaps);
            cx.quit();
            return;
        }
        for _ in 0..7 {
            window.dispatch_action(Box::new(SelectNext), cx);
        }
        scroll_frame(window, left - 1, gaps, Some(now));
    });
}

fn report(gaps: &mut [Duration]) {
    let slow: Vec<(usize, u128)> = gaps
        .iter()
        .enumerate()
        .filter(|(_, d)| d.as_millis() > 50)
        .map(|(i, d)| (i, d.as_millis()))
        .collect();
    eprintln!("frames over 50 ms (index, ms): {slow:?}");
    gaps.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let pick = |q: f64| ms(gaps[((gaps.len() - 1) as f64 * q) as usize]);
    let mean = gaps.iter().map(|d| ms(*d)).sum::<f64>() / gaps.len().max(1) as f64;
    eprintln!(
        "scroll frames={} fps={:.1} p50_ms={:.1} p95_ms={:.1} p99_ms={:.1} max_ms={:.1}",
        gaps.len(),
        1e3 / mean,
        pick(0.5),
        pick(0.95),
        pick(0.99),
        pick(1.0)
    );
}

fn idle_frames(window: &mut Window, left: usize, mut gaps: Vec<Duration>, last: Option<Instant>) {
    window.refresh();
    window.on_next_frame(move |window, cx| {
        let now = Instant::now();
        if let Some(last) = last {
            gaps.push(now - last);
        }
        if left == 0 {
            report(&mut gaps);
            cx.quit();
            return;
        }
        idle_frames(window, left - 1, gaps, Some(now));
    });
}
