//! The banner shown while a merge, rebase, cherry-pick, revert, patch series
//! or bisect is part way, with Continue / Skip / Abort as each allows.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClickEvent, Div, FontWeight, InteractiveElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, transparent_black,
};

use ferris_core::RepoState;
use ferris_service::{Sequence, SequencerAction};

use crate::fonts;
use crate::theme::{Theme, metrics};

/// What the banner says and offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Content {
    /// "Merging", "Rebasing, step 2 of 3".
    pub title: String,
    pub detail: Detail,
    /// `None` for a bisect, which has no buttons.
    pub sequence: Option<Sequence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    Conflicts(usize),
    Ready,
    /// "Finish it in Terminal: git bisect reset".
    Bisect,
}

impl Content {
    /// The part after the title: ", 3 conflicts", ", ready to continue".
    pub fn detail_text(&self) -> String {
        match self.detail {
            Detail::Conflicts(1) => ", 1 conflict".to_owned(),
            Detail::Conflicts(n) => format!(", {n} conflicts"),
            Detail::Ready => ", ready to continue".to_owned(),
            Detail::Bisect => ". Finish it in Terminal:".to_owned(),
        }
    }

    pub fn can_skip(&self) -> bool {
        self.sequence
            .is_some_and(|s| s.allows(SequencerAction::Skip))
    }

    /// Why Continue is off, or `None` when it is on.
    pub fn continue_blocked(&self) -> Option<String> {
        match self.detail {
            Detail::Conflicts(1) => {
                Some("Resolve the conflict first: fix the file, then stage it.".to_owned())
            }
            Detail::Conflicts(n) => Some(format!(
                "Resolve the {n} conflicts first: fix each file, then stage it."
            )),
            _ => None,
        }
    }
}

/// The banner for `state` with `conflicts` unresolved files; `None` when
/// nothing is in progress.
pub fn content(state: RepoState, conflicts: usize) -> Option<Content> {
    let title = match state {
        RepoState::Clean => return None,
        RepoState::Merging => "Merging".to_owned(),
        RepoState::Rebasing { step, total } if step > 0 && total > 0 => {
            format!("Rebasing, step {step} of {total}")
        }
        RepoState::Rebasing { .. } => "Rebasing".to_owned(),
        RepoState::CherryPicking => "Cherry-picking".to_owned(),
        RepoState::Reverting => "Reverting".to_owned(),
        RepoState::ApplyingMailbox => "Applying patches".to_owned(),
        RepoState::Bisecting => {
            return Some(Content {
                title: "Bisecting".to_owned(),
                detail: Detail::Bisect,
                sequence: None,
            });
        }
    };
    Some(Content {
        title,
        detail: if conflicts > 0 {
            Detail::Conflicts(conflicts)
        } else {
            Detail::Ready
        },
        sequence: Sequence::of(state),
    })
}

/// The Abort confirm: question, note, button.
pub fn abort_wording(sequence: Sequence) -> (String, String, &'static str) {
    let (noun, button) = match sequence {
        Sequence::Merge => ("merge", "Abort Merge"),
        Sequence::Rebase => ("rebase", "Abort Rebase"),
        Sequence::CherryPick => ("cherry-pick", "Abort Cherry-pick"),
        Sequence::Revert => ("revert", "Abort Revert"),
        Sequence::Mailbox => ("patches", "Abort Patches"),
    };
    let question = if sequence == Sequence::Mailbox {
        "Abort applying the patches?".to_owned()
    } else {
        format!("Abort the {noun}?")
    };
    let before = if sequence == Sequence::Mailbox {
        "before the patches".to_owned()
    } else {
        format!("before the {noun}")
    };
    (
        question,
        format!(
            "Any conflicts you've fixed are lost, and the branch goes back to where it was {before}."
        ),
        button,
    )
}

pub fn button(
    t: &Theme,
    id: &'static str,
    label: impl Into<gpui_kit::SharedString>,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label.clone())
        .tab_index(0)
        .h(px(28.))
        .px(px(14.))
        .flex()
        .items_center()
        .rounded(metrics::RADIUS)
        .border_2()
        .border_color(transparent_black())
        .focus_visible(|s| s.border_color(t.cobalt))
        .cursor_pointer()
        .child(label)
}

/// The banner element; `on_action` runs for a pressed button.
pub fn op_banner(
    t: &Theme,
    content: &Content,
    on_action: impl Fn(SequencerAction, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let secondary = |id, label| {
        button(t, id, label)
            .bg(t.panel)
            .border_color(t.rule)
            .text_color(t.text)
            .hover(|s| s.bg(t.rule))
    };
    let press = |action: SequencerAction| {
        let on_action = on_action.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| on_action(action, window, cx)
    };
    let detail_color = match content.detail {
        Detail::Conflicts(_) => t.del_fg,
        Detail::Ready | Detail::Bisect => t.muted,
    };
    let blocked = content.continue_blocked();
    let row = div()
        .h(px(40.))
        .px(px(14.))
        .flex()
        .items_center()
        .gap(px(8.))
        .bg(t.raised)
        .border_l_4()
        .border_color(t.cobalt)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .text_color(t.text)
                        .child(content.title.clone()),
                )
                .child(
                    div()
                        .ml(px(-6.))
                        .text_color(detail_color)
                        .child(content.detail_text()),
                )
                .when(content.detail == Detail::Bisect, |d| {
                    d.child(
                        div()
                            .font(fonts::mono())
                            .text_color(t.text)
                            .child("git bisect reset"),
                    )
                }),
        )
        .when_some(content.sequence, |d, _| {
            d.child(
                secondary("op-abort", "Abort")
                    .text_color(t.danger)
                    .on_click(press(SequencerAction::Abort)),
            )
            .when(content.can_skip(), |d| {
                d.child(secondary("op-skip", "Skip").on_click(press(SequencerAction::Skip)))
            })
            .child(match blocked {
                Some(why) => button(t, "op-continue", "Continue")
                    .bg(t.raised)
                    .border_color(t.rule)
                    .text_color(t.faint)
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_default()
                    // Disabled: skipped by Tab.
                    .tab_stop(false)
                    .tooltip(move |window, cx| Tooltip::new(why.clone()).build(window, cx)),
                None => button(t, "op-continue", "Continue")
                    .bg(t.primary_bg)
                    .text_color(t.primary_fg)
                    .font_weight(FontWeight::SEMIBOLD)
                    .on_click(press(SequencerAction::Continue)),
            })
        });
    // The bottom rule in its own colour (an element has one border colour).
    div()
        .flex_none()
        .border_b_1()
        .border_color(t.rule)
        .child(row)
}

/// After a reset: "Reset main to 3f2a1c9." with Undo and Dismiss.
pub fn reset_strip(
    t: &Theme,
    text: String,
    on_undo: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let row = div()
        .h(px(40.))
        .px(px(14.))
        .flex()
        .items_center()
        .gap(px(8.))
        .bg(t.raised)
        .border_l_4()
        .border_color(t.cobalt)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text)
                .child(text),
        )
        .child(
            button(t, "reset-undo", "Undo")
                .bg(t.panel)
                .border_color(t.rule)
                .text_color(t.text)
                .hover(|s| s.bg(t.rule))
                .on_click(on_undo),
        )
        .child(
            button(t, "reset-dismiss", "Dismiss")
                .px(px(8.))
                .text_color(t.muted)
                .hover(|s| s.bg(t.rule))
                .on_click(on_dismiss),
        );
    div()
        .flex_none()
        .border_b_1()
        .border_color(t.rule)
        .child(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(state: RepoState, conflicts: usize) -> String {
        let c = content(state, conflicts).unwrap();
        format!("{}{}", c.title, c.detail_text())
    }

    #[test]
    fn one_banner_reads_for_every_state() {
        assert_eq!(content(RepoState::Clean, 0), None);
        assert_eq!(line(RepoState::Merging, 3), "Merging, 3 conflicts");
        assert_eq!(line(RepoState::Merging, 0), "Merging, ready to continue");
        assert_eq!(
            line(RepoState::Rebasing { step: 2, total: 3 }, 1),
            "Rebasing, step 2 of 3, 1 conflict"
        );
        assert_eq!(
            line(RepoState::Rebasing { step: 0, total: 0 }, 1),
            "Rebasing, 1 conflict"
        );
        assert_eq!(
            line(RepoState::CherryPicking, 1),
            "Cherry-picking, 1 conflict"
        );
        assert_eq!(
            line(RepoState::Reverting, 0),
            "Reverting, ready to continue"
        );
        assert_eq!(
            line(RepoState::ApplyingMailbox, 0),
            "Applying patches, ready to continue"
        );
        assert_eq!(
            line(RepoState::Bisecting, 0),
            "Bisecting. Finish it in Terminal:"
        );
    }

    #[test]
    fn buttons_follow_the_state() {
        let merge = content(RepoState::Merging, 2).unwrap();
        assert!(!merge.can_skip(), "a merge is one step");
        assert_eq!(
            merge.continue_blocked().as_deref(),
            Some("Resolve the 2 conflicts first: fix each file, then stage it.")
        );
        let pick = content(RepoState::CherryPicking, 0).unwrap();
        assert!(pick.can_skip());
        assert_eq!(pick.continue_blocked(), None);
        let bisect = content(RepoState::Bisecting, 0).unwrap();
        assert_eq!(bisect.sequence, None, "no buttons");
    }

    #[test]
    fn abort_asks_in_the_state_s_words() {
        assert_eq!(
            abort_wording(Sequence::Merge),
            (
                "Abort the merge?".to_owned(),
                "Any conflicts you've fixed are lost, and the branch goes back to where it was before the merge.".to_owned(),
                "Abort Merge"
            )
        );
        assert_eq!(
            abort_wording(Sequence::Mailbox).0,
            "Abort applying the patches?"
        );
        assert_eq!(abort_wording(Sequence::CherryPick).2, "Abort Cherry-pick");
    }
}
