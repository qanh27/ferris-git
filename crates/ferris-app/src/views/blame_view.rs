//! Blame (Annotate Selected…): who last changed each line of a file.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use ferris_core::{Blame, Oid, Result};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{BlameFile, CopyText, ShowCommit};
use crate::fonts;
use crate::format::{now_secs, relative_date};
use crate::menus::side_menu::{Entry, disabled_if, item};
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::widgets::virtual_list::{ListEvent, RowMenu, RowRenderer, VirtualList};

pub type BlameReader = Arc<dyn Fn(&Path, Option<Oid>) -> Result<Blame> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlameEvent {
    Back,
    ShowCommit(Oid),
    Failed(String),
}

impl EventEmitter<BlameEvent> for BlameView {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Load {
    Reading,
    Read(Rc<Blame>),
    Failed,
}

pub struct BlameView {
    path: PathBuf,
    rev: Option<Oid>,
    load: Load,
    list: Entity<VirtualList>,
    read: BlameReader,
    /// Replacing it drops (cancels) an older read.
    reading: Task<()>,
    _subs: Subscription,
}

const GUTTER: f32 = 260.;

impl BlameView {
    pub fn new(read: BlameReader, cx: &mut Context<Self>) -> Self {
        let this = cx.weak_entity();
        let menu: RowMenu = Rc::new(move |ix, cx: &App| {
            this.upgrade()
                .map(|v| v.read(cx).menu_for(ix))
                .unwrap_or_default()
        });
        let list = cx.new(|cx| VirtualList::new("blame", rows(Rc::default()), cx).with_menu(menu));
        let subs = cx.subscribe(&list, |this: &mut Self, _, event: &ListEvent, cx| {
            if let ListEvent::Activated(ix) = event
                && let Some(id) = this.commit_of(*ix).filter(|id| !id.is_null())
            {
                cx.emit(BlameEvent::ShowCommit(id));
            }
        });
        Self {
            path: PathBuf::new(),
            rev: None,
            load: Load::Reading,
            list,
            read,
            reading: Task::ready(()),
            _subs: subs,
        }
    }

    pub fn list_focus(&self, cx: &App) -> FocusHandle {
        self.list.read(cx).focus_handle(cx)
    }

    fn blame(&self) -> Option<&Blame> {
        match &self.load {
            Load::Read(b) => Some(b),
            _ => None,
        }
    }

    fn commit_of(&self, ix: usize) -> Option<Oid> {
        let blame = self.blame()?;
        Some(blame.commits.get(blame.lines.get(ix)?.commit)?.id)
    }

    fn menu_for(&self, ix: usize) -> Vec<Entry> {
        self.blame().map(|b| menu(b, ix)).unwrap_or_default()
    }

    /// Blame `path` at `rev` (`None`: the working tree's version).
    pub fn open(&mut self, path: PathBuf, rev: Option<Oid>, cx: &mut Context<Self>) {
        self.path = path.clone();
        self.rev = rev;
        self.load = Load::Reading;
        self.list.update(cx, |l, cx| l.set_len(0, cx));
        let read = self.read.clone();
        let job = cx
            .background_executor()
            .spawn(async move { read(&path, rev) });
        self.reading = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| this.loaded(result, cx)).ok();
        });
        cx.notify();
    }

    fn loaded(&mut self, result: Result<Blame>, cx: &mut Context<Self>) {
        match result {
            Ok(blame) => {
                let blame = Rc::new(blame);
                let len = blame.lines.len();
                self.load = Load::Read(blame.clone());
                self.list.update(cx, |l, cx| {
                    l.set_renderer(rows(blame), cx);
                    l.set_len(len, cx);
                    if len > 0 {
                        l.select(0, cx);
                    }
                });
            }
            Err(err) => {
                tracing::warn!("blame failed: {err}");
                self.load = Load::Failed;
                cx.emit(BlameEvent::Failed(format!(
                    "Couldn't blame {}: {err}",
                    self.path.display()
                )));
            }
        }
        cx.notify();
    }

    fn view_bar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let at = match self.rev {
            Some(id) => format!("at {}", id.to_hex_with_len(7)),
            None => "in the working tree".to_owned(),
        };
        div()
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(16.))
            .border_b_1()
            .border_color(t.rule)
            .child(div().flex_none().text_color(t.muted).child("Blame of"))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font(fonts::mono())
                    .text_size(px(type_scale::SMALL_SIZE))
                    .text_color(t.text)
                    .child(self.path.display().to_string()),
            )
            .child(div().flex_none().text_color(t.muted).child(at))
            .child(div().flex_1())
            .child(
                div()
                    .id("blame-back")
                    .tab_index(0)
                    .h(px(26.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(metrics::RADIUS)
                    .border_2()
                    .border_color(transparent_black())
                    .focus_visible(|s| s.border_color(t.cobalt))
                    .text_color(t.link)
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.raised))
                    .active(|s| s.bg(t.rule))
                    .child("Back")
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(BlameEvent::Back))),
            )
    }
}

/// Row `ix`'s menu: show its commit, blame before it, copy its id.
fn menu(blame: &Blame, ix: usize) -> Vec<Entry> {
    let Some(commit) = blame
        .lines
        .get(ix)
        .and_then(|l| blame.commits.get(l.commit))
    else {
        return Vec::new();
    };
    let committed = !commit.id.is_null();
    let previous = commit.previous.clone().filter(|_| committed);
    vec![
        disabled_if(
            item(
                "Show Commit in History",
                ShowCommit {
                    id: commit.id.to_string(),
                },
            ),
            !committed,
        ),
        disabled_if(
            item(
                "Blame Previous Revision",
                BlameFile {
                    path: previous.as_ref().map(|p| p.1.clone()).unwrap_or_default(),
                    rev: previous
                        .as_ref()
                        .map(|p| p.0.to_string())
                        .unwrap_or_default(),
                },
            ),
            previous.is_none(),
        ),
        Entry::Separator,
        disabled_if(
            item(
                "Copy Commit ID",
                CopyText {
                    text: commit.id.to_string(),
                },
            ),
            !committed,
        ),
    ]
}

fn notice(load: &Load) -> Option<&'static str> {
    match load {
        Load::Reading => Some("Reading blame…"),
        Load::Failed => Some("Couldn't blame this file."),
        Load::Read(_) => None,
    }
}

/// Whether line `ix` starts a run of lines from one commit (its gutter
/// shows the commit).
fn starts_run(blame: &Blame, ix: usize) -> bool {
    ix == 0 || blame.lines.get(ix - 1).map(|l| l.commit) != blame.lines.get(ix).map(|l| l.commit)
}

fn rows(blame: Rc<Blame>) -> RowRenderer {
    let now = now_secs();
    Rc::new(move |ix, _selected, _window, cx| {
        let t = theme::current(cx);
        let Some(line) = blame.lines.get(ix) else {
            return div().into_any_element();
        };
        let Some(commit) = blame.commits.get(line.commit) else {
            return div().into_any_element();
        };
        let first = starts_run(&blame, ix);
        let gutter = div()
            .id(("blame-gutter", ix))
            .w(px(GUTTER))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .border_r_1()
            .border_color(t.rule)
            .when(first && ix > 0, |d| d.border_t_1())
            .when(first, |d| {
                if commit.id.is_null() {
                    return d.child(div().text_color(t.muted).child("Not committed yet"));
                }
                let summary: SharedString = commit.summary.clone().into();
                d.child(
                    div()
                        .flex_none()
                        .text_color(t.muted)
                        .child(commit.id.to_hex_with_len(7).to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text)
                        .child(commit.author.name.clone()),
                )
                .child(div().flex_none().text_color(t.faint).child(relative_date(
                    commit.author.time.seconds,
                    commit.author.time.offset,
                    now,
                )))
                .tooltip(move |window, cx| Tooltip::new(summary.clone()).build(window, cx))
            });
        div()
            .size_full()
            .flex()
            .items_center()
            .font(fonts::mono())
            .text_size(px(type_scale::SMALL_SIZE))
            .child(gutter)
            .child(
                div()
                    .w(px(48.))
                    .flex_none()
                    .pr(px(12.))
                    .text_right()
                    .text_color(t.faint)
                    .child(line.line.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text)
                    .whitespace_nowrap()
                    .child(line.text.replace('\t', "    ")),
            )
            .into_any_element()
    })
}

impl Render for BlameView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let notice = notice(&self.load);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    cx.emit(BlameEvent::Back);
                }
            }))
            .child(self.view_bar(&t, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when_some(notice, |d, notice| {
                        d.items_center()
                            .justify_center()
                            .child(div().text_color(t.muted).child(notice))
                    })
                    .when(notice.is_none(), |d| d.child(self.list.clone())),
            )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it re-imports gpui_kit's `test` macro, which would shadow `#[test]`.
    use super::{BlameFile, Entry, Load, menu, notice, starts_run};
    use ferris_core::{Blame, BlameCommit, BlameLine, Oid, Signature, Time};
    use std::path::PathBuf;

    fn commit(n: u8, previous: Option<u8>) -> BlameCommit {
        let id = |n: u8| Oid::from_hex(format!("{n:040x}").as_bytes()).unwrap();
        BlameCommit {
            id: id(n),
            author: Signature {
                name: "A".into(),
                email: "a@e".into(),
                time: Time {
                    seconds: 0,
                    offset: 0,
                },
            },
            summary: format!("c{n}"),
            path: "now.txt".into(),
            previous: previous.map(|p| (id(p), PathBuf::from("was.txt"))),
        }
    }

    fn blame() -> Blame {
        let line = |commit, line| BlameLine {
            commit,
            line,
            text: String::new(),
        };
        Blame {
            commits: vec![commit(2, Some(1)), commit(0, None), commit(1, None)],
            lines: vec![line(0, 1), line(0, 2), line(1, 3), line(2, 4), line(0, 5)],
        }
    }

    #[test]
    fn a_run_shows_its_commit_once() {
        let b = blame();
        let starts: Vec<bool> = (0..5).map(|ix| starts_run(&b, ix)).collect();
        assert_eq!(starts, [true, false, true, true, true]);
    }

    #[test]
    fn the_previous_revision_follows_renames_and_stops_where_the_file_began() {
        let b = blame();
        let row = |ix: usize| -> Vec<String> {
            menu(&b, ix)
                .into_iter()
                .filter_map(|e| match e {
                    Entry::Item {
                        label, disabled, ..
                    } if disabled => Some(format!("({label})")),
                    Entry::Item { label, .. } => Some(label),
                    Entry::Separator => None,
                })
                .collect()
        };
        assert_eq!(
            row(0),
            [
                "Show Commit in History",
                "Blame Previous Revision",
                "Copy Commit ID"
            ]
        );
        let previous = menu(&b, 0).into_iter().find_map(|e| match e {
            Entry::Item { action, .. } => action.as_any().downcast_ref::<BlameFile>().cloned(),
            Entry::Separator => None,
        });
        assert_eq!(
            previous,
            Some(BlameFile {
                path: "was.txt".into(),
                rev: format!("{:040x}", 1),
            })
        );
        assert_eq!(
            row(2),
            [
                "(Show Commit in History)",
                "(Blame Previous Revision)",
                "(Copy Commit ID)"
            ],
            "not committed yet"
        );
        assert_eq!(
            row(3)[1],
            "(Blame Previous Revision)",
            "where the file began"
        );
    }

    #[test]
    fn each_state_says_what_is_happening() {
        assert_eq!(notice(&Load::Reading), Some("Reading blame…"));
        assert_eq!(notice(&Load::Failed), Some("Couldn't blame this file."));
    }
}
