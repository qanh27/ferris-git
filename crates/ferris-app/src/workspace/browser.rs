//! The start page as a repository browser: Open, Clone and Scan Folder,
//! a filter, bookmark groups and the recent repositories.

use std::path::{Path, PathBuf};

use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Workspace, display_path};
use crate::actions::{CloneRepo, OpenRepo};
use crate::fonts;
use crate::repo_scan;
use crate::state;
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::views::commit_form::CommitForm;

/// The start page's own state; the bookmarks themselves live in `AppState`.
#[derive(Default)]
pub(super) struct Browser {
    /// Made on first render (it needs the window).
    filter: Option<(Entity<InputState>, Subscription)>,
    /// The group being renamed, its field, and whether the last try was refused.
    renaming: Option<(usize, Entity<InputState>, Subscription)>,
    rename_refused: bool,
    /// Start renaming this group on the next render (just made by New Group).
    rename_next: Option<usize>,
    scanning: Option<Task<()>>,
    /// Which listed repositories are missing, checked off the UI thread (a
    /// folder on an unmounted network drive can take seconds to stat), and
    /// the list it was checked for.
    missing: std::collections::HashSet<PathBuf>,
    checked_for: Vec<PathBuf>,
    checking: Option<Task<()>>,
}

/// A bookmark being dragged to another group.
#[derive(Clone)]
struct DraggedRepo {
    path: PathBuf,
    name: SharedString,
}

impl Browser {
    /// Check the listed folders again at the next draw.
    pub(super) fn recheck_missing(&mut self) {
        self.checked_for.clear();
    }
}

impl Render for DraggedRepo {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        div()
            .h(px(32.))
            .px(px(12.))
            .flex()
            .items_center()
            .bg(t.raised)
            .border_1()
            .border_color(t.cobalt)
            .rounded(metrics::RADIUS)
            .text_color(t.text)
            .child(self.name.clone())
    }
}

fn repo_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// A small text link, keyboard reachable.
fn link(t: &Theme, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .flex_none()
        .px(px(4.))
        .rounded(metrics::RADIUS)
        .border_2()
        .border_color(transparent_black())
        .text_color(t.link)
        .cursor_pointer()
        .hover(|s| s.underline())
        .focus_visible(|s| s.border_color(t.cobalt))
        .child(label.into())
}

fn heading(t: &Theme, text: &'static str) -> Div {
    div()
        .pt(px(18.))
        .font(fonts::heading())
        .text_size(px(type_scale::SMALL_SIZE))
        .text_color(t.faint)
        .child(text)
}

fn button(t: &Theme, id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .h(px(32.))
        .px(px(14.))
        .flex()
        .items_center()
        .rounded(metrics::RADIUS)
        .bg(t.raised)
        .border_1()
        .border_color(t.rule)
        .cursor_pointer()
        .hover(|s| s.bg(t.rule))
        .focus_visible(|s| s.border_color(t.cobalt))
        .child(label)
}

impl Workspace {
    fn filter_text(&self, cx: &App) -> String {
        self.browser
            .filter
            .as_ref()
            .map(|(f, _)| f.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Check in the background which listed repositories are gone, when
    /// the list changed since the last check. Rows show as present until
    /// the answer arrives.
    fn check_missing(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self
            .state
            .groups
            .iter()
            .flat_map(|g| g.repos.iter())
            .chain(&self.state.recents)
            .cloned()
            .collect();
        if paths == self.browser.checked_for {
            return;
        }
        self.browser.checked_for = paths.clone();
        let job = cx.background_executor().spawn(async move {
            paths
                .into_iter()
                .filter(|p| !p.exists())
                .collect::<std::collections::HashSet<_>>()
        });
        self.browser.checking = Some(cx.spawn(async move |this, cx| {
            let missing = job.await;
            this.update(cx, |this, cx| {
                this.browser.missing = missing;
                cx.notify();
            })
            .ok();
        }));
    }

    fn browser_changed(&mut self, cx: &mut Context<Self>) {
        self.persist(cx);
        cx.notify();
    }

    fn start_rename(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.state.groups.get(ix) else {
            return;
        };
        let name = group.name.clone();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value(name, window, cx);
            s
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        let sub = cx.subscribe(&input, move |this: &mut Self, input, e: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = e {
                let name = input.read(cx).value().to_string();
                if this.state.rename_group(ix, &name) {
                    this.browser.renaming = None;
                    this.browser.rename_refused = false;
                    this.browser_changed(cx);
                } else {
                    this.browser.rename_refused = true;
                    cx.notify();
                }
            }
        });
        self.browser.renaming = Some((ix, input, sub));
        self.browser.rename_refused = false;
        cx.notify();
    }

    fn scan_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Scan".into()),
        });
        self.browser.scanning = Some(cx.spawn_in(window, async move |this, cx| {
            // Cancelled, or nothing picked: the button is Scan again.
            let root = match chosen.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let Some(root) = root else {
                this.update(cx, |this, cx| {
                    this.browser.scanning = None;
                    cx.notify();
                })
                .ok();
                return;
            };
            this.update(cx, |_, cx| cx.notify()).ok();
            let scan_root = root.clone();
            let (found, cut) = cx
                .background_executor()
                .spawn(async move { repo_scan::find_repos(&scan_root) })
                .await;
            this.update(cx, |this, cx| {
                this.browser.scanning = None;
                let folder = repo_name(&root);
                let shown = display_path(&root);
                if found.is_empty() {
                    this.error = Some(format!("No Git repositories in {shown}."));
                } else {
                    let added = this.state.add_scanned(&folder, &found);
                    if cut {
                        this.error = Some(format!(
                            "{shown} holds more than {} repositories. The first {} were added.",
                            repo_scan::MAX_FOUND,
                            repo_scan::MAX_FOUND
                        ));
                    } else if added == 0 {
                        this.error = Some(format!(
                            "Every repository in {shown} is already bookmarked."
                        ));
                    }
                }
                this.browser_changed(cx);
            })
            .ok();
        }));
        cx.notify();
    }

    /// One repository: its name, its path under it, then `trailing`.
    fn repo_row(
        &self,
        t: &Theme,
        id: ElementId,
        path: &Path,
        trailing: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let missing = self.browser.missing.contains(path);
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .truncate()
                    .text_color(if missing { t.faint } else { t.text })
                    .child(repo_name(path)),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(type_scale::SMALL_SIZE))
                    .text_color(if missing { t.faint } else { t.muted })
                    .child(display_path(path)),
            );
        let row = div()
            .id(id)
            .h(px(44.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .rounded(metrics::RADIUS)
            .border_2()
            .border_color(transparent_black())
            .child(text);
        let path = path.to_path_buf();
        if missing {
            row.child(
                link(
                    t,
                    ElementId::Name(format!("locate-{}", path.display()).into()),
                    "Locate…",
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.pick(Some(path.clone()), window, cx)
                })),
            )
            .children(trailing)
        } else {
            row.tab_index(0)
                .cursor_pointer()
                .hover(|s| s.bg(t.raised))
                .active(|s| s.bg(t.rule))
                .focus_visible(|s| s.border_color(t.cobalt))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_path(path.clone(), window, cx)
                }))
                .children(trailing)
        }
    }

    fn group_heading(
        &self,
        t: &Theme,
        ix: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let group = &self.state.groups[ix];
        let renaming = self
            .browser
            .renaming
            .as_ref()
            .filter(|(i, ..)| *i == ix)
            .map(|(_, input, _)| input.clone());
        let row = div()
            .id(("group", ix))
            .h(px(36.))
            .mt(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .rounded(metrics::RADIUS)
            .border_2()
            .border_color(transparent_black())
            .drag_over::<DraggedRepo>(|s, _, _, cx| s.border_color(theme::current(cx).cobalt))
            .on_drop(cx.listener(move |this, d: &DraggedRepo, _, cx| {
                this.state.move_bookmark(&d.path, ix);
                this.browser_changed(cx);
            }));
        match renaming {
            Some(input) => {
                let style = CommitForm::style(t);
                input.update(cx, |s, _| s.set_editor_style(style));
                let focused = input.read(cx).focus_handle(cx).is_focused(window);
                let refused = self.browser.rename_refused;
                row.child(
                    CommitForm::field(t, focused)
                        .when(refused, |d| d.border_color(t.danger))
                        .flex_1()
                        .h(px(30.))
                        .flex()
                        .items_center()
                        .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                            if e.keystroke.key == "escape" {
                                this.browser.renaming = None;
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(div().flex_1().min_w_0().child(Input::new(&input))),
                )
            }
            None => row
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child(group.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .text_color(t.faint)
                        .child(group.repos.len().to_string()),
                )
                .child(
                    link(t, ("group-rename", ix), "Rename").on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| this.start_rename(ix, window, cx),
                    )),
                )
                .child(
                    link(t, ("group-remove", ix), "Remove group").on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.state.remove_group(ix);
                            this.browser.renaming = None;
                            this.browser_changed(cx);
                        },
                    )),
                ),
        }
    }

    pub(super) fn start_page(
        &mut self,
        t: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.browser.filter.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter repositories"));
            let sub = cx.subscribe(&input, |_, _, e: &InputEvent, cx| {
                if let InputEvent::Change = e {
                    cx.notify();
                }
            });
            self.browser.filter = Some((input, sub));
        }
        if let Some(ix) = self.browser.rename_next.take() {
            self.start_rename(ix, window, cx);
        }
        self.check_missing(cx);
        let query = self.filter_text(cx);
        let filtering = !query.trim().is_empty();

        let mut groups: Vec<AnyElement> = Vec::new();
        let mut shown = 0;
        for ix in 0..self.state.groups.len() {
            let repos: Vec<PathBuf> = self.state.groups[ix]
                .repos
                .iter()
                .filter(|p| state::matches(p, &query))
                .cloned()
                .collect();
            if filtering && repos.is_empty() {
                continue;
            }
            shown += repos.len();
            groups.push(self.group_heading(t, ix, window, cx).into_any_element());
            for (j, path) in repos.into_iter().enumerate() {
                let remove = path.clone();
                let trailing = vec![
                    link(t, ("bookmark-remove", ix * 10_000 + j), "Remove")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.state.unbookmark(&remove);
                            this.browser_changed(cx);
                        }))
                        .into_any_element(),
                ];
                let drag = DraggedRepo {
                    path: path.clone(),
                    name: repo_name(&path).into(),
                };
                let row = self
                    .repo_row(
                        t,
                        ElementId::NamedInteger("bookmark".into(), (ix * 10_000 + j) as u64),
                        &path,
                        trailing,
                        cx,
                    )
                    .on_drag(drag, |d: &DraggedRepo, _, _, cx| cx.new(|_| d.clone()));
                groups.push(row.into_any_element());
            }
        }

        let recents: Vec<PathBuf> = self
            .state
            .recents
            .iter()
            .filter(|p| state::matches(p, &query))
            .cloned()
            .collect();
        shown += recents.len();
        let recent_rows: Vec<AnyElement> = recents
            .iter()
            .enumerate()
            .map(|(ix, path)| {
                let trailing = if self.state.is_bookmarked(path) {
                    div()
                        .flex_none()
                        .px(px(6.))
                        .text_color(t.faint)
                        .child("Bookmarked")
                        .into_any_element()
                } else {
                    let p = path.clone();
                    link(t, ("bookmark-add", ix), "Bookmark")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.state.bookmark(&p);
                            this.browser_changed(cx);
                        }))
                        .into_any_element()
                };
                self.repo_row(
                    t,
                    ElementId::NamedInteger("recent".into(), ix as u64),
                    path,
                    vec![trailing],
                    cx,
                )
                .into_any_element()
            })
            .collect();

        let anything = !self.state.groups.is_empty() || !self.state.recents.is_empty();
        let has_groups = !self.state.groups.is_empty();
        let scanning = self.browser.scanning.is_some();
        let filter = self.browser.filter.as_ref().map(|(f, _)| f.clone());
        let filter_field = filter.filter(|_| anything).map(|f| {
            let style = CommitForm::style(t);
            f.update(cx, |s, _| s.set_editor_style(style));
            let focused = f.read(cx).focus_handle(cx).is_focused(window);
            CommitForm::field(t, focused)
                .mt(px(8.))
                .h(px(32.))
                .flex()
                .items_center()
                .child(div().flex_1().min_w_0().child(Input::new(&f)))
        });

        div()
            .id("start-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.start_scroll)
            .child(crate::widgets::controls::scrollbar(t, &self.start_scroll))
            .flex()
            .flex_col()
            .items_center()
            .pt(px(64.))
            .pb(px(40.))
            .child(
                div()
                    .w(px(640.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Open a repository"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(button(t, "open-repo", "Open…").on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(OpenRepo), cx)
                            }))
                            .child(button(t, "clone-repo", "Clone…").on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(CloneRepo), cx)
                            }))
                            .child(
                                button(
                                    t,
                                    "scan-folder",
                                    if scanning {
                                        "Scanning…"
                                    } else {
                                        "Scan Folder…"
                                    },
                                )
                                .when(!scanning, |b| {
                                    b.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.scan_folder(window, cx)
                                    }))
                                }),
                            )
                            .child(
                                div()
                                    .text_color(t.muted)
                                    .child("or drop a folder on this window"),
                            ),
                    )
                    .children(filter_field)
                    .when(filtering && shown == 0, |d| {
                        d.child(div().text_color(t.muted).child("No repositories match."))
                    })
                    .when(has_groups, |d| {
                        d.child(heading(t, "BOOKMARKS"))
                            .child(div().flex().flex_col().children(groups))
                    })
                    .when(!filtering, |d| {
                        d.child(div().child(link(t, "group-new", "New Group").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                let ix = this.state.add_group("New group");
                                this.browser.rename_next = Some(ix);
                                this.browser_changed(cx);
                            }),
                        )))
                    })
                    .child(heading(t, "RECENT"))
                    .when(!recent_rows.is_empty(), |d| {
                        d.child(div().flex().flex_col().children(recent_rows))
                    })
                    .when(self.state.recents.is_empty(), |d| {
                        d.child(
                            div()
                                .text_color(t.muted)
                                .child("Repositories you open appear here."),
                        )
                    }),
            )
            .into_any_element()
    }
}
