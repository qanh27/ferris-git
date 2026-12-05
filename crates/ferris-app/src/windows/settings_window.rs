//! The Settings window (⌘,). One at a time; every change applies at once
//! through `settings::update`, which saves `settings.toml`.

use std::path::PathBuf;

use ferris_core::ExternalTool;
use ferris_service::GitEnv;
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{Cancel, CloseTab, SETTINGS_CONTEXT};
use crate::external::{Editor, TerminalApp};
use crate::fonts;
use crate::settings::{self, CODE_SIZES, CONTEXT_LINES, FETCH_MINUTES, Settings, ThemeChoice};
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::views::commit_form::CommitForm;
use crate::widgets::controls::{checkbox, segment};

const WIDTH: f32 = 560.;
const LABEL_W: f32 = 170.;
const ROW_H: f32 = 36.;

/// Which pop-up a menu choice is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Popup {
    Tool,
    Terminal,
    Editor,
}

/// A choice from one of the Settings pop-ups: the `index`-th entry.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct PickSetting {
    pub popup: Popup,
    pub index: usize,
}

const TERMINALS: [&str; 5] = ["Terminal", "iTerm", "Ghostty", "Warp", "Other app"];
const EDITORS: [&str; 6] = [
    "Visual Studio Code",
    "Cursor",
    "Zed",
    "Sublime Text",
    "Xcode",
    "Custom command",
];

fn terminal_index(t: &TerminalApp) -> usize {
    match t {
        TerminalApp::Terminal => 0,
        TerminalApp::ITerm => 1,
        TerminalApp::Ghostty => 2,
        TerminalApp::Warp => 3,
        TerminalApp::Custom { .. } => 4,
    }
}

fn editor_index(e: &Editor) -> usize {
    match e {
        Editor::VsCode => 0,
        Editor::Cursor => 1,
        Editor::Zed => 2,
        Editor::SublimeText => 3,
        Editor::Xcode => 4,
        Editor::Custom { .. } => 5,
    }
}

fn tool_index(t: &ExternalTool) -> usize {
    ExternalTool::presets()
        .iter()
        .position(|p| std::mem::discriminant(p) == std::mem::discriminant(t))
        .unwrap_or(0)
}

/// The labels of a pop-up's entries and which one is current.
fn popup_entries(popup: Popup, s: &Settings) -> (Vec<&'static str>, usize) {
    match popup {
        Popup::Tool => (
            ExternalTool::presets()
                .iter()
                .map(ExternalTool::label)
                .collect(),
            tool_index(&s.tools.diff_and_merge),
        ),
        Popup::Terminal => (TERMINALS.to_vec(), terminal_index(&s.tools.terminal)),
        Popup::Editor => (EDITORS.to_vec(), editor_index(&s.tools.editor)),
    }
}

/// Apply a pop-up choice. Picking the current entry keeps its custom text.
fn pick(s: &mut Settings, popup: Popup, index: usize, text: &Texts) {
    match popup {
        Popup::Tool => {
            if index == tool_index(&s.tools.diff_and_merge) {
                return;
            }
            let Some(mut tool) = ExternalTool::presets().into_iter().nth(index) else {
                return;
            };
            if let ExternalTool::Custom { diff, merge, .. } = &mut tool {
                diff.clone_from(&text.diff);
                merge.clone_from(&text.merge);
            }
            s.tools.diff_and_merge = tool;
        }
        Popup::Terminal => {
            if index == terminal_index(&s.tools.terminal) {
                return;
            }
            s.tools.terminal = match index {
                1 => TerminalApp::ITerm,
                2 => TerminalApp::Ghostty,
                3 => TerminalApp::Warp,
                4 => TerminalApp::Custom {
                    app: text.terminal.clone(),
                },
                _ => TerminalApp::Terminal,
            };
        }
        Popup::Editor => {
            if index == editor_index(&s.tools.editor) {
                return;
            }
            s.tools.editor = match index {
                1 => Editor::Cursor,
                2 => Editor::Zed,
                3 => Editor::SublimeText,
                4 => Editor::Xcode,
                5 => Editor::Custom {
                    command: text.editor.clone(),
                },
                _ => Editor::VsCode,
            };
        }
    }
}

/// The text fields' current values.
#[derive(Debug, Default, Clone)]
struct Texts {
    diff: String,
    merge: String,
    terminal: String,
    editor: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Diff,
    Merge,
    Terminal,
    Editor,
    Git,
    CloneInto,
}

const FIELDS: [Field; 6] = [
    Field::Diff,
    Field::Merge,
    Field::Terminal,
    Field::Editor,
    Field::Git,
    Field::CloneInto,
];

/// Apply one text field's value. `false` when the value is refused (a git
/// path that isn't a git).
fn apply_text(
    s: &mut Settings,
    field: Field,
    value: &str,
    is_git: impl Fn(&std::path::Path) -> bool,
) -> bool {
    let value = value.trim();
    let path = |v: &str| (!v.is_empty()).then(|| PathBuf::from(v));
    match field {
        Field::Diff | Field::Merge => {
            if let ExternalTool::Custom { diff, merge, .. } = &mut s.tools.diff_and_merge {
                let slot = if field == Field::Diff { diff } else { merge };
                value.clone_into(slot);
            }
        }
        Field::Terminal => {
            if let TerminalApp::Custom { app } = &mut s.tools.terminal {
                value.clone_into(app);
            }
        }
        Field::Editor => {
            if let Editor::Custom { command } = &mut s.tools.editor {
                value.clone_into(command);
            }
        }
        Field::Git => match path(value) {
            Some(p) if !is_git(&p) => return false,
            p => s.git_path = p,
        },
        Field::CloneInto => s.clone_into = path(value),
    }
    true
}

pub struct SettingsWindow {
    /// The window's scroll position, which its scrollbar follows.
    scroll: ScrollHandle,
    custom: Entity<crate::windows::custom_actions::CustomActionsEditor>,
    accounts: Entity<crate::windows::accounts::AccountsEditor>,
    ssh_keys: Entity<crate::windows::ssh_keys::SshKeysEditor>,
    inputs: Vec<(Field, Entity<InputState>)>,
    /// The git path field holds a path that isn't a git.
    bad_git: bool,
    /// The git in use, for the setting it was found with: finding it looks
    /// through every PATH folder, too much for every frame.
    git_in_use: (Option<PathBuf>, String),
    /// The git path check in flight. Replacing it drops (cancels) the older
    /// one, so a slow check can't overwrite a newer path or its error.
    git_check: Task<()>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

struct OpenWindow(Option<AnyWindowHandle>);
impl Global for OpenWindow {}

/// Open Settings, or bring the open one to the front.
pub fn open(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenWindow>().and_then(|o| o.0)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(WIDTH), px(720.)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Settings".into()),
            ..Default::default()
        }),
        is_resizable: false,
        ..Default::default()
    };
    match open_window(options, cx, |window, cx| {
        #[cfg(feature = "snapshot")]
        if crate::snapshot::settings_screen() {
            crate::snapshot::schedule(window);
        }
        cx.new(|cx| SettingsWindow::new(window, cx))
    }) {
        Ok((handle, _)) => {
            cx.set_global(OpenWindow(Some(handle)));
            cx.activate(true);
        }
        Err(err) => tracing::warn!("could not open Settings: {err:#}"),
    }
}

impl SettingsWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let s = settings::get(cx).clone();
        let (diff, merge) = match &s.tools.diff_and_merge {
            ExternalTool::Custom { diff, merge, .. } => (diff.clone(), merge.clone()),
            _ => Default::default(),
        };
        let terminal = match &s.tools.terminal {
            TerminalApp::Custom { app } => app.clone(),
            _ => String::new(),
        };
        let editor = match &s.tools.editor {
            Editor::Custom { command } => command.clone(),
            _ => String::new(),
        };
        let git_in_use = GitEnv::detect_with(s.git_path.as_deref())
            .map(|e| e.git.display().to_string())
            .unwrap_or_default();
        let show = |p: &Option<PathBuf>| {
            p.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        };
        let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).display().to_string());
        let mut inputs = Vec::new();
        let mut subs = Vec::new();
        for field in FIELDS {
            let (value, placeholder) = match field {
                Field::Diff => (diff.clone(), r#"bcomp "$LOCAL" "$REMOTE""#.to_owned()),
                Field::Merge => (
                    merge.clone(),
                    r#"bcomp "$LOCAL" "$REMOTE" "$BASE" "$MERGED""#.to_owned(),
                ),
                Field::Terminal => (terminal.clone(), "WezTerm".to_owned()),
                Field::Editor => (editor.clone(), "mate -w".to_owned()),
                Field::Git => (show(&s.git_path), git_in_use.clone()),
                Field::CloneInto => (show(&s.clone_into), home.clone().unwrap_or_default()),
            };
            let input = cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder);
                state.set_value(value, window, cx);
                state
            });
            subs.push(cx.subscribe_in(
                &input,
                window,
                move |this, _, e: &InputEvent, _, cx| match e {
                    InputEvent::Blur | InputEvent::PressEnter { .. } => this.commit(field, cx),
                    InputEvent::Change if field == Field::Git && this.bad_git => {
                        this.bad_git = false;
                        cx.notify();
                    }
                    _ => {}
                },
            ));
            inputs.push((field, input));
        }
        subs.push(cx.observe_global::<Settings>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<theme::Theme>(|_, cx| cx.notify()));
        Self {
            inputs,
            bad_git: false,
            git_in_use: (s.git_path.clone(), git_in_use),
            git_check: Task::ready(()),
            scroll: ScrollHandle::new(),
            custom: cx
                .new(|cx| crate::windows::custom_actions::CustomActionsEditor::new(window, cx)),
            accounts: cx.new(|cx| crate::windows::accounts::AccountsEditor::new(window, cx)),
            ssh_keys: cx.new(|cx| crate::windows::ssh_keys::SshKeysEditor::new(window, cx)),
            focus: cx.focus_handle(),
            _subs: subs,
        }
    }

    fn input(&self, field: Field) -> &Entity<InputState> {
        &self
            .inputs
            .iter()
            .find(|(f, _)| *f == field)
            .unwrap_or(&self.inputs[0])
            .1
    }

    fn texts(&self, cx: &App) -> Texts {
        let v = |f| self.input(f).read(cx).value().to_string();
        Texts {
            diff: v(Field::Diff),
            merge: v(Field::Merge),
            terminal: v(Field::Terminal),
            editor: v(Field::Editor),
        }
    }

    fn commit(&mut self, field: Field, cx: &mut Context<Self>) {
        let value = self.input(field).read(cx).value().to_string();
        if field == Field::Git {
            return self.commit_git(value, cx);
        }
        let mut ok = true;
        settings::update(cx, |s| ok = apply_text(s, field, &value, GitEnv::is_git));
        if field == Field::Git && self.bad_git != !ok {
            self.bad_git = !ok;
            cx.notify();
        }
    }

    /// A new git path is checked by running it (`git --version`), so off the
    /// UI thread, and only when it changed: this runs on every blur.
    fn commit_git(&mut self, value: String, cx: &mut Context<Self>) {
        let trimmed = value.trim();
        let path = (!trimmed.is_empty()).then(|| PathBuf::from(trimmed));
        if path == settings::get(cx).git_path {
            // Back to the saved path: any check in flight is for another.
            self.git_check = Task::ready(());
            return;
        }
        let check = cx
            .background_executor()
            .spawn(async move { path.as_deref().is_none_or(GitEnv::is_git) });
        self.git_check = cx.spawn(async move |this, cx| {
            let ok = check.await;
            this.update(cx, |this, cx| {
                if ok {
                    settings::update(cx, |s| {
                        apply_text(s, Field::Git, &value, |_| true);
                    });
                }
                if this.bad_git != !ok {
                    this.bad_git = !ok;
                    cx.notify();
                }
            })
            .ok();
        });
    }

    fn on_pick(&mut self, a: &PickSetting, _: &mut Window, cx: &mut Context<Self>) {
        let texts = self.texts(cx);
        settings::update(cx, |s| pick(s, a.popup, a.index, &texts));
    }

    fn choose(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let git = field == Field::Git;
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: git,
            directories: !git,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        let input = self.input(field).clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let value = path.display().to_string();
                input.update(cx, |s, cx| s.set_value(value, window, cx));
                this.commit(field, cx);
            })
            .ok();
        })
        .detach();
    }
}

fn section_head(t: &Theme, text: &'static str) -> Div {
    div()
        .pb(px(4.))
        .font(fonts::heading())
        .text_size(px(type_scale::SMALL_SIZE))
        .text_color(t.faint)
        .child(text)
}

fn row(t: &Theme, label: &'static str, control: impl IntoElement) -> Div {
    div()
        .min_h(px(ROW_H))
        .flex()
        .items_center()
        .child(
            div()
                .w(px(LABEL_W))
                .flex_none()
                .text_color(t.text)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(control),
        )
}

fn note(t: &Theme, ink: Rgba, text: impl Into<SharedString>) -> Div {
    div()
        .pl(px(LABEL_W))
        .pb(px(6.))
        .text_size(px(12.))
        .text_color(ink)
        .child(text.into())
        .when(ink == t.faint, |d| d)
}

/// One segment: id, label, whether it's chosen, and what a click does.
type Segment = (&'static str, &'static str, bool, Box<dyn Fn(&mut App)>);

/// A segmented control.
fn segments(t: &Theme, items: Vec<Segment>) -> Div {
    let mut d = div()
        .flex()
        .rounded(metrics::RADIUS)
        .border_1()
        .border_color(t.rule)
        .overflow_hidden();
    for (id, label, chosen, on) in items {
        d = d.child(segment(t, id, label, chosen).on_click(move |_, _, cx| on(cx)));
    }
    d
}

/// Set a setting from a click.
fn set(change: impl Fn(&mut Settings) + 'static) -> Box<dyn Fn(&mut App)> {
    Box::new(move |cx| settings::update(cx, &change))
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        // Dev aid (snapshot builds): FERRIS_SETTINGS_BOTTOM=1 shows the last
        // sections, below the window's height.
        if cfg!(feature = "snapshot") && std::env::var_os("FERRIS_SETTINGS_BOTTOM").is_some() {
            self.scroll.scroll_to_bottom();
        }
        let s = settings::get(cx).clone();
        let problem = cx
            .try_global::<settings::FileProblem>()
            .and_then(|p| p.0.clone());
        let field = |this: &Self, f: Field, mono: bool, bad: bool, cx: &mut Context<Self>| {
            let input = this.input(f);
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            CommitForm::field(&t, focused)
                .h(px(30.))
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .when(bad && !focused, |d| d.border_color(t.del_fg))
                .when(mono, |d| {
                    d.font(fonts::mono()).text_size(px(type_scale::SMALL_SIZE))
                })
                .child(div().flex_1().min_w_0().child(Input::new(input)))
        };
        let popup = |popup: Popup, id: &'static str| {
            let (labels, current) = popup_entries(popup, &s);
            let label = labels.get(current).copied().unwrap_or_default();
            div()
                .id(id)
                .tab_index(0)
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .bg(t.raised)
                .border_1()
                .border_color(t.rule)
                .rounded(metrics::RADIUS)
                .cursor_pointer()
                .hover(|d| d.bg(t.rule))
                .focus_visible(|d| d.border_color(t.cobalt))
                .child(div().text_color(t.text).child(label))
                .child(div().text_color(t.muted).child("▾"))
                .on_click(move |e, window, cx| {
                    let mut menu = NativeMenu::new();
                    for (index, label) in labels.iter().enumerate() {
                        menu = menu.menu_with_check(
                            *label,
                            index == current,
                            Box::new(PickSetting { popup, index }),
                        );
                    }
                    menu.show(e.position(), window, cx);
                })
        };
        let choose_button = |id: &'static str, f: Field, cx: &mut Context<Self>| {
            div()
                .id(id)
                .tab_index(0)
                .h(px(30.))
                .px(px(12.))
                .flex()
                .flex_none()
                .items_center()
                .bg(t.raised)
                .border_1()
                .border_color(t.rule)
                .rounded(metrics::RADIUS)
                .text_color(t.text)
                .cursor_pointer()
                .hover(|d| d.bg(t.rule))
                .focus_visible(|d| d.border_color(t.cobalt))
                .child("Choose…")
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| this.choose(f, window, cx)),
                )
        };

        let appearance = div()
            .flex()
            .flex_col()
            .child(section_head(&t, "APPEARANCE"))
            .child(row(
                &t,
                "Theme",
                segments(
                    &t,
                    [
                        ("theme-macos", "Match macOS", ThemeChoice::MatchMacos),
                        ("theme-midnight", "Midnight", ThemeChoice::Midnight),
                        ("theme-porcelain", "Porcelain", ThemeChoice::Porcelain),
                    ]
                    .into_iter()
                    .map(|(id, label, v)| (id, label, s.theme == v, set(move |s| s.theme = v)))
                    .collect(),
                ),
            ))
            .child(row(
                &t,
                "Code size",
                segments(
                    &t,
                    CODE_SIZES
                        .iter()
                        .zip([("size-12", "12"), ("size-13", "13"), ("size-14", "14")])
                        .map(|(&v, (id, label))| {
                            (id, label, s.code_size == v, set(move |s| s.code_size = v))
                        })
                        .collect(),
                ),
            ));

        let diffs = div()
            .flex()
            .flex_col()
            .child(section_head(&t, "DIFFS"))
            .child(row(
                &t,
                "Context lines",
                segments(
                    &t,
                    CONTEXT_LINES
                        .iter()
                        .zip([
                            ("context-1", "1"),
                            ("context-3", "3"),
                            ("context-5", "5"),
                            ("context-10", "10"),
                        ])
                        .map(|(&v, (id, label))| {
                            (
                                id,
                                label,
                                s.diff.context_lines == v,
                                set(move |s| s.diff.context_lines = v),
                            )
                        })
                        .collect(),
                ),
            ))
            .child(row(
                &t,
                "Whitespace",
                checkbox(
                    &t,
                    "ignore-whitespace",
                    "Ignore changes in whitespace",
                    s.diff.ignore_whitespace,
                    true,
                )
                .on_click(|_, _, cx| {
                    settings::update(cx, |s| s.diff.ignore_whitespace = !s.diff.ignore_whitespace)
                }),
            ))
            .when(s.diff.ignore_whitespace, |d| {
                d.child(note(
                    &t,
                    t.faint,
                    "Lines that differ only in spaces show as unchanged. Stage or discard whole \
                     files; line and hunk buttons are hidden.",
                ))
            })
            .child(row(
                &t,
                "Words",
                checkbox(
                    &t,
                    "highlight-words",
                    "Highlight changed words",
                    s.diff.highlight_words,
                    true,
                )
                .on_click(|_, _, cx| {
                    settings::update(cx, |s| s.diff.highlight_words = !s.diff.highlight_words)
                }),
            ));

        let fetching = div()
            .flex()
            .flex_col()
            .child(section_head(&t, "FETCHING"))
            .child(row(
                &t,
                "Fetch automatically",
                segments(
                    &t,
                    FETCH_MINUTES
                        .iter()
                        .zip([
                            ("fetch-off", "Off"),
                            ("fetch-5", "5 min"),
                            ("fetch-10", "10 min"),
                            ("fetch-30", "30 min"),
                        ])
                        .map(|(&v, (id, label))| {
                            (
                                id,
                                label,
                                s.fetch_every_minutes == v,
                                set(move |s| s.fetch_every_minutes = v),
                            )
                        })
                        .collect(),
                ),
            ));

        let custom_tool = matches!(s.tools.diff_and_merge, ExternalTool::Custom { .. });
        let trust = matches!(
            s.tools.diff_and_merge,
            ExternalTool::Custom {
                trust_exit_code: true,
                ..
            }
        );
        let diff_field = field(self, Field::Diff, true, false, cx);
        let merge_field = field(self, Field::Merge, true, false, cx);
        let terminal_field = field(self, Field::Terminal, false, false, cx);
        let editor_field = field(self, Field::Editor, true, false, cx);
        let tools = div()
            .flex()
            .flex_col()
            .child(section_head(&t, "TOOLS"))
            .child(row(&t, "Diff and merge", popup(Popup::Tool, "tool-popup")))
            .when(custom_tool, |d| {
                d.child(row(&t, "Diff command", diff_field))
                    .child(row(&t, "Merge command", merge_field))
                    .child(row(
                        &t,
                        "",
                        checkbox(
                            &t,
                            "trust-exit",
                            "Trust the merge command's exit code",
                            trust,
                            true,
                        )
                        .on_click(|_, _, cx| {
                            settings::update(cx, |s| {
                                if let ExternalTool::Custom {
                                    trust_exit_code, ..
                                } = &mut s.tools.diff_and_merge
                                {
                                    *trust_exit_code = !*trust_exit_code;
                                }
                            })
                        }),
                    ))
            })
            .child(row(
                &t,
                "Terminal",
                popup(Popup::Terminal, "terminal-popup"),
            ))
            .when(
                matches!(s.tools.terminal, TerminalApp::Custom { .. }),
                |d| d.child(row(&t, "App name", terminal_field)),
            )
            .child(row(&t, "Editor", popup(Popup::Editor, "editor-popup")))
            .when(matches!(s.tools.editor, Editor::Custom { .. }), |d| {
                d.child(row(&t, "Command", editor_field))
            });

        let bad_git = self.bad_git;
        let git_field = field(self, Field::Git, true, bad_git, cx);
        let clone_field = field(self, Field::CloneInto, true, false, cx);
        let git_button = choose_button("choose-git", Field::Git, cx);
        let clone_button = choose_button("choose-clone", Field::CloneInto, cx);
        if self.git_in_use.0 != s.git_path {
            let found = GitEnv::detect_with(s.git_path.as_deref())
                .map(|e| e.git.display().to_string())
                .unwrap_or_default();
            self.git_in_use = (s.git_path.clone(), found);
        }
        let in_use = match self.git_in_use.1.as_str() {
            "" => "git".to_owned(),
            found => found.to_owned(),
        };
        let git = div()
            .flex()
            .flex_col()
            .child(section_head(&t, "GIT"))
            .child(row(
                &t,
                "Git executable",
                div()
                    .flex_1()
                    .flex()
                    .gap(px(8.))
                    .child(git_field)
                    .child(git_button),
            ))
            .child(if bad_git {
                note(
                    &t,
                    t.del_fg,
                    format!("No git at this path. Still using {in_use}."),
                )
            } else {
                note(
                    &t,
                    t.faint,
                    "Used for repositories opened after you change it.",
                )
            })
            .child(row(
                &t,
                "Clone into",
                div()
                    .flex_1()
                    .flex()
                    .gap(px(8.))
                    .child(clone_field)
                    .child(clone_button),
            ));

        div()
            .id("settings")
            .key_context(SETTINGS_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_pick))
            .on_action(|_: &Cancel, window, _| window.remove_window())
            .on_action(|_: &CloseTab, window, _| window.remove_window())
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(crate::widgets::controls::scrollbar(&t, &self.scroll))
            .bg(t.bg)
            .font(fonts::ui(FontWeight::NORMAL))
            .text_size(px(13.))
            .p(px(24.))
            .flex()
            .flex_col()
            .gap(px(20.))
            .when_some(problem, |d, problem| {
                d.child(div().text_size(px(12.)).text_color(t.del_fg).child(problem))
            })
            .child(appearance)
            .child(diffs)
            .child(fetching)
            .child(tools)
            .child(git)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(section_head(&t, "ACCOUNTS"))
                    .child(self.accounts.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(section_head(&t, "SSH KEYS"))
                    .child(self.ssh_keys.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(section_head(&t, "CUSTOM ACTIONS"))
                    .child(self.custom.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*` (gpui_kit's `test` macro).
    use std::path::PathBuf;

    use super::{Field, Popup, Texts, apply_text, pick, popup_entries};
    use crate::external::{Editor, TerminalApp};
    use crate::settings::Settings;
    use ferris_core::ExternalTool;

    fn texts() -> Texts {
        Texts {
            diff: "d".into(),
            merge: "m".into(),
            terminal: "Kitty".into(),
            editor: "nvim".into(),
        }
    }

    #[test]
    fn every_pop_up_entry_round_trips() {
        for popup in [Popup::Tool, Popup::Terminal, Popup::Editor] {
            let (labels, _) = popup_entries(popup, &Settings::default());
            for index in 0..labels.len() {
                let mut s = Settings::default();
                pick(&mut s, popup, index, &texts());
                assert_eq!(popup_entries(popup, &s).1, index, "{popup:?} {index}");
            }
        }
    }

    #[test]
    fn picking_custom_takes_the_typed_text() {
        let mut s = Settings::default();
        pick(&mut s, Popup::Tool, 5, &texts());
        assert_eq!(
            s.tools.diff_and_merge,
            ExternalTool::Custom {
                diff: "d".into(),
                merge: "m".into(),
                trust_exit_code: false
            }
        );
        pick(&mut s, Popup::Terminal, 4, &texts());
        assert_eq!(
            s.tools.terminal,
            TerminalApp::Custom {
                app: "Kitty".into()
            }
        );
        pick(&mut s, Popup::Editor, 5, &texts());
        assert_eq!(
            s.tools.editor,
            Editor::Custom {
                command: "nvim".into()
            }
        );
        // Picking the current entry again keeps what's there.
        pick(&mut s, Popup::Editor, 5, &Texts::default());
        assert_eq!(
            s.tools.editor,
            Editor::Custom {
                command: "nvim".into()
            }
        );
    }

    #[test]
    fn text_fields_apply_and_a_bad_git_is_refused() {
        let mut s = Settings::default();
        assert!(apply_text(&mut s, Field::Editor, "nvim", |_| true));
        assert_eq!(
            s.tools.editor,
            Editor::VsCode,
            "only a custom editor takes text"
        );
        s.tools.editor = Editor::Custom {
            command: String::new(),
        };
        assert!(apply_text(&mut s, Field::Editor, " mate -w ", |_| true));
        assert_eq!(
            s.tools.editor,
            Editor::Custom {
                command: "mate -w".into()
            }
        );

        assert!(!apply_text(&mut s, Field::Git, "/nope/git", |_| false));
        assert_eq!(s.git_path, None);
        assert!(apply_text(&mut s, Field::Git, "/opt/git", |_| true));
        assert_eq!(s.git_path, Some("/opt/git".into()));
        assert!(
            apply_text(&mut s, Field::Git, "  ", |_| false),
            "empty is the default"
        );
        assert_eq!(s.git_path, None);

        assert!(apply_text(&mut s, Field::CloneInto, "/work", |_| true));
        assert_eq!(s.clone_base(), PathBuf::from("/work"));
    }
}
