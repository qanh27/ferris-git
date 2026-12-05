//! The clone dialog's list of a signed-in account's repositories: pick an
//! account, filter by name or description, and click one to fill the URL
//! (HTTPS or SSH).

use std::rc::Rc;

use ferris_core::Account;
use ferris_service::hosting::{self, RemoteRepo};
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme::{self, Theme, metrics};
use crate::views::commit_form::CommitForm;
use crate::widgets::controls::segment;

pub enum RepoBrowserEvent {
    /// Clone this URL.
    Picked(String),
}

impl EventEmitter<RepoBrowserEvent> for RepoBrowser {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Load {
    Loading,
    Loaded(Rc<Vec<RemoteRepo>>),
    Failed(String),
}

pub struct RepoBrowser {
    accounts: Vec<Account>,
    account: usize,
    ssh: bool,
    filter: Entity<InputState>,
    load: Load,
    /// Replacing it drops (cancels) an older load.
    loading: Task<()>,
    _sub: Subscription,
}

/// The repositories whose name or description has `filter` in it, any case.
fn matching<'a>(repos: &'a [RemoteRepo], filter: &str) -> Vec<&'a RemoteRepo> {
    let filter = filter.trim().to_lowercase();
    repos
        .iter()
        .filter(|r| {
            filter.is_empty()
                || r.name.to_lowercase().contains(&filter)
                || r.description.to_lowercase().contains(&filter)
        })
        .collect()
}

impl RepoBrowser {
    /// `accounts` are the signed-in ones; the first is listed.
    pub fn new(accounts: Vec<Account>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter repositories"));
        let sub = cx.subscribe(&filter, |_, _, e: &InputEvent, cx| {
            if let InputEvent::Change = e {
                cx.notify();
            }
        });
        let mut this = Self {
            accounts,
            account: 0,
            ssh: false,
            filter,
            load: Load::Loading,
            loading: Task::ready(()),
            _sub: sub,
        };
        this.reload(cx);
        this
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.load = Load::Loading;
        let Some(account) = self.accounts.get(self.account).cloned() else {
            return;
        };
        if cfg!(feature = "snapshot")
            && let Ok(path) = std::env::var("FERRIS_SNAPSHOT_REPOS")
        {
            // Dev aid: a GitHub list from a file, as if fetched.
            self.load = std::fs::read_to_string(path)
                .ok()
                .and_then(|t| hosting::github_repos_from_json(&t))
                .map_or_else(
                    || Load::Failed("bad FERRIS_SNAPSHOT_REPOS".into()),
                    |r| Load::Loaded(Rc::new(r)),
                );
            return;
        }
        let found = crate::windows::accounts::git_env(cx);
        let job = cx.background_executor().spawn(async move {
            let (env, home) = found?;
            let token = hosting::token(&env, &home, &account).map_err(|e| e.to_string())?;
            hosting::repositories(&account, &token).map_err(|e| e.to_string())
        });
        self.loading = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                this.load = match result {
                    Ok(repos) => Load::Loaded(Rc::new(repos)),
                    Err(why) => {
                        tracing::warn!("listing repositories failed: {why}");
                        Load::Failed(why)
                    }
                };
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    fn bar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .children(self.accounts.iter().enumerate().map(|(ix, a)| {
                        let label = format!("{} {}", a.hosting.label(), a.username);
                        segment(t, ("clone-account", ix), label, self.account == ix).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if this.account != ix {
                                    this.account = ix;
                                    this.reload(cx);
                                }
                            }),
                        )
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .children([(false, "HTTPS"), (true, "SSH")].map(|(ssh, label)| {
                        segment(t, ("clone-protocol", ssh as usize), label, self.ssh == ssh)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.ssh = ssh;
                                cx.notify();
                            }))
                    })),
            )
    }
}

impl Render for RepoBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let style = CommitForm::style(&t);
        self.filter.update(cx, |s, _| s.set_editor_style(style));
        let focused = self.filter.read(cx).focus_handle(cx).is_focused(window);
        let filter = self.filter.read(cx).value().to_string();
        let ssh = self.ssh;
        let notice = |text: String| {
            div()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .px(px(12.))
                .text_size(px(12.))
                .text_color(t.muted)
                .child(text)
        };
        let body = match &self.load {
            Load::Loading => notice("Loading repositories…".into()).into_any_element(),
            Load::Failed(why) => div()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .px(px(12.))
                .text_size(px(12.))
                .text_color(t.del_fg)
                .child(format!("Couldn't list repositories. {why}"))
                .into_any_element(),
            Load::Loaded(repos) => {
                let shown = matching(repos, &filter);
                if shown.is_empty() {
                    notice(if repos.is_empty() {
                        "This account has no repositories.".into()
                    } else {
                        "No repositories match.".into()
                    })
                    .into_any_element()
                } else {
                    div()
                        .id("clone-repos-list")
                        .h_full()
                        .overflow_y_scroll()
                        .children(shown.into_iter().enumerate().map(|(ix, r)| {
                            let url = if ssh { r.ssh.clone() } else { r.https.clone() };
                            crate::widgets::controls::focus_ring(div().id(("clone-repo", ix)), &t)
                                .role(Role::Button)
                                .aria_label(SharedString::from(r.name.clone()))
                                .h(px(30.))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.raised))
                                .child(div().flex_none().text_color(t.text).child(r.name.clone()))
                                .when(r.private, |d| {
                                    d.child(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.))
                                            .text_color(t.faint)
                                            .child("private"),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(t.faint)
                                        .child(r.description.clone()),
                                )
                                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                    cx.emit(RepoBrowserEvent::Picked(url.clone()))
                                }))
                        }))
                        .into_any_element()
                }
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(self.bar(&t, cx))
            .child(
                CommitForm::field(&t, focused)
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(Input::new(&self.filter))),
            )
            .child(
                div()
                    .h(px(180.))
                    .border_1()
                    .border_color(t.rule)
                    .rounded(metrics::RADIUS)
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::matching;
    use ferris_service::hosting::RemoteRepo;

    fn repo(name: &str, description: &str) -> RemoteRepo {
        RemoteRepo {
            name: name.into(),
            description: description.into(),
            private: false,
            https: String::new(),
            ssh: String::new(),
        }
    }

    #[test]
    fn the_filter_matches_names_and_descriptions_in_any_case() {
        let repos = [repo("ada/Engine", ""), repo("ada/site", "The web SITE")];
        let names = |f: &str| -> Vec<String> {
            matching(&repos, f).iter().map(|r| r.name.clone()).collect()
        };
        assert_eq!(names(""), ["ada/Engine", "ada/site"]);
        assert_eq!(names("engine"), ["ada/Engine"]);
        assert_eq!(names(" web "), ["ada/site"]);
        assert!(names("nope").is_empty());
    }
}
