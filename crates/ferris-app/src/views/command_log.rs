//! The command log drawer, and the run details it shares with the error
//! banner: a failed write's banner shows the same text as its log row.

use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ferris_service::CommandLogEntry;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::fonts;
use crate::format::{now_secs, relative_date};
use crate::theme::{self, Theme, fonts as type_scale};

/// What a run ended with: `None` on success.
pub fn result_text(e: &CommandLogEntry) -> Option<String> {
    match (e.cancelled, e.exit_code) {
        (true, _) => Some("cancelled".to_owned()),
        (false, Some(0)) => None,
        (false, Some(code)) => Some(format!("exit {code}")),
        (false, None) => Some("killed".to_owned()),
    }
}

/// A run's details as plain text: the command, its output, its result.
pub fn details_text(e: &CommandLogEntry) -> String {
    let mut text = format!("$ {}\n", e.command_line);
    text.push_str(&e.output);
    if !e.output.is_empty() && !e.output.ends_with('\n') {
        text.push('\n');
    }
    if let Some(result) = result_text(e) {
        text.push_str(&result);
        text.push('\n');
    }
    text
}

pub fn duration_text(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", d.as_secs_f64())
    }
}

/// A run's details, styled: the same lines as [`details_text`].
pub fn details(t: &Theme, e: &CommandLogEntry) -> Div {
    let output = e.output.trim_end_matches('\n').to_owned();
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .font(fonts::mono())
        .text_size(px(type_scale::SMALL_SIZE))
        .child(
            div()
                .text_color(t.text)
                .child(format!("$ {}", e.command_line)),
        )
        .when(!output.is_empty(), |d| {
            d.children(
                output
                    .lines()
                    .map(|l| div().text_color(t.muted).child(l.to_owned()))
                    .collect::<Vec<_>>(),
            )
        })
        .children(result_text(e).map(|r| div().text_color(t.del_fg).child(r)))
}

/// Identifies a run across reloads of the log.
type Key = (SystemTime, String);

fn key(e: &CommandLogEntry) -> Key {
    (e.started, e.command_line.clone())
}

pub enum CommandLogEvent {
    Close,
}

impl EventEmitter<CommandLogEvent> for CommandLogView {}

pub struct CommandLogView {
    /// Newest first.
    entries: Vec<CommandLogEntry>,
    open: HashSet<Key>,
    scroll: ScrollHandle,
}

impl CommandLogView {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            open: HashSet::new(),
            scroll: ScrollHandle::new(),
        }
    }

    /// The log as the service has it (oldest first).
    pub fn set_entries(&mut self, mut entries: Vec<CommandLogEntry>, cx: &mut Context<Self>) {
        entries.reverse();
        if entries != self.entries {
            self.entries = entries;
            cx.notify();
        }
    }

    /// Open `entry`'s details and scroll it into view.
    pub fn reveal(&mut self, entry: &CommandLogEntry, cx: &mut Context<Self>) {
        self.open.insert(key(entry));
        if let Some(ix) = self.entries.iter().position(|e| key(e) == key(entry)) {
            self.scroll.scroll_to_item(ix);
        }
        cx.notify();
    }

    fn toggle(&mut self, k: Key, cx: &mut Context<Self>) {
        if !self.open.remove(&k) {
            self.open.insert(k);
        }
        cx.notify();
    }
}

impl Render for CommandLogView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let now = now_secs();
        let rows: Vec<AnyElement> = self
            .entries
            .iter()
            .enumerate()
            .map(|(ix, e)| {
                let k = key(e);
                let open = self.open.contains(&k);
                let failed = e.exit_code != Some(0) && !e.cancelled;
                let secs = e
                    .started
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64);
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id(("log-row", ix))
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .pl(px(12.))
                            .pr(px(16.))
                            .border_l_4()
                            .border_color(if failed {
                                t.danger
                            } else {
                                transparent_black().into()
                            })
                            .tab_index(0)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.raised))
                            .active(|s| s.bg(t.rule))
                            // The 4px left bar turns cobalt: the row's ring.
                            .focus_visible(|s| s.border_color(t.cobalt).bg(t.raised))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.toggle(k.clone(), cx)
                            }))
                            .child(
                                div()
                                    .w(px(90.))
                                    .flex_none()
                                    .text_color(t.faint)
                                    .child(relative_date(secs, 0, now)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font(fonts::mono())
                                    .text_size(px(type_scale::SMALL_SIZE))
                                    .text_color(t.text)
                                    .child(e.command_line.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font(fonts::mono())
                                    .text_size(px(type_scale::SMALL_SIZE))
                                    .text_color(t.faint)
                                    .child(duration_text(e.duration)),
                            )
                            .children(result_text(e).map(|r| {
                                div()
                                    .w(px(64.))
                                    .flex_none()
                                    .flex()
                                    .justify_end()
                                    .text_color(if e.cancelled { t.faint } else { t.del_fg })
                                    .child(r)
                            })),
                    )
                    .when(open, |d| {
                        d.child(
                            div()
                                .px(px(14.))
                                .py(px(10.))
                                .ml(px(16.))
                                .bg(t.bg)
                                .child(details(&t, e)),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        let count = self.entries.len();
        div()
            .h(px(240.))
            .flex_none()
            .flex()
            .flex_col()
            .bg(t.panel)
            .border_t_1()
            .border_color(t.rule)
            .child(
                div()
                    .h(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(16.))
                    .border_b_1()
                    .border_color(t.rule)
                    .child(
                        div()
                            .font(fonts::heading())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.faint)
                            .child("COMMAND LOG"),
                    )
                    .child(
                        div()
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.link)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(count.to_string()),
                    )
                    .child(div().flex_1())
                    .child(
                        crate::widgets::controls::focus_ring(div().id("close-log"), &t)
                            .px(px(6.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .rounded(crate::theme::metrics::RADIUS)
                            .text_color(t.muted)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.raised))
                            .active(|s| s.bg(t.rule))
                            .child("Close")
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                cx.emit(CommandLogEvent::Close)
                            })),
                    ),
            )
            .child(
                div()
                    .id("log-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .when(count == 0, |d| {
                        d.flex()
                            .items_center()
                            .justify_center()
                            .text_color(t.muted)
                            .child("No git commands yet")
                    })
                    .children(rows)
                    .child(crate::widgets::controls::scrollbar(&t, &self.scroll)),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use ferris_service::CommandLogEntry;

    use super::{details_text, duration_text, result_text};

    fn entry(exit: Option<i32>, output: &str) -> CommandLogEntry {
        CommandLogEntry {
            started: SystemTime::UNIX_EPOCH,
            command_line: "git commit -F -".into(),
            duration: Duration::from_millis(40),
            exit_code: exit,
            cancelled: false,
            output: output.into(),
            thread: None,
        }
    }

    #[test]
    fn details_are_command_output_and_result() {
        assert_eq!(
            details_text(&entry(Some(1), "lint: 2 problems")),
            "$ git commit -F -\nlint: 2 problems\nexit 1\n"
        );
        assert_eq!(details_text(&entry(Some(0), "")), "$ git commit -F -\n");
        assert_eq!(result_text(&entry(None, "")).as_deref(), Some("killed"));
        let mut cancelled = entry(None, "");
        cancelled.cancelled = true;
        assert_eq!(result_text(&cancelled).as_deref(), Some("cancelled"));
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration_text(Duration::from_millis(120)), "120 ms");
        assert_eq!(duration_text(Duration::from_millis(1400)), "1.4 s");
    }
}
