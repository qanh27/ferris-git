//! Drawing the sidebar, the filter, column and status bars, and the history
//! and lower panes.

use super::*;

/// What every sidebar row needs, worked out once per draw.
struct SidebarShared {
    locals: Vec<String>,
    remotes: Arc<Vec<String>>,
    push_to: Option<String>,
}

/// What the sidebar's rows are built from. The lists are compared by
/// pointer (the service sends a new `Arc` when one changes); building the
/// rows costs ~2 ms with 5,000 refs, too much for every redraw.
pub(super) struct SidebarKey {
    /// Held, so a freed list's address can't be reused by a new one and
    /// compare equal.
    refs: Arc<Vec<RefInfo>>,
    stashes: Arc<Vec<StashInfo>>,
    submodules: Arc<Vec<ferris_core::SubmoduleInfo>>,
    worktrees: Arc<Vec<ferris_core::WorktreeInfo>>,
    lfs_locks: Arc<Vec<ferris_core::LfsLock>>,
    head: Option<Head>,
    tip_inks: HashMap<Oid, usize>,
    toggled: HashSet<String>,
}

impl SidebarKey {
    fn of(v: &RepoView) -> Self {
        Self {
            refs: v.refs.clone(),
            stashes: v.stashes.clone(),
            submodules: v.submodules.clone(),
            worktrees: v.worktrees.clone(),
            lfs_locks: v.lfs_locks.clone(),
            head: v.head.clone(),
            tip_inks: v.tip_inks.clone(),
            toggled: v.toggled.clone(),
        }
    }

    /// Compared in place: cloning the inks and folders each redraw is waste.
    fn matches(&self, v: &RepoView) -> bool {
        Arc::ptr_eq(&self.refs, &v.refs)
            && Arc::ptr_eq(&self.stashes, &v.stashes)
            && Arc::ptr_eq(&self.submodules, &v.submodules)
            && Arc::ptr_eq(&self.worktrees, &v.worktrees)
            && Arc::ptr_eq(&self.lfs_locks, &v.lfs_locks)
            && self.head == v.head
            && self.tip_inks == v.tip_inks
            && self.toggled == v.toggled
    }
}

/// Rows that are Tab stops: the ones drawn by `sidebar_row`'s `interactive`.
fn tab_stop(row: &sidebar::Row) -> bool {
    !matches!(row, sidebar::Row::Section(_) | sidebar::Row::Stash { .. })
}

/// What a sidebar row stands for, whatever its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RowKey<'a> {
    Section(&'static str),
    Folder(&'a str),
    Ref(&'a str),
    Stash(usize, &'a str),
    Path(&'a std::path::Path),
    Lock(&'a str),
}

fn row_key(row: &sidebar::Row) -> RowKey<'_> {
    use sidebar::Row;
    match row {
        Row::Section(s) => RowKey::Section(s),
        Row::Folder { key, .. } => RowKey::Folder(key),
        Row::Ref { full, .. } => RowKey::Ref(full),
        Row::Stash { index, message } => RowKey::Stash(*index, message),
        Row::Submodule { path, .. } => RowKey::Path(path),
        Row::Worktree(w) => RowKey::Path(&w.path),
        Row::LfsLock(l) => RowKey::Lock(&l.id),
    }
}

/// The rows of `old` to replace so it becomes `new`: everything between
/// the common start and the common end. Returns (range in old, range in new).
pub(super) fn changed_span<T: PartialEq>(
    old: &[T],
    new: &[T],
) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (start..old.len() - end, start..new.len() - end)
}

fn section_head(t: &Theme, text: &'static str) -> Div {
    div()
        .px(px(8.))
        .pb(px(6.))
        .font(fonts::heading())
        .text_size(px(type_scale::SMALL_SIZE))
        .text_color(t.faint)
        .child(text)
}

/// A sidebar navigation row people can click or Tab to (Enter opens it).
fn nav_button(
    t: &Theme,
    id: &'static str,
    label: &'static str,
    row: Div,
    current: bool,
) -> Stateful<Div> {
    crate::widgets::controls::focus_ring(row.id(id), t)
        .role(Role::Button)
        .aria_label(label)
        .aria_selected(current)
        .cursor_pointer()
        .when(!current, |d| d.hover(|s| s.bg(t.raised)))
        .active(|s| s.bg(t.rule))
}

fn nav_item(t: &Theme, name: IconName, label: &'static str, current: bool) -> Div {
    div()
        .h(metrics::ROW_HEIGHT)
        .flex()
        .items_center()
        .gap(px(10.))
        // 8px less the focus ring's reserved 2px; reserved on every row so
        // the non-interactive ones line up too.
        .px(px(6.))
        .border_2()
        .border_color(transparent_black())
        .rounded(metrics::RADIUS)
        .text_color(t.text)
        .when(current, |d| {
            d.bg(t.selection).font_weight(FontWeight::SEMIBOLD)
        })
        .child(icon(name, 16.).text_color(t.muted))
        .child(label)
}

impl RepoView {
    /// Tell the list which rows changed, keeping the scroll position and
    /// the focus handles of rows that stayed.
    fn sync_sidebar_rows(&mut self, rows: Vec<sidebar::Row>, cx: &mut Context<Self>) {
        if rows == *self.sidebar_rows {
            return;
        }
        // Rows are matched by what they show, not how: a branch becoming
        // current or changing colour is redrawn in place. Splicing it would
        // move the list to the splice when the view is inside it, and drop
        // its focus handle.
        let (old, new) = {
            let old_keys: Vec<RowKey<'_>> = self.sidebar_rows.iter().map(row_key).collect();
            let new_keys: Vec<RowKey<'_>> = rows.iter().map(row_key).collect();
            changed_span(&old_keys, &new_keys)
        };
        let mut reusable: HashMap<RowKey<'_>, FocusHandle> = self.sidebar_rows[old.clone()]
            .iter()
            .zip(&self.sidebar_row_focus[old.clone()])
            .filter_map(|(row, f)| Some((row_key(row), f.clone()?)))
            .collect();
        let handles: Vec<Option<FocusHandle>> = rows[new]
            .iter()
            .map(|row| {
                tab_stop(row).then(|| {
                    reusable
                        .remove(&row_key(row))
                        .unwrap_or_else(|| cx.focus_handle().tab_index(0).tab_stop(true))
                })
            })
            .collect();
        drop(reusable);
        if !(old.is_empty() && handles.is_empty()) {
            self.sidebar_list
                .splice_focusable(old.clone(), handles.iter().cloned());
            // Rows not drawn yet count as a row high (headings are a little
            // taller), so the scrollbar is sized for the whole list; measured
            // rows keep their real height.
            let _ = self.sidebar_list.clone().with_uniform_item_height(px(26.));
        }
        self.sidebar_row_focus.splice(old, handles);
        self.sidebar_rows = Rc::new(rows);
    }

    /// Tab and Shift-Tab from a ref row go to the next row that is a Tab
    /// stop even when it isn't drawn yet, scrolling it in. Past the ends,
    /// focus leaves the sidebar as usual.
    fn sidebar_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let focused = |h: &Option<FocusHandle>| h.as_ref().is_some_and(|h| h.is_focused(window));
        let Some(at) = self.sidebar_row_focus.iter().position(focused) else {
            cx.propagate();
            return;
        };
        let next = if forward {
            (at + 1..self.sidebar_row_focus.len()).find(|&i| self.sidebar_row_focus[i].is_some())
        } else {
            (0..at).rev().find(|&i| self.sidebar_row_focus[i].is_some())
        };
        match next.and_then(|i| Some((i, self.sidebar_row_focus[i].clone()?))) {
            Some((i, handle)) => {
                self.sidebar_list.scroll_to_reveal_item(i);
                window.focus(&handle, cx);
                cx.notify();
            }
            None => cx.propagate(),
        }
    }

    /// Build the rows again only when what they show changed.
    fn refresh_sidebar_rows(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_key.as_ref().is_some_and(|k| k.matches(self)) {
            return;
        }
        let key = SidebarKey::of(self);
        let head_branch = match &self.head {
            Some(Head::Branch { name, .. }) => Some(name.as_str()),
            _ => None,
        };
        let inks = &self.tip_inks;
        let ink_of = |id: &Oid| inks.get(id).copied();
        let rows = sidebar::rows(&sidebar::Refs {
            refs: &self.refs,
            stashes: &self.stashes,
            submodules: &self.submodules,
            worktrees: &self.worktrees,
            lfs_locks: &self.lfs_locks,
            head_branch,
            ink_of: &ink_of,
            toggled: &self.toggled,
        });
        self.sync_sidebar_rows(rows, cx);
        self.sidebar_key = Some(key);
    }

    pub(super) fn sidebar(&mut self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_sidebar_rows(cx);
        // Once per draw, not per row: the sidebar redraws on every service
        // event, progress ticks included.
        let shared = Rc::new(SidebarShared {
            locals: self.names_of(RefKind::LocalBranch),
            remotes: self.service.remotes(),
            push_to: self.facts().push_remote().map(str::to_owned),
        });
        let refs_list = {
            let (entity, rows) = (cx.entity(), self.sidebar_rows.clone());
            list(self.sidebar_list.clone(), move |ix, _window, cx| {
                let Some(row) = rows.get(ix).cloned() else {
                    // The space under the last row.
                    return div().h(px(14.)).into_any_element();
                };
                let shared = shared.clone();
                let row = entity.update(cx, |this, cx| {
                    let t = theme::current(cx);
                    this.sidebar_row(ix, row, &shared, &t, cx)
                });
                // List items size to their content: without the full width,
                // long names run past the sidebar instead of truncating.
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(row)
                    .into_any_element()
            })
            .size_full()
            .px(px(10.))
        };
        div()
            .w(metrics::SIDEBAR_WIDTH)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(t.side)
            .border_r_1()
            .border_color(t.rule)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(10.))
                    .pt(px(14.))
                    .child(section_head(t, "WORKSPACE"))
                    .child(
                        nav_item(
                            t,
                            IconName::FileDiff,
                            "File Status",
                            self.screen == Screen::FileStatus,
                        )
                        .child(
                            div()
                                .ml_auto()
                                .text_size(px(type_scale::SMALL_SIZE))
                                .text_color(t.faint)
                                .font_weight(FontWeight::NORMAL)
                                .when(self.status_loaded, |d| {
                                    d.child(thousands(self.file_status.read(cx).changed_files()))
                                }),
                        )
                        .map(|row| {
                            nav_button(
                                t,
                                "nav-file-status",
                                "File Status",
                                row,
                                self.screen == Screen::FileStatus,
                            )
                        })
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.show_screen(Screen::FileStatus, cx),
                        )),
                    )
                    .child(
                        nav_item(
                            t,
                            IconName::Clock,
                            "History",
                            self.screen == Screen::History,
                        )
                        .map(|row| {
                            nav_button(
                                t,
                                "nav-history",
                                "History",
                                row,
                                self.screen == Screen::History,
                            )
                        })
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.show_screen(Screen::History, cx),
                        )),
                    )
                    .child({
                        let count = discarded::for_repo(cx, &self.path).len();
                        nav_item(
                            t,
                            IconName::ArchiveRestore,
                            "Recently discarded",
                            self.screen == Screen::Discarded,
                        )
                        .child(
                            div()
                                .ml_auto()
                                .text_size(px(type_scale::SMALL_SIZE))
                                .text_color(t.faint)
                                .font_weight(FontWeight::NORMAL)
                                .when(count > 0, |d| d.child(count.to_string())),
                        )
                        .map(|row| {
                            nav_button(
                                t,
                                "nav-discarded",
                                "Recently discarded",
                                row,
                                self.screen == Screen::Discarded,
                            )
                        })
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.show_screen(Screen::Discarded, cx),
                        ))
                    })
                    .child(
                        nav_item(t, IconName::Search, "Search", self.screen == Screen::Search)
                            .map(|row| {
                                nav_button(
                                    t,
                                    "nav-search",
                                    "Search",
                                    row,
                                    self.screen == Screen::Search,
                                )
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.open_search(window, cx)
                            })),
                    )
                    .child(
                        nav_item(
                            t,
                            IconName::Settings,
                            "Settings",
                            self.screen == Screen::Settings,
                        )
                        .map(|row| {
                            nav_button(
                                t,
                                "nav-settings",
                                "Settings",
                                row,
                                self.screen == Screen::Settings,
                            )
                        })
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| this.open_repo_settings(window, cx),
                        )),
                    ),
            )
            .child(
                div()
                    .id("sidebar-refs")
                    .track_focus(&self.sidebar_focus)
                    .flex_1()
                    .min_h_0()
                    .on_action(
                        cx.listener(|this, _: &crate::actions::FocusNext, window, cx| {
                            this.sidebar_tab(true, window, cx)
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &crate::actions::FocusPrev, window, cx| {
                            this.sidebar_tab(false, window, cx)
                        }),
                    )
                    .child(refs_list)
                    .child(crate::widgets::controls::scrollbar(t, &self.sidebar_list)),
            )
    }

    fn sidebar_row(
        &self,
        ix: usize,
        row: sidebar::Row,
        shared: &SidebarShared,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const ROW: f32 = 26.;
        const INDENT: f32 = 14.;
        // Right-click, or control-click, opens the row's menu.
        let menu = |row: Stateful<Div>, target: side_menu::Target| {
            let left = target.clone();
            let (focus, focus_left) = (self.sidebar_focus.clone(), self.sidebar_focus.clone());
            row.on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                window.focus(&focus, cx);
                side_menu::show(&target, e.position, window, cx);
                cx.stop_propagation();
            })
            .on_mouse_down(
                MouseButton::Left,
                move |e: &MouseDownEvent, window, cx| {
                    if e.modifiers.control {
                        window.focus(&focus_left, cx);
                        side_menu::show(&left, e.position, window, cx);
                        cx.stop_propagation();
                    }
                },
            )
        };
        // Its own handle, so Tab can move here before the row is drawn.
        let row_focus = self.sidebar_row_focus.get(ix).cloned().flatten();
        let interactive = |id: ElementId, depth: usize| {
            div()
                .id(id)
                .when_some(row_focus.clone(), |d, f| d.track_focus(&f))
                .h(px(ROW))
                .flex()
                .items_center()
                .gap(px(8.))
                .pl(px(8. + INDENT * depth as f32))
                .pr(px(8.))
                .rounded(metrics::RADIUS)
                .border_2()
                .border_color(transparent_black())
                .cursor_pointer()
                .hover(|s| s.bg(t.raised))
                .active(|s| s.bg(t.rule))
                .focus_visible(|s| s.border_color(t.cobalt))
        };
        match row {
            sidebar::Row::Section(name) => section_head(t, name).pt(px(18.)).into_any_element(),
            sidebar::Row::Folder {
                key,
                name,
                depth,
                open,
            } => {
                let remote = key.strip_prefix("r/").filter(|_| depth == 0).map(|name| {
                    side_menu::Target::RemoteName {
                        name: name.to_owned(),
                    }
                });
                let row = interactive(
                    ElementId::NamedInteger("side-folder".into(), ix as u64),
                    depth,
                );
                match remote {
                    Some(target) => menu(row, target),
                    None => row,
                }
            }
            .text_color(t.muted)
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                if e.modifiers().control {
                    return;
                }
                if !this.toggled.remove(&key) {
                    this.toggled.insert(key.clone());
                }
                cx.notify();
            }))
            .child(
                icon(
                    if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    },
                    12.,
                )
                .text_color(t.muted),
            )
            .child(div().truncate().child(name))
            .into_any_element(),
            sidebar::Row::Ref {
                name,
                full,
                target,
                depth,
                swatch,
                current,
                note,
            } => {
                let locals: Vec<&str> = shared.locals.iter().map(String::as_str).collect();
                let open = sidebar::open_action(swatch, &full, current, &locals, &shared.remotes);
                let in_list = self.history.row_of(&target).is_some();
                let mark = div().w(px(18.)).h(px(5.)).flex_none().rounded(px(2.));
                let mark = match swatch {
                    Swatch::Line(i) => mark.bg(t.lane_ink(i).line),
                    Swatch::Missing => mark.border_1().border_color(t.rule),
                    Swatch::Remote => mark.border_1().border_color(t.cobalt),
                    Swatch::Tag => mark.border_1().border_color(t.muted),
                };
                let menu_target = match swatch {
                    Swatch::Line(_) | Swatch::Missing => side_menu::Target::Local {
                        name: full.clone(),
                        current,
                    },
                    Swatch::Remote => side_menu::Target::Remote {
                        name: full.clone(),
                        open: open.clone(),
                    },
                    Swatch::Tag => side_menu::Target::Tag {
                        name: full.clone(),
                        push_to: shared.push_to.clone(),
                    },
                };
                menu(
                    interactive(ElementId::NamedInteger("side-ref".into(), ix as u64), depth),
                    menu_target,
                )
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.modifiers().control {
                        return;
                    }
                    if event.click_count() >= 2
                        && let Some(open) = open.clone()
                    {
                        this.open_ref(open);
                        return;
                    }
                    if this.select_commit(target, cx) {
                        let focus = this.history_focus(cx);
                        window.focus(&focus, cx);
                    }
                }))
                .when(!in_list, |d| {
                    d.tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("Not in the current list")
                            .build(window, cx)
                    })
                })
                .child(mark)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if in_list { t.text } else { t.faint })
                        .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(name),
                )
                .when_some(note, |d, note| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.faint)
                            .child(note),
                    )
                })
                .into_any_element()
            }
            sidebar::Row::Stash { index, message } => menu(
                div().id(ElementId::NamedInteger("side-stash".into(), ix as u64)),
                side_menu::Target::Stash { index },
            )
            .h(px(ROW))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .child(
                div()
                    .flex_none()
                    .font(fonts::mono())
                    .text_size(px(type_scale::SMALL_SIZE))
                    .text_color(t.faint)
                    .child(format!("stash@{{{index}}}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.muted)
                    .child(message),
            )
            .into_any_element(),
            sidebar::Row::Worktree(w) => {
                let open = w.path.clone();
                let can_open = !w.is_current && !w.prunable;
                let note = sidebar::worktree_note(&w);
                let name = w.path.file_name().map_or_else(
                    || w.path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                let missing = w.prunable;
                menu(
                    interactive(
                        ElementId::NamedInteger("side-worktree".into(), ix as u64),
                        0,
                    ),
                    side_menu::Target::Worktree(w),
                )
                .on_click(cx.listener(move |_, event: &ClickEvent, window, cx| {
                    if event.click_count() >= 2 && can_open && !event.modifiers().control {
                        window.dispatch_action(
                            Box::new(crate::actions::OpenInNewTab { path: open.clone() }),
                            cx,
                        );
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if missing { t.faint } else { t.text })
                        .child(name),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(type_scale::SMALL_SIZE))
                        .text_color(t.faint)
                        .child(note),
                )
                .into_any_element()
            }
            sidebar::Row::LfsLock(lock) => {
                let note = sidebar::lock_note(&lock);
                let path = lock.path.display().to_string();
                menu(
                    interactive(
                        ElementId::NamedInteger("side-lfs-lock".into(), ix as u64),
                        0,
                    ),
                    side_menu::Target::LfsLock(lock),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text)
                        .child(path),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(type_scale::SMALL_SIZE))
                        .text_color(t.faint)
                        .child(note),
                )
                .into_any_element()
            }
            sidebar::Row::Submodule { path, state } => {
                let open = path.clone();
                let fresh = state == ferris_core::SubmoduleState::NotInitialized;
                menu(
                    interactive(
                        ElementId::NamedInteger("side-submodule".into(), ix as u64),
                        0,
                    ),
                    side_menu::Target::Submodule {
                        path: path.clone(),
                        state,
                    },
                )
                .on_click(cx.listener(move |_, event: &ClickEvent, window, cx| {
                    if event.click_count() >= 2 && !fresh && !event.modifiers().control {
                        window.dispatch_action(
                            Box::new(crate::actions::OpenInNewTab { path: open.clone() }),
                            cx,
                        );
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font(fonts::mono())
                        .text_size(px(type_scale::SMALL_SIZE))
                        .text_color(if fresh { t.faint } else { t.text })
                        .child(path.display().to_string()),
                )
                .when_some(state.note(), |d, note| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(if state == ferris_core::SubmoduleState::Conflicted {
                                t.del_fg
                            } else {
                                t.faint
                            })
                            .child(note),
                    )
                })
                .into_any_element()
            }
        }
    }

    pub(super) fn filter_bar(
        &mut self,
        t: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let jump = self.jump_input(window, cx);
        let style = crate::views::commit_form::CommitForm::style(t);
        jump.update(cx, |s, _| s.set_editor_style(style));
        let jump_focused = jump.read(cx).focus_handle(cx).is_focused(window);
        let o = self.opts.clone();
        let all = o.scope == LogScope::AllBranches;
        let with = |f: fn(&mut LogOptions)| {
            let mut next = o.clone();
            f(&mut next);
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                this.set_filter(next.clone(), cx)
            })
        };
        div()
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(16.))
            .px(px(16.))
            .border_b_1()
            .border_color(t.rule)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_color(t.muted)
                    .child("Show")
                    .child(
                        div()
                            .flex()
                            .rounded(metrics::RADIUS)
                            .border_1()
                            .border_color(t.rule)
                            .overflow_hidden()
                            .child(
                                segment(t, "show-all", "All branches", all)
                                    .on_click(with(|o| o.scope = LogScope::AllBranches)),
                            )
                            .child(
                                segment(t, "show-current", "Current branch", !all)
                                    .on_click(with(|o| o.scope = LogScope::CurrentBranch)),
                            ),
                    ),
            )
            .child(
                checkbox(
                    t,
                    "remote-branches",
                    "Remote branches",
                    o.include_remotes,
                    all,
                )
                .when(all, |d| {
                    d.on_click(with(|o| o.include_remotes = !o.include_remotes))
                }),
            )
            .child(
                checkbox(
                    t,
                    "first-parent",
                    "First parent only",
                    o.first_parent_only,
                    true,
                )
                .on_click(with(|o| o.first_parent_only = !o.first_parent_only)),
            )
            .child(div().flex_1())
            .child(
                crate::views::commit_form::CommitForm::field(t, jump_focused)
                    .w(px(300.))
                    .flex_none()
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(gpui_kit::base::input::Input::new(&jump)),
                    ),
            )
    }

    pub(super) fn column_header(&self, t: &Theme) -> impl IntoElement {
        let graph_w = graph::column_width(self.history.max_width());
        let head = |w: Option<f32>, text: &'static str| {
            let d = div().child(text);
            match w {
                Some(w) => d.w(px(w)).flex_none(),
                None => d.flex_1(),
            }
        };
        div()
            .h(metrics::ROW_HEIGHT)
            .flex_none()
            .flex()
            .items_center()
            .pr(px(17.))
            .border_b_1()
            .border_color(t.rule)
            .font(fonts::heading())
            .text_size(px(type_scale::SMALL_SIZE))
            .text_color(t.faint)
            .child(head(Some(graph_w + 1.), "GRAPH").pl(px(17.)))
            .child(head(None, "DESCRIPTION"))
            .child(head(Some(AUTHOR_W), "AUTHOR"))
            .child(head(Some(DATE_W), "DATE"))
            .child(head(Some(SHA_W), "COMMIT"))
    }

    pub(super) fn commit_target(&self, t: &Theme) -> CommitTarget {
        let (branch, ink) = match &self.head {
            Some(Head::Branch { name, target }) => (
                name.clone(),
                Some(
                    t.lane_ink(self.tip_inks.get(target).copied().unwrap_or(0))
                        .line,
                ),
            ),
            Some(Head::Unborn { name }) => (name.clone(), Some(t.lane_ink(0).line)),
            Some(Head::Detached { target }) => {
                (format!("Detached at {}", target.to_hex_with_len(7)), None)
            }
            None => (String::new(), None),
        };
        CommitTarget {
            identity: self.identity.clone(),
            branch,
            ink,
            staged: 0,
            head_message: self.head_message.clone(),
            push_unavailable: toolbar::push_after_commit(&self.facts()).err(),
            amend_unavailable: toolbar::amend_unavailable(&self.facts()),
            pushed_to: toolbar::head_is_pushed(&self.facts()),
            template: self.service.commit_template(),
        }
    }

    pub(super) fn status_bar(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let head_ink = match &self.head {
            Some(Head::Branch { target, .. } | Head::Detached { target }) => {
                self.tip_inks.get(target).copied().unwrap_or(0)
            }
            _ => 0,
        };
        let (branch, tracking) = match &self.head {
            Some(Head::Branch { name, .. }) => {
                let tracking = match self.head_branch().and_then(|b| b.upstream.as_ref()) {
                    Some(up) => {
                        let remote = up
                            .name
                            .strip_prefix("refs/remotes/")
                            .or_else(|| up.name.strip_prefix("refs/heads/"))
                            .unwrap_or(&up.name);
                        match (up.ahead, up.behind) {
                            (0, 0) => format!("Up to date with {remote}"),
                            (a, 0) => format!("{a} ahead of {remote}"),
                            (0, b) => format!("{b} behind {remote}"),
                            (a, b) => format!("{a} ahead, {b} behind {remote}"),
                        }
                    }
                    None => "No upstream branch".to_owned(),
                };
                (name.clone(), tracking)
            }
            Some(Head::Unborn { name }) => (name.clone(), "No commits yet".to_owned()),
            Some(Head::Detached { target }) => (
                format!("Detached at {}", target.to_hex_with_len(7)),
                String::new(),
            ),
            None => (String::new(), String::new()),
        };
        div()
            .h(metrics::STATUSBAR_HEIGHT)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(18.))
            .px(px(14.))
            .border_t_1()
            .border_color(t.rule)
            .bg(t.side)
            .text_size(px(12.5))
            .text_color(t.muted)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_color(t.text)
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(!branch.is_empty(), |d| {
                        d.child(
                            div()
                                .w(px(14.))
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(t.lane_ink(head_ink).line),
                        )
                    })
                    .child(branch),
            )
            .children(toolbar::state_label(self.repo_state).map(|label| {
                div()
                    .flex_none()
                    .text_color(t.link)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label)
            }))
            .child(tracking)
            .child(div().flex_1())
            .map(|d| match &self.job {
                Some((op, progress)) => d.child(job_progress(
                    t,
                    job_progress::verb(op),
                    progress.as_ref(),
                    cx.listener(|this, _: &ClickEvent, _, _| this.service.cancel_job()),
                )),
                None => d.child(self.history_status(t)),
            })
            .child(
                div()
                    .id("toggle-log")
                    .tab_index(0)
                    .h(px(22.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(metrics::RADIUS)
                    .border_2()
                    .border_color(transparent_black())
                    .focus_visible(|s| s.border_color(t.cobalt))
                    .cursor_pointer()
                    .when(self.log.is_some(), |d| d.text_color(t.text).bg(t.raised))
                    .hover(|s| s.bg(t.raised))
                    .active(|s| s.bg(t.rule))
                    .child("Command log")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_log(cx))),
            )
    }

    /// Right side of the status bar: loading progress or the commit count.
    fn history_status(&self, t: &Theme) -> Div {
        let h = &self.history;
        let (text, color) = if self.history_error.is_some() {
            ("History failed to load".to_owned(), t.del_fg)
        } else if !h.complete && h.is_empty() {
            ("Loading history…".to_owned(), t.muted)
        } else if !h.complete {
            (
                format!("Loading history · {} commits", thousands(h.len())),
                t.muted,
            )
        } else if h.is_empty() && self.refs.is_empty() {
            ("No commits".to_owned(), t.faint)
        } else {
            let n = h.len();
            (
                format!("{} commit{}", thousands(n), if n == 1 { "" } else { "s" }),
                t.faint,
            )
        };
        div().flex_none().text_color(color).child(text)
    }
}

/// A `raised` placeholder bar for skeleton rows.
fn bar(t: &Theme, width: DefiniteLength) -> Div {
    div().w(width).h(px(10.)).rounded(px(3.)).bg(t.raised)
}

fn try_again(t: &Theme, cx: &mut Context<RepoView>) -> Stateful<Div> {
    div()
        .id("try-again")
        .tab_index(0)
        .h(px(28.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(metrics::RADIUS)
        .bg(t.raised)
        .border_1()
        .border_color(t.rule)
        .text_color(t.text)
        .cursor_pointer()
        .hover(|s| s.bg(t.rule))
        .focus_visible(|s| s.border_color(t.cobalt))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.reload();
            cx.notify();
        }))
        .child("Try again")
}

/// Error text under a state's headline: mono, `faint`, at most 3 lines.
fn error_detail(t: &Theme, err: &str) -> Div {
    div()
        .w(px(560.))
        .max_h(px(54.))
        .overflow_hidden()
        .text_center()
        .font(fonts::mono())
        .text_size(px(type_scale::SMALL_SIZE))
        .text_color(t.faint)
        .child(err.to_owned())
}

impl RepoView {
    /// The 36px strip above the column heads: an unborn HEAD, or a walk that
    /// failed after some rows arrived.
    pub(super) fn notice(&self, t: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        if self.history.is_empty() {
            return None;
        }
        let strip = || {
            div()
                .h(px(36.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(16.))
                .bg(t.raised)
                .border_b_1()
                .border_color(t.rule)
                .text_color(t.muted)
        };
        if let Some(err) = &self.history_error {
            return Some(
                strip()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("History stopped loading: {err}")),
                    )
                    .child(try_again(t, cx)),
            );
        }
        match &self.head {
            Some(Head::Unborn { name }) => Some(strip().child(format!(
                "You're on {name}, which has no commits yet. Other branches are shown below."
            ))),
            _ => None,
        }
    }

    /// The list, or the loading, empty or error state in its place.
    pub(super) fn history_body(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let h = &self.history;
        if !h.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .child(self.list.clone())
                .into_any_element();
        }
        let centred = || {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
        };
        let title = |text: String| {
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(text)
        };
        if let Some(err) = &self.history_error {
            return centred()
                .child(title("Couldn't read this repository's history.".into()))
                .child(error_detail(t, err))
                .child(try_again(t, cx))
                .into_any_element();
        }
        if !h.complete {
            let graph_w = graph::column_width(3);
            let widths = [0.62, 0.45, 0.54, 0.38, 0.58, 0.47, 0.41, 0.6];
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .pt(px(2.))
                .children(widths.iter().map(|w| {
                    div()
                        .h(metrics::ROW_HEIGHT)
                        .flex()
                        .items_center()
                        .pr(px(17.))
                        .child(
                            div()
                                .w(px(graph_w + 1.))
                                .flex_none()
                                .pl(px(17. + 18. - 4.5))
                                .child(div().size(px(9.)).rounded_full().bg(t.raised)),
                        )
                        .child(div().flex_1().child(bar(t, relative(*w))))
                        .child(
                            div()
                                .w(px(AUTHOR_W))
                                .flex_none()
                                .child(bar(t, relative(0.6))),
                        )
                        .child(div().w(px(DATE_W)).flex_none().child(bar(t, relative(0.5))))
                        .child(div().w(px(SHA_W)).flex_none().child(bar(t, relative(0.7))))
                }))
                .into_any_element();
        }
        let (headline, line) = match &self.head {
            Some(Head::Unborn { name }) if self.refs.is_empty() => (
                "No commits yet".to_owned(),
                Some(format!("Commits you make on {name} will show here.")),
            ),
            Some(Head::Unborn { name }) => (format!("{name} has no commits yet."), None),
            _ => ("No commits yet".to_owned(), None),
        };
        centred()
            .child(title(headline))
            .when_some(line, |d, line| {
                d.child(div().text_color(t.muted).child(line))
            })
            .into_any_element()
    }

    /// From and To while two commits are compared.
    fn compare_ends(&self) -> Option<(details::End, details::End)> {
        let Some(DiffSpec::Range { from, to }) = self.compare_spec() else {
            return None;
        };
        let end = |id: Oid| details::End {
            id,
            subject: self
                .row_text(id)
                .map(|t| t.summary.to_string())
                .unwrap_or_default(),
        };
        Some((end(from), end(to)))
    }

    /// Details and diff, under the list.
    pub(super) fn lower(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let history = self.history.clone();
        let view = cx.entity().downgrade();
        let detail = self
            .detail
            .as_deref()
            .filter(|d| Some(d.summary.id) == self.selected);
        if let Some(err) = &self.detail_error {
            return div()
                .h(px(LOWER_HEIGHT))
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .border_t_1()
                .border_color(t.rule)
                .child(div().text_color(t.text).child("Couldn't read this commit."))
                .child(error_detail(t, err));
        }
        div()
            .h(px(LOWER_HEIGHT))
            .flex_none()
            .flex()
            .border_t_1()
            .border_color(t.rule)
            .when(self.selected.is_none(), |d| {
                d.items_center()
                    .justify_center()
                    .text_color(t.muted)
                    .child("Select a commit to see its details.")
            })
            .when_some(self.compare_ends(), |d, (from, to)| {
                let view = cx.entity().downgrade();
                d.child(details::compare_pane(
                    t,
                    &from,
                    &to,
                    self.compare_files,
                    move |_, cx| {
                        view.update(cx, |this, cx| this.end_compare(cx)).ok();
                    },
                    self.files.clone(),
                ))
                .child(div().flex_1().min_w_0().h_full().child(self.diff.clone()))
            })
            .when(self.selected.is_some() && self.compare.is_none(), |d| {
                d.child(details::pane(
                    t,
                    detail,
                    move |id| history.row_of(id).is_some(),
                    move |id, window, cx| {
                        view.update(cx, |this, cx| {
                            this.select_commit(id, cx);
                            let focus = this.history_focus(cx);
                            window.focus(&focus, cx);
                        })
                        .ok();
                    },
                    self.files.clone(),
                    &self.linker(cx),
                    &self.details_scroll,
                ))
                .child(div().flex_1().min_w_0().h_full().child(self.diff.clone()))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{changed_span, row_key};
    use crate::views::sidebar::{Row, Swatch};
    use ferris_core::Oid;

    fn branch(full: &str, current: bool, ink: usize) -> Row {
        Row::Ref {
            name: full.into(),
            full: full.into(),
            target: Oid::from_bytes_or_panic(&[1; 20]),
            depth: 0,
            swatch: Swatch::Line(ink),
            current,
            note: None,
        }
    }

    fn keys(rows: &[Row]) -> Vec<super::RowKey<'_>> {
        rows.iter().map(row_key).collect()
    }

    #[test]
    fn rows_changed_in_place_are_not_spliced() {
        // Checking out `b` far down the list flips `current` on two rows and
        // recolours one: nothing is added or removed, so the list (and its
        // scroll position and focus) is left alone.
        let old = [
            branch("a", true, 0),
            branch("m", false, 1),
            branch("b", false, 2),
        ];
        let new = [
            branch("a", false, 0),
            branch("m", false, 3),
            branch("b", true, 2),
        ];
        let (o, n) = changed_span(&keys(&old), &keys(&new));
        assert!(o.is_empty() && n.is_empty(), "{o:?} {n:?}");
        // A new branch is a real change.
        let added = [
            branch("a", true, 0),
            branch("c", false, 4),
            branch("m", false, 1),
            branch("b", false, 2),
        ];
        assert_eq!(changed_span(&keys(&old), &keys(&added)), (1..1, 1..2));
    }

    #[test]
    fn only_the_changed_rows_are_spliced() {
        let span = |a: &str, b: &str| {
            let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
            changed_span(&a, &b)
        };
        assert_eq!(span("abc", "abc"), (3..3, 3..3), "nothing");
        assert_eq!(span("abcd", "abXd"), (2..3, 2..3), "one row edited");
        assert_eq!(span("abd", "abcd"), (2..2, 2..3), "one row added");
        assert_eq!(span("abcd", "abd"), (2..3, 2..2), "one row gone");
        assert_eq!(span("", "ab"), (0..0, 0..2), "first fill");
        assert_eq!(span("ab", ""), (0..2, 0..0), "all gone");
        // A repeated row at the seam is counted once, not twice.
        assert_eq!(span("aa", "aaa"), (2..2, 2..3));
    }
}
