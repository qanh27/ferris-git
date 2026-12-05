//! File history (Log Selected…): the commits that changed one file,
//! following it back through renames, and its diff in the selected one.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use ferris_core::{CommitSummary, DiffSpec, FileCommit, FileDiff, Oid, Result};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::fonts;
use crate::format::{now_secs, relative_date};
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::views::diff_view::{BlobReader, DiffView};
use crate::widgets::virtual_list::{ListEvent, RowRenderer, VirtualList};

pub type LogReader = Arc<dyn Fn(&Path) -> Result<Vec<FileCommit>> + Send + Sync>;
pub type DiffReader = Arc<dyn Fn(&DiffSpec) -> Result<Vec<FileDiff>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileHistoryEvent {
    /// Back to the screen it was opened from.
    Back,
    /// Show this commit in History.
    ShowCommit(Oid),
    /// A read failed; for the error banner.
    Failed(String),
}

impl EventEmitter<FileHistoryEvent> for FileHistoryView {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Load {
    Reading,
    Read(Rc<Vec<FileCommit>>),
    Failed,
}

pub struct FileHistoryView {
    path: PathBuf,
    load: Load,
    list: Entity<VirtualList>,
    diff: Entity<DiffView>,
    read_log: LogReader,
    read_diff: DiffReader,
    /// Replacing a read drops (cancels) the older one, so a slow read can't
    /// land over a newer one.
    log_read: Task<()>,
    diff_read: Task<()>,
    _subs: Subscription,
}

impl FileHistoryView {
    pub fn new(
        read_log: LogReader,
        read_diff: DiffReader,
        read_blob: BlobReader,
        cx: &mut Context<Self>,
    ) -> Self {
        let list = cx.new(|cx| VirtualList::new("file-history", rows(Rc::default()), cx));
        let subs = cx.subscribe(
            &list,
            |this: &mut Self, _, event: &ListEvent, cx| match event {
                ListEvent::Selected(ix) => this.show(*ix, cx),
                ListEvent::Activated(ix) => {
                    if let Some(c) = this.commits().get(*ix) {
                        cx.emit(FileHistoryEvent::ShowCommit(c.summary.id));
                    }
                }
                ListEvent::Extend(_) => {}
            },
        );
        Self {
            path: PathBuf::new(),
            load: Load::Reading,
            list,
            diff: cx.new(|cx| DiffView::new(read_blob, cx)),
            read_log,
            read_diff,
            log_read: Task::ready(()),
            diff_read: Task::ready(()),
            _subs: subs,
        }
    }

    pub fn list_focus(&self, cx: &App) -> FocusHandle {
        self.list.read(cx).focus_handle(cx)
    }

    fn commits(&self) -> &[FileCommit] {
        match &self.load {
            Load::Read(commits) => commits,
            _ => &[],
        }
    }

    /// Read `path`'s history (a path in the working tree, or in a commit).
    pub fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.path = path.clone();
        self.load = Load::Reading;
        // A diff still loading for the previous file must not land here.
        self.diff_read = Task::ready(());
        self.list.update(cx, |l, cx| l.set_len(0, cx));
        self.diff.update(cx, |d, cx| d.set_file(None, cx));
        let read = self.read_log.clone();
        let job = cx.background_executor().spawn(async move { read(&path) });
        self.log_read = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| this.loaded(result, cx)).ok();
        });
        cx.notify();
    }

    fn loaded(&mut self, result: Result<Vec<FileCommit>>, cx: &mut Context<Self>) {
        match result {
            Ok(commits) => {
                let commits = Rc::new(commits);
                let len = commits.len();
                self.load = Load::Read(commits.clone());
                self.list.update(cx, |l, cx| {
                    l.set_renderer(rows(commits), cx);
                    l.set_len(len, cx);
                    if len > 0 {
                        l.select(0, cx);
                    }
                });
            }
            Err(err) => {
                tracing::warn!("file history failed: {err}");
                self.load = Load::Failed;
                cx.emit(FileHistoryEvent::Failed(format!(
                    "Couldn't read the history of {}: {err}",
                    self.path.display()
                )));
            }
        }
        cx.notify();
    }

    /// The file's diff in commit `ix`.
    fn show(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(commit) = self.commits().get(ix).cloned() else {
            return;
        };
        let read = self.read_diff.clone();
        let spec = DiffSpec::Commit(commit.summary.id);
        let job = cx.background_executor().spawn(async move { read(&spec) });
        self.diff_read = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| match result {
                Ok(files) => {
                    let file = files
                        .into_iter()
                        .find(|f| f.path() == Some(&commit.path))
                        .map(Arc::new);
                    this.diff.update(cx, |d, cx| d.set_file(file, cx));
                }
                Err(err) => cx.emit(FileHistoryEvent::Failed(format!(
                    "Couldn't read the diff of {}: {err}",
                    commit.summary.id.to_hex_with_len(7)
                ))),
            })
            .ok();
        });
    }

    fn view_bar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        div()
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(16.))
            .border_b_1()
            .border_color(t.rule)
            .child(div().flex_none().text_color(t.muted).child("History of"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font(fonts::mono())
                    .text_size(px(type_scale::SMALL_SIZE))
                    .text_color(t.text)
                    .child(self.path.display().to_string()),
            )
            .child(
                div()
                    .id("file-history-back")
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
                    .on_click(
                        cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FileHistoryEvent::Back)),
                    ),
            )
    }
}

/// The empty-list line for each state; `None` when there are rows.
fn notice(load: &Load, path: &Path) -> Option<String> {
    match load {
        Load::Reading => Some("Reading history…".to_owned()),
        Load::Failed => Some("Couldn't read this file's history.".to_owned()),
        Load::Read(c) if c.is_empty() => Some(format!("No commits changed {}.", path.display())),
        Load::Read(_) => None,
    }
}

fn rows(commits: Rc<Vec<FileCommit>>) -> RowRenderer {
    let now = now_secs();
    Rc::new(move |ix, _selected, _window, cx| {
        let t = theme::current(cx);
        let Some(c) = commits.get(ix) else {
            return div().into_any_element();
        };
        let (letter, ink) = crate::views::details::tag(&c.change, &t);
        // The name the file had in this commit, when it isn't the one asked
        // about (newest first, so the first row has the current name).
        let was = commits
            .first()
            .filter(|newest| newest.path != c.path)
            .map(|_| format!("was {}", c.path.display()));
        let tag = div()
            .size(px(18.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::PILL_RADIUS)
            .border_1()
            .border_color(ink)
            .text_color(ink)
            .text_size(px(11.))
            .font_weight(FontWeight::BOLD)
            .child(letter);
        commit_row(&t, &c.summary, Some(tag), was, now).into_any_element()
    })
}

/// A commit as one list row: an optional lead (a change tag), the short id,
/// the summary and a `note` after it, then the author and date.
pub fn commit_row(
    t: &Theme,
    summary: &CommitSummary,
    lead: Option<Div>,
    note: Option<String>,
    now: i64,
) -> Div {
    let author = &summary.author;
    div()
        .size_full()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(16.))
        .children(lead)
        .child(
            div()
                .flex_none()
                .font(fonts::mono())
                .text_size(px(type_scale::SMALL_SIZE))
                .text_color(t.muted)
                .child(summary.id.to_hex_with_len(7).to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .gap(px(8.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text)
                        .child(summary.summary.clone()),
                )
                .children(note.map(|note| {
                    div()
                        .flex_none()
                        .font(fonts::mono())
                        .text_size(px(type_scale::SMALL_SIZE))
                        .text_color(t.faint)
                        .child(note)
                })),
        )
        .child(
            div()
                .flex_none()
                .text_color(t.muted)
                .child(author.name.clone()),
        )
        .child(
            div()
                .flex_none()
                .w(px(96.))
                .text_right()
                .text_color(t.faint)
                .child(relative_date(author.time.seconds, author.time.offset, now)),
        )
}

impl Render for FileHistoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let notice = notice(&self.load, &self.path);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    cx.emit(FileHistoryEvent::Back);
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
                    .when(matches!(&self.load, Load::Read(c) if !c.is_empty()), |d| {
                        d.child(self.list.clone())
                    }),
            )
            .when(matches!(&self.load, Load::Read(c) if !c.is_empty()), |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .border_t_1()
                        .border_color(t.rule)
                        .child(self.diff.clone()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Load, notice};
    use std::path::Path;
    use std::rc::Rc;

    #[test]
    fn each_state_says_what_is_happening() {
        let path = Path::new("src/a.rs");
        assert_eq!(notice(&Load::Reading, path).unwrap(), "Reading history…");
        assert_eq!(
            notice(&Load::Read(Rc::default()), path).unwrap(),
            "No commits changed src/a.rs."
        );
        assert_eq!(
            notice(&Load::Failed, path).unwrap(),
            "Couldn't read this file's history."
        );
    }
}
