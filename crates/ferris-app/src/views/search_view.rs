//! Search: commits on every branch matching a message, author, id, path or
//! content.

use std::rc::Rc;
use std::sync::Arc;

use ferris_core::{CommitSummary, Oid, Result, SearchMode};
use ferris_service::SEARCH_LIMIT;
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::format::now_secs;
use crate::theme::{self, Theme};
use crate::views::commit_form::CommitForm;
use crate::views::file_history::commit_row;
use crate::widgets::controls::segment;
use crate::widgets::virtual_list::{ListEvent, RowRenderer, VirtualList};

pub type SearchReader = Arc<dyn Fn(SearchMode, &str) -> Result<Vec<CommitSummary>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchEvent {
    ShowCommit(Oid),
    Failed(String),
}

impl EventEmitter<SearchEvent> for SearchView {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Load {
    Idle,
    Searching,
    Found {
        commits: Rc<Vec<CommitSummary>>,
        /// More matched than are shown.
        cut: bool,
    },
}

const MODES: [(SearchMode, &str, &str, &str); 5] = [
    (
        SearchMode::Message,
        "search-message",
        "Message",
        "Words in the message",
    ),
    (
        SearchMode::Author,
        "search-author",
        "Author",
        "Name or email",
    ),
    (
        SearchMode::Commit,
        "search-commit",
        "Commit ID",
        "Commit ID or the start of one",
    ),
    (
        SearchMode::Path,
        "search-path",
        "File",
        "A path, a folder or a pattern like *.rs",
    ),
    (
        SearchMode::Content,
        "search-content",
        "Content",
        "Text a commit added or removed",
    ),
];

pub struct SearchView {
    mode: SearchMode,
    input: Entity<InputState>,
    load: Load,
    list: Entity<VirtualList>,
    read: SearchReader,
    /// Replacing it drops (cancels) an older search.
    searching: Task<()>,
    _subs: [Subscription; 2],
}

impl SearchView {
    pub fn new(read: SearchReader, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(MODES[0].3));
        let list = cx.new(|cx| VirtualList::new("search-results", rows(Rc::default()), cx));
        let subs = [
            cx.subscribe(&input, |this: &mut Self, _, e: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = e {
                    this.search(cx);
                }
            }),
            cx.subscribe(&list, |this: &mut Self, _, e: &ListEvent, cx| {
                if let ListEvent::Activated(ix) = e
                    && let Load::Found { commits, .. } = &this.load
                    && let Some(c) = commits.get(*ix)
                {
                    cx.emit(SearchEvent::ShowCommit(c.id));
                }
            }),
        ];
        Self {
            mode: SearchMode::Message,
            input,
            load: Load::Idle,
            list,
            read,
            searching: Task::ready(()),
            _subs: subs,
        }
    }

    /// The search field, to focus when the screen shows.
    pub fn input(&self) -> Entity<InputState> {
        self.input.clone()
    }

    /// Put `text` in the field and search for it.
    pub fn search_for(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.set_value(text, window, cx));
        self.search(cx);
    }

    fn set_mode(&mut self, mode: SearchMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        let placeholder = MODES.iter().find(|m| m.0 == mode).map_or("", |m| m.3);
        self.input
            .update(cx, |i, cx| i.set_placeholder(placeholder, window, cx));
        if !self.input.read(cx).value().trim().is_empty() {
            self.search(cx);
        }
        cx.notify();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().to_string();
        if text.trim().is_empty() {
            self.load = Load::Idle;
            self.searching = Task::ready(());
            cx.notify();
            return;
        }
        self.load = Load::Searching;
        let (read, mode) = (self.read.clone(), self.mode);
        let job = cx
            .background_executor()
            .spawn(async move { read(mode, &text) });
        self.searching = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| this.found(result, cx)).ok();
        });
        cx.notify();
    }

    fn found(&mut self, result: Result<Vec<CommitSummary>>, cx: &mut Context<Self>) {
        match result {
            Ok(mut commits) => {
                let cut = commits.len() > SEARCH_LIMIT;
                commits.truncate(SEARCH_LIMIT);
                let commits = Rc::new(commits);
                let len = commits.len();
                self.list.update(cx, |l, cx| {
                    l.set_renderer(rows(commits.clone()), cx);
                    l.set_len(len, cx);
                });
                self.load = Load::Found { commits, cut };
            }
            Err(err) => {
                tracing::warn!("search failed: {err}");
                self.load = Load::Idle;
                cx.emit(SearchEvent::Failed(format!("Couldn't search: {err}")));
            }
        }
        cx.notify();
    }

    fn view_bar(&self, t: &Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let style = CommitForm::style(t);
        self.input.update(cx, |s, _| s.set_editor_style(style));
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        div()
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .border_b_1()
            .border_color(t.rule)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .children(MODES.iter().map(|&(mode, id, label, _)| {
                        segment(t, id, label, self.mode == mode).on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| this.set_mode(mode, window, cx),
                        ))
                    })),
            )
            .child(
                CommitForm::field(t, focused)
                    .flex_1()
                    .min_w_0()
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(Input::new(&self.input))),
            )
    }
}

/// The centred line for each state; `None` when results show.
fn notice(load: &Load) -> Option<&'static str> {
    match load {
        Load::Idle => Some("Search every branch's commits."),
        Load::Searching => Some("Searching…"),
        Load::Found { commits, .. } if commits.is_empty() => Some("No commits match."),
        Load::Found { .. } => None,
    }
}

fn rows(commits: Rc<Vec<CommitSummary>>) -> RowRenderer {
    let now = now_secs();
    Rc::new(move |ix, _selected, _window, cx| {
        let t = theme::current(cx);
        match commits.get(ix) {
            Some(c) => commit_row(&t, c, None, None, now).into_any_element(),
            None => div().into_any_element(),
        }
    })
}

impl Render for SearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let notice = notice(&self.load);
        let cut = matches!(self.load, Load::Found { cut: true, .. });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.view_bar(&t, window, cx))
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
            .when(cut, |d| {
                d.child(
                    div()
                        .h(px(32.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .px(px(16.))
                        .border_t_1()
                        .border_color(t.rule)
                        .text_color(t.faint)
                        .child(format!(
                            "Showing the first {SEARCH_LIMIT}. Narrow the search to see more."
                        )),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Load, notice};
    use std::rc::Rc;

    #[test]
    fn each_state_says_what_is_happening() {
        assert_eq!(notice(&Load::Idle), Some("Search every branch's commits."));
        assert_eq!(notice(&Load::Searching), Some("Searching…"));
        assert_eq!(
            notice(&Load::Found {
                commits: Rc::default(),
                cut: false
            }),
            Some("No commits match.")
        );
    }
}
