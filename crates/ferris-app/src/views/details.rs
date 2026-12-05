//! The commit details pane: message, metadata, clickable parents and the
//! changed-file list.

use std::rc::Rc;

use ferris_core::{ChangeKind, CommitDetail, FileChange, FileDiff, Oid};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::fonts;
use crate::format::date_time;
use crate::issue_links::Linker;
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::widgets::virtual_list::{RowRenderer, VirtualList};

/// Width of the details pane; the diff takes the rest.
pub const WIDTH: f32 = 380.;

/// Letter and ink for a change, as the state tags show it.
pub fn tag(kind: &ChangeKind, t: &Theme) -> (&'static str, Rgba) {
    match kind {
        ChangeKind::Added => ("A", t.tags.added),
        ChangeKind::Deleted => ("D", t.tags.deleted),
        ChangeKind::Modified => ("M", t.tags.modified),
        ChangeKind::Renamed { .. } => ("R", t.tags.modified),
        ChangeKind::Copied { .. } => ("C", t.tags.modified),
        ChangeKind::TypeChanged => ("T", t.tags.modified),
    }
}

/// "old → new" for renames and copies, else the path.
pub fn display_path(change: &FileChange) -> String {
    match &change.status {
        ChangeKind::Renamed { from } | ChangeKind::Copied { from } => {
            format!("{} → {}", from.display(), change.path.display())
        }
        _ => change.path.display().to_string(),
    }
}

/// Rows for the changed-file list.
pub fn file_rows(changes: Rc<Vec<FileChange>>) -> RowRenderer {
    Rc::new(move |ix, _selected, _window, cx| {
        let t = theme::current(cx);
        let Some(change) = changes.get(ix) else {
            return div().into_any_element();
        };
        let (letter, ink) = tag(&change.status, &t);
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(8.))
            .child(
                div()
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
                    .child(letter),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font(fonts::mono())
                    .text_size(px(type_scale::SMALL_SIZE))
                    .text_color(t.text)
                    .child(display_path(change)),
            )
            .into_any_element()
    })
}

/// A range diff's files as the changed-file list shows them.
pub fn changes_of(files: &[FileDiff]) -> Vec<FileChange> {
    files
        .iter()
        .filter_map(|f| {
            Some(FileChange {
                path: f.path()?.to_path_buf(),
                status: f.status.clone(),
            })
        })
        .collect()
}

/// One end of a comparison: short id and subject.
pub struct End {
    pub id: Oid,
    pub subject: String,
}

/// The pane while two commits are compared. `files` is `None` until the
/// diff has loaded.
pub fn compare_pane(
    t: &Theme,
    from: &End,
    to: &End,
    files_len: Option<usize>,
    on_clear: impl Fn(&mut Window, &mut App) + 'static,
    files: Entity<VirtualList>,
) -> Div {
    let end = |name: &'static str, e: &End| {
        meta_row(t, name).child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .font(fonts::mono())
                        .text_size(px(type_scale::SMALL_SIZE))
                        .child(e.id.to_hex_with_len(7).to_string()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.muted)
                        .child(e.subject.clone()),
                ),
        )
    };
    div()
        .w(px(WIDTH))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .gap(px(14.))
        .px(px(18.))
        .pt(px(16.))
        .border_r_1()
        .border_color(t.rule)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child("Comparing 2 commits"),
                )
                .child(
                    div()
                        .id("compare-clear")
                        .tab_index(0)
                        .rounded(metrics::RADIUS)
                        .border_2()
                        .border_color(transparent_black())
                        .focus_visible(|st| st.border_color(t.cobalt))
                        .cursor_pointer()
                        .text_size(px(13.))
                        .text_color(t.link)
                        .hover(|st| st.underline())
                        .on_click(move |_, window, cx| on_clear(window, cx))
                        .child("Clear"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(end("From", from))
                .child(end("To", to)),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .pb(px(6.))
                        .font(fonts::heading())
                        .text_size(px(type_scale::SMALL_SIZE))
                        .text_color(t.faint)
                        .child("CHANGED FILES"),
                )
                .map(|d| match files_len {
                    Some(0) => d.child(
                        div()
                            .pt(px(8.))
                            .text_size(px(13.))
                            .text_color(t.muted)
                            .child("These commits have the same files."),
                    ),
                    _ => d.child(div().flex_1().min_h_0().child(files)),
                }),
        )
}

fn label(t: &Theme, text: &'static str) -> Div {
    div().w(px(64.)).flex_none().text_color(t.faint).child(text)
}

fn meta_row(t: &Theme, name: &'static str) -> Div {
    div()
        .flex()
        .items_start()
        .text_size(px(13.))
        .child(label(t, name))
}

/// `text`, with the linker's matches as links that open in the browser.
fn linked(t: &Theme, id: &'static str, text: String, linker: &Linker) -> AnyElement {
    let links = linker.links(&text);
    if links.is_empty() {
        return div().child(text).into_any_element();
    }
    let link: Hsla = t.link.into();
    let style = HighlightStyle {
        color: Some(link),
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(link),
            wavy: false,
        }),
        ..Default::default()
    };
    let ranges: Vec<_> = links.iter().map(|(r, _)| r.clone()).collect();
    let urls: Vec<String> = links.into_iter().map(|(_, u)| u).collect();
    let highlights = ranges
        .iter()
        .map(|r| (r.clone(), style))
        .collect::<Vec<_>>();
    InteractiveText::new(id, StyledText::new(text).with_highlights(highlights))
        .on_click(ranges, move |ix, _, cx| {
            if let Some(url) = urls.get(ix) {
                cx.open_url(url);
            }
        })
        .into_any_element()
}

/// The pane. `parent_in_list` says which parents are in the list (clickable);
/// `on_parent` selects one. Issue references link through `linker`.
/// Room CHANGED FILES always keeps, about five rows.
const FILES_MIN_H: f32 = 160.;

pub fn pane(
    t: &Theme,
    detail: Option<&CommitDetail>,
    parent_in_list: impl Fn(&Oid) -> bool,
    on_parent: impl Fn(Oid, &mut Window, &mut App) + 'static,
    files: Entity<VirtualList>,
    linker: &Linker,
    scroll: &ScrollHandle,
) -> Div {
    let on_parent = Rc::new(on_parent);
    let body = detail.map(|d| {
        let s = &d.summary;
        let rest = d
            .message
            .split_once('\n')
            .map(|(_, r)| r.trim().to_owned())
            .unwrap_or_default();
        let parents = s.parents.iter().map(|p| {
            let short = p.to_hex_with_len(7).to_string();
            let id = *p;
            if parent_in_list(p) {
                let on_parent = on_parent.clone();
                div()
                    .id(SharedString::from(format!("parent-{short}")))
                    .tab_index(0)
                    .rounded(metrics::RADIUS)
                    .border_2()
                    .border_color(transparent_black())
                    .focus_visible(|st| st.border_color(t.cobalt))
                    .cursor_pointer()
                    .text_color(t.link)
                    .hover(|st| st.underline())
                    .on_click(move |_, window, cx| on_parent(id, window, cx))
                    .child(short)
            } else {
                div()
                    .id(SharedString::from(format!("parent-{short}")))
                    .border_2()
                    .border_color(transparent_black())
                    .text_color(t.muted)
                    .tooltip(|window, cx| Tooltip::new("Not in the current list").build(window, cx))
                    .child(short)
            }
        });
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text)
                            .child(linked(t, "detail-summary", s.summary.clone(), linker)),
                    )
                    .when(!rest.is_empty(), |d| {
                        d.child(div().text_color(t.muted).child(linked(
                            t,
                            "detail-body",
                            rest,
                            linker,
                        )))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(meta_row(t, "Author").child(s.author.name.clone()))
                    .child(
                        meta_row(t, "Date")
                            .child(date_time(s.author.time.seconds, s.author.time.offset)),
                    )
                    .child(
                        meta_row(t, "Commit").child(
                            div()
                                .font(fonts::mono())
                                .text_size(px(type_scale::SMALL_SIZE))
                                .child(s.id.to_hex_with_len(7).to_string()),
                        ),
                    )
                    .when(!s.parents.is_empty(), |d| {
                        d.child(
                            meta_row(
                                t,
                                if s.parents.len() > 1 {
                                    "Parents"
                                } else {
                                    "Parent"
                                },
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .font(fonts::mono())
                                    .text_size(px(type_scale::SMALL_SIZE))
                                    .children(parents),
                            ),
                        )
                    }),
            )
    });
    div()
        .w(px(WIDTH))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .gap(px(14.))
        .px(px(18.))
        .pt(px(16.))
        .border_r_1()
        .border_color(t.rule)
        // A long message scrolls on its own instead of pushing the changed
        // files out of the pane.
        .when_some(body, |d, body| {
            d.child(
                div()
                    .id("detail-head")
                    .flex_shrink(1.)
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .child(crate::widgets::controls::scrollbar(t, scroll))
                    .child(body),
            )
        })
        .when(detail.is_some(), |d| {
            d.child(
                div()
                    .flex_1()
                    .min_h(px(FILES_MIN_H))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .pb(px(6.))
                            .font(fonts::heading())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.faint)
                            .child("CHANGED FILES"),
                    )
                    .child(div().flex_1().min_h_0().child(files)),
            )
        })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    // Not `super::*`: gpui_kit's `test` macro would shadow `#[test]`.
    use super::{display_path, file_rows, pane, tag};
    use crate::theme::Theme;
    use crate::widgets::virtual_list::VirtualList;
    use ferris_core::{ChangeKind, CommitDetail, CommitSummary, FileChange, Oid, Signature, Time};
    use gpui_kit::{
        AppContext, Context, Entity, InputEvent, IntoElement, KeyDownEvent, KeyUpEvent, Keystroke,
        Render, TestAppContext, Window,
    };

    fn oid(byte: u8) -> Oid {
        Oid::from_hex(format!("{byte:02x}").repeat(20).as_bytes()).unwrap()
    }

    struct Host {
        detail: CommitDetail,
        files: Entity<VirtualList>,
        clicked: Rc<RefCell<Vec<Oid>>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicked = self.clicked.clone();
            pane(
                &Theme::midnight(),
                Some(&self.detail),
                // The second parent is not in the list: plain text, no button.
                |id| *id == oid(2),
                move |id, _, _| clicked.borrow_mut().push(id),
                self.files.clone(),
                &crate::issue_links::Linker::default(),
                &gpui_kit::ScrollHandle::new(),
            )
        }
    }

    #[gpui_kit::test]
    fn activating_a_parent_link_reports_that_parent(cx: &mut TestAppContext) {
        let sig = Signature {
            name: "A".into(),
            email: "a@example.invalid".into(),
            time: Time {
                seconds: 0,
                offset: 0,
            },
        };
        let detail = CommitDetail {
            summary: CommitSummary {
                id: oid(1),
                parents: [oid(2), oid(3)].into_iter().collect(),
                author: sig.clone(),
                committer: sig,
                summary: "Merge".into(),
            },
            message: "Merge\n".into(),
            changes: vec![],
        };
        let clicked = Rc::new(RefCell::new(Vec::new()));
        let sink = clicked.clone();
        let (_host, cx) = cx.add_window_view(|_, cx| Host {
            detail,
            files: cx.new(|cx| VirtualList::new("files", file_rows(Rc::default()), cx)),
            clicked: sink,
        });
        // Tab order reaches the one parent that is a link; Enter clicks it.
        // GPUI clicks on key-up, and only an element focused when it was
        // painted listens, so redraw after moving focus.
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        let enter = Keystroke::parse("enter").unwrap();
        cx.update(|window, cx| {
            window.dispatch_event(
                KeyDownEvent {
                    keystroke: enter.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(KeyUpEvent { keystroke: enter }.to_platform_input(), cx);
        });
        assert_eq!(*clicked.borrow(), vec![oid(2)]);
    }

    #[test]
    fn tags_and_rename_paths() {
        let t = Theme::midnight();
        assert_eq!(tag(&ChangeKind::Added, &t).0, "A");
        assert_eq!(tag(&ChangeKind::Renamed { from: "a".into() }, &t).0, "R");
        let rename = FileChange {
            path: "new.txt".into(),
            status: ChangeKind::Renamed {
                from: "old.txt".into(),
            },
        };
        assert_eq!(display_path(&rename), "old.txt → new.txt");
    }
}
