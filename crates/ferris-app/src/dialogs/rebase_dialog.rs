//! Rebase Children Interactively…: the commits after a base, each with what
//! to do with it, in the order they are replayed. Turns into one
//! `GitOp::RebaseInteractive`.

use ferris_core::{Oid, RebaseCommit};
use ferris_service::{GitOp, RebaseAction, RebaseStep};
use gpui_kit::base::input::{Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{CONFIRM_CONTEXT, Cancel, Confirm};
use crate::fonts;
use crate::theme::{self, Theme, metrics};
use crate::views::commit_form::CommitForm;
use crate::widgets::controls::segment;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RebaseDialogEvent {
    Run(GitOp),
    Cancelled,
}

impl EventEmitter<RebaseDialogEvent> for RebaseDialog {}

struct Row {
    commit: RebaseCommit,
    action: RebaseAction,
    /// Made the first time the row is reworded, so its text survives
    /// switching away and back.
    message: Option<Entity<TextareaState>>,
}

/// What is being dragged: a row, by its index when the drag started.
#[derive(Clone)]
struct DraggedRow {
    ix: usize,
    label: SharedString,
}

impl Render for DraggedRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        div()
            .h(metrics::ROW_HEIGHT)
            .px(px(12.))
            .flex()
            .items_center()
            .bg(t.raised)
            .border_1()
            .border_color(t.cobalt)
            .rounded(metrics::RADIUS)
            .text_color(t.text)
            .child(self.label.clone())
    }
}

pub struct RebaseDialog {
    base: Oid,
    branch: String,
    rows: Vec<Row>,
    selected: usize,
    cancel: FocusHandle,
    ok: FocusHandle,
    root: FocusHandle,
    /// Dev aid (snapshot builds): `FERRIS_SNAPSHOT_REBASE` was applied.
    dev_preset: bool,
}

/// Why the plan can't run, or `None` when it can.
fn problem(actions: &[(RebaseAction, bool)], base: Oid) -> Option<String> {
    // Dropped commits don't count: git needs a kept commit to fold into.
    if actions
        .iter()
        .find(|(a, _)| *a != RebaseAction::Drop)
        .is_some_and(|(a, _)| a.folds())
    {
        return Some(
            "The first kept commit can't be squashed or fixed up: there is nothing before it."
                .to_owned(),
        );
    }
    if actions
        .iter()
        .any(|(a, has_message)| *a == RebaseAction::Reword && !has_message)
    {
        return Some("Give each reworded commit a message.".to_owned());
    }
    if actions.iter().all(|(a, _)| *a == RebaseAction::Drop) {
        return Some(format!(
            "Dropping every commit leaves the branch at {}. Use Reset to do that.",
            base.to_hex_with_len(7)
        ));
    }
    None
}

/// Moves `from` to where `to` is, shifting the rows between.
fn move_to<T>(v: &mut [T], from: usize, to: usize) {
    if from < to && to < v.len() {
        v[from..=to].rotate_left(1);
    } else if to < from && from < v.len() {
        v[to..=from].rotate_right(1);
    }
}

/// The action a key sets, as in git's todo (p, r, s, f, e, d).
fn action_for_key(key: &str) -> Option<RebaseAction> {
    Some(match key {
        "p" => RebaseAction::Pick,
        "r" => RebaseAction::Reword,
        "s" => RebaseAction::Squash,
        "f" => RebaseAction::Fixup,
        "e" => RebaseAction::Edit,
        "d" => RebaseAction::Drop,
        _ => return None,
    })
}

impl RebaseDialog {
    pub fn new(
        base: Oid,
        branch: String,
        commits: Vec<RebaseCommit>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            base,
            branch,
            rows: commits
                .into_iter()
                .map(|commit| Row {
                    commit,
                    action: RebaseAction::Pick,
                    message: None,
                })
                .collect(),
            selected: 0,
            cancel: cx.focus_handle().tab_index(0).tab_stop(true),
            ok: cx.focus_handle().tab_index(0).tab_stop(true),
            root: cx.focus_handle(),
            dev_preset: false,
        }
    }

    /// The list, so the arrow and letter keys work at once.
    pub fn initial_focus(&self) -> FocusHandle {
        self.root.clone()
    }

    fn message(&self, row: &Row, cx: &App) -> Option<String> {
        row.message
            .as_ref()
            .map(|m| m.read(cx).value().to_string())
            .filter(|m| !m.trim().is_empty())
    }

    fn current(&self, cx: &App) -> Result<GitOp, String> {
        let actions: Vec<(RebaseAction, bool)> = self
            .rows
            .iter()
            .map(|r| (r.action, self.message(r, cx).is_some()))
            .collect();
        if let Some(why) = problem(&actions, self.base) {
            return Err(why);
        }
        Ok(GitOp::RebaseInteractive {
            base: self.base,
            steps: self
                .rows
                .iter()
                .map(|r| RebaseStep {
                    action: r.action,
                    id: r.commit.summary.id,
                    message: (r.action == RebaseAction::Reword)
                        .then(|| self.message(r, cx))
                        .flatten(),
                })
                .collect(),
        })
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if let Ok(op) = self.current(cx) {
            cx.emit(RebaseDialogEvent::Run(op));
        }
    }

    fn set_action(
        &mut self,
        ix: usize,
        action: RebaseAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.rows.get_mut(ix) else {
            return;
        };
        row.action = action;
        self.selected = ix;
        if action == RebaseAction::Reword {
            let message = row
                .message
                .get_or_insert_with(|| {
                    let text = row.commit.message.clone();
                    cx.new(|cx| {
                        let mut state = TextareaState::new(window, cx).auto_grow(3, 8);
                        state.set_value(text, window, cx);
                        state
                    })
                })
                .clone();
            let focus = message.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn move_row(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        move_to(&mut self.rows, from, to);
        if to < self.rows.len() {
            self.selected = to;
        }
        cx.notify();
    }

    fn editing_text(&self, window: &Window, cx: &App) -> bool {
        self.rows.iter().any(|r| {
            r.message
                .as_ref()
                .is_some_and(|m| m.read(cx).focus_handle(cx).is_focused(window))
        })
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_text(window, cx) || e.keystroke.modifiers.platform {
            return;
        }
        let key = e.keystroke.key.as_str();
        let alt = e.keystroke.modifiers.alt;
        let last = self.rows.len().saturating_sub(1);
        match key {
            "up" if alt && self.selected > 0 => self.move_row(self.selected, self.selected - 1, cx),
            "down" if alt && self.selected < last => {
                self.move_row(self.selected, self.selected + 1, cx)
            }
            "up" => {
                self.selected = self.selected.saturating_sub(1);
                cx.notify();
            }
            "down" => {
                self.selected = (self.selected + 1).min(last);
                cx.notify();
            }
            _ => match action_for_key(key) {
                Some(action) if !alt && !e.keystroke.modifiers.control => {
                    self.set_action(self.selected, action, window, cx)
                }
                _ => return,
            },
        }
        cx.stop_propagation();
    }

    fn row(&self, t: &Theme, ix: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[ix];
        let action = row.action;
        let dropped = action == RebaseAction::Drop;
        let selected = ix == self.selected;
        let summary = row.commit.summary.summary.clone();
        let line = div()
            .id(("rebase-row", ix))
            .h(metrics::ROW_HEIGHT)
            .flex()
            .items_center()
            .gap(px(10.))
            .pr(px(8.))
            .pl(if action.folds() { px(24.) } else { px(8.) })
            .border_t_2()
            .border_color(transparent_black())
            .when(selected, |d| d.bg(t.raised))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.selected = ix;
                window.focus(&this.root, cx);
                cx.notify();
            }))
            .on_drag(
                DraggedRow {
                    ix,
                    label: summary.clone().into(),
                },
                |d: &DraggedRow, _, _, cx| cx.new(|_| d.clone()),
            )
            .drag_over::<DraggedRow>(move |s, _, _, cx| s.border_color(theme::current(cx).cobalt))
            .on_drop(cx.listener(move |this, d: &DraggedRow, _, cx| this.move_row(d.ix, ix, cx)))
            .child(
                div()
                    .flex_none()
                    .text_color(t.faint)
                    .cursor_grab()
                    .child("⋮⋮"),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(64.))
                    .font(fonts::mono())
                    .text_size(px(12.))
                    .text_color(t.faint)
                    .child(row.commit.summary.id.to_hex_with_len(7).to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if dropped { t.faint } else { t.text })
                    .when(dropped, |d| d.line_through())
                    .child(summary),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .children(RebaseAction::ALL.map(|a| {
                        segment(
                            t,
                            ("rebase-action", ix * 8 + a as usize),
                            a.label(),
                            a == action,
                        )
                        .px(px(8.))
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                this.set_action(ix, a, window, cx)
                            },
                        ))
                    })),
            );
        let editor = row
            .message
            .clone()
            .filter(|_| action == RebaseAction::Reword)
            .map(|m| {
                let focused = m.read(cx).focus_handle(cx).is_focused(window);
                let style = CommitForm::style(t);
                m.update(cx, |s, _| s.set_editor_style(style));
                div().pl(px(96.)).pr(px(8.)).pb(px(8.)).child(
                    CommitForm::field(t, focused)
                        .p(px(6.))
                        .child(Textarea::new(&m)),
                )
            });
        div().child(line).children(editor).into_any_element()
    }
}

impl Render for RebaseDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Dev aid (snapshot builds): FERRIS_SNAPSHOT_REBASE=prfd… sets each
        // row's action by its letter, to look at every row state.
        if cfg!(feature = "snapshot")
            && !std::mem::replace(&mut self.dev_preset, true)
            && let Ok(letters) = std::env::var("FERRIS_SNAPSHOT_REBASE")
        {
            for (ix, c) in letters.chars().enumerate() {
                if let Some(a) = action_for_key(&c.to_string()) {
                    self.set_action(ix, a, window, cx);
                }
            }
        }
        let t = theme::current(cx);
        let current = self.current(cx);
        let enabled = current.is_ok();
        let _ = self.ok.clone().tab_stop(enabled);
        let problem = current.err();
        let n = self.rows.len();
        let action = match n {
            1 => "Rebase 1 commit".to_owned(),
            n => format!("Rebase {n} commits"),
        };
        let context = format!(
            "{} on {} after {}, oldest first. They are replayed top to bottom.",
            match n {
                1 => "1 commit".to_owned(),
                n => format!("{n} commits"),
            },
            self.branch,
            self.base.to_hex_with_len(7)
        );
        let rows: Vec<AnyElement> = (0..n).map(|ix| self.row(&t, ix, window, cx)).collect();
        div()
            .id("rebase-scrim")
            .map(|d| crate::widgets::controls::trap_tab(d, &self.root))
            .role(Role::Dialog)
            .aria_label("Rebase interactively")
            .key_context(CONFIRM_CONTEXT)
            .track_focus(&self.root)
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(t.bg.opacity(0.6))
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(RebaseDialogEvent::Cancelled)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                if this.editing_text(window, cx) {
                    cx.propagate();
                    return;
                }
                match crate::widgets::controls::enter(
                    window,
                    &[],
                    &this.root,
                    &this.ok,
                    &this.cancel,
                ) {
                    crate::widgets::controls::Enter::Run => this.submit(cx),
                    crate::widgets::controls::Enter::Cancel => {
                        cx.emit(RebaseDialogEvent::Cancelled)
                    }
                    crate::widgets::controls::Enter::Pass => cx.propagate(),
                }
            }))
            .child(
                div()
                    .id("rebase-card")
                    .w(px(760.))
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .bg(t.panel)
                    .border_1()
                    .border_color(t.rule)
                    .rounded(metrics::RADIUS)
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .font(fonts::heading())
                                    .text_size(px(16.))
                                    .text_color(t.text)
                                    .child("Rebase interactively"),
                            )
                            .child(div().text_color(t.muted).child(context)),
                    )
                    .child(
                        div()
                            .id("rebase-rows")
                            .max_h(px(420.))
                            .overflow_y_scroll()
                            .border_1()
                            .border_color(t.rule)
                            .rounded(metrics::RADIUS)
                            .children(rows),
                    )
                    .when_some(problem, |d, why| {
                        d.child(div().text_color(t.danger).child(why))
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                crate::widgets::controls::button(
                                    &t,
                                    "rebase-cancel",
                                    "Cancel",
                                    Some(&self.cancel),
                                )
                                .bg(t.raised)
                                .border_color(t.rule)
                                .text_color(t.text)
                                .on_click(cx.listener(
                                    |_, _: &ClickEvent, _, cx| {
                                        cx.emit(RebaseDialogEvent::Cancelled)
                                    },
                                )),
                            )
                            .child(
                                crate::widgets::controls::button(
                                    &t,
                                    "rebase-ok",
                                    action,
                                    Some(&self.ok),
                                )
                                .font_weight(FontWeight::SEMIBOLD)
                                .map(|b| {
                                    if enabled {
                                        b.bg(t.primary_bg).text_color(t.primary_fg)
                                    } else {
                                        b.bg(transparent_black())
                                            .border_color(t.rule)
                                            .text_color(t.faint)
                                            .cursor_default()
                                    }
                                })
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx)),
                                ),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use ferris_core::Oid;
    use ferris_service::RebaseAction::{self, *};

    use super::{action_for_key, move_to, problem};

    fn base() -> Oid {
        Oid::from_hex(b"3f2a1c9000000000000000000000000000000000").unwrap()
    }

    #[test]
    fn rows_move_up_and_down() {
        let mut v = vec!['a', 'b', 'c', 'd'];
        move_to(&mut v, 0, 2);
        assert_eq!(v, ['b', 'c', 'a', 'd']);
        move_to(&mut v, 3, 0);
        assert_eq!(v, ['d', 'b', 'c', 'a']);
        move_to(&mut v, 1, 9);
        assert_eq!(v, ['d', 'b', 'c', 'a'], "out of range does nothing");
    }

    #[test]
    fn plans_git_would_refuse_say_why() {
        let p = |a: &[(RebaseAction, bool)]| problem(a, base());
        assert_eq!(p(&[(Pick, false), (Squash, false)]), None);
        assert!(
            p(&[(Fixup, false), (Pick, false)])
                .unwrap()
                .starts_with("The first kept commit")
        );
        assert!(
            p(&[(Drop, false), (Squash, false), (Pick, false)])
                .unwrap()
                .starts_with("The first kept commit"),
            "git refuses a squash after only dropped commits"
        );
        assert_eq!(p(&[(Pick, false), (Drop, false), (Squash, false)]), None);
        assert_eq!(
            p(&[(Reword, false)]).as_deref(),
            Some("Give each reworded commit a message.")
        );
        assert_eq!(p(&[(Reword, true)]), None);
        assert_eq!(
            p(&[(Drop, false), (Drop, false)]).as_deref(),
            Some("Dropping every commit leaves the branch at 3f2a1c9. Use Reset to do that.")
        );
    }

    #[test]
    fn letters_set_actions_as_in_git() {
        let keys: Vec<_> = "prsfed"
            .chars()
            .map(|c| action_for_key(&c.to_string()))
            .collect();
        assert_eq!(
            keys,
            [
                Some(Pick),
                Some(Reword),
                Some(Squash),
                Some(Fixup),
                Some(Edit),
                Some(Drop)
            ]
        );
        assert_eq!(action_for_key("x"), None);
    }
}
