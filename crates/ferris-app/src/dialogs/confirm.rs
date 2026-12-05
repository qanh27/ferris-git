//! The confirm dialog every discard goes through (its text is the ops' own
//! descriptions, so what it says is what runs), also used before other
//! writes that need a yes.

use std::path::{Path, PathBuf};

use ferris_core::Oid;
use ferris_service::{Discard, GitOp};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{CONFIRM_CONTEXT, Cancel, Confirm};
use crate::fonts;
use crate::theme::{self, metrics};

pub const BACKUP_NOTE: &str = "A copy is saved first. Restore it from Recently discarded.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmEvent {
    Confirmed,
    Cancelled,
}

impl EventEmitter<ConfirmEvent> for ConfirmDialog {}

pub struct ConfirmDialog {
    lines: Vec<String>,
    note: String,
    action: &'static str,
    /// The action loses something (red), or not (the primary fill).
    danger: bool,
    cancel: FocusHandle,
    ok: FocusHandle,
    /// Tracked on the dialog, to keep Tab inside it.
    root: FocusHandle,
}

impl ConfirmDialog {
    /// Ask before discarding `what`.
    pub fn discard(what: &Discard, cx: &mut Context<Self>) -> Self {
        Self {
            // Asked as questions, like every other confirm.
            lines: what
                .ops()
                .iter()
                .map(|op| format!("{}?", op.description()))
                .collect(),
            note: BACKUP_NOTE.to_owned(),
            action: "Discard",
            danger: true,
            cancel: cx.focus_handle().tab_index(0).tab_stop(true),
            ok: cx.focus_handle().tab_index(0).tab_stop(true),
            root: cx.focus_handle(),
        }
    }

    /// Ask before putting one file back to how it is in commit `source`.
    pub fn reset_file(path: &Path, source: Oid, cx: &mut Context<Self>) -> Self {
        Self {
            lines: vec![format!(
                "Reset {} to {}?",
                path.display(),
                source.to_hex_with_len(7)
            )],
            note: "Your current version is saved to Recently discarded first.".to_owned(),
            action: "Reset File",
            danger: true,
            cancel: cx.focus_handle().tab_index(0).tab_stop(true),
            ok: cx.focus_handle().tab_index(0).tab_stop(true),
            root: cx.focus_handle(),
        }
    }

    /// Ask before taking a file out of the index.
    pub fn stop_tracking(path: &Path, cx: &mut Context<Self>) -> Self {
        Self {
            lines: vec![format!("Stop tracking {}?", path.display())],
            note: "The file stays on disk and is listed as untracked. Committing records it as deleted."
                .to_owned(),
            action: "Stop Tracking",
            danger: false,
            cancel: cx.focus_handle().tab_index(0).tab_stop(true),
            ok: cx.focus_handle().tab_index(0).tab_stop(true),
            root: cx.focus_handle(),
        }
    }

    /// Ask before stashing local changes to check out `branch`; `paths` are
    /// the changes the checkout would overwrite.
    pub fn stash_and_checkout(branch: &str, paths: &[PathBuf], cx: &mut Context<Self>) -> Self {
        let files = match paths {
            [] => "your changes".to_owned(),
            [one] => format!("your changes to {}", one.display()),
            [one, rest @ ..] => format!(
                "your changes to {} (and {} more)",
                one.display(),
                rest.len()
            ),
        };
        Self {
            lines: vec![format!("Stash your changes and check out {branch}?")],
            note: format!(
                "Checking out {branch} would overwrite {files}. They go on the stash with untracked files, so you can apply them later."
            ),
            action: "Stash and check out",
            danger: false,
            cancel: cx.focus_handle().tab_index(0).tab_stop(true),
            ok: cx.focus_handle().tab_index(0).tab_stop(true),
            root: cx.focus_handle(),
        }
    }

    /// Ask once more before a force push (`op` is a `GitOp::Push`).
    pub fn force_push(op: &GitOp, cx: &mut Context<Self>) -> Self {
        let (remote, branch) = match op {
            GitOp::Push { remote, branch, .. } => (remote.as_str(), branch.as_str()),
            _ => ("the remote", "this branch"),
        };
        Self {
            lines: vec![format!("Force-push {branch} to {remote}?")],
            note: format!(
                "Commits on {remote}/{branch} that your {branch} does not have are replaced. It is refused if anyone pushed since your last fetch."
            ),
            action: "Force push",
            danger: true,
            cancel: cx.focus_handle().tab_index(0).tab_stop(true),
            ok: cx.focus_handle().tab_index(0).tab_stop(true),
            root: cx.focus_handle(),
        }
    }

    /// Ask before an op that loses something: `question`, a `note` saying
    /// what happens, and the red `action` button.
    pub fn danger(
        question: String,
        note: String,
        action: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            lines: vec![question],
            note,
            action,
            danger: true,
            cancel: cx.focus_handle().tab_index(0).tab_stop(true),
            ok: cx.focus_handle().tab_index(0).tab_stop(true),
            root: cx.focus_handle(),
        }
    }

    /// Ask before an op that loses nothing but deserves a second look:
    /// like `danger`, with the primary button.
    pub fn ask(
        question: String,
        note: String,
        action: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            danger: false,
            ..Self::danger(question, note, action, cx)
        }
    }

    /// What takes focus when the dialog opens: Cancel.
    pub fn initial_focus(&self) -> FocusHandle {
        self.cancel.clone()
    }

    /// Enter presses the focused button.
    fn press_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(if self.ok.is_focused(window) {
            ConfirmEvent::Confirmed
        } else {
            ConfirmEvent::Cancelled
        });
    }
}

impl Render for ConfirmDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        // Dev aid (snapshot builds): FERRIS_SNAPSHOT_CONFIRM=yes presses the
        // action button, so a scripted run can discard.
        if cfg!(feature = "snapshot")
            && std::env::var("FERRIS_SNAPSHOT_CONFIRM").as_deref() == Ok("yes")
        {
            cx.emit(ConfirmEvent::Confirmed);
        }
        div()
            .id("confirm-scrim")
            .map(|d| crate::widgets::controls::trap_tab(d, &self.root))
            .role(Role::Dialog)
            .aria_label(self.lines.first().cloned().unwrap_or_default())
            .key_context(CONFIRM_CONTEXT)
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(t.bg.opacity(0.6))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(ConfirmEvent::Cancelled)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.press_focused(window, cx)))
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(ConfirmEvent::Cancelled)))
            .child(
                div()
                    .id("confirm-card")
                    .w(px(440.))
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .bg(t.panel)
                    .border_1()
                    .border_color(t.rule)
                    .rounded(metrics::RADIUS)
                    // Clicks on the card do not reach the scrim.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .font(fonts::heading())
                            .text_size(px(16.))
                            .text_color(t.text)
                            .children(self.lines.iter().map(|l| div().child(l.clone()))),
                    )
                    .child(div().text_color(t.muted).child(self.note.clone()))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                crate::widgets::controls::button(
                                    &t,
                                    "confirm-cancel",
                                    "Cancel",
                                    Some(&self.cancel),
                                )
                                .bg(t.raised)
                                .border_color(t.rule)
                                .text_color(t.text)
                                .on_click(cx.listener(
                                    |_, _: &ClickEvent, _, cx| cx.emit(ConfirmEvent::Cancelled),
                                )),
                            )
                            .child(
                                crate::widgets::controls::button(
                                    &t,
                                    "confirm-ok",
                                    self.action,
                                    Some(&self.ok),
                                )
                                .bg(if self.danger { t.danger } else { t.primary_bg })
                                .text_color(if self.danger {
                                    t.on_cobalt
                                } else {
                                    t.primary_fg
                                })
                                .font_weight(FontWeight::SEMIBOLD)
                                .on_click(cx.listener(
                                    |_, _: &ClickEvent, _, cx| cx.emit(ConfirmEvent::Confirmed),
                                )),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use ferris_core::Patch;
    use ferris_service::Discard;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::{ConfirmDialog, ConfirmEvent};
    use crate::actions::bind_keys;

    fn dialog(
        cx: &mut TestAppContext,
    ) -> (
        Entity<ConfirmDialog>,
        Rc<RefCell<Vec<ConfirmEvent>>>,
        &mut VisualTestContext,
    ) {
        cx.update(bind_keys);
        let what = Discard::Lines(Patch {
            path: "notes.txt".into(),
            text: Vec::new(),
        });
        let (d, cx) = cx.add_window_view(|_, cx| ConfirmDialog::discard(&what, cx));
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        cx.update(|window, cx| {
            cx.subscribe(&d, move |_, e: &ConfirmEvent, _| sink.borrow_mut().push(*e))
                .detach();
            let focus = d.read(cx).initial_focus();
            window.focus(&focus, cx);
        });
        (d, events, cx)
    }

    #[gpui_kit::test]
    fn says_what_runs(cx: &mut TestAppContext) {
        let (d, _, cx) = dialog(cx);
        let lines = d.read_with(cx, |d, _| d.lines.clone());
        assert_eq!(lines, ["Discard lines in notes.txt?"]);
    }

    #[gpui_kit::test]
    fn enter_presses_cancel_first_and_escape_cancels(cx: &mut TestAppContext) {
        let (d, events, cx) = dialog(cx);
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| {
            let ok = d.read(cx).ok.clone();
            window.focus(&ok, cx);
        });
        cx.simulate_keystrokes("enter");
        assert_eq!(
            *events.borrow(),
            [
                ConfirmEvent::Cancelled,
                ConfirmEvent::Cancelled,
                ConfirmEvent::Confirmed
            ]
        );
    }

    /// The app discards only from the dialog's Confirmed, or from the
    /// built-in merge's Save, which can only write a merged file.
    #[test]
    fn every_discard_goes_through_the_dialog() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut calls = Vec::new();
        let mut files = Vec::new();
        let mut dirs = vec![src];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            // Split so this test does not match itself.
            for (at, _) in text.match_indices(concat!("service", ".discard(")) {
                calls.push((path.file_name().unwrap().to_owned(), at, text.clone()));
            }
        }
        assert_eq!(calls.len(), 2, "two discard calls in the app");
        assert!(calls.iter().all(|(file, ..)| file == "repo_view.rs"));
        let text = &calls[0].2;
        let merge = text.find("fn save_resolved").unwrap();
        let merge_end = merge + text[merge..].find("\n    }").unwrap();
        let (merged, confirmed): (Vec<_>, Vec<_>) = calls
            .iter()
            .partition(|(_, at, _)| (merge..merge_end).contains(at));
        assert_eq!(merged.len(), 1, "one in save_resolved");
        assert!(text[merge..merge_end].contains("Discard::Resolved"));
        let (_, at, _) = &confirmed[0];
        // confirm_then runs every confirmed dialog's action.
        let body = text.find("fn confirm_then").unwrap();
        let end = body + text[body..].find("\n    fn ").unwrap();
        assert!((body..end).contains(at), "the call is in confirm_then");
        let handler = &text[body..*at];
        assert!(
            handler.contains("ConfirmEvent::Confirmed"),
            "and only runs on Confirmed"
        );
    }
}
