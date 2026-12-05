//! Repository Settings: remotes, who commits here, and the config file.
//! Each change is one `GitOp`; the view reloads after it.

use std::sync::Arc;

use ferris_core::{IdentityKey, RepoSettings, Result};
use ferris_service::GitOp;
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::OpenRepoConfig;
use crate::fonts;
use crate::issue_links::{IssueLink, rule_problem};
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::views::commit_form::CommitForm;

pub type SettingsReader = Arc<dyn Fn() -> Result<RepoSettings> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoSettingsEvent {
    Run(GitOp),
    /// Ask before removing this remote.
    Remove(String),
    Failed(String),
    /// The issue-tracker link rules are now these.
    IssueLinks(Vec<IssueLink>),
}

impl EventEmitter<RepoSettingsEvent> for RepoSettingsView {}

pub struct RepoSettingsView {
    read: SettingsReader,
    settings: Option<RepoSettings>,
    loading: Task<()>,
    name: Entity<InputState>,
    email: Entity<InputState>,
    add_name: Entity<InputState>,
    add_url: Entity<InputState>,
    /// The remote whose URL is being edited, in `edit_url`.
    editing: Option<String>,
    edit_url: Entity<InputState>,
    /// The identity fields still need filling from the loaded settings.
    fill: bool,
    /// The add line's remote now exists: clear it on the next render.
    clear_add: bool,
    links: Vec<IssueLink>,
    add_pattern: Entity<InputState>,
    add_link: Entity<InputState>,
    /// A rule was added: clear its fields on the next render.
    clear_link: bool,
    _subs: Vec<Subscription>,
}

/// Why a new remote can't be added, or `None` when it can (or when the
/// fields are still empty: nothing to say yet).
fn remote_problem(name: &str, url: &str, existing: &[(String, String)]) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || url.trim().is_empty() {
        return None;
    }
    if name.chars().any(char::is_whitespace) {
        return Some("A remote name can't contain spaces.".to_owned());
    }
    if name.starts_with('-') || url.trim().starts_with('-') {
        return Some("A name or URL can't start with -.".to_owned());
    }
    if existing.iter().any(|(n, _)| n == name) {
        return Some(format!("There is already a remote named {name}."));
    }
    None
}

/// The field's placeholder: what applies when it is empty.
fn inherited(value: Option<&str>) -> String {
    match value {
        Some(v) => format!("{v}, from your global git config"),
        None => "Not set".to_owned(),
    }
}

/// The ops that save the identity fields: only what changed, and an empty
/// field removes the repository's own value.
fn identity_ops(settings: &RepoSettings, name: &str, email: &str) -> Vec<GitOp> {
    [
        (IdentityKey::Name, settings.name.as_deref(), name),
        (IdentityKey::Email, settings.email.as_deref(), email),
    ]
    .into_iter()
    .filter_map(|(key, old, new)| {
        let new = new.trim();
        match (old, new.is_empty()) {
            (None, true) => None,
            (Some(_), true) => Some(GitOp::SetIdentity { key, value: None }),
            (Some(old), false) if old == new => None,
            _ => Some(GitOp::SetIdentity {
                key,
                value: Some(new.to_owned()),
            }),
        }
    })
    .collect()
}

impl RepoSettingsView {
    pub fn new(read: SettingsReader, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |placeholder: &str, window: &mut Window, cx: &mut Context<Self>| {
            let placeholder = placeholder.to_owned();
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let name = field("Not set", window, cx);
        let email = field("Not set", window, cx);
        let add_name = field("Name", window, cx);
        let add_url = field("URL", window, cx);
        let edit_url = field("URL", window, cx);
        let add_pattern = field(r"Pattern, like PROJ-\d+", window, cx);
        let add_link = field("https://tracker.example.com/browse/$0", window, cx);
        let mut subs = Vec::new();
        subs.push(cx.subscribe(&add_pattern, |_, _, e: &InputEvent, cx| {
            if let InputEvent::Change = e {
                cx.notify();
            }
        }));
        subs.push(cx.subscribe(
            &add_link,
            |this: &mut Self, _, e: &InputEvent, cx| match e {
                InputEvent::PressEnter { .. } => this.add_issue_link(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        ));
        for input in [&name, &email, &add_name] {
            subs.push(cx.subscribe(input, |_, _, e: &InputEvent, cx| {
                if let InputEvent::Change = e {
                    cx.notify();
                }
            }));
        }
        subs.push(
            cx.subscribe(&add_url, |this: &mut Self, _, e: &InputEvent, cx| match e {
                InputEvent::PressEnter { .. } => this.add(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
        );
        subs.push(
            cx.subscribe(&edit_url, |this: &mut Self, _, e: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = e {
                    this.save_url(cx);
                }
            }),
        );
        let mut this = Self {
            read,
            settings: None,
            loading: Task::ready(()),
            name,
            email,
            add_name,
            add_url,
            editing: None,
            edit_url,
            fill: false,
            clear_add: false,
            links: Vec::new(),
            add_pattern,
            add_link,
            clear_link: false,
            _subs: subs,
        };
        this.reload(cx);
        this
    }

    /// Read the settings again (on open, and after a change).
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let read = self.read.clone();
        let job = cx.background_executor().spawn(async move { read() });
        self.loading = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(settings) => {
                        this.settings = Some(settings);
                        this.fill = true;
                    }
                    Err(err) => cx.emit(RepoSettingsEvent::Failed(format!(
                        "Couldn't read this repository's settings: {err}"
                    ))),
                }
                cx.notify();
            })
            .ok();
        });
    }

    pub fn set_issue_links(&mut self, links: Vec<IssueLink>, cx: &mut Context<Self>) {
        if self.links != links {
            self.links = links;
            cx.notify();
        }
    }

    fn add_issue_link(&mut self, cx: &mut Context<Self>) {
        let (pattern, url) = (
            Self::text(&self.add_pattern, cx),
            Self::text(&self.add_link, cx),
        );
        if rule_problem(&pattern, &url).is_some() {
            return;
        }
        let mut links = self.links.clone();
        links.push(IssueLink {
            pattern: pattern.trim().to_owned(),
            url: url.trim().to_owned(),
        });
        self.clear_link = true;
        self.set_links(links, cx);
    }

    fn set_links(&mut self, links: Vec<IssueLink>, cx: &mut Context<Self>) {
        self.links = links.clone();
        cx.emit(RepoSettingsEvent::IssueLinks(links));
        cx.notify();
    }

    /// The rules, each with Remove, then a line to add one.
    fn issue_links(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let (pattern, url) = (
            Self::text(&self.add_pattern, cx),
            Self::text(&self.add_link, cx),
        );
        let typed = !pattern.trim().is_empty() || !url.trim().is_empty();
        let problem = rule_problem(&pattern, &url).filter(|_| typed);
        let can_add = typed && problem.is_none();
        let field = |input: &Entity<InputState>| {
            CommitForm::field(t, false)
                .h(px(32.))
                .flex()
                .items_center()
                .child(div().flex_1().min_w_0().child(Input::new(input)))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .when(self.links.is_empty(), |d| {
                d.child(div().text_color(t.faint).child(
                    "Turn issue numbers in commit messages into links. $0 is the whole match, $1 its first group.",
                ))
            })
            .children(self.links.iter().enumerate().map(|(ix, link)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(200.))
                            .flex_none()
                            .truncate()
                            .font(fonts::mono())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.text)
                            .child(link.pattern.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.muted)
                            .child(link.url.clone()),
                    )
                    .child(
                        Self::button(t, ("issue-link-remove", ix), "Remove", true).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let mut links = this.links.clone();
                                if ix < links.len() {
                                    links.remove(ix);
                                    this.set_links(links, cx);
                                }
                            }),
                        ),
                    )
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(field(&self.add_pattern).w(px(200.)).flex_none())
                    .child(field(&self.add_link).flex_1().min_w_0())
                    .child(
                        Self::button(t, "issue-link-add", "Add", can_add).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.add_issue_link(cx),
                        )),
                    ),
            )
            .children(
                problem.map(|p| div().text_size(px(12.)).text_color(t.del_fg).child(p)),
            )
    }

    fn text(input: &Entity<InputState>, cx: &App) -> String {
        input.read(cx).value().to_string()
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        let (name, url) = (
            Self::text(&self.add_name, cx),
            Self::text(&self.add_url, cx),
        );
        let existing = self.settings.as_ref().map_or(&[][..], |s| &s.remotes[..]);
        if name.trim().is_empty()
            || url.trim().is_empty()
            || remote_problem(&name, &url, existing).is_some()
        {
            return;
        }
        cx.emit(RepoSettingsEvent::Run(GitOp::AddRemote {
            name: name.trim().to_owned(),
            url: url.trim().to_owned(),
        }));
    }

    /// One of this screen's changes finished: read again, and clear the
    /// add line if that is what it was.
    pub fn changed(&mut self, added: bool, cx: &mut Context<Self>) {
        self.clear_add |= added;
        self.reload(cx);
    }

    fn start_edit(
        &mut self,
        name: String,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_url.update(cx, |i, cx| {
            i.set_value(url, window, cx);
            i.focus(window, cx);
        });
        self.editing = Some(name);
        cx.notify();
    }

    fn save_url(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.editing.take() else {
            return;
        };
        let url = Self::text(&self.edit_url, cx).trim().to_owned();
        // An edit of the hidden form keeps the hidden credentials, rather
        // than writing "***" into the config as the user name.
        let original = self
            .settings
            .as_ref()
            .and_then(|s| s.remotes.iter().find(|(n, _)| *n == name))
            .map(|(_, u)| u.clone());
        let url = match &original {
            Some(original) => with_hidden_credentials(&url, original),
            None => url,
        };
        // Unchanged: nothing to run.
        if !url.is_empty() && !url.starts_with('-') && Some(&url) != original.as_ref() {
            cx.emit(RepoSettingsEvent::Run(GitOp::SetRemoteUrl { name, url }));
        }
        cx.notify();
    }

    fn save_identity(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = &self.settings else {
            return;
        };
        let ops = identity_ops(
            settings,
            &Self::text(&self.name, cx),
            &Self::text(&self.email, cx),
        );
        for op in ops {
            cx.emit(RepoSettingsEvent::Run(op));
        }
    }

    fn section(t: &Theme, title: &'static str) -> Div {
        div()
            .pt(px(20.))
            .pb(px(8.))
            .font(fonts::heading())
            .text_size(px(type_scale::SMALL_SIZE))
            .text_color(t.faint)
            .child(title)
    }

    fn field(
        t: &Theme,
        input: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let style = CommitForm::style(t);
        input.update(cx, |s, _| s.set_editor_style(style));
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        CommitForm::field(t, focused)
            .h(px(30.))
            .flex()
            .items_center()
            .child(div().flex_1().min_w_0().child(Input::new(input)))
    }

    fn button(
        t: &Theme,
        id: impl Into<ElementId>,
        label: &'static str,
        enabled: bool,
    ) -> Stateful<Div> {
        crate::widgets::controls::button(t, id, label, None).map(|b| {
            if enabled {
                b.bg(t.raised).border_color(t.rule).text_color(t.text)
            } else {
                b.bg(transparent_black())
                    .border_color(t.rule)
                    .text_color(t.faint)
                    .cursor_default()
            }
        })
    }

    fn remotes(&self, t: &Theme, s: &RepoSettings, window: &Window, cx: &mut Context<Self>) -> Div {
        let mut list = div()
            .flex()
            .flex_col()
            .border_1()
            .border_color(t.rule)
            .rounded(metrics::RADIUS);
        if s.remotes.is_empty() {
            list = list.child(
                div()
                    .h(metrics::ROW_HEIGHT)
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .text_color(t.muted)
                    .child("This repository has no remotes."),
            );
        }
        for (ix, (name, url)) in s.remotes.iter().enumerate() {
            let editing = self.editing.as_deref() == Some(name.as_str());
            let shown = ferris_core::redact(url).into_owned();
            let row = div()
                .min_h(metrics::ROW_HEIGHT)
                .py(px(4.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(12.))
                .when(ix > 0, |d| d.border_t_1().border_color(t.rule))
                .child(
                    div()
                        .w(px(140.))
                        .flex_none()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child(name.clone()),
                );
            let row = if editing {
                row.child(
                    Self::field(t, &self.edit_url, window, cx)
                        .flex_1()
                        .min_w_0(),
                )
                .child(
                    Self::button(t, "remote-save", "Save", true)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_url(cx))),
                )
                .child(
                    Self::button(t, "remote-cancel", "Cancel", true).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.editing = None;
                            cx.notify();
                        },
                    )),
                )
            } else {
                let (n, u) = (name.clone(), shown.clone());
                let remove = name.clone();
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.muted)
                        .child(shown),
                )
                .child(
                    crate::widgets::controls::button(t, ("remote-edit", ix), "Edit URL", None)
                        .bg(t.raised)
                        .border_color(t.rule)
                        .text_color(t.text)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.start_edit(n.clone(), u.clone(), window, cx)
                        })),
                )
                .child(
                    crate::widgets::controls::button(t, ("remote-remove", ix), "Remove…", None)
                        .bg(t.raised)
                        .border_color(t.rule)
                        .text_color(t.text)
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                            cx.emit(RepoSettingsEvent::Remove(remove.clone()))
                        })),
                )
            };
            list = list.child(row);
        }
        let (name, url) = (
            Self::text(&self.add_name, cx),
            Self::text(&self.add_url, cx),
        );
        let problem = remote_problem(&name, &url, &s.remotes);
        let can_add = !name.trim().is_empty() && !url.trim().is_empty() && problem.is_none();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(list)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Self::field(t, &self.add_name, window, cx)
                            .w(px(160.))
                            .flex_none(),
                    )
                    .child(Self::field(t, &self.add_url, window, cx).flex_1().min_w_0())
                    .child(
                        Self::button(t, "remote-add", "Add remote", can_add)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.add(cx))),
                    ),
            )
            .when_some(problem, |d, why| {
                d.child(div().text_color(t.danger).child(why))
            })
    }

    /// The LFS patterns, each with Stop Tracking.
    fn lfs(t: &Theme, s: &RepoSettings, cx: &mut Context<Self>) -> Div {
        if s.lfs_patterns.is_empty() {
            return div().text_color(t.faint).child(
                "No files go through LFS. Track one from its right-click menu in File Status.",
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(s.lfs_patterns.iter().enumerate().map(|(ix, pattern)| {
                let untrack = pattern.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font(fonts::mono())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.text)
                            .child(pattern.clone()),
                    )
                    .child(
                        crate::widgets::controls::button(t, ("lfs-untrack", ix), "Stop Tracking", None)
                            .bg(t.raised)
                            .border_color(t.rule)
                            .text_color(t.text)
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.emit(RepoSettingsEvent::Run(GitOp::LfsUntrack {
                                    pattern: untrack.clone(),
                                }))
                            })),
                    )
            }))
            .child(div().text_size(px(12.)).text_color(t.faint).child(
                "Stop Tracking edits .gitattributes only; files already stored with LFS stay so until they are committed again.",
            ))
    }

    fn identity(&mut self, t: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let Some(s) = self.settings.clone() else {
            return div();
        };
        if std::mem::take(&mut self.fill) {
            let pairs = [
                (&self.name, s.name.clone(), s.inherited_name.as_deref()),
                (&self.email, s.email.clone(), s.inherited_email.as_deref()),
            ];
            for (input, value, from) in pairs {
                let placeholder = inherited(from);
                input.update(cx, |i, cx| {
                    i.set_value(value.unwrap_or_default(), window, cx);
                    i.set_placeholder(placeholder, window, cx);
                });
            }
        }
        let changed = !identity_ops(
            &s,
            &Self::text(&self.name, cx),
            &Self::text(&self.email, cx),
        )
        .is_empty();
        let row = |label: &'static str, field: Div| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .w(px(60.))
                        .flex_none()
                        .text_color(t.muted)
                        .child(label),
                )
                .child(field.flex_1().min_w_0())
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(row("Name", Self::field(t, &self.name, window, cx)))
            .child(row("Email", Self::field(t, &self.email, window, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(t.faint)
                            .child("Leave a field empty to use your global setting."),
                    )
                    .child(Self::button(t, "identity-save", "Save", changed).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.save_identity(cx)),
                    )),
            )
    }
}

impl Render for RepoSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        if std::mem::take(&mut self.clear_link) {
            for input in [&self.add_pattern, &self.add_link] {
                input.update(cx, |i, cx| i.set_value(String::new(), window, cx));
            }
        }
        if std::mem::take(&mut self.clear_add) {
            for input in [&self.add_name, &self.add_url] {
                input.update(cx, |i, cx| i.set_value(String::new(), window, cx));
            }
        }
        let body = match self.settings.clone() {
            None => div()
                .pt(px(40.))
                .flex()
                .justify_center()
                .text_color(t.muted)
                .child("Reading settings…"),
            Some(s) => div()
                .flex()
                .flex_col()
                .child(Self::section(&t, "REMOTES"))
                .child(self.remotes(&t, &s, window, cx))
                .child(Self::section(&t, "WHO COMMITS HERE"))
                .child(self.identity(&t, window, cx))
                .child(Self::section(&t, "ISSUE TRACKER LINKS"))
                .child(self.issue_links(&t, cx))
                .child(Self::section(&t, "LARGE FILES (LFS)"))
                .child(Self::lfs(&t, &s, cx))
                .child(Self::section(&t, "ADVANCED"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            Self::button(&t, "open-config", "Open .git/config in Editor", true)
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(OpenRepoConfig), cx)
                                }),
                        )
                        .child(
                            div()
                                .text_color(t.faint)
                                .child("For settings this screen doesn't cover."),
                        ),
                ),
        };
        div()
            .id("repo-settings")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" && this.editing.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .max_w(px(720.))
                    .w_full()
                    .mx_auto()
                    .px(px(24.))
                    .pb(px(24.))
                    .child(body),
            )
    }
}

/// `edited` with the credentials `redact` hid as `***` put back from
/// `original`: `https://***@host/b.git` from `https://u:t@host/a.git` gives
/// `https://u:t@host/b.git`.
fn with_hidden_credentials(edited: &str, original: &str) -> String {
    let userinfo = |url: &str| -> Option<(usize, usize)> {
        let start = url.find("://")? + 3;
        let end = url[start..]
            .find(['/', '?', '#'])
            .map_or(url.len(), |e| start + e);
        let at = url[start..end].rfind('@')?;
        Some((start, start + at))
    };
    let out = match (userinfo(edited), userinfo(original)) {
        (Some((s, e)), Some((os, oe))) if &edited[s..e] == "***" => {
            format!("{}{}{}", &edited[..s], &original[os..oe], &edited[e..])
        }
        _ => edited.to_owned(),
    };
    // Secret query values (`?token=***`) are masked too: a query left
    // exactly as shown keeps the real values.
    let query = |url: &str| url.split_once('?').map(|(_, q)| q.to_owned());
    let shown = ferris_core::redact(original);
    match (out.split_once('?'), query(original), query(&shown)) {
        (Some((base, typed)), Some(real), Some(masked)) if typed == masked && typed != real => {
            format!("{base}?{real}")
        }
        _ => out,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn editing_a_hidden_url_keeps_its_credentials() {
        let original = "https://u:TOKEN@host/a.git";
        assert_eq!(
            super::with_hidden_credentials("https://***@host/b.git", original),
            "https://u:TOKEN@host/b.git"
        );
        assert_eq!(
            super::with_hidden_credentials("https://me@other/b.git", original),
            "https://me@other/b.git",
            "new credentials typed in are kept"
        );
        let original = "https://host/a.git?token=SECRET&x=1";
        assert_eq!(
            super::with_hidden_credentials("https://host/b.git?token=***&x=1", original),
            "https://host/b.git?token=SECRET&x=1",
            "a masked query keeps its secret"
        );
        assert_eq!(
            super::with_hidden_credentials("https://host/b.git?token=new", original),
            "https://host/b.git?token=new"
        );
        assert_eq!(
            super::with_hidden_credentials("git@host:b.git", original),
            "git@host:b.git"
        );
    }

    use ferris_core::{IdentityKey, RepoSettings};
    use ferris_service::GitOp;

    use super::{identity_ops, inherited, remote_problem};

    #[test]
    fn a_new_remote_is_checked_as_you_type() {
        let existing = [("origin".to_owned(), "u".to_owned())];
        assert_eq!(remote_problem("", "", &existing), None, "nothing typed yet");
        assert_eq!(remote_problem("up", "https://x", &existing), None);
        assert_eq!(
            remote_problem("origin", "https://x", &existing).as_deref(),
            Some("There is already a remote named origin.")
        );
        assert_eq!(
            remote_problem("my fork", "https://x", &existing).as_deref(),
            Some("A remote name can't contain spaces.")
        );
        assert!(remote_problem("up", "--upload-pack=x", &existing).is_some());
    }

    #[test]
    fn identity_saves_only_what_changed() {
        let s = RepoSettings {
            name: Some("Ada".into()),
            ..Default::default()
        };
        assert_eq!(identity_ops(&s, "Ada", ""), []);
        assert_eq!(
            identity_ops(&s, "", "ada@example.com"),
            [
                GitOp::SetIdentity {
                    key: IdentityKey::Name,
                    value: None
                },
                GitOp::SetIdentity {
                    key: IdentityKey::Email,
                    value: Some("ada@example.com".into())
                },
            ]
        );
        assert_eq!(inherited(Some("Ada")), "Ada, from your global git config");
        assert_eq!(inherited(None), "Not set");
    }
}
