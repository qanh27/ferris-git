//! "Clone a repository": URL, where, branch, shallow; while it runs, the
//! shared job progress with Cancel. Opens the clone in a new tab when done.

use std::path::{Path, PathBuf};

use ferris_core::Progress;
use ferris_service::askpass::Askpass;
use ferris_service::credential::{helper_in, store_login_in};
use ferris_service::{CloneEvent, CloneJob, CloneOptions, GitEnv, name_from_url};
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{CONFIRM_CONTEXT, Cancel, Confirm};
use crate::dialogs::repo_browser::{RepoBrowser, RepoBrowserEvent};
use crate::dialogs::sign_in::Asker;
use crate::fonts;
use crate::theme::{self, metrics};
use crate::views::commit_form::CommitForm;
use crate::widgets::controls::check_mark;
use crate::widgets::job_progress::job_progress;

pub enum CloneDialogEvent {
    /// The clone is done: open it.
    Cloned(PathBuf),
    Closed,
}

impl EventEmitter<CloneDialogEvent> for CloneDialog {}

/// Where a clone of `url` goes by default.
pub fn default_into(base: &Path, url: &str) -> Option<PathBuf> {
    name_from_url(url).map(|name| base.join(name))
}

/// A folder that is there and has files in it: git refuses to clone into it.
fn busy(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_some())
}

/// `~` and `~/…` as the home folder; everything else as typed.
fn expand_home(into: &str, home: Option<&Path>) -> PathBuf {
    match (into.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home.to_path_buf(),
        (Some(rest), Some(home)) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => PathBuf::from(into),
    }
}

/// What to clone, or why the Clone button is off (`None`: just incomplete).
fn options(
    url: &str,
    into: &str,
    branch: &str,
    shallow: bool,
) -> Result<CloneOptions, Option<String>> {
    let (url, into, branch) = (url.trim(), into.trim(), branch.trim());
    if url.is_empty() || into.is_empty() {
        return Err(None);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let into = expand_home(into, home.as_deref());
    // A relative path would land wherever the app was started from.
    if !into.is_absolute() {
        return Err(Some("Enter a full path, like ~/Code/app".to_owned()));
    }
    if busy(&into) {
        return Err(Some(
            "A folder with files is already at that path".to_owned(),
        ));
    }
    if std::fs::metadata(&into).is_ok_and(|m| !m.is_dir()) {
        return Err(Some("A file is already at that path".to_owned()));
    }
    Ok(CloneOptions {
        url: url.to_owned(),
        into,
        branch: (!branch.is_empty()).then(|| branch.to_owned()),
        depth: shallow.then_some(1),
    })
}

struct Running {
    job: CloneJob,
    /// What ran the clone, to save a login with once it's done.
    env: GitEnv,
    progress: Option<Progress>,
    _pump: Task<()>,
}

pub struct CloneDialog {
    url: Entity<InputState>,
    into: Entity<InputState>,
    branch: Entity<InputState>,
    shallow: bool,
    /// The parent folder "Where" is filled from.
    base: PathBuf,
    /// "Where" was typed in or chosen: stop filling it from the URL.
    into_edited: bool,
    /// The last clone's error, until something changes.
    error: Option<String>,
    running: Option<Running>,
    cancel: FocusHandle,
    ok: FocusHandle,
    /// Tracked on the dialog, to keep Tab inside it.
    root: FocusHandle,
    /// Answers git's sign-in prompts while cloning.
    asker: Asker,
    askpass: Option<Askpass>,
    /// A signed-in account's repositories, to pick one.
    browser: Option<Entity<RepoBrowser>>,
    _subs: Vec<Subscription>,
}

impl CloneDialog {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("https://… or git@…"));
        let into = cx.new(|cx| InputState::new(window, cx));
        let branch = cx.new(|cx| InputState::new(window, cx));
        let mut subs = vec![
            cx.subscribe_in(
                &url,
                window,
                |this, _, e: &InputEvent, window, cx| match e {
                    InputEvent::Change => {
                        this.error = None;
                        this.fill_into(window, cx);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.start(cx),
                    _ => {}
                },
            ),
            cx.subscribe(&into, |this, _, e: &InputEvent, cx| match e {
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.start(cx),
                _ => {}
            }),
            cx.subscribe(&branch, |this, _, e: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = e {
                    this.start(cx);
                }
            }),
        ];
        let accounts = crate::settings::get(cx).accounts.clone();
        let browser = (!accounts.is_empty()).then(|| {
            let b = cx.new(|cx| RepoBrowser::new(accounts, window, cx));
            subs.push(cx.subscribe_in(
                &b,
                window,
                |this, _, RepoBrowserEvent::Picked(url): &RepoBrowserEvent, window, cx| {
                    let url = url.clone();
                    this.url.update(cx, |s, cx| s.set_value(url, window, cx));
                    this.error = None;
                    this.fill_into(window, cx);
                    cx.notify();
                },
            ));
            b
        });
        let (mut asker, askpass) = Asker::start();
        asker.attach(|v: &mut Self| &mut v.asker, cx);
        Self {
            asker,
            askpass,
            browser,
            url,
            into,
            branch,
            shallow: false,
            base: crate::settings::get(cx).clone_base(),
            into_edited: false,
            error: None,
            running: None,
            cancel: cx.focus_handle().tab_index(0).tab_stop(true),
            ok: cx.focus_handle().tab_index(0).tab_stop(true),
            root: cx.focus_handle(),
            _subs: subs,
        }
    }

    /// Fill the URL, as if typed (dev snapshots).
    pub fn prefill(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let url = url.to_owned();
        self.url.update(cx, |s, cx| s.set_value(url, window, cx));
        self.fill_into(window, cx);
    }

    /// Start the clone (dev snapshots).
    pub fn run(&mut self, cx: &mut Context<Self>) {
        self.start(cx);
    }

    pub fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.url.read(cx).focus_handle(cx)
    }

    /// Fill "Where" from the URL, unless it was edited by hand.
    fn fill_into(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.into.read(cx).value().to_string();
        let url = self.url.read(cx).value().to_string();
        let filled = default_into(&self.base, &url).map(|p| p.display().to_string());
        let was_filled = default_into(&self.base, "x").is_some_and(|_| {
            typed.is_empty() || Path::new(&typed).parent() == Some(self.base.as_path())
        });
        if self.into_edited && !was_filled {
            return;
        }
        let value = filled.unwrap_or_default();
        self.into.update(cx, |s, cx| s.set_value(value, window, cx));
    }

    fn current(&self, cx: &App) -> Result<CloneOptions, Option<String>> {
        options(
            &self.url.read(cx).value(),
            &self.into.read(cx).value(),
            &self.branch.read(cx).value(),
            self.shallow,
        )
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let Ok(opts) = self.current(cx) else { return };
        let env = match GitEnv::detect_with(crate::settings::get(cx).git_path.as_deref()) {
            Ok(mut env) => {
                env.askpass = self.askpass.clone();
                env
            }
            Err(err) => {
                self.error = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        let (job, rx) = CloneJob::start(env.clone(), opts);
        let pump = cx.spawn(async move |this, cx| {
            loop {
                let rx = rx.clone();
                let Ok(event) = cx
                    .background_executor()
                    .spawn(async move { rx.recv() })
                    .await
                else {
                    break;
                };
                let done = !matches!(event, CloneEvent::Progress(_));
                if this
                    .update(cx, |this, cx| this.on_event(event, cx))
                    .is_err()
                    || done
                {
                    break;
                }
            }
        });
        self.error = None;
        self.running = Some(Running {
            job,
            env,
            progress: None,
            _pump: pump,
        });
        cx.notify();
    }

    fn on_event(&mut self, event: CloneEvent, cx: &mut Context<Self>) {
        match event {
            CloneEvent::Progress(p) => {
                if let Some(r) = &mut self.running {
                    r.progress = Some(p);
                }
            }
            CloneEvent::Done(path) => {
                self.asker.dismiss();
                if let (Some(login), Some(running)) = (self.asker.take_login(), self.running.take())
                {
                    // Signed in and it worked: save the login, off the UI thread.
                    let dir = path.clone();
                    std::thread::spawn(move || {
                        if let Err(err) = store_login_in(&running.env, &dir, "osxkeychain", &login)
                        {
                            tracing::warn!("could not save the login: {err}");
                        }
                    });
                }
                self.running = None;
                cx.emit(CloneDialogEvent::Cloned(path));
            }
            CloneEvent::Failed(error) => {
                self.asker.dismiss();
                self.asker.forget_login();
                self.running = None;
                self.error = Some(error);
            }
            CloneEvent::Cancelled => {
                self.asker.dismiss();
                self.asker.forget_login();
                self.running = None;
            }
        }
        cx.notify();
    }

    /// Escape: stop a running clone, else close.
    fn cancel(&mut self, cx: &mut Context<Self>) {
        match &self.running {
            Some(r) => r.job.cancel(),
            None => cx.emit(CloneDialogEvent::Closed),
        }
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Clone here".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(parent) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.base = parent;
                this.into_edited = false;
                this.fill_into(window, cx);
                if this.into.read(cx).value().is_empty() {
                    let value = this.base.display().to_string();
                    this.into.update(cx, |s, cx| s.set_value(value, window, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for CloneDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let style = CommitForm::style(&t);
        for input in [&self.url, &self.into, &self.branch] {
            input.update(cx, |s, _| s.set_editor_style(style.clone()));
        }
        // Typing in "Where" by hand stops it following the URL.
        if self.into.read(cx).focus_handle(cx).is_focused(window) {
            self.into_edited = true;
        }
        let current = self.current(cx);
        let enabled = current.is_ok() && self.running.is_none();
        // A disabled Clone is skipped by Tab.
        let _ = self.ok.clone().tab_stop(enabled);
        let problem = self.error.clone().or(current.err().flatten());
        let label = |s: &'static str| div().text_size(px(12.)).text_color(t.muted).child(s);
        let field = |input: &Entity<InputState>| {
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            CommitForm::field(&t, focused)
                .h(px(32.))
                .flex()
                .items_center()
                .child(div().flex_1().min_w_0().child(Input::new(input)))
        };
        let url_field = field(&self.url);
        let into_field = field(&self.into);
        let branch_field = field(&self.branch);
        let base = self.base.clone();
        let git = crate::settings::get(cx).git_path.clone();
        let sign_in = self.asker.overlay(
            |v: &mut Self| &mut v.asker,
            move |url| {
                GitEnv::detect_with(git.as_deref())
                    .ok()
                    .and_then(|env| helper_in(&env, &base, url).ok().flatten())
            },
            window,
            cx,
        );
        div()
            .id("clone-scrim")
            .map(|d| crate::widgets::controls::trap_tab(d, &self.root))
            .role(Role::Dialog)
            .aria_label("Clone a repository")
            .key_context(CONFIRM_CONTEXT)
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(t.bg.opacity(0.6))
            .on_action(cx.listener(|this, _: &Cancel, _, cx| this.cancel(cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                let fields: Vec<_> = [&this.url, &this.into, &this.branch]
                    .into_iter()
                    .map(|i| i.read(cx).focus_handle(cx))
                    .collect();
                match crate::widgets::controls::enter(
                    window,
                    &fields,
                    &this.root,
                    &this.ok,
                    &this.cancel,
                ) {
                    crate::widgets::controls::Enter::Run => this.start(cx),
                    crate::widgets::controls::Enter::Cancel => this.cancel(cx),
                    crate::widgets::controls::Enter::Pass => cx.propagate(),
                }
            }))
            .child(
                div()
                    .id("clone-card")
                    .w(px(if self.browser.is_some() { 560. } else { 480. }))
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
                            .font(fonts::heading())
                            .text_size(px(16.))
                            .text_color(t.text)
                            .child("Clone a repository"),
                    )
                    .when_some(self.browser.clone(), |d, b| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(label("Your repositories"))
                                .child(b),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(label("URL"))
                            .child(url_field),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div().flex().justify_between().child(label("Where")).child(
                                    crate::widgets::controls::focus_ring(
                                        div().id("clone-choose"),
                                        &t,
                                    )
                                    .px(px(2.))
                                    .rounded(metrics::RADIUS)
                                    .text_size(px(12.))
                                    .text_color(t.link)
                                    .cursor_pointer()
                                    .child("Choose…")
                                    .on_click(
                                        cx.listener(|this, _: &ClickEvent, w, cx| {
                                            this.choose(w, cx)
                                        }),
                                    ),
                                ),
                            )
                            .child(into_field),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(label("Branch (optional)"))
                            .child(branch_field),
                    )
                    .child(
                        crate::widgets::controls::option_row(
                            &t,
                            "clone-shallow",
                            (Role::CheckBox, self.shallow),
                            check_mark(&t, self.shallow),
                            "Only the latest commit (shallow)".to_owned(),
                        )
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.shallow = !this.shallow;
                                cx.notify();
                            },
                        )),
                    )
                    .when_some(problem, |d, p| {
                        d.child(div().text_size(px(12.)).text_color(t.del_fg).child(p))
                    })
                    .map(|d| match &self.running {
                        Some(r) => d.child(div().flex().justify_end().child(job_progress(
                            &t,
                            "Cloning",
                            r.progress.as_ref(),
                            cx.listener(|this, _: &ClickEvent, _, cx| this.cancel(cx)),
                        ))),
                        None => d.child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(
                                    crate::widgets::controls::button(
                                        &t,
                                        "clone-cancel",
                                        "Cancel",
                                        Some(&self.cancel),
                                    )
                                    .bg(t.raised)
                                    .border_color(t.rule)
                                    .text_color(t.text)
                                    .on_click(cx.listener(
                                        |_, _: &ClickEvent, _, cx| {
                                            cx.emit(CloneDialogEvent::Closed)
                                        },
                                    )),
                                )
                                .child(
                                    crate::widgets::controls::button(
                                        &t,
                                        "clone-ok",
                                        "Clone",
                                        Some(&self.ok),
                                    )
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .bg(t.primary_bg)
                                    .text_color(t.primary_fg)
                                    .when(!enabled, |b| {
                                        b.bg(transparent_black())
                                            .border_color(t.rule)
                                            .text_color(t.faint)
                                            .cursor_default()
                                    })
                                    .on_click(
                                        cx.listener(|this, _: &ClickEvent, _, cx| this.start(cx)),
                                    ),
                                ),
                        ),
                    }),
            )
            .children(sign_in)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{default_into, expand_home, options};

    #[test]
    fn where_follows_the_url_and_busy_folders_are_refused() {
        assert_eq!(
            default_into(Path::new("/Users/me"), "git@github.com:me/app.git"),
            Some(PathBuf::from("/Users/me/app"))
        );
        assert_eq!(options("", "/tmp/x", "", false), Err(None));
        let home = Some(Path::new("/Users/me"));
        assert_eq!(expand_home("~", home), PathBuf::from("/Users/me"));
        assert_eq!(
            expand_home("~/Code/a", home),
            PathBuf::from("/Users/me/Code/a")
        );
        assert_eq!(expand_home("~other/a", home), PathBuf::from("~other/a"));
        assert_eq!(expand_home("/opt/a", home), PathBuf::from("/opt/a"));
        assert_eq!(
            options("https://h/r.git", "Code/app", "", false),
            Err(Some("Enter a full path, like ~/Code/app".into()))
        );
        let busy = std::env::temp_dir().join(format!("ferris-busy-{}", std::process::id()));
        std::fs::create_dir_all(&busy).unwrap();
        std::fs::write(busy.join("f"), "x").unwrap();
        assert_eq!(
            options("https://h/r.git", &busy.display().to_string(), "", false),
            Err(Some("A folder with files is already at that path".into()))
        );
        let file = busy.join("f");
        assert_eq!(
            options("https://h/r.git", &file.display().to_string(), "", false),
            Err(Some("A file is already at that path".into()))
        );
        let _ = std::fs::remove_dir_all(&busy);
        let ok = options(" https://h/r.git ", "/tmp/new-place", " dev ", true).unwrap();
        assert_eq!(ok.url, "https://h/r.git");
        assert_eq!(ok.branch.as_deref(), Some("dev"));
        assert_eq!(ok.depth, Some(1));
    }
}
