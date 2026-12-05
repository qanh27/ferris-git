//! Custom actions: the person's own shell commands, offered in the commit,
//! file and Repository menus. A command runs with `/bin/sh` in the
//! repository; `$REPO`, `$SHA` and `$FILE` reach it as environment
//! variables, so a file name can't inject shell (quote them: `"$FILE"`).

use std::path::{Path, PathBuf};

use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::actions::RunCustomAction;
use crate::fonts;
use crate::menus::side_menu::{Entry, item};
use crate::settings;
use crate::theme::{self, Theme, fonts as type_scale};
use crate::views::commit_form::CommitForm;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomAction {
    /// The menu item's label; actions are found by it, so it is unique.
    pub name: String,
    /// A `/bin/sh` command line.
    pub command: String,
}

/// Why an action can't be saved (`existing` excludes the one being
/// edited); `None` when it can.
pub fn problem(name: &str, command: &str, existing: &[CustomAction]) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || command.trim().is_empty() {
        return Some("Fill in both the name and the command".to_owned());
    }
    existing
        .iter()
        .any(|a| a.name == name)
        .then(|| format!("There's already an action named {name}"))
}

/// Menu items for every action, run on `sha` and `file` when given; empty
/// when there are no actions.
pub fn entries(actions: &[CustomAction], sha: Option<String>, file: Option<PathBuf>) -> Vec<Entry> {
    if actions.is_empty() {
        return Vec::new();
    }
    std::iter::once(Entry::Separator)
        .chain(actions.iter().map(|a| {
            item(
                a.name.clone(),
                RunCustomAction {
                    name: a.name.clone(),
                    sha: sha.clone(),
                    file: file.clone(),
                },
            )
        }))
        .collect()
}

/// The process for `command` in `repo`. Variables not given are unset, so
/// a script can tell (`${SHA:-HEAD}`).
pub fn process(
    command: &str,
    repo: &Path,
    sha: Option<&str>,
    file: Option<&Path>,
) -> std::process::Command {
    let mut p = std::process::Command::new("/bin/sh");
    p.arg("-c")
        .arg(command)
        .current_dir(repo)
        .env("REPO", repo)
        .env_remove("SHA")
        .env_remove("FILE")
        .stdin(std::process::Stdio::null());
    if let Some(sha) = sha {
        p.env("SHA", sha);
    }
    if let Some(file) = file {
        p.env("FILE", file);
    }
    p
}

/// Settings' list of actions, each with Edit and Remove, and a line to add
/// one (or save the one being edited).
pub struct CustomActionsEditor {
    name: Entity<InputState>,
    command: Entity<InputState>,
    /// The name of the action loaded into the fields to edit.
    editing: Option<String>,
    /// Fields to set on the next render (it needs the window).
    fill: Option<(String, String)>,
    _subs: Vec<Subscription>,
}

impl CustomActionsEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name, like Open on CI"));
        let command = cx.new(|cx| {
            InputState::new(window, cx).placeholder(r#"open "https://ci.example.com/commit/$SHA""#)
        });
        let mut subs = vec![cx.observe_global::<settings::Settings>(|_, cx| cx.notify())];
        for input in [&name, &command] {
            subs.push(
                cx.subscribe(input, |this: &mut Self, _, e: &InputEvent, cx| match e {
                    InputEvent::PressEnter { .. } => this.save(cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                }),
            );
        }
        Self {
            name,
            command,
            editing: None,
            fill: None,
            _subs: subs,
        }
    }

    fn texts(&self, cx: &App) -> (String, String) {
        (
            self.name.read(cx).value().to_string(),
            self.command.read(cx).value().to_string(),
        )
    }

    /// The actions other than the one being edited.
    fn others(&self, cx: &App) -> Vec<CustomAction> {
        settings::get(cx)
            .custom_actions
            .iter()
            .filter(|a| Some(&a.name) != self.editing.as_ref())
            .cloned()
            .collect()
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (name, command) = self.texts(cx);
        if problem(&name, &command, &self.others(cx)).is_some() {
            return;
        }
        let action = CustomAction {
            name: name.trim().to_owned(),
            command: command.trim().to_owned(),
        };
        let editing = self.editing.take();
        settings::update(cx, move |s| {
            match editing
                .as_ref()
                .and_then(|n| s.custom_actions.iter().position(|a| &a.name == n))
            {
                Some(ix) => s.custom_actions[ix] = action,
                None => s.custom_actions.push(action),
            }
        });
        self.fill = Some(Default::default());
        cx.notify();
    }

    fn button(t: &Theme, id: impl Into<ElementId>, label: &'static str, on: bool) -> Stateful<Div> {
        crate::widgets::controls::button(t, id, label, None).map(|b| {
            if on {
                b.bg(t.raised).border_color(t.rule).text_color(t.text)
            } else {
                b.bg(transparent_black())
                    .border_color(t.rule)
                    .text_color(t.faint)
                    .cursor_default()
            }
        })
    }
}

impl Render for CustomActionsEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        if let Some((name, command)) = self.fill.take() {
            self.name.update(cx, |i, cx| i.set_value(name, window, cx));
            self.command
                .update(cx, |i, cx| i.set_value(command, window, cx));
        }
        let actions = settings::get(cx).custom_actions.clone();
        let (name, command) = self.texts(cx);
        let typed = !name.trim().is_empty() || !command.trim().is_empty();
        let problem = problem(&name, &command, &self.others(cx)).filter(|_| typed);
        let can_save = typed && problem.is_none();
        let field = |input: &Entity<InputState>, mono: bool| {
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            CommitForm::field(&t, focused)
                .h(px(30.))
                .flex()
                .items_center()
                .when(mono, |d| {
                    d.font(fonts::mono()).text_size(px(type_scale::SMALL_SIZE))
                })
                .child(div().flex_1().min_w_0().child(Input::new(input)))
        };
        let editing = self.editing.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(12.)).text_color(t.faint).child(
                "Your own commands, in the commit, file and Repository menus. They run with /bin/sh in the repository: $REPO is its folder, $SHA the commit and $FILE the file you right-clicked. Quote them, as in \"$FILE\". Output goes to the command log.",
            ))
            .children(actions.iter().enumerate().map(|(ix, a)| {
                let (edit, remove) = (a.clone(), a.name.clone());
                let is_editing = editing.as_ref() == Some(&a.name);
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(160.))
                            .flex_none()
                            .truncate()
                            .text_color(if is_editing { t.link } else { t.text })
                            .child(a.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font(fonts::mono())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.muted)
                            .child(a.command.clone()),
                    )
                    .child(Self::button(&t, ("custom-edit", ix), "Edit", true).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.editing = Some(edit.name.clone());
                            this.fill = Some((edit.name.clone(), edit.command.clone()));
                            cx.notify();
                        }),
                    ))
                    .child(Self::button(&t, ("custom-remove", ix), "Remove", true).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let name = remove.clone();
                            if this.editing.as_ref() == Some(&name) {
                                this.editing = None;
                                this.fill = Some(Default::default());
                            }
                            settings::update(cx, move |s| {
                                s.custom_actions.retain(|a| a.name != name)
                            });
                        }),
                    ))
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(field(&self.name, false).w(px(160.)).flex_none())
                    .child(field(&self.command, true).flex_1().min_w_0())
                    .when(editing.is_some(), |d| {
                        d.child(Self::button(&t, "custom-cancel", "Cancel", true).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.editing = None;
                                this.fill = Some(Default::default());
                                cx.notify();
                            }),
                        ))
                    })
                    .child(
                        Self::button(
                            &t,
                            "custom-save",
                            if editing.is_some() { "Save" } else { "Add" },
                            can_save,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))),
                    ),
            )
            .children(problem.map(|p| div().text_size(px(12.)).text_color(t.del_fg).child(p)))
    }
}

#[cfg(test)]
mod tests {
    use super::{CustomAction, entries, problem, process};
    use crate::menus::side_menu::Entry;

    fn action(name: &str) -> CustomAction {
        CustomAction {
            name: name.into(),
            command: "true".into(),
        }
    }

    #[test]
    fn actions_need_a_unique_name_and_a_command() {
        let existing = [action("Open CI")];
        assert!(problem("", "x", &existing).is_some());
        assert!(problem("New", " ", &existing).is_some());
        assert!(problem(" Open CI ", "x", &existing).is_some(), "taken");
        assert_eq!(problem("Lint", "make lint", &existing), None);
    }

    #[test]
    fn menus_get_a_separator_then_each_action() {
        assert!(entries(&[], None, None).is_empty());
        let got = entries(&[action("A"), action("B")], Some("abc".into()), None);
        let labels: Vec<String> = got
            .iter()
            .map(|e| match e {
                Entry::Item { label, .. } => label.clone(),
                Entry::Separator => "—".into(),
            })
            .collect();
        assert_eq!(labels, ["—", "A", "B"]);
    }

    #[test]
    fn variables_reach_the_command_without_being_parsed_by_the_shell() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        let file = std::path::Path::new("a b; touch hacked.txt");
        let out = process(
            r#"printf '%s|%s|%s|%s' "$REPO" "$SHA" "$FILE" "${UNSET_SHA:-none}""#,
            dir.path(),
            Some("abc123"),
            Some(file),
        )
        .output()
        .unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("{}|abc123|a b; touch hacked.txt|none", dir.path().display())
        );
        assert!(!dir.path().join("hacked.txt").exists());
        // Unset when not given.
        let out = process(r#"printf '%s' "${SHA-unset}""#, dir.path(), None, None)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "unset");
    }
}
