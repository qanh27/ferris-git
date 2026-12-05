//! The built-in 3-way merge for one conflicted file, in File Status's diff
//! side: each conflict's Mine / Base / Theirs with a choice, and the result.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ferris_core::{MergeRegion, Result};
use ferris_diff::merge::{Take, merged_text, parse_merge};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::fonts;
use crate::theme::{self, Theme, fonts as type_scale};
use crate::widgets::controls::segment;

pub type MergeReader = Arc<dyn Fn(&Path) -> Result<String> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeEvent {
    /// Write this and stage it.
    Save(PathBuf, String),
    Cancel,
    Failed(String),
}

impl EventEmitter<MergeEvent> for MergeView {}

/// Unchanged stretches longer than this collapse.
const COLLAPSE_OVER: usize = 7;
/// Lines kept at each end of a collapsed stretch.
const KEEP: usize = 3;
const LINE_HEIGHT: f32 = 20.;

enum Load {
    Merging,
    Ready {
        regions: Vec<MergeRegion>,
        takes: Vec<Option<Take>>,
    },
}

pub struct MergeView {
    path: PathBuf,
    load: Load,
    _merging: Task<()>,
    scroll: ScrollHandle,
}

/// Swap Mine and Theirs: during a rebase git's "ours" is the branch being
/// rebased onto, so the person's own side is git's "theirs".
fn swapped(regions: Vec<MergeRegion>) -> Vec<MergeRegion> {
    regions
        .into_iter()
        .map(|r| match r {
            MergeRegion::Conflict { mine, base, theirs } => MergeRegion::Conflict {
                mine: theirs,
                base,
                theirs: mine,
            },
            same => same,
        })
        .collect()
}

/// The result as lines, each marked when it comes from an unresolved
/// conflict.
fn result_lines(regions: &[MergeRegion], takes: &[Option<Take>]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut ix = 0;
    for region in regions {
        let (text, open) = match region {
            MergeRegion::Same(_) => (merged_text(std::slice::from_ref(region), &[]), false),
            MergeRegion::Conflict { .. } => {
                let take = takes.get(ix).copied().flatten();
                ix += 1;
                (
                    merged_text(std::slice::from_ref(region), &[take]),
                    take.is_none(),
                )
            }
        };
        out.extend(text.lines().map(|l| (l.to_owned(), open)));
    }
    out
}

/// An unchanged stretch as shown: whole, or its ends around a count.
fn collapsed(text: &str) -> (Vec<&str>, Option<usize>, Vec<&str>) {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= COLLAPSE_OVER {
        return (lines, None, Vec::new());
    }
    let hidden = lines.len() - 2 * KEEP;
    (
        lines[..KEEP].to_vec(),
        Some(hidden),
        lines[lines.len() - KEEP..].to_vec(),
    )
}

impl MergeView {
    pub fn new(path: PathBuf, rebasing: bool, read: MergeReader, cx: &mut Context<Self>) -> Self {
        let lookup = path.clone();
        let job = cx.background_executor().spawn(async move { read(&lookup) });
        let merging = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                let parsed = result.and_then(|text| {
                    parse_merge(&text).ok_or_else(|| ferris_core::GitError::Other {
                        command: "git merge-file".to_owned(),
                        stderr: "the merged file couldn't be read back".to_owned(),
                    })
                });
                match parsed {
                    Ok(regions) => {
                        let regions = if rebasing { swapped(regions) } else { regions };
                        let n = regions
                            .iter()
                            .filter(|r| matches!(r, MergeRegion::Conflict { .. }))
                            .count();
                        this.load = Load::Ready {
                            regions,
                            takes: vec![None; n],
                        };
                    }
                    Err(err) => cx.emit(MergeEvent::Failed(format!(
                        "Couldn't merge {} here: {err}",
                        this.path.display()
                    ))),
                }
                cx.notify();
            })
            .ok();
        });
        Self {
            path,
            load: Load::Merging,
            _merging: merging,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn take(&mut self, ix: usize, take: Take, cx: &mut Context<Self>) {
        if let Load::Ready { takes, .. } = &mut self.load
            && let Some(t) = takes.get_mut(ix)
        {
            *t = Some(take);
            cx.notify();
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if let Load::Ready { regions, takes } = &self.load
            && takes.iter().all(Option::is_some)
        {
            cx.emit(MergeEvent::Save(
                self.path.clone(),
                merged_text(regions, takes),
            ));
        }
    }

    fn code(t: &Theme, lines: &[&str]) -> Div {
        div()
            .font(fonts::mono())
            .text_size(px(12.))
            .text_color(t.text)
            .children(lines.iter().map(|l| {
                div()
                    .h(px(LINE_HEIGHT))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(if l.is_empty() {
                        " ".to_owned()
                    } else {
                        (*l).to_owned()
                    })
            }))
    }

    fn column(
        t: &Theme,
        title: &'static str,
        chosen: bool,
        text: &str,
        empty: &'static str,
    ) -> Div {
        let lines: Vec<&str> = text.lines().collect();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .font(fonts::heading())
                    .text_size(px(type_scale::SMALL_SIZE))
                    .text_color(if chosen { t.add_fg } else { t.faint })
                    .child(title),
            )
            .child(if lines.is_empty() {
                div().text_color(t.faint).child(empty)
            } else {
                Self::code(t, &lines).overflow_hidden()
            })
    }

    fn regions_pane(
        &self,
        t: &Theme,
        regions: &[MergeRegion],
        takes: &[Option<Take>],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let n = takes.len();
        let mut ix = 0;
        let mut children: Vec<AnyElement> = Vec::new();
        for region in regions {
            match region {
                MergeRegion::Same(text) => {
                    let (head, hidden, tail) = collapsed(text);
                    children.push(
                        div()
                            .px(px(16.))
                            .text_color(t.muted)
                            .child(Self::code(t, &head).text_color(t.muted))
                            .children(hidden.map(|h| {
                                div()
                                    .h(px(LINE_HEIGHT))
                                    .text_size(px(12.))
                                    .text_color(t.faint)
                                    .child(format!("… {h} unchanged lines"))
                            }))
                            .child(Self::code(t, &tail).text_color(t.muted))
                            .into_any_element(),
                    );
                }
                MergeRegion::Conflict { mine, base, theirs } => {
                    let i = ix;
                    ix += 1;
                    let chosen = takes.get(i).copied().flatten();
                    let seg = |take: Take, id: &'static str, label: &'static str| {
                        segment(t, (id, i), label, chosen == Some(take)).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| this.take(i, take, cx)),
                        )
                    };
                    children.push(
                        div()
                            .mx(px(12.))
                            .my(px(8.))
                            .p(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .border_1()
                            .border_color(if chosen.is_some() { t.rule } else { t.danger })
                            .rounded(theme::metrics::RADIUS)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.text)
                                            .child(format!("Conflict {} of {n}", i + 1)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .child(seg(Take::Mine, "take-mine", "Take Mine"))
                                            .child(seg(Take::Theirs, "take-theirs", "Take Theirs"))
                                            .child(seg(Take::Both, "take-both", "Take Both")),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(12.))
                                    .child(Self::column(
                                        t,
                                        "MINE",
                                        matches!(chosen, Some(Take::Mine | Take::Both)),
                                        mine,
                                        "Nothing",
                                    ))
                                    .child(Self::column(
                                        t,
                                        "BASE",
                                        false,
                                        base,
                                        "No common version",
                                    ))
                                    .child(Self::column(
                                        t,
                                        "THEIRS",
                                        matches!(chosen, Some(Take::Theirs | Take::Both)),
                                        theirs,
                                        "Nothing",
                                    )),
                            )
                            .into_any_element(),
                    );
                }
            }
        }
        div()
            .id("merge-regions")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .py(px(8.))
            .children(children)
    }
}

impl Render for MergeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let (regions, takes) = match &self.load {
            Load::Merging => {
                return div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(t.muted)
                    .child("Merging…")
                    .into_any_element();
            }
            Load::Ready { regions, takes } => (regions.clone(), takes.clone()),
        };
        let done = takes.iter().filter(|t| t.is_some()).count();
        let ready = done == takes.len();
        let lines = Arc::new(result_lines(&regions, &takes));
        let result = {
            let lines = lines.clone();

            uniform_list("merge-result", lines.len(), move |range, _, _| {
                range
                    .map(|ix| {
                        let (text, open) = &lines[ix];
                        div()
                            .h(px(LINE_HEIGHT))
                            .px(px(16.))
                            .whitespace_nowrap()
                            .when(*open, |d| d.bg(t.del_bg))
                            .child(if text.is_empty() {
                                " ".to_owned()
                            } else {
                                text.clone()
                            })
                    })
                    .collect()
            })
            .flex_1()
            .min_h_0()
            .font(fonts::mono())
            .text_size(px(12.))
            .text_color(t.text)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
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
                            .min_w_0()
                            .truncate()
                            .font(fonts::mono())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.text)
                            .child(self.path.display().to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_color(t.muted)
                            .child(format!("{done} of {} conflicts resolved", takes.len())),
                    )
                    .child(
                        crate::widgets::controls::button(&t, "merge-cancel", "Cancel", None)
                            .bg(t.raised)
                            .border_color(t.rule)
                            .text_color(t.text)
                            .on_click(
                                cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(MergeEvent::Cancel)),
                            ),
                    )
                    .child(
                        crate::widgets::controls::button(&t, "merge-save", "Save and Stage", None)
                            .font_weight(FontWeight::SEMIBOLD)
                            .map(|b| {
                                if ready {
                                    b.bg(t.primary_bg).text_color(t.primary_fg)
                                } else {
                                    b.bg(transparent_black())
                                        .border_color(t.rule)
                                        .text_color(t.faint)
                                        .cursor_default()
                                }
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))),
                    ),
            )
            .child(self.regions_pane(&t, &regions, &takes, cx))
            .child(
                div()
                    .h(relative(0.4))
                    .flex_none()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(t.rule)
                    .child(
                        div()
                            .px(px(16.))
                            .py(px(6.))
                            .font(fonts::heading())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.faint)
                            .child("RESULT"),
                    )
                    .child(result),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use ferris_core::MergeRegion::{self, *};
    use ferris_diff::merge::Take;

    use super::{collapsed, result_lines, swapped};

    fn regions() -> Vec<MergeRegion> {
        vec![
            Same("a\n".into()),
            Conflict {
                mine: "m\n".into(),
                base: "b\n".into(),
                theirs: "t\n".into(),
            },
        ]
    }

    #[test]
    fn unresolved_lines_are_marked_in_the_result() {
        let lines = result_lines(&regions(), &[None]);
        assert_eq!(lines[0], ("a".to_owned(), false));
        assert!(lines[1..].iter().all(|(_, open)| *open));
        assert_eq!(lines.len(), 1 + 5, "markers and both sides");
        assert_eq!(
            result_lines(&regions(), &[Some(Take::Theirs)]),
            [("a".to_owned(), false), ("t".to_owned(), false)]
        );
    }

    #[test]
    fn rebasing_swaps_the_sides() {
        assert_eq!(
            swapped(regions())[1],
            Conflict {
                mine: "t\n".into(),
                base: "b\n".into(),
                theirs: "m\n".into()
            }
        );
    }

    #[test]
    fn long_unchanged_stretches_collapse() {
        let short = "1\n2\n3\n";
        assert_eq!(collapsed(short), (vec!["1", "2", "3"], None, vec![]));
        let long: String = (1..=10).map(|i| format!("{i}\n")).collect();
        assert_eq!(
            collapsed(&long),
            (vec!["1", "2", "3"], Some(4), vec!["8", "9", "10"])
        );
    }
}
