//! Sign-in: when git or ssh asks for a username, password, passphrase or a
//! new host's key during a network op, the person answers in a dialog
//! while git waits. Each tab (and the clone dialog) has its own `Asker`,
//! so a prompt always belongs to the op running there.

use std::collections::VecDeque;

use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use ferris_service::Login;
use ferris_service::askpass::{Answer, Askpass, AskpassServer, Prompt, PromptKind};
use ferris_service::credential::{prompt_url, split_user};
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{CONFIRM_CONTEXT, Cancel, Confirm};
use crate::commit_form::CommitForm;
use crate::controls::check_mark;
use crate::fonts;
use crate::theme::{self, Theme, metrics};

/// A prompt and where its answer goes (`None` cancels).
type Ask = (Prompt, Sender<Option<String>>);

/// "github.com" from "https://me@github.com/x.git".
fn host_of(url: &str) -> String {
    let (url, _) = split_user(url);
    let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
    rest.split('/').next().unwrap_or(rest).to_owned()
}

/// What the dialog says for a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wording {
    pub title: String,
    pub context: String,
    /// The field's label; `None` for a yes/no question.
    pub field: Option<&'static str>,
    pub masked: bool,
    pub action: &'static str,
    /// A command shown under the field after "To skip this next time:".
    pub hint: Option<String>,
}

pub fn wording(prompt: &Prompt) -> Wording {
    let url = prompt_url(&prompt.text).unwrap_or_default();
    let host = host_of(url);
    match prompt.kind {
        PromptKind::Username => Wording {
            title: format!("Sign in to {host}"),
            context: format!("Git needs a username for {}.", split_user(url).0),
            field: Some("Username"),
            masked: false,
            action: "Continue",
            hint: None,
        },
        PromptKind::Password if !url.is_empty() => {
            let who = match split_user(url).1 {
                Some(user) => format!("{user}@{host}"),
                None => host.clone(),
            };
            Wording {
                title: format!("Sign in to {host}"),
                context: format!(
                    "Password or personal access token for {who}. Most hosts need a token here, not your account password."
                ),
                field: Some("Password or token"),
                masked: true,
                action: "Sign in",
                hint: None,
            }
        }
        PromptKind::Passphrase => {
            let key = if url.is_empty() { "your SSH key" } else { url };
            Wording {
                title: "Unlock SSH key".to_owned(),
                context: format!("Passphrase for {key}."),
                field: Some("Passphrase"),
                masked: true,
                action: "Unlock",
                hint: (!url.is_empty()).then(|| format!("ssh-add --apple-use-keychain {url}")),
            }
        }
        PromptKind::HostKey => Wording {
            title: "Connect to a new host?".to_owned(),
            context: prompt.text.trim().to_owned(),
            field: None,
            masked: false,
            action: "Connect",
            hint: None,
        },
        PromptKind::Password | PromptKind::Other => Wording {
            title: "Git is asking".to_owned(),
            context: prompt.text.trim().to_owned(),
            field: Some("Answer"),
            masked: matches!(prompt.kind, PromptKind::Password),
            action: "Continue",
            hint: None,
        },
    }
}

/// Whether to offer "Save to Keychain": an HTTPS password, and no helper
/// that would keep it already.
pub fn offers_save(prompt: &Prompt, helper: Option<&str>) -> bool {
    prompt.kind == PromptKind::Password
        && helper.is_none()
        && prompt_url(&prompt.text).is_some_and(|u| u.starts_with("https://"))
}

pub enum SignInEvent {
    /// `reply` is `None` when cancelled.
    Answer { reply: Option<String>, save: bool },
}

impl EventEmitter<SignInEvent> for SignIn {}

pub struct SignIn {
    prompt: Prompt,
    wording: Wording,
    input: Option<Entity<InputState>>,
    /// The credential helper git uses, if any.
    helper: Option<String>,
    save: bool,
    cancel: FocusHandle,
    ok: FocusHandle,
    /// Tracked on the dialog, to keep Tab inside it.
    root: FocusHandle,
    _sub: Option<Subscription>,
}

impl SignIn {
    pub fn new(
        prompt: Prompt,
        helper: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let wording = wording(&prompt);
        let input = wording.field.map(|_| {
            let masked = wording.masked;
            cx.new(|cx| InputState::new(window, cx).masked(masked))
        });
        let sub = input.as_ref().map(|input| {
            cx.subscribe(input, |this, _, e: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = e {
                    this.submit(cx);
                }
            })
        });
        Self {
            prompt,
            wording,
            input,
            helper,
            save: true,
            cancel: cx.focus_handle().tab_index(0).tab_stop(true),
            ok: cx.focus_handle().tab_index(0).tab_stop(true),
            root: cx.focus_handle(),
            _sub: sub,
        }
    }

    /// The field, or the action button for a yes/no question.
    pub fn initial_focus(&self, cx: &App) -> FocusHandle {
        match &self.input {
            Some(input) => input.read(cx).focus_handle(cx),
            None => self.ok.clone(),
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let reply = match &self.input {
            Some(input) => input.read(cx).value().to_string(),
            None => "yes".to_owned(),
        };
        let save = self.save && offers_save(&self.prompt, self.helper.as_deref());
        cx.emit(SignInEvent::Answer {
            reply: Some(reply),
            save,
        });
    }

    fn cancelled(&mut self, cx: &mut Context<Self>) {
        cx.emit(SignInEvent::Answer {
            reply: None,
            save: false,
        });
    }
}

fn button(t: &Theme, id: &'static str, focus: &FocusHandle, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .track_focus(focus)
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

impl Render for SignIn {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let field_focused = self.input.as_ref().is_some_and(|i| {
            let style = CommitForm::style(&t);
            i.update(cx, |s, _| s.set_editor_style(style));
            i.read(cx).focus_handle(cx).is_focused(window)
        });
        let w = self.wording.clone();
        let host_key = self.prompt.kind == PromptKind::HostKey;
        let save_offered = offers_save(&self.prompt, self.helper.as_deref());
        let helper_note = (self.prompt.kind == PromptKind::Password)
            .then(|| self.helper.clone())
            .flatten()
            .map(|h| format!("Your credential helper ({h}) remembers it."));
        let small = |s: String| div().text_size(px(12.)).text_color(t.muted).child(s);
        div()
            .id("signin-scrim")
            .map(|d| crate::controls::trap_tab(d, &self.root))
            .role(Role::Dialog)
            .aria_label(w.title.clone())
            .key_context(CONFIRM_CONTEXT)
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(t.bg.opacity(0.6))
            .on_action(cx.listener(|this, _: &Cancel, _, cx| this.cancelled(cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                let fields: Vec<_> = this
                    .input
                    .iter()
                    .map(|i| i.read(cx).focus_handle(cx))
                    .collect();
                match crate::controls::enter(window, &fields, &this.root, &this.ok, &this.cancel) {
                    crate::controls::Enter::Run => this.submit(cx),
                    crate::controls::Enter::Cancel => this.cancelled(cx),
                    crate::controls::Enter::Pass => cx.propagate(),
                }
            }))
            .child(
                div()
                    .id("signin-card")
                    .w(px(440.))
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
                                    .child(w.title.clone()),
                            )
                            .child(
                                div()
                                    .text_color(t.muted)
                                    .when(host_key, |d| d.font(fonts::mono()).text_size(px(12.)))
                                    .child(w.context.clone()),
                            ),
                    )
                    .when_some(w.field.zip(self.input.clone()), |d, (name, input)| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(div().text_size(px(12.)).text_color(t.muted).child(name))
                                .child(
                                    CommitForm::field(&t, field_focused)
                                        .h(px(32.))
                                        .flex()
                                        .items_center()
                                        .child(div().flex_1().min_w_0().child(Input::new(&input))),
                                )
                                .when_some(w.hint.clone(), |d, h| {
                                    d.child(small("To skip this next time:".to_owned())).child(
                                        // Mono: the UI font would join "--" into a dash.
                                        div()
                                            .font(fonts::mono())
                                            .text_size(px(12.))
                                            .text_color(t.muted)
                                            .child(h),
                                    )
                                })
                                .when_some(helper_note, |d, n| d.child(small(n))),
                        )
                    })
                    .when(save_offered, |d| {
                        d.child(
                            div()
                                .id("signin-save")
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .px(px(2.))
                                .rounded(metrics::RADIUS)
                                .tab_index(0)
                                .border_2()
                                .border_color(transparent_black())
                                .focus_visible(|s| s.border_color(t.cobalt))
                                .cursor_pointer()
                                .text_color(t.text)
                                .child(check_mark(&t, self.save))
                                .child("Save to Keychain")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.save = !this.save;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                button(&t, "signin-cancel", &self.cancel, "Cancel")
                                    .bg(t.raised)
                                    .border_color(t.rule)
                                    .text_color(t.text)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.cancelled(cx)
                                    })),
                            )
                            .child(
                                button(&t, "signin-ok", &self.ok, w.action)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .bg(t.primary_bg)
                                    .text_color(t.primary_fg)
                                    .on_click(
                                        cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx)),
                                    ),
                            ),
                    ),
            )
    }
}

/// One tab's askpass server, its waiting prompts and the open dialog.
pub struct Asker {
    _server: Option<AskpassServer>,
    incoming: Option<Receiver<Ask>>,
    queue: VecDeque<Ask>,
    open: Option<OpenPrompt>,
    /// The username given for the login being asked for.
    last_user: Option<String>,
    /// A login to save once the op that asked for it works.
    pending: Option<Login>,
    /// Dev aid (snapshot builds): `FERRIS_SNAPSHOT_ANSWERS="a;b"` answers
    /// the prompts in turn, as if typed.
    dev_answers: Option<VecDeque<String>>,
    _pump: Option<Task<()>>,
}

struct OpenPrompt {
    dialog: Entity<SignIn>,
    reply: Sender<Option<String>>,
    prompt: Prompt,
    needs_focus: bool,
    _sub: Subscription,
}

impl Asker {
    /// Start listening. The returned config goes into the `GitEnv` that runs
    /// this tab's git; `None` when the server can't start (git then fails
    /// with the auth banner instead of asking).
    pub fn start() -> (Self, Option<Askpass>) {
        let (tx, rx) = unbounded::<Ask>();
        let answer: Answer = std::sync::Arc::new(move |prompt: Prompt| {
            let (reply_tx, reply_rx) = bounded(1);
            tx.send((prompt, reply_tx)).ok()?;
            // Blocks this prompt's thread until the person answers; a
            // closed tab drops the sender, which reads as a cancel.
            reply_rx.recv().ok().flatten()
        });
        let server =
            std::env::current_exe().and_then(|program| AskpassServer::start(program, None, answer));
        let server = match server {
            Ok(s) => Some(s),
            Err(err) => {
                tracing::warn!("sign-in prompts unavailable: {err}");
                None
            }
        };
        let config = server.as_ref().map(|s| s.config().clone());
        (
            Self {
                _server: server,
                incoming: Some(rx),
                queue: VecDeque::new(),
                open: None,
                last_user: None,
                pending: None,
                dev_answers: cfg!(feature = "snapshot")
                    .then(|| std::env::var("FERRIS_SNAPSHOT_ANSWERS").ok())
                    .flatten()
                    .map(|a| a.split(';').map(str::to_owned).collect()),
                _pump: None,
            },
            config,
        )
    }

    /// Deliver prompts to the owning view `V`, found with `get`.
    pub fn attach<V: 'static>(&mut self, get: fn(&mut V) -> &mut Asker, cx: &mut Context<V>) {
        let Some(rx) = self.incoming.take() else {
            return;
        };
        self._pump = Some(cx.spawn(async move |this, cx| {
            loop {
                let rx = rx.clone();
                let Ok(ask) = cx
                    .background_executor()
                    .spawn(async move { rx.recv() })
                    .await
                else {
                    break;
                };
                let gone = this
                    .update(cx, |v, cx| {
                        get(v).queue.push_back(ask);
                        cx.notify();
                    })
                    .is_err();
                if gone {
                    break;
                }
            }
        }));
    }

    /// Queue a prompt as if git asked (dev snapshots).
    pub fn push_test_prompt(&mut self, text: &str) {
        let (tx, _rx) = bounded(1);
        self.queue.push_back((Prompt::new(text), tx));
    }

    /// The dialog to overlay, opening the next waiting prompt if none is
    /// open. `helper` is the credential helper git uses.
    pub fn overlay<V: 'static>(
        &mut self,
        get: fn(&mut V) -> &mut Asker,
        helper: impl FnOnce() -> Option<String>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<Entity<SignIn>> {
        if self.open.is_none()
            && let Some(answers) = &mut self.dev_answers
            && !self.queue.is_empty()
            && let Some(answer) = answers.pop_front()
            && let Some((prompt, reply)) = self.queue.pop_front()
        {
            tracing::info!("dev answer for {:?}", prompt.kind);
            if prompt.kind == PromptKind::Username {
                self.last_user = Some(answer.clone());
            }
            let _ = reply.send(Some(answer));
            return None;
        }
        if self.open.is_none()
            && let Some((prompt, reply)) = self.queue.pop_front()
        {
            let helper = (prompt.kind == PromptKind::Password).then(helper).flatten();
            let dialog = cx.new(|cx| SignIn::new(prompt.clone(), helper, window, cx));
            let sub = cx.subscribe(&dialog, move |v, _, event: &SignInEvent, cx| {
                let SignInEvent::Answer { reply, save } = event;
                get(v).answered(reply.clone(), *save);
                cx.notify();
            });
            self.open = Some(OpenPrompt {
                dialog,
                reply,
                prompt,
                needs_focus: true,
                _sub: sub,
            });
        }
        let open = self.open.as_mut()?;
        if std::mem::take(&mut open.needs_focus) {
            let focus = open.dialog.read(cx).initial_focus(cx);
            window.focus(&focus, cx);
        }
        Some(open.dialog.clone())
    }

    fn answered(&mut self, reply: Option<String>, save: bool) {
        let Some(open) = self.open.take() else {
            return;
        };
        match (&open.prompt.kind, &reply) {
            (PromptKind::Username, Some(user)) => self.last_user = Some(user.clone()),
            (PromptKind::Password, Some(password)) if save => {
                let (url, user) = split_user(prompt_url(&open.prompt.text).unwrap_or_default());
                if let Some(username) = user.or_else(|| self.last_user.clone()) {
                    self.pending = Some(Login {
                        url,
                        username,
                        password: password.clone(),
                    });
                }
            }
            _ => {}
        }
        let _ = open.reply.send(reply);
    }

    /// The op ended: cancel whatever is still being asked.
    pub fn dismiss(&mut self) {
        if let Some(open) = self.open.take() {
            let _ = open.reply.send(None);
        }
        for (_, reply) in self.queue.drain(..) {
            let _ = reply.send(None);
        }
    }

    /// The op worked: the login to save, if one was asked to be.
    pub fn take_login(&mut self) -> Option<Login> {
        self.last_user = None;
        self.pending.take()
    }

    /// The op failed: forget the login.
    pub fn forget_login(&mut self) {
        self.last_user = None;
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use ferris_service::askpass::Prompt;

    use super::{offers_save, wording};

    #[test]
    fn says_what_is_asked_for() {
        let user = wording(&Prompt::new("Username for 'https://github.com': "));
        assert_eq!(user.title, "Sign in to github.com");
        assert_eq!(user.context, "Git needs a username for https://github.com.");
        assert!(!user.masked);
        let pass = wording(&Prompt::new("Password for 'https://me@github.com': "));
        assert_eq!(pass.title, "Sign in to github.com");
        assert!(
            pass.context
                .starts_with("Password or personal access token for me@github.com.")
        );
        assert!(pass.masked);
        let key = wording(&Prompt::new(
            "Enter passphrase for key '/Users/me/.ssh/id_ed25519': ",
        ));
        assert_eq!(key.title, "Unlock SSH key");
        assert_eq!(
            key.hint.as_deref(),
            Some("ssh-add --apple-use-keychain /Users/me/.ssh/id_ed25519")
        );
        let host = wording(&Prompt::new(
            "The authenticity of host 'github.com' can't be established.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ",
        ));
        assert_eq!(host.title, "Connect to a new host?");
        assert_eq!(host.field, None);
    }

    #[test]
    fn save_is_offered_for_https_passwords_without_a_helper() {
        let https = Prompt::new("Password for 'https://me@github.com': ");
        assert!(offers_save(&https, None));
        assert!(!offers_save(&https, Some("osxkeychain")));
        assert!(!offers_save(
            &Prompt::new("Password for 'http://me@h': "),
            None
        ));
        assert!(!offers_save(
            &Prompt::new("Username for 'https://h': "),
            None
        ));
    }
}
