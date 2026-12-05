//! The commit form under File Status: who and where, summary with a length
//! hint, description, Amend, Recent messages, and the Commit button.

use ferris_service::CommitOptions;
use gpui_kit::base::input::{
    Input, InputEditorStyle, InputEvent, InputState, Textarea, TextareaState,
};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{COMMIT_CONTEXT, Cancel};
use crate::fonts;
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::widgets::controls::checkbox;

/// Past this many characters the summary count turns amber, past `HARD` red.
const SOFT: usize = 50;
const HARD: usize = 72;

/// Commit messages for Recent, newest first (kept in the app state).
#[derive(Debug, Clone, Default)]
pub struct RecentMessages(pub Vec<String>);

impl Global for RecentMessages {}

/// What the form commits as and to, from the repository tab.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommitTarget {
    /// `(name, email)`; `None` when git has no identity to commit with.
    pub identity: Option<(String, String)>,
    pub branch: String,
    pub ink: Option<Rgba>,
    pub staged: usize,
    /// The last commit's message, for Amend.
    pub head_message: Option<String>,
    /// Why "Push after commit" can't be ticked; `None` when it can.
    pub push_unavailable: Option<&'static str>,
    /// Why Amend can't be ticked (no commit yet, a merge in progress);
    /// `None` when it can.
    pub amend_unavailable: Option<&'static str>,
    /// The upstream (`origin/main`) when the last commit is already on it,
    /// so amending it rewrites pushed history.
    pub pushed_to: Option<String>,
    /// `commit.template`'s text, which an untouched form starts with.
    pub template: Option<String>,
}

/// The warning shown while Amend is ticked over a pushed commit.
pub fn amend_warning(amend: bool, pushed_to: Option<&str>) -> Option<String> {
    pushed_to.filter(|_| amend).map(|upstream| {
        format!(
            "This commit is already on {upstream}. Amending it means you'll need to force push."
        )
    })
}

pub enum CommitFormEvent {
    /// Commit, then push when `push` is set.
    Commit { options: CommitOptions, push: bool },
}

impl EventEmitter<CommitFormEvent> for CommitForm {}

/// Split a message into its summary (first line) and description.
pub fn split_message(message: &str) -> (String, String) {
    let message = message.trim_end();
    match message.split_once('\n') {
        Some((summary, rest)) => (summary.to_owned(), rest.trim_start_matches('\n').to_owned()),
        None => (message.to_owned(), String::new()),
    }
}

/// A template as the form's fields. Unlike `split_message` the summary
/// keeps trailing spaces: "Ticket: " is meant to be typed after.
fn template_values(template: &str) -> (String, String) {
    match template.split_once('\n') {
        Some((summary, rest)) => (
            summary.to_owned(),
            rest.trim_start_matches('\n').trim_end().to_owned(),
        ),
        None => (template.to_owned(), String::new()),
    }
}

/// The message `git commit` gets: summary, blank line, description.
pub fn join_message(summary: &str, body: &str) -> String {
    let (summary, body) = (summary.trim(), body.trim_end());
    if body.trim().is_empty() {
        format!("{summary}\n")
    } else {
        format!("{summary}\n\n{body}\n")
    }
}

/// The Commit button's text.
pub fn button_label(amend: bool, staged: usize, committing: bool) -> String {
    match (committing, amend, staged) {
        (true, _, _) => "Committing…".to_owned(),
        (_, true, _) => "Amend last commit".to_owned(),
        (_, _, 0) => "Commit".to_owned(),
        (_, _, 1) => "Commit 1 file".to_owned(),
        (_, _, n) => format!("Commit {n} files"),
    }
}

pub struct CommitForm {
    summary: Entity<InputState>,
    body: Entity<TextareaState>,
    target: CommitTarget,
    amend: bool,
    /// "Push after commit" is ticked; it stays ticked between commits.
    push_after: bool,
    /// What was typed before Amend filled the fields.
    saved: Option<(String, String)>,
    recent_open: bool,
    committing: bool,
    /// Values to put in the fields at the next render (setting them needs
    /// the window).
    pending: Option<(String, String)>,
    /// The snapshot build's scripted commit has run.
    dev_done: bool,
    _subs: [Subscription; 2],
}

impl CommitForm {
    /// The Summary field, for the toolbar's Commit.
    pub fn summary_focus(&self, cx: &App) -> FocusHandle {
        self.summary.read(cx).focus_handle(cx)
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let summary = cx.new(|cx| InputState::new(window, cx).placeholder("Summary"));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Description")
                .auto_grow(3, 8)
        });
        let on_input = |this: &mut Self, event: &InputEvent, cx: &mut Context<Self>| match event {
            InputEvent::PressEnter {
                secondary: true, ..
            } => this.commit(cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        };
        let subs = [
            cx.subscribe(&summary, move |this, _, e, cx| on_input(this, e, cx)),
            cx.subscribe(&body, move |this, _, e, cx| on_input(this, e, cx)),
        ];
        Self {
            summary,
            body,
            target: CommitTarget::default(),
            amend: false,
            push_after: false,
            saved: None,
            recent_open: false,
            committing: false,
            pending: None,
            dev_done: false,
            _subs: subs,
        }
    }

    pub fn set_target(&mut self, target: CommitTarget, cx: &mut Context<Self>) {
        if self.target != target {
            let old = std::mem::replace(&mut self.target, target);
            // Amend can't be done now (a merge or cherry-pick started):
            // untick it and put back what was typed before, or Commit would
            // make a new commit with the last one's message.
            if self.amend && self.target.amend_unavailable.is_some() && !self.committing {
                self.amend = false;
                if let Some(saved) = self.saved.take() {
                    self.pending = Some(saved);
                }
            }
            if old.template != self.target.template && !self.amend && !self.committing {
                // Fill only a form nobody has typed in: empty, or still
                // holding the template it was filled with.
                let typed = self.values(cx);
                let untouched = (typed.0.trim().is_empty() && typed.1.trim().is_empty())
                    || old.template.as_deref().map(template_values) == Some(typed);
                if untouched {
                    self.pending = Some(
                        self.target
                            .template
                            .as_deref()
                            .map(template_values)
                            .unwrap_or_default(),
                    );
                }
            }
            cx.notify();
        }
    }

    fn values(&self, cx: &App) -> (String, String) {
        (
            self.summary.read(cx).value().to_string(),
            self.body.read(cx).value().to_string(),
        )
    }

    fn set_values(
        &mut self,
        (summary, body): (String, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.summary
            .update(cx, |s, cx| s.set_value(summary, window, cx));
        self.body.update(cx, |s, cx| s.set_value(body, window, cx));
        cx.notify();
    }

    fn can_commit(&self, cx: &App) -> bool {
        !self.committing
            && self.target.identity.is_some()
            && (self.amend || self.target.staged > 0)
            && !self.summary.read(cx).value().trim().is_empty()
    }

    /// Why Commit is off, in `can_commit`'s order; read out by VoiceOver.
    fn blocked_reason(&self, cx: &App) -> Option<&'static str> {
        if self.committing {
            Some("Committing")
        } else if self.target.identity.is_none() {
            Some("Set your name and email in git first")
        } else if !self.amend && self.target.staged == 0 {
            Some("Stage changes first")
        } else if self.summary.read(cx).value().trim().is_empty() {
            Some("Write a summary first")
        } else {
            None
        }
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        if !self.can_commit(cx) {
            return;
        }
        let (summary, body) = self.values(cx);
        self.committing = true;
        self.recent_open = false;
        cx.emit(CommitFormEvent::Commit {
            options: CommitOptions {
                message: join_message(&summary, &body),
                amend: self.amend && self.target.amend_unavailable.is_none(),
                sign_off: false,
                no_verify: false,
            },
            push: self.push_after && self.target.push_unavailable.is_none(),
        });
        cx.notify();
    }

    /// The commit went in: clear for the next one.
    pub fn committed(&mut self, cx: &mut Context<Self>) {
        self.committing = false;
        self.amend = false;
        self.saved = None;
        self.pending = Some(
            self.target
                .template
                .as_deref()
                .map(template_values)
                .unwrap_or_default(),
        );
        cx.notify();
    }

    /// The commit failed: keep the message to fix and retry.
    pub fn failed(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.committing) {
            cx.notify();
        }
    }

    fn toggle_amend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.amend {
            self.amend = false;
            if let Some(saved) = self.saved.take() {
                self.set_values(saved, window, cx);
            }
        } else {
            self.amend = true;
            let typed = self.values(cx);
            // Still the commit template (untouched) counts as empty, or the
            // last commit would be amended with the template's text.
            let empty = (typed.0.trim().is_empty() && typed.1.trim().is_empty())
                || self.target.template.as_deref().map(template_values) == Some(typed.clone());
            self.saved = Some(typed);
            if empty && let Some(head) = self.target.head_message.clone() {
                self.set_values(split_message(&head), window, cx);
            }
        }
        cx.notify();
    }

    fn pick_recent(&mut self, message: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.recent_open = false;
        self.set_values(split_message(message), window, cx);
        let focus = self.summary.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Dev aid (snapshot builds): `FERRIS_SNAPSHOT_COMMIT="Summary"` types
    /// that summary and commits once the form can; with
    /// `FERRIS_SNAPSHOT_AMEND=1` it turns Amend on first (which fills in the
    /// last message) and replaces the summary; with `FERRIS_SNAPSHOT_PUSH=1`
    /// it ticks Push after commit.
    fn dev_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cfg!(feature = "snapshot") || self.dev_done {
            return;
        }
        let Ok(summary) = std::env::var("FERRIS_SNAPSHOT_COMMIT") else {
            return;
        };
        let amend = std::env::var_os("FERRIS_SNAPSHOT_AMEND").is_some();
        let ready = self.target.identity.is_some()
            && if amend {
                self.target.head_message.is_some()
            } else {
                self.target.staged > 0
            };
        if !ready {
            return;
        }
        self.dev_done = true;
        if amend {
            self.toggle_amend(window, cx);
        }
        if std::env::var_os("FERRIS_SNAPSHOT_PUSH").is_some() {
            self.push_after = true;
        }
        let body = self.values(cx).1;
        self.set_values((summary, body), window, cx);
        self.commit(cx);
    }

    pub(crate) fn style(t: &Theme) -> InputEditorStyle {
        InputEditorStyle {
            foreground: t.text.into(),
            muted_foreground: t.faint.into(),
            background: t.raised.into(),
            border: t.rule.into(),
            selection: t.selection.into(),
            caret: t.cobalt.into(),
            ..Default::default()
        }
    }

    pub(crate) fn field(t: &Theme, focused: bool) -> Div {
        div()
            .w_full()
            .px(px(10.))
            .bg(t.raised)
            .border_1()
            .border_color(if focused { t.cobalt } else { t.rule })
            .rounded(metrics::RADIUS)
            .text_color(t.text)
    }

    fn top_row(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let who = match &self.target.identity {
            Some((name, email)) => div().text_color(t.muted).child(format!("{name} <{email}>")),
            None => div()
                .text_color(t.del_fg)
                .child("Set user.name and user.email to commit"),
        };
        div()
            .h(px(24.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(who)
            .when(!self.target.branch.is_empty(), |d| {
                d.child(div().text_color(t.faint).child("→"))
                    .when_some(self.target.ink, |d, ink| {
                        d.child(div().w(px(14.)).h(px(4.)).rounded(px(2.)).bg(ink))
                    })
                    .child(
                        div()
                            .text_color(t.text)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.target.branch.clone()),
                    )
            })
            .child(div().flex_1())
            .child(match self.target.amend_unavailable {
                None => checkbox(t, "amend", "Amend", self.amend, true).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.toggle_amend(window, cx)),
                ),
                Some(why) => checkbox(t, "amend", "Amend", false, false)
                    .tooltip(move |window, cx| Tooltip::new(why).build(window, cx)),
            })
            .child(match self.target.push_unavailable {
                None => checkbox(t, "push-after", "Push after commit", self.push_after, true)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.push_after = !this.push_after;
                        cx.notify();
                    })),
                Some(why) => checkbox(t, "push-after", "Push after commit", false, false)
                    .tooltip(move |window, cx| Tooltip::new(why).build(window, cx)),
            })
    }

    fn recent_list(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let messages = cx
            .try_global::<RecentMessages>()
            .map(|m| m.0.clone())
            .unwrap_or_default();
        div()
            .absolute()
            .left(px(16.))
            .bottom(px(46.))
            .w(px(420.))
            .py(px(4.))
            .bg(t.panel)
            .border_1()
            .border_color(t.rule)
            .rounded(metrics::RADIUS)
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.recent_open = false;
                cx.notify();
            }))
            .when(messages.is_empty(), |d| {
                d.child(
                    div()
                        .h(px(28.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .text_color(t.muted)
                        .child("No messages yet"),
                )
            })
            .children(messages.into_iter().enumerate().map(|(i, message)| {
                let first = message.lines().next().unwrap_or_default().to_owned();
                crate::widgets::controls::focus_ring(div().id(("recent", i)), t)
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(t.raised))
                    .active(|s| s.bg(t.rule))
                    .child(div().truncate().text_color(t.text).child(first))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.pick_recent(&message, window, cx)
                    }))
            }))
    }
}

impl Render for CommitForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        if let Some(values) = self.pending.take() {
            self.set_values(values, window, cx);
        }
        self.dev_commit(window, cx);
        let style = Self::style(&t);
        self.summary
            .update(cx, |s, _| s.set_editor_style(style.clone()));
        self.body.update(cx, |s, _| s.set_editor_style(style));

        let summary_len = self.summary.read(cx).value().chars().count();
        let count_ink = match summary_len {
            n if n > HARD => t.del_fg,
            n if n > SOFT => t.tags.modified,
            _ => t.faint,
        };
        let summary_focused = self.summary.read(cx).focus_handle(cx).is_focused(window);
        let body_focused = self.body.read(cx).focus_handle(cx).is_focused(window);
        let enabled = self.can_commit(cx);
        let label = button_label(self.amend, self.target.staged, self.committing);
        let disabled_why = self.blocked_reason(cx);

        div()
            .key_context(COMMIT_CONTEXT)
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(16.))
            .py(px(12.))
            .bg(t.panel)
            .border_t_1()
            .border_color(t.rule)
            .text_size(px(type_scale::BASE_SIZE))
            .on_action(cx.listener(|this, _: &Cancel, _, cx| {
                if std::mem::take(&mut this.recent_open) {
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .child(self.top_row(&t, cx))
            .children(
                amend_warning(self.amend, self.target.pushed_to.as_deref()).map(|w| {
                    div()
                        .text_size(px(12.))
                        .text_color(t.tags.modified)
                        .child(w)
                }),
            )
            .child(
                Self::field(&t, summary_focused)
                    // gpui-base's input has no accessibility node, so the
                    // field speaks for it.
                    .id("summary-field")
                    .role(Role::TextInput)
                    .aria_label("Commit summary")
                    .aria_value(self.summary.read(cx).value().to_string())
                    .on_a11y_action(AccessibleAction::Focus, {
                        let input = self.summary.read(cx).focus_handle(cx);
                        move |_, window, cx| window.focus(&input, cx)
                    })
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.summary)))
                    .child(
                        div()
                            .id("summary-count")
                            .flex_none()
                            .font(fonts::mono())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(count_ink)
                            .tooltip(|window, cx| {
                                Tooltip::new("Summaries read best under 50 characters; 72 at most")
                                    .build(window, cx)
                            })
                            .child(summary_len.to_string()),
                    ),
            )
            .child(
                Self::field(&t, body_focused)
                    .id("body-field")
                    .role(Role::MultilineTextInput)
                    .aria_label("Commit description")
                    .aria_value(self.body.read(cx).value().to_string())
                    .on_a11y_action(AccessibleAction::Focus, {
                        let input = self.body.read(cx).focus_handle(cx);
                        move |_, window, cx| window.focus(&input, cx)
                    })
                    .py(px(6.))
                    .child(Textarea::new(&self.body)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id("recent")
                            .tab_index(0)
                            .h(px(26.))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .rounded(metrics::RADIUS)
                            .border_2()
                            .border_color(transparent_black())
                            .focus_visible(|s| s.border_color(t.cobalt))
                            .text_color(t.muted)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.raised))
                            .active(|s| s.bg(t.rule))
                            .child("Recent")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.recent_open = !this.recent_open;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("commit")
                            .role(Role::Button)
                            .aria_label(label.clone())
                            .when_some(disabled_why, |d, why| d.aria_description(why))
                            // Disabled: skipped by Tab.
                            .when(enabled, |d| d.tab_index(0))
                            .h(px(30.))
                            .px(px(16.))
                            .flex()
                            .items_center()
                            .rounded(metrics::RADIUS)
                            .border_2()
                            .border_color(transparent_black())
                            .focus_visible(|s| s.border_color(t.cobalt))
                            .bg(t.primary_bg)
                            .text_color(t.primary_fg)
                            .font_weight(FontWeight::SEMIBOLD)
                            // Disabled primary: an outlined `rule` button, `faint` label.
                            .when(!enabled, |d| {
                                d.bg(transparent_black())
                                    .border_color(t.rule)
                                    .text_color(t.faint)
                            })
                            .when(enabled, |d| {
                                d.cursor_pointer().on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| this.commit(cx)),
                                )
                            })
                            .child(label),
                    ),
            )
            .when(self.recent_open, |d| d.child(self.recent_list(&t, cx)))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::amend_warning;
    use ferris_service::CommitOptions;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::{
        CommitForm, CommitFormEvent, CommitTarget, button_label, join_message, split_message,
    };

    #[test]
    fn amend_warns_only_over_a_pushed_commit() {
        assert_eq!(
            amend_warning(true, Some("origin/main")).as_deref(),
            Some(
                "This commit is already on origin/main. Amending it means you'll need to force push."
            )
        );
        assert_eq!(amend_warning(false, Some("origin/main")), None, "Amend off");
        assert_eq!(amend_warning(true, None), None, "not pushed");
    }

    #[test]
    fn messages_split_and_join() {
        assert_eq!(
            split_message("Fix it\n\nBecause.\nMore.\n"),
            ("Fix it".into(), "Because.\nMore.".into())
        );
        assert_eq!(split_message("Only\n"), ("Only".into(), String::new()));
        assert_eq!(
            join_message(" Fix it ", "Because.\n"),
            "Fix it\n\nBecause.\n"
        );
        assert_eq!(join_message("Fix it", "  \n"), "Fix it\n");
        let (s, b) = split_message(&join_message("A", "B\n\nC"));
        assert_eq!((s.as_str(), b.as_str()), ("A", "B\n\nC"));
    }

    #[test]
    fn the_button_says_what_it_does() {
        assert_eq!(button_label(false, 2, false), "Commit 2 files");
        assert_eq!(button_label(false, 1, false), "Commit 1 file");
        assert_eq!(button_label(true, 0, false), "Amend last commit");
        assert_eq!(button_label(false, 2, true), "Committing…");
        assert_eq!(button_label(false, 0, false), "Commit");
    }

    fn form(
        cx: &mut TestAppContext,
    ) -> (
        Entity<CommitForm>,
        Rc<RefCell<Vec<CommitOptions>>>,
        &mut VisualTestContext,
    ) {
        let (form, cx) = cx.add_window_view(|window, cx| {
            let mut f = CommitForm::new(window, cx);
            f.set_target(
                CommitTarget {
                    identity: Some(("Ada".into(), "ada@example.com".into())),
                    branch: "main".into(),
                    ink: None,
                    staged: 2,
                    head_message: Some("Last one\n\nWith a body.\n".into()),
                    push_unavailable: None,
                    amend_unavailable: None,
                    pushed_to: None,
                    template: None,
                },
                cx,
            );
            f
        });
        let commits = Rc::new(RefCell::new(Vec::new()));
        let sink = commits.clone();
        cx.update(|_, cx| {
            cx.subscribe(&form, move |_, e: &CommitFormEvent, _| {
                let CommitFormEvent::Commit { options: o, .. } = e;
                sink.borrow_mut().push(o.clone())
            })
            .detach()
        });
        (form, commits, cx)
    }

    #[gpui_kit::test]
    fn commits_the_typed_message_once(cx: &mut TestAppContext) {
        let (form, commits, cx) = form(cx);
        cx.update(|window, cx| {
            form.update(cx, |f, cx| {
                f.commit(cx);
                f.set_values(("Fix it".into(), "Because.".into()), window, cx);
                f.commit(cx);
                f.commit(cx);
            })
        });
        let got: Vec<_> = commits.borrow_mut().drain(..).collect();
        assert_eq!(
            got.len(),
            1,
            "empty summary and a running commit do nothing"
        );
        assert_eq!(got[0].message, "Fix it\n\nBecause.\n");
        assert!(!got[0].amend);
        form.update(cx, |f, cx| f.committed(cx));
        cx.run_until_parked();
        assert_eq!(
            form.read_with(cx, |f, cx| f.values(cx)),
            (String::new(), String::new()),
            "cleared after"
        );
    }

    #[gpui_kit::test]
    fn amend_is_unticked_when_it_becomes_unavailable(cx: &mut TestAppContext) {
        let (form, _, cx) = form(cx);
        cx.update(|window, cx| {
            form.update(cx, |f, cx| {
                f.set_values(("Draft".into(), String::new()), window, cx);
                f.toggle_amend(window, cx);
            })
        });
        assert!(form.read_with(cx, |f, _| f.amend));
        // A merge starts.
        form.update(cx, |f, cx| {
            let target = CommitTarget {
                amend_unavailable: Some("Can't amend during a merge"),
                ..f.target.clone()
            };
            f.set_target(target, cx)
        });
        cx.run_until_parked();
        assert!(!form.read_with(cx, |f, _| f.amend));
        assert_eq!(
            form.read_with(cx, |f, cx| f.values(cx)),
            ("Draft".into(), String::new()),
            "the typed message is back"
        );
    }

    #[gpui_kit::test]
    fn the_template_fills_an_untouched_form(cx: &mut TestAppContext) {
        let (form, _, cx) = form(cx);
        let with = |template: Option<&'static str>| {
            move |f: &mut CommitForm, cx: &mut gpui_kit::Context<CommitForm>| {
                let target = CommitTarget {
                    template: template.map(str::to_owned),
                    ..f.target.clone()
                };
                f.set_target(target, cx)
            }
        };
        let values = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            form.read_with(cx, |f, cx| f.values(cx))
        };
        form.update(cx, with(Some("PROJ-: \n\nWhy:")));
        assert_eq!(values(cx), ("PROJ-: ".into(), "Why:".into()));
        // Still untouched: a new template replaces it.
        form.update(cx, with(Some("Ticket: ")));
        assert_eq!(values(cx), ("Ticket: ".into(), String::new()));
        // Typed in: kept.
        cx.update(|window, cx| {
            form.update(cx, |f, cx| {
                f.set_values(("Fix it".into(), String::new()), window, cx)
            })
        });
        form.update(cx, with(Some("Other: ")));
        assert_eq!(values(cx), ("Fix it".into(), String::new()));
        // After a commit the form starts from the template again.
        form.update(cx, |f, cx| f.committed(cx));
        assert_eq!(values(cx), ("Other: ".into(), String::new()));
    }

    #[gpui_kit::test]
    fn cmd_enter_in_the_message_commits(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::actions::bind_keys(cx);
        });
        let (form, commits, cx) = form(cx);
        cx.update(|window, cx| {
            form.update(cx, |f, cx| {
                f.set_values(("Fix it".into(), String::new()), window, cx);
                let summary = f.summary_focus(cx);
                window.focus(&summary, cx);
            })
        });
        cx.simulate_keystrokes("enter");
        assert!(commits.borrow().is_empty(), "plain Enter does not commit");
        cx.simulate_keystrokes("cmd-enter");
        let got: Vec<_> = commits.borrow_mut().drain(..).collect();
        assert_eq!(got.len(), 1, "⌘↩ commits");
        assert_eq!(got[0].message, "Fix it\n");
    }

    #[gpui_kit::test]
    fn push_after_commit_rides_along_only_when_it_can(cx: &mut TestAppContext) {
        let (form, _, cx) = form(cx);
        let pushes = Rc::new(RefCell::new(Vec::new()));
        let sink = pushes.clone();
        cx.update(|_, cx| {
            cx.subscribe(&form, move |_, e: &CommitFormEvent, _| {
                let CommitFormEvent::Commit { push, .. } = e;
                sink.borrow_mut().push(*push)
            })
            .detach()
        });
        let commit = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                form.update(cx, |f, cx| {
                    f.set_values(("Fix".into(), String::new()), window, cx);
                    f.commit(cx);
                    f.committed(cx);
                })
            });
        };
        commit(cx);
        form.update(cx, |f, _| f.push_after = true);
        commit(cx);
        // Still ticked for the next commit.
        commit(cx);
        // A detached head can't push, even with the box ticked before.
        form.update(cx, |f, cx| {
            let mut target = f.target.clone();
            target.push_unavailable = Some("Check out a branch first");
            f.set_target(target, cx);
        });
        commit(cx);
        assert_eq!(*pushes.borrow(), vec![false, true, true, false]);
    }

    #[gpui_kit::test]
    fn amend_fills_the_last_message_and_gives_back_the_draft(cx: &mut TestAppContext) {
        let (form, commits, cx) = form(cx);
        cx.update(|window, cx| {
            form.update(cx, |f, cx| {
                f.toggle_amend(window, cx);
                assert_eq!(f.values(cx), ("Last one".into(), "With a body.".into()));
                f.toggle_amend(window, cx);
                assert_eq!(f.values(cx), (String::new(), String::new()));
                f.set_values(("Draft".into(), String::new()), window, cx);
                f.toggle_amend(window, cx);
                assert_eq!(f.values(cx).0, "Draft", "typed text is kept");
                f.commit(cx);
            })
        });
        let got: Vec<_> = commits.borrow_mut().drain(..).collect();
        assert_eq!(got.len(), 1);
        assert!(got[0].amend);
        assert_eq!(got[0].message, "Draft\n");
    }

    /// A form still holding the commit template is untouched: amending
    /// starts from the last message, not the template.
    #[gpui_kit::test]
    fn amend_replaces_an_untouched_template(cx: &mut TestAppContext) {
        let (form, _, cx) = form(cx);
        cx.update(|window, cx| {
            form.update(cx, |f, cx| {
                f.target.template = Some("PROJ-: ".into());
                f.set_values(("PROJ-: ".into(), String::new()), window, cx);
                f.toggle_amend(window, cx);
                assert_eq!(f.values(cx), ("Last one".into(), "With a body.".into()));
            })
        });
    }
}
