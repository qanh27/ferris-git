//! Settings' SSH keys: the keys in `~/.ssh`, each with Copy public key, Add
//! to agent (its passphrase also goes to the Keychain) and Upload to a
//! signed-in account; and a line to generate an ed25519 key.

use std::path::PathBuf;

use ferris_core::Account;
use ferris_service::hosting;
use ferris_service::ssh_keys::{self, SshError, SshKey};
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::*;

use crate::fonts;
use crate::settings;
use crate::theme::{self, Theme, fonts as type_scale};
use crate::views::commit_form::CommitForm;

/// The last thing done, or why it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Idle,
    Working(String),
    Done(String),
    Problem(String),
}

pub struct SshKeysEditor {
    dir: PathBuf,
    keys: Vec<SshKey>,
    name: Entity<InputState>,
    passphrase: Entity<InputState>,
    status: Status,
    /// Fields to clear on the next render (it needs the window).
    clear: bool,
    job: Task<()>,
    _subs: Vec<Subscription>,
}

/// `~/.ssh` (snapshot builds: `FERRIS_SSH_DIR`).
fn ssh_dir() -> PathBuf {
    if cfg!(feature = "snapshot")
        && let Some(dir) = std::env::var_os("FERRIS_SSH_DIR")
    {
        return dir.into();
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".ssh")
}

/// `dir` with the home folder written `~`.
fn shown_dir(dir: &std::path::Path) -> String {
    match std::env::var_os("HOME")
        .and_then(|h| dir.strip_prefix(h).ok().map(|r| r.display().to_string()))
    {
        Some(rest) if rest.is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{rest}"),
        None => dir.display().to_string(),
    }
}

/// The Upload button's label: the service, and the username when two
/// accounts share it.
fn upload_label(account: &Account, all: &[Account]) -> String {
    let shared = all.iter().filter(|a| a.hosting == account.hosting).count() > 1;
    if shared {
        format!("Upload to {} {}", account.hosting.label(), account.username)
    } else {
        format!("Upload to {}", account.hosting.label())
    }
}

/// The name a new key gets: the typed one, else `id_ed25519`.
fn new_name(typed: &str) -> String {
    match typed.trim() {
        "" => "id_ed25519".to_owned(),
        name => name.to_owned(),
    }
}

impl SshKeysEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("id_ed25519"));
        let passphrase = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Passphrase (optional)")
        });
        let mut subs = vec![cx.observe_global::<settings::Settings>(|_, cx| cx.notify())];
        for input in [&name, &passphrase] {
            subs.push(
                cx.subscribe(input, |this: &mut Self, _, e: &InputEvent, cx| {
                    if let InputEvent::Change = e {
                        if matches!(this.status, Status::Problem(_)) {
                            this.status = Status::Idle;
                        }
                        cx.notify();
                    }
                }),
            );
        }
        let mut this = Self {
            dir: ssh_dir(),
            keys: Vec::new(),
            name,
            passphrase,
            status: Status::Idle,
            clear: false,
            job: Task::ready(()),
            _subs: subs,
        };
        this.reload(cx);
        this
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let dir = self.dir.clone();
        let job = cx
            .background_executor()
            .spawn(async move { ssh_keys::list(&dir) });
        self.job = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(keys) => this.keys = keys,
                    Err(err) => this.status = Status::Problem(err.to_string()),
                }
                cx.notify();
            })
            .ok();
        });
    }

    /// Run `work` off the UI thread, showing `doing` meanwhile and its
    /// result after; `reload` lists the keys again.
    fn run(
        &mut self,
        doing: String,
        reload: bool,
        work: impl FnOnce() -> Result<String, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.status, Status::Working(_)) {
            return;
        }
        self.status = Status::Working(doing);
        let job = cx.background_executor().spawn(async move { work() });
        self.job = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                this.status = match result {
                    Ok(done) => {
                        this.clear = true;
                        Status::Done(done)
                    }
                    Err(why) => {
                        tracing::warn!("ssh key action failed: {why}");
                        Status::Problem(why)
                    }
                };
                if reload {
                    this.reload(cx);
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    fn generate(&mut self, cx: &mut Context<Self>) {
        let name = new_name(&self.name.read(cx).value());
        if let Some(problem) = ssh_keys::name_problem(&self.dir, &name) {
            self.status = Status::Problem(problem.to_string());
            cx.notify();
            return;
        }
        let passphrase = self.passphrase.read(cx).value().to_string();
        let dir = self.dir.clone();
        let user = std::env::var("USER").unwrap_or_default();
        let comment = format!("{user}@ferris-git");
        self.run(
            format!("Generating {name}…"),
            true,
            move || {
                ssh_keys::generate(&dir, &name, &comment, &passphrase)
                    .map(|k| format!("Made {}. Add it to the agent, then upload it.", k.name()))
                    .map_err(|e| e.to_string())
            },
            cx,
        );
    }

    fn add_to_agent(&mut self, key: SshKey, cx: &mut Context<Self>) {
        let passphrase = self.passphrase.read(cx).value().to_string();
        let name = key.name();
        self.run(
            format!("Adding {name} to the agent…"),
            false,
            move || match ssh_keys::add_to_agent(&key, &passphrase, true, None) {
                Ok(()) => Ok(format!("Added {name} to the agent.")),
                Err(SshError::WrongPassphrase) => Err(format!(
                    "That passphrase doesn't open {name}. Type its passphrase in Passphrase, then Add to agent again."
                )),
                Err(err) => Err(err.to_string()),
            },
            cx,
        );
    }

    fn upload(&mut self, key: SshKey, account: Account, cx: &mut Context<Self>) {
        let found = crate::windows::accounts::git_env(cx);
        let name = key.name();
        let to = account.hosting.label();
        self.run(
            format!("Uploading {name} to {to}…"),
            false,
            move || {
                let (env, home) = found?;
                let token = hosting::token(&env, &home, &account).map_err(|e| e.to_string())?;
                let public = ssh_keys::public_text(&key).map_err(|e| e.to_string())?;
                hosting::upload_key(&account, &token, &format!("{name} (ferris-git)"), &public)
                    .map_err(|e| e.to_string())?;
                Ok(format!("Uploaded {name} to {to}."))
            },
            cx,
        );
    }

    fn copy(&mut self, key: &SshKey, cx: &mut Context<Self>) {
        self.status = match ssh_keys::public_text(key) {
            Ok(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                Status::Done(format!("Copied {}'s public key.", key.name()))
            }
            Err(err) => Status::Problem(err.to_string()),
        };
        cx.notify();
    }

    fn button(
        t: &Theme,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on: bool,
    ) -> Stateful<Div> {
        let b = crate::widgets::controls::button(t, id, label, None);
        if on {
            b.bg(t.raised).border_color(t.rule).text_color(t.text)
        } else {
            b.bg(transparent_black())
                .border_color(t.rule)
                .text_color(t.faint)
                .cursor_default()
        }
    }
}

impl Render for SshKeysEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        if std::mem::take(&mut self.clear) {
            for input in [&self.name, &self.passphrase] {
                input.update(cx, |i, cx| i.set_value(String::new(), window, cx));
            }
        }
        let accounts = settings::get(cx).accounts.clone();
        let idle = !matches!(self.status, Status::Working(_));
        let field = |input: &Entity<InputState>| {
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            CommitForm::field(&t, focused)
                .h(px(30.))
                .flex()
                .items_center()
                .child(div().flex_1().min_w_0().child(Input::new(input)))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(12.)).text_color(t.faint).child(format!(
                "Keys in {}, for cloning and pushing over SSH. Add to agent uses the passphrase typed below and keeps it in the Keychain.",
                shown_dir(&self.dir)
            )))
            .children(self.keys.iter().enumerate().map(|(ix, key)| {
                let (copy, add) = (key.clone(), key.clone());
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().text_color(t.text).child(key.name()))
                            .child(
                                div()
                                    .truncate()
                                    .font(fonts::mono())
                                    .text_size(px(type_scale::SMALL_SIZE))
                                    .text_color(t.muted)
                                    .child(format!("{} {}", key.kind, key.fingerprint)),
                            ),
                    )
                    .child(Self::button(&t, ("ssh-copy", ix), "Copy key", true).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.copy(&copy, cx)),
                    ))
                    .child(Self::button(&t, ("ssh-agent", ix), "Add to agent", idle).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.add_to_agent(add.clone(), cx)
                        }),
                    ))
                    .children(accounts.iter().enumerate().map(|(ax, account)| {
                        let (key, account_for) = (key.clone(), account.clone());
                        Self::button(
                            &t,
                            ("ssh-upload", ix * 100 + ax),
                            upload_label(account, &accounts),
                            idle,
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.upload(key.clone(), account_for.clone(), cx)
                        }))
                    }))
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(field(&self.name).w(px(160.)).flex_none())
                    .child(field(&self.passphrase).flex_1().min_w_0())
                    .child(
                        Self::button(&t, "ssh-generate", "Generate key", idle)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.generate(cx))),
                    ),
            )
            .children(match &self.status {
                Status::Idle => None,
                Status::Working(s) | Status::Done(s) => {
                    Some(div().text_size(px(12.)).text_color(t.muted).child(s.clone()))
                }
                Status::Problem(s) => {
                    Some(div().text_size(px(12.)).text_color(t.del_fg).child(s.clone()))
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{new_name, upload_label};
    use ferris_core::{Account, Hosting};

    #[test]
    fn uploads_name_the_account_only_when_two_share_a_service() {
        let a = |h, u: &str| Account {
            hosting: h,
            username: u.into(),
        };
        let one = [a(Hosting::GitHub, "ada"), a(Hosting::Bitbucket, "bo")];
        assert_eq!(upload_label(&one[0], &one), "Upload to GitHub");
        let two = [a(Hosting::GitHub, "ada"), a(Hosting::GitHub, "work")];
        assert_eq!(upload_label(&two[1], &two), "Upload to GitHub work");
    }

    #[test]
    fn a_blank_name_makes_id_ed25519() {
        assert_eq!(new_name("  "), "id_ed25519");
        assert_eq!(new_name(" work "), "work");
    }
}
