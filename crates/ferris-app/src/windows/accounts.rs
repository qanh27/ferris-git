//! Settings' hosting accounts: sign in to GitHub or Bitbucket with a token,
//! which is checked with the service, then kept in the Keychain (where
//! git's HTTPS pushes and pulls find it too). Only the service and the
//! username are kept in settings.toml.

use std::path::PathBuf;

use ferris_core::{Account, Hosting};
use ferris_service::GitEnv;
use ferris_service::hosting;
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::settings;
use crate::theme::{self, Theme};
use crate::views::commit_form::CommitForm;
use crate::widgets::controls::segment;

/// Where a sign-in is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Idle,
    Checking,
    Problem(String),
}

pub struct AccountsEditor {
    hosting: Hosting,
    username: Entity<InputState>,
    token: Entity<InputState>,
    status: Status,
    /// Fields to clear on the next render (it needs the window).
    clear: bool,
    signing_in: Task<()>,
    _subs: Vec<Subscription>,
}

/// git, and the folder to run it in, for credential commands outside any
/// repository.
pub fn git_env(cx: &App) -> Result<(GitEnv, PathBuf), String> {
    let env = GitEnv::detect_with(settings::get(cx).git_path.as_deref())
        .map_err(|e| format!("Couldn't find git: {e}"))?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    Ok((env, home))
}

/// Why the add line can't sign in yet; `None` when it can.
fn missing(hosting: Hosting, username: &str, token: &str) -> Option<&'static str> {
    if token.trim().is_empty() {
        return Some("Paste a token");
    }
    (hosting == Hosting::Bitbucket && username.trim().is_empty())
        .then_some("Bitbucket needs the username the token belongs to")
}

impl AccountsEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let username = cx.new(|cx| InputState::new(window, cx).placeholder("Username"));
        let token = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Personal access token")
        });
        let mut subs = vec![cx.observe_global::<settings::Settings>(|_, cx| cx.notify())];
        for input in [&username, &token] {
            subs.push(
                cx.subscribe(input, |this: &mut Self, _, e: &InputEvent, cx| match e {
                    InputEvent::PressEnter { .. } => this.sign_in(cx),
                    InputEvent::Change => {
                        if matches!(this.status, Status::Problem(_)) {
                            this.status = Status::Idle;
                        }
                        cx.notify()
                    }
                    _ => {}
                }),
            );
        }
        Self {
            hosting: Hosting::GitHub,
            username,
            token,
            status: Status::Idle,
            clear: false,
            signing_in: Task::ready(()),
            _subs: subs,
        }
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let hosting = self.hosting;
        let username = self.username.read(cx).value().trim().to_owned();
        let token = self.token.read(cx).value().trim().to_owned();
        if self.status == Status::Checking || missing(hosting, &username, &token).is_some() {
            return;
        }
        let (env, home) = match git_env(cx) {
            Ok(found) => found,
            Err(why) => {
                self.status = Status::Problem(why);
                cx.notify();
                return;
            }
        };
        self.status = Status::Checking;
        let job = cx.background_executor().spawn(async move {
            let name = hosting::check_token(hosting, &username, &token)?;
            // GitHub knows the name from the token; Bitbucket's token works
            // with the username it was made for.
            let account = Account {
                hosting,
                username: if hosting == Hosting::GitHub {
                    name
                } else {
                    username
                },
            };
            hosting::save_token(&env, &home, &account, &token)?;
            Ok::<_, hosting::HostingError>(account)
        });
        self.signing_in = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(account) => {
                        this.status = Status::Idle;
                        this.clear = true;
                        settings::update(cx, move |s| {
                            s.accounts.retain(|a| a != &account);
                            s.accounts.push(account);
                        });
                    }
                    Err(err) => {
                        tracing::warn!("sign-in to {} failed: {err}", hosting.label());
                        this.status = Status::Problem(err.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    fn remove(&mut self, account: Account, cx: &mut Context<Self>) {
        let found = git_env(cx);
        let gone = account.clone();
        settings::update(cx, move |s| s.accounts.retain(|a| a != &gone));
        let Ok((env, home)) = found else {
            return;
        };
        // The account leaves the list either way; a token left behind is
        // only logged (git would still use it for HTTPS).
        cx.background_executor()
            .spawn(async move {
                if let Err(err) = hosting::forget_token(&env, &home, &account) {
                    tracing::warn!("couldn't forget the token for {}: {err}", account.username);
                }
            })
            .detach();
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

impl Render for AccountsEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        if std::mem::take(&mut self.clear) {
            for input in [&self.username, &self.token] {
                input.update(cx, |i, cx| i.set_value(String::new(), window, cx));
            }
        }
        let accounts = settings::get(cx).accounts.clone();
        let username = self.username.read(cx).value().to_string();
        let token = self.token.read(cx).value().to_string();
        let checking = self.status == Status::Checking;
        let can_sign_in = !checking && missing(self.hosting, &username, &token).is_none();
        let field = |input: &Entity<InputState>| {
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            CommitForm::field(&t, focused)
                .h(px(30.))
                .flex()
                .items_center()
                .child(div().flex_1().min_w_0().child(Input::new(input)))
        };
        let bitbucket = self.hosting == Hosting::Bitbucket;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(12.)).text_color(t.faint).child(
                "Sign in with a token to browse your repositories when cloning. The token is kept in the Keychain, where git also uses it to push and pull over HTTPS.",
            ))
            .children(accounts.iter().enumerate().map(|(ix, a)| {
                let gone = a.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(100.))
                            .flex_none()
                            .text_color(t.muted)
                            .child(a.hosting.label()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.text)
                            .child(a.username.clone()),
                    )
                    .child(Self::button(&t, ("account-remove", ix), "Remove", true).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.remove(gone.clone(), cx)
                        }),
                    ))
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex().flex_none().children(Hosting::ALL.map(|h| {
                        segment(&t, ("account-hosting", h as usize), h.label(), self.hosting == h)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.hosting = h;
                                this.status = Status::Idle;
                                cx.notify();
                            }))
                    })))
                    .when(bitbucket, |d| d.child(field(&self.username).w(px(160.)).flex_none()))
                    .child(field(&self.token).flex_1().min_w_0())
                    .child(
                        Self::button(
                            &t,
                            "account-sign-in",
                            if checking { "Checking…" } else { "Sign in" },
                            can_sign_in,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.sign_in(cx))),
                    ),
            )
            .children(match &self.status {
                Status::Problem(why) => Some(
                    div()
                        .text_size(px(12.))
                        .text_color(t.del_fg)
                        .child(why.clone()),
                ),
                _ => None,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::missing;
    use ferris_core::Hosting;

    #[test]
    fn accounts_read_from_settings_toml() {
        let s: crate::settings::Settings = toml::from_str(
            "[[accounts]]\nhosting = \"github\"\nusername = \"ada\"\n\n[[accounts]]\nhosting = \"bitbucket\"\nusername = \"bo\"\n",
        )
        .unwrap();
        let hosts: Vec<_> = s.accounts.iter().map(|a| a.hosting).collect();
        assert_eq!(hosts, [Hosting::GitHub, Hosting::Bitbucket]);
    }

    #[test]
    fn signing_in_needs_a_token_and_for_bitbucket_a_username() {
        assert!(missing(Hosting::GitHub, "", " ").is_some());
        assert_eq!(missing(Hosting::GitHub, "", "ghp_x"), None);
        assert!(missing(Hosting::Bitbucket, "", "t").is_some());
        assert_eq!(missing(Hosting::Bitbucket, "ada", "t"), None);
    }
}
