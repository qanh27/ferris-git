//! The File Status screen: staged files above unstaged files, and the diff of
//! the selected one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use ferris_core::{ConflictKind, DiffSpec, FileDiff, FileState, LineKind, StatusEntry};
use ferris_service::{CommitOptions, Discard, GitOp};
use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{ToggleStage, UnstageSelected};
use crate::assets::icon;
use crate::fonts;
use crate::format::thousands;
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::views::commit_form::{CommitForm, CommitFormEvent, CommitTarget};
use crate::views::diff_view::{BlobReader, DiffEvent, DiffView, StageSide};
use crate::views::merge_view::{MergeEvent, MergeReader, MergeView};
use crate::widgets::controls::{check_mark, segment};
use crate::widgets::virtual_list::{ListEvent, RowMenu, RowRenderer, VirtualList};

/// Width of the two file lists; the diff takes the rest.
const LISTS_WIDTH: f32 = 420.;
/// Tree indent per folder level.
const INDENT: f32 = 14.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Staged,
    Unstaged,
}

/// One file in one list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    /// The old path of a staged rename.
    pub from: Option<PathBuf>,
    pub state: FileState,
    /// How a conflicted file conflicts.
    pub conflict: Option<ConflictKind>,
}

/// Split status into the staged list and the unstaged list. A file with
/// staged and unstaged changes is in both; untracked and conflicted files are
/// unstaged only.
/// The view bar's count.
pub fn count_label(loaded: bool, files: usize) -> String {
    match (loaded, files) {
        (false, _) => "Reading changes…".to_owned(),
        (true, 0) => "No changes".to_owned(),
        (true, 1) => "1 changed file".to_owned(),
        (true, n) => format!("{} changed files", thousands(n)),
    }
}

/// From this many untracked files, the unstaged list suggests ignoring some.
pub const UNTRACKED_HINT_AT: usize = 1000;

pub fn untracked_hint(untracked: usize) -> Option<String> {
    (untracked >= UNTRACKED_HINT_AT).then(|| {
        format!(
            "{} untracked files. Ignoring build output in .gitignore keeps this list short.",
            thousands(untracked)
        )
    })
}

pub fn conflict_text(conflicted: usize) -> Option<String> {
    let files = match conflicted {
        0 => return None,
        1 => "1 file has".to_owned(),
        n => format!("{} files have", thousands(n)),
    };
    Some(format!("{files} conflicts. Pick a file to resolve it."))
}

pub fn split(status: &[StatusEntry]) -> (Vec<Item>, Vec<Item>) {
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    for e in status {
        match e.index {
            FileState::Unmodified | FileState::Untracked | FileState::Conflicted => {}
            state => staged.push(Item {
                path: e.path.clone(),
                from: e.renamed_from.clone(),
                state,
                conflict: None,
            }),
        }
        if e.worktree != FileState::Unmodified {
            unstaged.push(Item {
                path: e.path.clone(),
                from: None,
                state: e.worktree,
                conflict: e.conflict,
            });
        }
    }
    // Conflicts first: they block everything else. The sort is stable, so
    // each group keeps its path order.
    unstaged.sort_by_key(|i| i.state != FileState::Conflicted);
    (staged, unstaged)
}

/// A list row: a folder (Tree only) or a file, by index into the items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Folder {
        path: PathBuf,
        depth: usize,
        open: bool,
    },
    File {
        item: usize,
        depth: usize,
    },
}

/// The rows for `items`. Flat keeps status order (by path). Tree puts each
/// level's folders first, then its files, both by name; closed folders hide
/// what is under them.
pub fn rows(items: &[Item], tree: bool, closed: &HashSet<PathBuf>) -> Vec<Row> {
    if !tree {
        return (0..items.len())
            .map(|item| Row::File { item, depth: 0 })
            .collect();
    }
    #[derive(Default)]
    struct Node {
        dirs: BTreeMap<OsString, Node>,
        files: Vec<(OsString, usize)>,
    }
    let mut root = Node::default();
    for (i, item) in items.iter().enumerate() {
        let parts: Vec<OsString> = item
            .path
            .components()
            .map(|c| c.as_os_str().to_owned())
            .collect();
        let Some((name, dirs)) = parts.split_last() else {
            continue;
        };
        let mut node = &mut root;
        for d in dirs {
            node = node.dirs.entry(d.clone()).or_default();
        }
        node.files.push((name.clone(), i));
    }
    fn walk(
        node: &Node,
        prefix: &Path,
        depth: usize,
        closed: &HashSet<PathBuf>,
        out: &mut Vec<Row>,
    ) {
        for (name, child) in &node.dirs {
            let path = prefix.join(name);
            let open = !closed.contains(&path);
            out.push(Row::Folder {
                path: path.clone(),
                depth,
                open,
            });
            if open {
                walk(child, &path, depth + 1, closed, out);
            }
        }
        let mut files = node.files.clone();
        files.sort();
        out.extend(files.into_iter().map(|(_, item)| Row::File { item, depth }));
    }
    let mut out = Vec::new();
    walk(&root, Path::new(""), 0, closed, &mut out);
    out
}

/// Added and deleted line counts.
fn counts(diff: &FileDiff) -> (usize, usize) {
    let lines = diff.hunks.iter().flat_map(|h| &h.lines);
    let (mut add, mut del) = (0, 0);
    for l in lines {
        match l.kind {
            LineKind::Add => add += 1,
            LineKind::Delete => del += 1,
            LineKind::Context => {}
        }
    }
    (add, del)
}

fn state_tag(state: FileState, t: &Theme) -> (&'static str, Rgba) {
    match state {
        FileState::Added => ("A", t.tags.added),
        FileState::Deleted => ("D", t.tags.deleted),
        FileState::Renamed => ("R", t.tags.modified),
        FileState::TypeChanged => ("T", t.tags.modified),
        FileState::Untracked => ("?", t.tags.untracked),
        FileState::Conflicted => ("U", t.tags.deleted),
        FileState::Modified | FileState::Unmodified => ("M", t.tags.modified),
    }
}

/// What the screen asks its repository tab to do.
pub enum FileStatusEvent {
    Run(GitOp),
    /// Commit, then push the branch when `push` is set.
    Commit {
        options: CommitOptions,
        push: bool,
    },
    Discard(Discard),
    LoadDiff(DiffSpec),
    /// The built-in merge's Save: back up, write and stage, without asking.
    SaveResolved {
        path: PathBuf,
        content: String,
    },
    Failed(String),
}

impl EventEmitter<FileStatusEvent> for FileStatusView {}

type Diffs = Rc<HashMap<PathBuf, Arc<FileDiff>>>;

pub type LfsReader = Arc<dyn Fn(&[PathBuf]) -> ferris_core::Result<HashSet<PathBuf>> + Send + Sync>;

pub struct FileStatusView {
    /// The resolve panel's scroll position, which its scrollbar follows.
    resolve_scroll: ScrollHandle,
    /// The working tree, to read a conflicted file's markers.
    workdir: PathBuf,
    /// The shown conflicted file's clashes; `None` inside when it can't be
    /// read as text.
    clashes: Option<(PathBuf, Option<Vec<crate::resolve::Clash>>)>,
    /// The clash read in flight. Replacing it drops (cancels) the older
    /// one, so a slow read can't land over a newer one.
    clash_read: Task<()>,
    staged: Rc<Vec<Item>>,
    unstaged: Rc<Vec<Item>>,
    staged_rows: Rc<Vec<Row>>,
    unstaged_rows: Rc<Vec<Row>>,
    tree: bool,
    closed: HashSet<PathBuf>,
    staged_diffs: Diffs,
    unstaged_diffs: Diffs,
    /// Untracked files' contents, loaded one at a time when selected.
    /// `None` when git has no diff for it (a nested repository, or a file
    /// gone since the status): asked once, not again until the next status.
    untracked_diffs: HashMap<PathBuf, Option<Arc<FileDiff>>>,
    /// Untracked files whose diff was asked for since the last status, so
    /// each is read once per refresh. Until it arrives the old diff stays
    /// on screen, rather than a blank pane on every refresh.
    untracked_asked: HashSet<PathBuf>,
    staged_list: Entity<VirtualList>,
    unstaged_list: Entity<VirtualList>,
    diff: Entity<DiffView>,
    /// Which list holds the selection.
    side: Option<Side>,
    /// Made at the first render (its fields need the window).
    commit: Option<(Entity<CommitForm>, Subscription)>,
    /// Focus Summary once the commit form exists.
    focus_commit: bool,
    /// A rebase is part way, so "mine" is git's "theirs".
    rebasing: bool,
    target: CommitTarget,
    /// The first status read has arrived.
    loaded: bool,
    /// Re-merges a conflicted file for the built-in merge; `None` hides it.
    read_merge: Option<MergeReader>,
    /// The built-in merge, while open, for its file.
    merge: Option<(Entity<MergeView>, Subscription)>,
    /// Which changed files git sends through LFS; `None` hides the tag.
    read_lfs: Option<LfsReader>,
    lfs: Rc<HashSet<PathBuf>>,
    /// The LFS check in flight; replacing it cancels an older one.
    lfs_read: Task<()>,
    /// Dev aid (snapshot builds): select this file and merge it once loaded.
    dev_merge: Option<PathBuf>,
    _subs: [Subscription; 3],
}

impl FileStatusView {
    pub fn new(workdir: PathBuf, read_blob: BlobReader, cx: &mut Context<Self>) -> Self {
        let empty: RowRenderer = Rc::new(|_, _, _, _| div().into_any_element());
        let this = cx.weak_entity();
        let menu = |side: Side| -> RowMenu {
            let this = this.clone();
            Rc::new(move |ix, cx: &App| {
                this.upgrade()
                    .map(|v| v.read(cx).menu_for(side, ix, cx))
                    .unwrap_or_default()
            })
        };
        let staged_list = cx.new(|cx| {
            VirtualList::new("staged-files", empty.clone(), cx).with_menu(menu(Side::Staged))
        });
        let unstaged_list = cx.new(|cx| {
            VirtualList::new("unstaged-files", empty, cx).with_menu(menu(Side::Unstaged))
        });
        let subscribe = |side: Side, list: &Entity<VirtualList>, cx: &mut Context<Self>| {
            cx.subscribe(list, move |this: &mut Self, _, event: &ListEvent, cx| {
                match event {
                    ListEvent::Selected(_) => this.take_selection(side, cx),
                    // Enter on a folder opens or closes it, as its chevron does.
                    ListEvent::Activated(ix) => this.activate(side, *ix, cx),
                    ListEvent::Extend(_) => {}
                }
            })
        };
        let diff = cx.new(|cx| DiffView::new(read_blob, cx));
        let subs = [
            subscribe(Side::Staged, &staged_list, cx),
            subscribe(Side::Unstaged, &unstaged_list, cx),
            cx.subscribe(&diff, |_, _, event: &DiffEvent, cx| {
                cx.emit(match event.clone() {
                    DiffEvent::Apply { patch, target } => {
                        FileStatusEvent::Run(GitOp::ApplyPatch { patch, target })
                    }
                    DiffEvent::DiscardLines(patch) => {
                        FileStatusEvent::Discard(Discard::Lines(patch))
                    }
                })
            }),
        ];
        Self {
            workdir,
            clashes: None,
            clash_read: Task::ready(()),
            staged: Rc::default(),
            unstaged: Rc::default(),
            staged_rows: Rc::default(),
            unstaged_rows: Rc::default(),
            tree: false,
            closed: HashSet::new(),
            resolve_scroll: ScrollHandle::new(),
            read_merge: None,
            merge: None,
            dev_merge: None,
            read_lfs: None,
            lfs: Rc::default(),
            lfs_read: Task::ready(()),
            staged_diffs: Rc::default(),
            unstaged_diffs: Rc::default(),
            untracked_diffs: HashMap::new(),
            untracked_asked: HashSet::new(),
            staged_list,
            unstaged_list,
            diff,
            side: None,
            commit: None,
            focus_commit: false,
            rebasing: false,
            target: CommitTarget::default(),
            loaded: false,
            _subs: subs,
        }
    }

    /// Who and where the commit form commits (`staged` is filled in here).
    pub fn set_target(&mut self, target: CommitTarget, cx: &mut Context<Self>) {
        self.target = target;
        self.push_target(cx);
    }

    fn push_target(&mut self, cx: &mut Context<Self>) {
        let target = CommitTarget {
            staged: self.staged.len(),
            ..self.target.clone()
        };
        if let Some((form, _)) = &self.commit {
            form.update(cx, |f, cx| f.set_target(target, cx));
        }
    }

    pub fn committed(&mut self, cx: &mut Context<Self>) {
        if let Some((form, _)) = &self.commit {
            form.update(cx, |f, cx| f.committed(cx));
        }
    }

    /// The commit failed: the commit form can be used again.
    pub fn commit_failed(&mut self, cx: &mut Context<Self>) {
        if let Some((form, _)) = &self.commit {
            form.update(cx, |f, cx| f.failed(cx));
        }
    }

    /// A write failed or a discard was cancelled: the diff shown is still
    /// current, so its lines can be acted on again.
    pub fn diff_still_current(&mut self, cx: &mut Context<Self>) {
        self.diff.update(cx, |d, _| d.op_failed());
    }

    /// Number of changed files (a file in both lists counts once).
    /// The old path of a staged rename to `path`, so unstaging it takes
    /// both paths out together.
    pub fn staged_rename_source(&self, path: &std::path::Path) -> Option<PathBuf> {
        self.items(Side::Staged)
            .iter()
            .find(|i| i.path == path)
            .and_then(|i| i.from.clone())
    }

    pub fn changed_files(&self) -> usize {
        let paths: HashSet<&Path> = self
            .staged
            .iter()
            .chain(self.unstaged.iter())
            .map(|i| i.path.as_path())
            .collect();
        paths.len()
    }

    pub fn set_status(&mut self, status: &[StatusEntry], cx: &mut Context<Self>) {
        let (staged, unstaged) = split(status);
        // Taken before the items change: the rows index into them.
        let keep = self.selected_path(cx);
        self.loaded = true;
        self.staged = Rc::new(staged);
        self.unstaged = Rc::new(unstaged);
        // Untracked contents may have changed with the status: read them
        // again when shown. Files no longer untracked go.
        let untracked: HashSet<&Path> = status
            .iter()
            .filter(|e| e.worktree == FileState::Untracked)
            .map(|e| e.path.as_path())
            .collect();
        self.untracked_diffs
            .retain(|p, _| untracked.contains(p.as_path()));
        self.untracked_asked.clear();
        self.rebuild(keep, cx);
        self.push_target(cx);
        self.load_lfs(cx);
    }

    /// Whole-list diffs, for the counts and the diff pane.
    pub fn set_diffs(&mut self, spec: &DiffSpec, files: &[FileDiff], cx: &mut Context<Self>) {
        let by_path = || -> Diffs {
            Rc::new(
                files
                    .iter()
                    .filter_map(|f| Some((f.path()?.to_path_buf(), Arc::new(f.clone()))))
                    .collect(),
            )
        };
        match spec {
            DiffSpec::Staged { path: None } => self.staged_diffs = by_path(),
            DiffSpec::Unstaged { path: None } => self.unstaged_diffs = by_path(),
            DiffSpec::Unstaged { path: Some(p) } => {
                self.untracked_diffs
                    .insert(p.clone(), files.first().map(|f| Arc::new(f.clone())));
            }
            _ => return,
        }
        self.rebuild(self.selected_path(cx), cx);
    }

    /// Called when the screen is shown: select the first file if nothing is
    /// selected, and focus its list.
    pub fn on_show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.side.is_none() {
            let side = if !self.staged_rows.is_empty() {
                Some(Side::Staged)
            } else if !self.unstaged_rows.is_empty() {
                Some(Side::Unstaged)
            } else {
                None
            };
            if let Some(side) = side {
                self.list(side).update(cx, |l, cx| l.select(0, cx));
                // The list's event arrives later; take the selection now so
                // focus goes to the right list.
                self.take_selection(side, cx);
            }
        }
        let focus = self.list_focus(cx);
        window.focus(&focus, cx);
    }

    /// The file list that has the selection (Unstaged when none does).
    pub fn list_focus(&self, cx: &App) -> FocusHandle {
        let side = self.side.unwrap_or(Side::Unstaged);
        self.list(side).read(cx).focus_handle(cx)
    }

    /// Put the cursor in the commit form's Summary.
    pub fn focus_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.commit {
            Some((form, _)) => {
                let focus = form.read(cx).summary_focus(cx);
                window.focus(&focus, cx);
            }
            None => {
                self.focus_commit = true;
                cx.notify();
            }
        }
    }

    fn list(&self, side: Side) -> &Entity<VirtualList> {
        match side {
            Side::Staged => &self.staged_list,
            Side::Unstaged => &self.unstaged_list,
        }
    }

    /// Dev aid: select the unstaged `path` and open the built-in merge on it.
    pub fn dev_merge(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.dev_merge = Some(path);
        cx.notify();
    }

    fn run_dev_merge(&mut self, cx: &mut Context<Self>) {
        if !self.loaded {
            return;
        }
        let Some(path) = self.dev_merge.take() else {
            return;
        };
        let ix = self.unstaged_rows.iter().position(|r| {
            matches!(r, Row::File { item, .. } if self.unstaged.get(*item).is_some_and(|i| i.path == path))
        });
        if let Some(ix) = ix {
            self.side = Some(Side::Unstaged);
            self.unstaged_list.update(cx, |l, cx| l.select(ix, cx));
            self.open_merge(path, cx);
        }
    }

    /// Tag LFS files, finding them with `read`.
    pub fn with_lfs(mut self, read: LfsReader) -> Self {
        self.read_lfs = Some(read);
        self
    }

    /// Find which changed files are LFS files, off the UI thread.
    fn load_lfs(&mut self, cx: &mut Context<Self>) {
        let Some(read) = self.read_lfs.clone() else {
            return;
        };
        let paths: Vec<PathBuf> = self
            .staged
            .iter()
            .chain(self.unstaged.iter())
            .map(|i| i.path.clone())
            .collect();
        let job = cx.background_executor().spawn(async move { read(&paths) });
        self.lfs_read = cx.spawn(async move |this, cx| {
            let found = match job.await {
                Ok(found) => found,
                Err(err) => {
                    tracing::warn!("couldn't check for LFS files: {err}");
                    HashSet::new()
                }
            };
            this.update(cx, |this, cx| {
                if *this.lfs != found {
                    this.lfs = Rc::new(found);
                    let keep = this.selected_path(cx);
                    this.rebuild(keep, cx);
                }
            })
            .ok();
        });
    }

    /// Offer the built-in merge, reading with `read`.
    pub fn with_merge(mut self, read: MergeReader) -> Self {
        self.read_merge = Some(read);
        self
    }

    fn open_merge(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(read) = self.read_merge.clone() else {
            return;
        };
        let rebasing = self.rebasing;
        let view = cx.new(|cx| MergeView::new(path, rebasing, read, cx));
        let sub = cx.subscribe(&view, |this: &mut Self, _, e: &MergeEvent, cx| {
            match e {
                MergeEvent::Save(path, content) => {
                    cx.emit(FileStatusEvent::SaveResolved {
                        path: path.clone(),
                        content: content.clone(),
                    });
                    this.merge = None;
                }
                MergeEvent::Cancel => this.merge = None,
                MergeEvent::Failed(message) => {
                    cx.emit(FileStatusEvent::Failed(message.clone()));
                    this.merge = None;
                }
            }
            cx.notify();
        });
        self.merge = Some((view, sub));
        cx.notify();
    }

    pub fn set_rebasing(&mut self, rebasing: bool, cx: &mut Context<Self>) {
        if self.rebasing != rebasing {
            self.rebasing = rebasing;
            cx.notify();
        }
    }

    /// Ways to settle the selected conflicted file.
    fn resolve_panel(&self, t: &Theme, item: &Item, cx: &mut Context<Self>) -> Div {
        use crate::resolve::{Choice, button_label, git_side, help_line};
        let path = item.path.clone();
        let run = |op: GitOp| {
            cx.listener(move |_, _: &ClickEvent, _, cx: &mut Context<Self>| {
                cx.emit(FileStatusEvent::Run(op.clone()))
            })
        };
        // Taking a side overwrites hand edits: asked, and backed up first.
        let discard = |what: Discard| {
            cx.listener(move |_, _: &ClickEvent, _, cx: &mut Context<Self>| {
                cx.emit(FileStatusEvent::Discard(what.clone()))
            })
        };
        let secondary = |id, label: String| {
            crate::widgets::controls::button(t, id, label, None)
                .bg(t.panel)
                .border_color(t.rule)
                .text_color(t.text)
                .hover(|s| s.bg(t.rule))
        };
        let take = |choice| Discard::TakeSide {
            paths: vec![path.clone()],
            side: git_side(choice, self.rebasing),
        };
        div()
            .w(px(520.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .font(fonts::mono())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.text)
                            .child(item.path.display().to_string()),
                    )
                    .children(item.conflict.map(|k| {
                        div()
                            .text_size(px(12.))
                            .text_color(t.del_fg)
                            .child(k.label())
                    })),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(t.muted)
                    .child(help_line(self.rebasing)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .child(
                        secondary(
                            "resolve-mine",
                            button_label(Choice::Mine, item.conflict, self.rebasing),
                        )
                        .on_click(discard(take(Choice::Mine))),
                    )
                    .child(
                        secondary(
                            "resolve-theirs",
                            button_label(Choice::Theirs, item.conflict, self.rebasing),
                        )
                        .on_click(discard(take(Choice::Theirs))),
                    )
                    .when(
                        self.read_merge.is_some()
                            && matches!(
                                item.conflict,
                                None | Some(ConflictKind::BothModified | ConflictKind::BothAdded)
                            ),
                        |d| {
                            let path = path.clone();
                            d.child(
                                secondary("resolve-merge", "Merge Here…".to_owned()).on_click(
                                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.open_merge(path.clone(), cx)
                                    }),
                                ),
                            )
                        },
                    )
                    .child(
                        secondary("resolve-tool", "Open in Merge Tool".to_owned()).on_click(run(
                            GitOp::MergeTool {
                                path: path.clone(),
                                tool: crate::settings::get(cx).tools.diff_and_merge.clone(),
                            },
                        )),
                    )
                    .child(
                        crate::widgets::controls::button(t, "resolve-mark", "Mark Resolved", None)
                            .bg(t.cobalt)
                            .text_color(t.on_cobalt)
                            .on_click(run(GitOp::Stage {
                                paths: vec![path.clone()],
                            })),
                    ),
            )
            .child(div().text_size(px(12.)).text_color(t.faint).child(
                "Mark Resolved stages the file as it is now. \
                         Fix the conflict markers in your editor first.",
            ))
            .children(self.clash_section(t, item))
    }

    /// The clashing lines of the shown conflicted file, Mine and Theirs as
    /// the panel's help line means them.
    fn clash_section(&self, t: &Theme, item: &Item) -> Option<Div> {
        const SHOWN: usize = 3;
        const LINES: usize = 8;
        let (path, found) = self.clashes.as_ref()?;
        if *path != item.path
            || !matches!(
                item.conflict,
                Some(ConflictKind::BothModified | ConflictKind::BothAdded)
            )
        {
            return None;
        }
        let clashes = found.as_ref()?;
        let small = |ink, text: String| div().text_size(px(12.)).text_color(ink).child(text);
        if clashes.is_empty() {
            return Some(small(
                t.add_fg,
                "No conflict markers left. Mark Resolved when it looks right.".to_owned(),
            ));
        }
        let side = |label: &'static str, lines: &[String]| {
            let more = lines.len().saturating_sub(LINES);
            div()
                .p(px(8.))
                .rounded(metrics::RADIUS)
                .bg(t.raised)
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .font(fonts::heading())
                        .text_size(px(type_scale::SMALL_SIZE))
                        .text_color(t.faint)
                        .child(label),
                )
                .when(lines.is_empty(), |d| {
                    d.child(small(t.faint, "(nothing)".to_owned()))
                })
                .children(lines.iter().take(LINES).map(|l| {
                    div()
                        .font(fonts::mono())
                        .text_size(px(12.))
                        .text_color(t.code)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(l.clone())
                }))
                .when(more > 0, |d| {
                    d.child(small(t.faint, format!("…and {more} more lines")))
                })
        };
        let rest = clashes.len().saturating_sub(SHOWN);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .children(clashes.iter().take(SHOWN).map(|c| {
                    // Markers put HEAD first; in a rebase HEAD is theirs.
                    let (mine, theirs) = if self.rebasing {
                        (&c.theirs, &c.ours)
                    } else {
                        (&c.ours, &c.theirs)
                    };
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(small(t.faint, format!("Line {}", c.line)))
                        .child(side("MINE", mine))
                        .child(side("THEIRS", theirs))
                }))
                .when(rest > 0, |d| {
                    d.child(small(
                        t.faint,
                        format!(
                            "{rest} more {} further down.",
                            if rest == 1 { "clash" } else { "clashes" }
                        ),
                    ))
                }),
        )
    }

    fn items(&self, side: Side) -> &Rc<Vec<Item>> {
        match side {
            Side::Staged => &self.staged,
            Side::Unstaged => &self.unstaged,
        }
    }

    /// The context menu of row `ix` in `side`'s list; none for folders.
    fn menu_for(&self, side: Side, ix: usize, cx: &App) -> Vec<crate::menus::side_menu::Entry> {
        let Some(Row::File { item, .. }) = self.row_list(side).get(ix) else {
            return Vec::new();
        };
        let Some(item) = self.items(side).get(*item) else {
            return Vec::new();
        };
        let mut entries =
            crate::menus::file_menu::status_entries(&crate::menus::file_menu::StatusFile {
                path: item.path.clone(),
                staged: side == Side::Staged,
                state: item.state,
                rebasing: self.rebasing,
                on_disk: self.workdir.join(&item.path).exists(),
                lfs: self.lfs.contains(&item.path),
            });
        entries.extend(crate::windows::custom_actions::entries(
            &crate::settings::get(cx).custom_actions,
            None,
            Some(item.path.clone()),
        ));
        entries
    }

    fn row_list(&self, side: Side) -> &Rc<Vec<Row>> {
        match side {
            Side::Staged => &self.staged_rows,
            Side::Unstaged => &self.unstaged_rows,
        }
    }

    fn take_selection(&mut self, side: Side, cx: &mut Context<Self>) {
        self.side = Some(side);
        let other = match side {
            Side::Staged => Side::Unstaged,
            Side::Unstaged => Side::Staged,
        };
        self.list(other).update(cx, |l, cx| l.clear_selection(cx));
        self.show_selected(cx);
    }

    /// The selected row's side and path, to find it again after a rebuild.
    fn selected_path(&self, cx: &App) -> Option<(Side, PathBuf)> {
        let (side, _, row) = self.selected_row(cx)?;
        let path = match row {
            Row::Folder { path, .. } => path,
            Row::File { item, .. } => self.items(side).get(item)?.path.clone(),
        };
        Some((side, path))
    }

    /// Where `path` is now in `side`'s rows.
    fn row_of(&self, side: Side, path: &Path) -> Option<usize> {
        self.row_list(side).iter().position(|row| match row {
            Row::Folder { path: p, .. } => p == path,
            Row::File { item, .. } => self.items(side).get(*item).is_some_and(|i| i.path == path),
        })
    }

    /// `keep`: the row to keep selected, found by path, so a file added
    /// above it (or a folder closed) doesn't move the selection to another
    /// file. Gone from its list (just staged, say), the position holds.
    fn rebuild(&mut self, keep: Option<(Side, PathBuf)>, cx: &mut Context<Self>) {
        self.staged_rows = Rc::new(rows(&self.staged, self.tree, &self.closed));
        self.unstaged_rows = Rc::new(rows(&self.unstaged, self.tree, &self.closed));
        for side in [Side::Staged, Side::Unstaged] {
            let len = self.row_list(side).len();
            let renderer = self.renderer(side, cx);
            let spoken = row_label(self.items(side).clone(), self.row_list(side).clone());
            let name = match side {
                Side::Staged => "Staged files",
                Side::Unstaged => "Unstaged files",
            };
            self.list(side).update(cx, |l, cx| {
                l.set_len(len, cx);
                l.set_renderer(renderer, cx);
                l.set_a11y(name, spoken);
            });
        }
        if let Some((side, path)) = keep
            && let Some(ix) = self.row_of(side, &path)
        {
            self.list(side)
                .update(cx, |l, cx| l.keep_selection_at(Some(ix), cx));
        }
        if let Some(side) = self.side
            && self.list(side).read(cx).selected().is_none()
        {
            // The list shrank past the selection: keep the last row.
            let len = self.row_list(side).len();
            if len > 0 {
                self.list(side).update(cx, |l, cx| l.select(len - 1, cx));
            } else {
                self.side = None;
            }
        }
        self.show_selected(cx);
        cx.notify();
    }

    fn selected_row(&self, cx: &App) -> Option<(Side, usize, Row)> {
        let side = self.side?;
        let ix = self.list(side).read(cx).selected()?;
        Some((side, ix, self.row_list(side).get(ix)?.clone()))
    }

    /// Read the conflicted file at `path` off the UI thread and find its
    /// clashes. Runs on each status refresh, so fixing markers in an editor
    /// shows here.
    fn load_clashes(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let full = self.workdir.join(&path);
        let job = cx.background_executor().spawn(async move {
            let bytes = std::fs::read(&full).ok()?;
            let text = std::str::from_utf8(&bytes).ok()?;
            Some(crate::resolve::clashes(text))
        });
        self.clash_read = cx.spawn(async move |this, cx| {
            let found = job.await;
            this.update(cx, |this, cx| {
                this.clashes = Some((path, found));
                cx.notify();
            })
            .ok();
        });
    }

    fn show_selected(&mut self, cx: &mut Context<Self>) {
        let mut stage = None;
        let file = match self.selected_row(cx) {
            Some((side, _, Row::File { item, .. })) => {
                let item = self.items(side)[item].clone();
                if item.state == FileState::Conflicted {
                    self.load_clashes(item.path.clone(), cx);
                }
                // Untracked files are staged whole, from their row; conflicts
                // are resolved elsewhere.
                if !matches!(item.state, FileState::Untracked | FileState::Conflicted) {
                    stage = Some(match side {
                        Side::Staged => StageSide::Staged,
                        Side::Unstaged => StageSide::Unstaged,
                    });
                }
                match side {
                    Side::Staged => self.staged_diffs.get(&item.path).cloned(),
                    Side::Unstaged if item.state == FileState::Untracked => {
                        if self.untracked_asked.insert(item.path.clone()) {
                            cx.emit(FileStatusEvent::LoadDiff(DiffSpec::Unstaged {
                                path: Some(item.path.clone()),
                            }));
                        }
                        self.untracked_diffs.get(&item.path).cloned().flatten()
                    }
                    Side::Unstaged => self.unstaged_diffs.get(&item.path).cloned(),
                }
            }
            _ => None,
        };
        self.diff.update(cx, |d, cx| {
            d.set_stage(stage, cx);
            d.set_file(file, cx);
        });
    }

    /// Unstage all or Stage all, or `None` when there is nothing to do.
    ///
    /// Unstage names its files: a bare `git reset` would also end a merge,
    /// cherry-pick or revert in progress. Stage leaves conflicted files out:
    /// staging one marks it resolved, markers and all, which only Mark
    /// Resolved should do (it warns first).
    fn all_op(&self, side: Side) -> Option<GitOp> {
        let items = self.items(side);
        if items.is_empty() {
            return None;
        }
        Some(match side {
            Side::Staged => GitOp::Unstage {
                paths: items
                    .iter()
                    .flat_map(|i| std::iter::once(i.path.clone()).chain(i.from.clone()))
                    .collect(),
            },
            Side::Unstaged if items.iter().all(|i| i.conflict.is_none()) => {
                GitOp::Stage { paths: vec![] }
            }
            Side::Unstaged => {
                let paths: Vec<PathBuf> = items
                    .iter()
                    .filter(|i| i.conflict.is_none())
                    .map(|i| i.path.clone())
                    .collect();
                if paths.is_empty() {
                    return None;
                }
                GitOp::Stage { paths }
            }
        })
    }

    /// Stage or unstage what row `ix` of `side` stands for. Conflicted files
    /// are never staged here: see `all_op`.
    fn toggle(&mut self, side: Side, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.row_list(side).get(ix) else {
            return;
        };
        let paths: Vec<PathBuf> = match row {
            Row::Folder { path, .. } => {
                let items = self.items(side);
                let conflicted = |i: &Item| i.conflict.is_some() && i.path.starts_with(path);
                if side == Side::Unstaged && items.iter().any(conflicted) {
                    items
                        .iter()
                        .filter(|i| i.path.starts_with(path) && i.conflict.is_none())
                        .map(|i| i.path.clone())
                        .collect()
                } else {
                    // A staged rename under it unstages both of its paths,
                    // as its own row does, or half of it stays staged.
                    let renamed_from = items
                        .iter()
                        .filter(|i| side == Side::Staged && i.path.starts_with(path))
                        .filter_map(|i| i.from.clone())
                        .filter(|from| !from.starts_with(path));
                    std::iter::once(path.clone()).chain(renamed_from).collect()
                }
            }
            Row::File { item, .. } => {
                let item = &self.items(side)[*item];
                if item.conflict.is_some() {
                    return;
                }
                // A staged rename unstages both of its paths.
                std::iter::once(item.path.clone())
                    .chain(item.from.clone())
                    .collect()
            }
        };
        if paths.is_empty() {
            // An empty list would mean every file.
            return;
        }
        cx.emit(FileStatusEvent::Run(match side {
            Side::Staged => GitOp::Unstage { paths },
            Side::Unstaged => GitOp::Stage { paths },
        }));
    }

    /// The file list that has the keyboard, if one does.
    fn focused_list(&self, window: &Window, cx: &App) -> Option<Side> {
        [Side::Staged, Side::Unstaged]
            .into_iter()
            .find(|s| self.list(*s).read(cx).focus_handle(cx).is_focused(window))
    }

    fn toggle_selected(&mut self, only: Option<Side>, cx: &mut Context<Self>) {
        if let Some((side, ix, _)) = self.selected_row(cx)
            && only.is_none_or(|s| s == side)
        {
            self.toggle(side, ix, cx);
        }
    }

    fn activate(&mut self, side: Side, ix: usize, cx: &mut Context<Self>) {
        if let Some(Row::Folder { path, .. }) = self.row_list(side).get(ix) {
            let path = path.clone();
            self.toggle_folder(path, cx);
        }
    }

    fn toggle_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.closed.remove(&path) {
            self.closed.insert(path);
        }
        self.rebuild(self.selected_path(cx), cx);
    }

    fn set_tree(&mut self, tree: bool, cx: &mut Context<Self>) {
        if self.tree != tree {
            self.tree = tree;
            self.rebuild(self.selected_path(cx), cx);
        }
    }

    fn renderer(&self, side: Side, cx: &mut Context<Self>) -> RowRenderer {
        let items = self.items(side).clone();
        let rows = self.row_list(side).clone();
        let diffs = match side {
            Side::Staged => self.staged_diffs.clone(),
            Side::Unstaged => self.unstaged_diffs.clone(),
        };
        let tree = self.tree;
        let lfs = self.lfs.clone();
        let view = cx.entity().downgrade();
        Rc::new(move |ix, _selected, _window, cx| {
            let t = theme::current(cx);
            let Some(row) = rows.get(ix) else {
                return div().into_any_element();
            };
            let depth = match row {
                Row::Folder { depth, .. } | Row::File { depth, .. } => *depth,
            };
            let check_view = view.clone();
            let target = match row {
                Row::Folder { path, .. } => path.display().to_string(),
                Row::File { item, .. } => items[*item].path.display().to_string(),
            };
            let verb = match side {
                Side::Staged => "Unstage",
                Side::Unstaged => "Stage",
            };
            let check = div()
                .id(("check", ix))
                .role(Role::CheckBox)
                .aria_label(format!("{verb} {target}"))
                .aria_toggled(if side == Side::Staged {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .flex_none()
                .cursor_pointer()
                .child(check_mark(&t, side == Side::Staged))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    check_view
                        .update(cx, |this, cx| this.toggle(side, ix, cx))
                        .ok();
                });
            let base = div()
                .size_full()
                .flex()
                .items_center()
                .gap(px(10.))
                .pr(px(8.))
                .pl(px(8. + INDENT * depth as f32))
                .child(check);
            match row {
                Row::Folder { path, open, .. } => {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let folder_view = view.clone();
                    let folder = path.clone();
                    base.child(
                        div()
                            .id(("folder", ix))
                            .flex_none()
                            .cursor_pointer()
                            .text_color(t.muted)
                            .child(icon(
                                if *open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                },
                                12.,
                            ))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let folder = folder.clone();
                                folder_view
                                    .update(cx, |this, cx| this.toggle_folder(folder, cx))
                                    .ok();
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font(fonts::mono())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.muted)
                            .child(name),
                    )
                    .into_any_element()
                }
                Row::File { item, .. } => {
                    let item = &items[*item];
                    let diff = diffs.get(&item.path);
                    base.child(tag(&t, item.state))
                        .child(path_label(&t, item, tree))
                        .when(lfs.contains(&item.path), |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .px(px(4.))
                                    .border_1()
                                    .border_color(t.rule)
                                    .rounded(metrics::RADIUS)
                                    .text_size(px(type_scale::SMALL_SIZE))
                                    .text_color(t.muted)
                                    .child("LFS"),
                            )
                        })
                        .children(item.conflict.map(|kind| {
                            div()
                                .flex_none()
                                .text_size(px(type_scale::SMALL_SIZE))
                                .text_color(t.del_fg)
                                .child(kind.label())
                        }))
                        .children(
                            (!matches!(item.state, FileState::Untracked | FileState::Conflicted))
                                .then(|| diff.map(|d| line_counts(&t, d)))
                                .flatten(),
                        )
                        .into_any_element()
                }
            }
        })
    }

    fn count_of(&self, state: FileState) -> usize {
        self.unstaged.iter().filter(|i| i.state == state).count()
    }

    fn list_section(&self, side: Side, t: &Theme, cx: &mut Context<Self>) -> Div {
        let count = self.items(side).len();
        let loaded = self.loaded;
        let hint = match side {
            Side::Unstaged if loaded => untracked_hint(self.count_of(FileState::Untracked)),
            _ => None,
        };
        let (head, button, empty) = match side {
            Side::Staged => ("STAGED FILES", "Unstage all", "No staged changes"),
            Side::Unstaged => ("UNSTAGED FILES", "Stage all", "No unstaged changes"),
        };
        let op = self.all_op(side);
        let enabled = op.is_some();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when(side == Side::Unstaged, |d| {
                d.border_t_1().border_color(t.rule)
            })
            .child(
                div()
                    .h(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .border_b_1()
                    .border_color(t.rule)
                    .child(
                        div()
                            .font(fonts::heading())
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.faint)
                            .child(head),
                    )
                    .child(
                        div()
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.link)
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(loaded, |d| d.child(thousands(count))),
                    )
                    .child(div().flex_1())
                    .child(
                        text_button(t, head, button, enabled).when_some(op, |d, op| {
                            d.on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.emit(FileStatusEvent::Run(op.clone()))
                            }))
                        }),
                    ),
            )
            .children(hint.map(|hint| {
                div()
                    .h(px(28.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .border_b_1()
                    .border_color(t.rule)
                    .text_size(px(type_scale::SMALL_SIZE))
                    .text_color(t.faint)
                    .child(div().truncate().child(hint))
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .when(!loaded, |d| d.child(skeleton(t)))
                    .when(loaded && count == 0, |d| {
                        d.flex()
                            .items_center()
                            .justify_center()
                            .text_color(t.muted)
                            .child(empty)
                    })
                    .when(loaded && count > 0, |d| d.child(self.list(side).clone())),
            )
    }

    fn view_bar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let files = self.changed_files();
        div()
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(16.))
            .border_b_1()
            .border_color(t.rule)
            .text_color(t.muted)
            .child("Show")
            .child(
                div()
                    .flex()
                    .rounded(metrics::RADIUS)
                    .border_1()
                    .border_color(t.rule)
                    .overflow_hidden()
                    .child(segment(t, "view-flat", "Flat", !self.tree).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.set_tree(false, cx)),
                    ))
                    .child(segment(t, "view-tree", "Tree", self.tree).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.set_tree(true, cx)),
                    )),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_color(t.faint)
                    .child(count_label(self.loaded, files)),
            )
    }
}

/// Placeholder rows while the first status read runs.
fn skeleton(t: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .children([0.62, 0.45, 0.7, 0.4].map(|width| {
            div()
                .h(metrics::ROW_HEIGHT)
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(8.))
                .child(
                    div()
                        .size(px(16.))
                        .flex_none()
                        .rounded(metrics::RADIUS)
                        .bg(t.raised),
                )
                .child(
                    div()
                        .h(px(10.))
                        .w(relative(width))
                        .rounded(metrics::RADIUS)
                        .bg(t.raised),
                )
        }))
}

/// The file state in words, for VoiceOver (the tag shows a letter).
fn state_word(state: FileState) -> &'static str {
    match state {
        FileState::Unmodified => "unmodified",
        FileState::Modified => "modified",
        FileState::Added => "added",
        FileState::Deleted => "deleted",
        FileState::Renamed => "renamed",
        FileState::TypeChanged => "type changed",
        FileState::Untracked => "untracked",
        FileState::Conflicted => "conflicted",
    }
}

/// "notes/a.txt, modified"; "notes, folder, open".
fn spoken_row(items: &[Item], row: &Row) -> String {
    match row {
        Row::Folder { path, open, .. } => format!(
            "{}, folder, {}",
            path.display(),
            if *open { "open" } else { "closed" }
        ),
        Row::File { item, .. } => {
            let item = &items[*item];
            let state = match item.conflict {
                Some(kind) => kind.label().to_owned(),
                None => state_word(item.state).to_owned(),
            };
            format!("{}, {state}", item.path.display())
        }
    }
}

fn row_label(items: Rc<Vec<Item>>, rows: Rc<Vec<Row>>) -> crate::widgets::virtual_list::RowLabel {
    Rc::new(move |ix| {
        rows.get(ix)
            .map(|row| spoken_row(&items, row))
            .unwrap_or_default()
            .into()
    })
}

fn tag(t: &Theme, state: FileState) -> Div {
    let (letter, ink) = state_tag(state, t);
    div()
        .size(px(18.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(metrics::PILL_RADIUS)
        .border_1()
        .border_color(ink)
        .text_color(ink)
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .child(letter)
}

/// Flat: `dir/` in `muted`, then the name in `text`; Tree: the name only.
/// Renames show `old → new`.
fn path_label(t: &Theme, item: &Item, tree: bool) -> Div {
    let base = div()
        .flex_1()
        .min_w_0()
        .flex()
        .overflow_hidden()
        .whitespace_nowrap()
        .font(fonts::mono())
        .text_size(px(type_scale::SMALL_SIZE));
    let name = item
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(from) = &item.from {
        let text = if tree {
            format!(
                "{} → {name}",
                from.file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default()
            )
        } else {
            format!("{} → {}", from.display(), item.path.display())
        };
        return base.child(div().truncate().text_color(t.text).child(text));
    }
    let dir = item
        .path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| format!("{}/", p.display()));
    base.when(!tree, |d| {
        d.children(dir.map(|dir| div().flex_none().text_color(t.muted).child(dir)))
    })
    .child(div().truncate().text_color(t.text).child(name))
}

fn line_counts(t: &Theme, diff: &FileDiff) -> Div {
    let row = div()
        .flex_none()
        .flex()
        .gap(px(6.))
        .font(fonts::mono())
        .text_size(px(type_scale::SMALL_SIZE));
    if diff.binary {
        return row.text_color(t.faint).child("bin");
    }
    let (add, del) = counts(diff);
    row.when(add > 0, |d| {
        d.child(div().text_color(t.add_fg).child(format!("+{add}")))
    })
    .when(del > 0, |d| {
        d.child(div().text_color(t.del_fg).child(format!("−{del}")))
    })
}

/// A small text button (Stage all, Unstage all).
fn text_button(t: &Theme, id: &'static str, label: &'static str, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(metrics::RADIUS)
        .border_2()
        .border_color(transparent_black())
        .text_size(px(type_scale::SMALL_SIZE))
        .when(enabled, |d| {
            d.tab_index(0)
                .cursor_pointer()
                .text_color(t.muted)
                .hover(|s| s.bg(t.raised))
                .active(|s| s.bg(t.rule))
                .focus_visible(|s| s.border_color(t.cobalt))
        })
        .when(!enabled, |d| d.text_color(t.faint))
        .child(label)
}

impl Render for FileStatusView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        if self.commit.is_none() {
            let form = cx.new(|cx| CommitForm::new(window, cx));
            let sub = cx.subscribe(&form, |_, _, event: &CommitFormEvent, cx| {
                let CommitFormEvent::Commit { options, push } = event;
                cx.emit(FileStatusEvent::Commit {
                    options: options.clone(),
                    push: *push,
                });
            });
            self.commit = Some((form, sub));
            self.push_target(cx);
        }
        if std::mem::take(&mut self.focus_commit)
            && let Some((form, _)) = &self.commit
        {
            let focus = form.read(cx).summary_focus(cx);
            window.focus(&focus, cx);
        }
        if cfg!(feature = "snapshot") {
            self.run_dev_merge(cx);
        }
        let form = self.commit.as_ref().map(|(f, _)| f.clone());
        let selected = self.selected_row(cx);
        let has_selection = selected.is_some();
        let conflicted_item = match &selected {
            Some((side, _, Row::File { item, .. })) => self
                .items(*side)
                .get(*item)
                .filter(|i| i.state == FileState::Conflicted)
                .cloned(),
            _ => None,
        };
        let conflicted_selected = conflicted_item.is_some();
        // The merge view shows only while its file is the one selected.
        if let Some((view, _)) = &self.merge
            && conflicted_item
                .as_ref()
                .is_none_or(|i| i.path != view.read(cx).path())
        {
            self.merge = None;
        }
        let merging = self.merge.as_ref().map(|(v, _)| v.clone());
        let resolve = conflicted_item
            .filter(|_| merging.is_none())
            .map(|item| self.resolve_panel(&t, &item, cx));
        let clean = self.loaded && self.staged.is_empty() && self.unstaged.is_empty();
        let conflicts = conflict_text(self.count_of(FileState::Conflicted));
        let clean_line = if self.target.ink.is_some() && !self.target.branch.is_empty() {
            format!(
                "The working tree matches the last commit on {}.",
                self.target.branch
            )
        } else {
            "The working tree matches HEAD.".to_owned()
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(t.panel)
            .on_action(cx.listener(|this, _: &ToggleStage, window, cx| {
                // Only from a file list, and on its own selection (the
                // other list's may be what was picked last). Space in the
                // diff (on its hunk buttons, say) belongs there.
                match this.focused_list(window, cx) {
                    Some(side) => this.toggle_selected(Some(side), cx),
                    None => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|this, _: &UnstageSelected, window, cx| {
                // From the unstaged list, the staged selection isn't what
                // the keys are on.
                if this.focused_list(window, cx) != Some(Side::Unstaged) {
                    this.toggle_selected(Some(Side::Staged), cx)
                }
            }))
            .child(self.view_bar(&t, cx))
            .children(conflicts.map(|text| {
                div()
                    .h(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(12.))
                    .bg(t.raised)
                    .border_l_4()
                    .border_color(t.danger)
                    .text_color(t.text)
                    .child(div().truncate().child(text))
            }))
            .when(clean, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.))
                        .child(icon(IconName::Check, 24.).text_color(t.add_fg))
                        .child(
                            div()
                                .font(fonts::heading())
                                .text_size(px(18.))
                                .text_color(t.text)
                                .child("Nothing to commit"),
                        )
                        .child(div().text_color(t.muted).child(clean_line)),
                )
            })
            .when(!clean, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(
                            div()
                                .w(px(LISTS_WIDTH))
                                .flex_none()
                                .h_full()
                                .flex()
                                .flex_col()
                                .border_r_1()
                                .border_color(t.rule)
                                .child(self.list_section(Side::Staged, &t, cx))
                                .child(self.list_section(Side::Unstaged, &t, cx)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .when(has_selection && !conflicted_selected, |d| {
                                    d.child(self.diff.clone())
                                })
                                .children(merging)
                                .when_some(resolve, |d, panel| {
                                    d.child(
                                        div()
                                            .id("resolve-scroll")
                                            .size_full()
                                            .overflow_y_scroll()
                                            .track_scroll(&self.resolve_scroll)
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .py(px(24.))
                                            .child(panel.my_auto())
                                            .child(crate::widgets::controls::scrollbar(
                                                &t,
                                                &self.resolve_scroll,
                                            )),
                                    )
                                })
                                .when(self.loaded && !has_selection, |d| {
                                    d.flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(t.muted)
                                        .child("Select a file to see its changes.")
                                }),
                        ),
                )
            })
            .children(form)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use ferris_core::{FileState, StatusEntry};

    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use ferris_service::GitOp;
    use gpui_kit::{
        AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription,
        TestAppContext, VisualTestContext, Window, div, px,
    };

    use super::{FileStatusEvent, FileStatusView, Item, Row, rows, split};
    use crate::actions::bind_keys;
    use gpui_kit::Focusable as _;

    fn entry(path: &str, index: FileState, worktree: FileState) -> StatusEntry {
        StatusEntry {
            path: path.into(),
            index,
            worktree,
            renamed_from: None,
            conflict: None,
        }
    }

    #[test]
    fn whole_screen_texts() {
        use super::{conflict_text, count_label, untracked_hint};
        assert_eq!(count_label(false, 3), "Reading changes…");
        assert_eq!(count_label(true, 0), "No changes");
        assert_eq!(count_label(true, 1), "1 changed file");
        assert_eq!(count_label(true, 12_400), "12,400 changed files");
        assert_eq!(untracked_hint(999), None);
        assert_eq!(
            untracked_hint(1204).as_deref(),
            Some(
                "1,204 untracked files. Ignoring build output in .gitignore keeps this list short."
            )
        );
        assert_eq!(conflict_text(0), None);
        assert!(
            conflict_text(1)
                .unwrap()
                .starts_with("1 file has conflicts.")
        );
        assert!(
            conflict_text(2)
                .unwrap()
                .starts_with("2 files have conflicts.")
        );
    }

    #[test]
    fn conflicts_come_first_with_their_kind() {
        use FileState::*;
        let mut both = entry("b.txt", Conflicted, Conflicted);
        both.conflict = Some(ferris_core::ConflictKind::BothModified);
        let status = vec![
            entry("a.txt", Unmodified, Modified),
            both,
            entry("c.txt", Untracked, Untracked),
        ];
        let (_, unstaged) = split(&status);
        let order: Vec<_> = unstaged
            .iter()
            .map(|i| (i.path.to_string_lossy().into_owned(), i.conflict))
            .collect();
        assert_eq!(
            order,
            [
                (
                    "b.txt".to_owned(),
                    Some(ferris_core::ConflictKind::BothModified)
                ),
                ("a.txt".to_owned(), None),
                ("c.txt".to_owned(), None),
            ]
        );
    }

    #[test]
    fn split_puts_each_side_in_its_list() {
        use FileState::*;
        let mut renamed = entry("new.txt", Renamed, Unmodified);
        renamed.renamed_from = Some("old.txt".into());
        let status = [
            entry("both.txt", Modified, Modified),
            entry("conflict.txt", Conflicted, Conflicted),
            renamed,
            entry("stopped.txt", Deleted, Untracked),
            entry("untracked.txt", Untracked, Untracked),
            entry("wt.txt", Unmodified, Deleted),
        ];
        let (staged, unstaged) = split(&status);
        let names = |v: &[Item]| -> Vec<(String, FileState)> {
            v.iter()
                .map(|i| (i.path.display().to_string(), i.state))
                .collect()
        };
        assert_eq!(
            names(&staged),
            [
                ("both.txt".into(), Modified),
                ("new.txt".into(), Renamed),
                ("stopped.txt".into(), Deleted),
            ]
        );
        assert_eq!(staged[1].from, Some(PathBuf::from("old.txt")));
        assert_eq!(
            names(&unstaged),
            [
                ("conflict.txt".into(), Conflicted),
                ("both.txt".into(), Modified),
                ("stopped.txt".into(), Untracked),
                ("untracked.txt".into(), Untracked),
                ("wt.txt".into(), Deleted),
            ]
        );
    }

    fn items(paths: &[&str]) -> Vec<Item> {
        paths
            .iter()
            .map(|p| Item {
                path: p.into(),
                from: None,
                state: FileState::Modified,
                conflict: None,
            })
            .collect()
    }

    /// Rows as "  name" lines, indented two spaces per level, folders with `/`.
    fn show(items: &[Item], rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::Folder { path, depth, open } => format!(
                    "{}{}/{}",
                    "  ".repeat(*depth),
                    path.file_name().unwrap().to_string_lossy(),
                    if *open { "" } else { " (closed)" }
                ),
                Row::File { item, depth } => format!(
                    "{}{}",
                    "  ".repeat(*depth),
                    items[*item].path.file_name().unwrap().to_string_lossy()
                ),
            })
            .collect()
    }

    #[test]
    fn flat_keeps_status_order() {
        let i = items(&["b/x.rs", "a.txt", "b/a.rs"]);
        let r = rows(&i, false, &HashSet::new());
        assert_eq!(r.len(), 3);
        assert!(r.iter().all(|r| matches!(r, Row::File { depth: 0, .. })));
    }

    #[test]
    fn tree_puts_folders_first_and_hides_closed_ones() {
        let i = items(&[
            "z.txt",
            "src/main.rs",
            "src/ui/view.rs",
            "a.txt",
            "src/lib.rs",
        ]);
        assert_eq!(
            show(&i, &rows(&i, true, &HashSet::new())),
            [
                "src/",
                "  ui/",
                "    view.rs",
                "  lib.rs",
                "  main.rs",
                "a.txt",
                "z.txt"
            ]
        );
        let closed = HashSet::from([PathBuf::from("src/ui")]);
        assert_eq!(
            show(&i, &rows(&i, true, &closed)),
            [
                "src/",
                "  ui/ (closed)",
                "  lib.rs",
                "  main.rs",
                "a.txt",
                "z.txt"
            ]
        );
        let r = rows(&i, true, &closed);
        assert_eq!(
            r[1],
            Row::Folder {
                path: "src/ui".into(),
                depth: 1,
                open: false
            },
            "a folder row carries its full path, for staging it"
        );
    }

    struct Host {
        view: Entity<FileStatusView>,
        ops: Rc<RefCell<Vec<GitOp>>>,
        _sub: Subscription,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size(px(1000.)).flex().child(self.view.clone())
        }
    }

    fn host(cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
        use FileState::*;
        cx.update(bind_keys);
        cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut v = FileStatusView::new(PathBuf::new(), Arc::new(|_| Ok(Vec::new())), cx);
                v.set_status(
                    &[
                        entry("a.txt", Modified, Unmodified),
                        entry("b.txt", Unmodified, Modified),
                        entry("c.txt", Unmodified, Modified),
                    ],
                    cx,
                );
                v
            });
            view.update(cx, |v, cx| v.on_show(window, cx));
            let ops = Rc::new(RefCell::new(Vec::new()));
            let sink = ops.clone();
            let sub = cx.subscribe(&view, move |_, _, e: &FileStatusEvent, _| {
                if let FileStatusEvent::Run(op) = e {
                    sink.borrow_mut().push(op.clone())
                }
            });
            Host {
                view,
                ops,
                _sub: sub,
            }
        })
    }

    fn take(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<GitOp> {
        host.read_with(cx, |h, _| h.ops.borrow_mut().drain(..).collect())
    }

    /// Selecting a conflicted file reads its clashes from the working tree,
    /// and a refresh after the markers are fixed finds none.
    #[gpui_kit::test]
    fn a_conflicted_file_shows_its_clashes(cx: &mut TestAppContext) {
        let fx = ferris_testutil::fixture("conflict");
        let conflicted = StatusEntry {
            conflict: Some(ferris_core::ConflictKind::BothModified),
            ..entry(
                "both_modified.txt",
                FileState::Conflicted,
                FileState::Conflicted,
            )
        };
        let (view, cx) = cx.add_window_view(|_, cx| {
            FileStatusView::new(fx.path().to_owned(), Arc::new(|_| Ok(Vec::new())), cx)
        });
        let show = |cx: &mut VisualTestContext| {
            view.update(cx, |v, cx| {
                v.set_status(std::slice::from_ref(&conflicted), cx);
                v.unstaged_list.update(cx, |l, cx| l.select(0, cx));
                v.take_selection(super::Side::Unstaged, cx);
            });
            cx.run_until_parked();
            view.read_with(cx, |v, _| v.clashes.clone())
        };
        let (path, found) = show(cx).unwrap();
        assert_eq!(path, PathBuf::from("both_modified.txt"));
        let found = found.unwrap();
        assert_eq!(
            (
                found.len(),
                found[0].ours.as_slice(),
                found[0].theirs.as_slice()
            ),
            (1, &["main".to_owned()][..], &["side".to_owned()][..])
        );

        std::fs::write(fx.path().join("both_modified.txt"), "fixed\n").unwrap();
        assert_eq!(show(cx).unwrap().1, Some(Vec::new()), "no markers left");
    }

    /// A status refresh keeps an untracked file's diff on screen while it
    /// is read again (once), rather than blanking the pane each time.
    #[gpui_kit::test]
    fn an_untracked_diff_stays_shown_across_a_refresh(cx: &mut TestAppContext) {
        let status = [entry("new.txt", FileState::Untracked, FileState::Untracked)];
        let (view, cx) = cx.add_window_view(|_, cx| {
            FileStatusView::new(PathBuf::new(), Arc::new(|_| Ok(Vec::new())), cx)
        });
        let loads = Rc::new(RefCell::new(0));
        let count = loads.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, e: &FileStatusEvent, _| {
                if let FileStatusEvent::LoadDiff(ferris_core::DiffSpec::Unstaged {
                    path: Some(_),
                }) = e
                {
                    *count.borrow_mut() += 1;
                }
            })
        });
        let shown =
            |cx: &mut VisualTestContext| view.read_with(cx, |v, cx| v.diff.read(cx).file.is_some());
        view.update(cx, |v, cx| {
            v.set_status(&status, cx);
            v.unstaged_list.update(cx, |l, cx| l.select(0, cx));
            v.take_selection(super::Side::Unstaged, cx);
        });
        cx.run_until_parked();
        assert_eq!(*loads.borrow(), 1);
        let spec = ferris_core::DiffSpec::Unstaged {
            path: Some("new.txt".into()),
        };
        let diff = crate::views::diff_view::tests::two_hunks();
        view.update(cx, |v, cx| {
            v.set_diffs(&spec, std::slice::from_ref(&diff), cx)
        });
        assert!(shown(cx));

        view.update(cx, |v, cx| v.set_status(&status, cx));
        cx.run_until_parked();
        assert!(shown(cx), "the old diff stays while the new one loads");
        assert_eq!(*loads.borrow(), 2, "read again once");
        view.update(cx, |v, cx| {
            v.set_diffs(&spec, std::slice::from_ref(&diff), cx)
        });
        cx.run_until_parked();
        assert_eq!(*loads.borrow(), 2, "and not again");
    }

    /// Stage all leaves conflicted files to Mark Resolved, and Unstage all
    /// names its files so a merge in progress isn't ended by a bare reset.
    #[gpui_kit::test]
    fn bulk_staging_leaves_conflicts_and_merges_alone(cx: &mut TestAppContext) {
        let conflicted = StatusEntry {
            conflict: Some(ferris_core::ConflictKind::BothModified),
            ..entry("c.txt", FileState::Conflicted, FileState::Conflicted)
        };
        let status = [
            conflicted,
            entry("m.txt", FileState::Unmodified, FileState::Modified),
            entry("s.txt", FileState::Modified, FileState::Unmodified),
        ];
        let (view, cx) = cx.add_window_view(|_, cx| {
            FileStatusView::new(PathBuf::from("/repo"), Arc::new(|_| Ok(Vec::new())), cx)
        });
        view.update(cx, |v, cx| v.set_status(&status, cx));
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.all_op(super::Side::Unstaged),
                Some(GitOp::Stage {
                    paths: vec!["m.txt".into()]
                })
            );
            assert_eq!(
                v.all_op(super::Side::Staged),
                Some(GitOp::Unstage {
                    paths: vec!["s.txt".into()]
                })
            );
        });
        view.update(cx, |v, cx| v.set_status(&status[..1], cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.all_op(super::Side::Unstaged), None, "only a conflict");
            assert_eq!(v.all_op(super::Side::Staged), None);
        });
    }

    #[gpui_kit::test]
    fn space_and_backspace_stage_and_unstage(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        cx.run_until_parked();
        // Showing the screen selects the first staged file and focuses its list.
        cx.simulate_keystrokes("space");
        assert_eq!(
            take(&host, cx),
            [GitOp::Unstage {
                paths: vec!["a.txt".into()]
            }]
        );
        cx.simulate_keystrokes("backspace");
        assert_eq!(
            take(&host, cx),
            [GitOp::Unstage {
                paths: vec!["a.txt".into()]
            }]
        );
        // Selecting in the unstaged list takes the selection from the staged one.
        let (staged, unstaged) = host.read_with(cx, |h, cx| {
            let v = h.view.read(cx);
            (v.staged_list.clone(), v.unstaged_list.clone())
        });
        cx.update(|window, cx| {
            let focus = unstaged.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            unstaged.update(cx, |l, cx| l.select(1, cx));
        });
        cx.run_until_parked();
        assert_eq!(staged.read_with(cx, |l, _| l.selected()), None);
        cx.simulate_keystrokes("space");
        assert_eq!(
            take(&host, cx),
            [GitOp::Stage {
                paths: vec!["c.txt".into()]
            }]
        );
        // Backspace only unstages.
        cx.simulate_keystrokes("backspace");
        assert!(take(&host, cx).is_empty());
    }

    #[gpui_kit::test]
    fn space_in_the_diff_never_stages_the_selected_file(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        cx.run_until_parked();
        // A staged file is selected; its diff is read-only (whitespace
        // ignored, say), and focus moves into it.
        let diff = host.read_with(cx, |h, cx| h.view.read(cx).diff.clone());
        diff.update(cx, |d, cx| {
            d.set_stage(None, cx);
            d.set_file(
                Some(Arc::new(crate::views::diff_view::tests::two_hunks())),
                cx,
            );
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let focus = diff.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("space");
        assert!(take(&host, cx).is_empty());
    }

    #[gpui_kit::test]
    fn the_selection_follows_its_file_when_rows_shift(cx: &mut TestAppContext) {
        use FileState::*;
        let (view, cx) = cx.add_window_view(|_, cx| {
            FileStatusView::new(PathBuf::new(), Arc::new(|_| Ok(Vec::new())), cx)
        });
        let status = |paths: &[&str]| -> Vec<StatusEntry> {
            paths
                .iter()
                .map(|p| entry(p, Unmodified, Modified))
                .collect()
        };
        let selected = |cx: &mut VisualTestContext| {
            view.read_with(cx, |v, cx| v.selected_path(cx).map(|(_, p)| p))
        };
        view.update(cx, |v, cx| {
            v.set_status(&status(&["b.txt", "c.txt"]), cx);
            v.unstaged_list.update(cx, |l, cx| l.select(0, cx));
            v.take_selection(super::Side::Unstaged, cx);
        });
        assert_eq!(selected(cx), Some(PathBuf::from("b.txt")));
        // A new file sorts above it: still b.txt, not whatever is at row 0.
        view.update(cx, |v, cx| {
            v.set_status(&status(&["a.txt", "b.txt", "c.txt"]), cx)
        });
        assert_eq!(selected(cx), Some(PathBuf::from("b.txt")));
        // Gone from the list (staged elsewhere): the position holds.
        view.update(cx, |v, cx| v.set_status(&status(&["a.txt", "c.txt"]), cx));
        assert_eq!(selected(cx), Some(PathBuf::from("c.txt")));
    }

    #[gpui_kit::test]
    fn enter_on_a_folder_opens_and_closes_it(cx: &mut TestAppContext) {
        use FileState::*;
        let (host, cx) = host(cx);
        let view = host.read_with(cx, |h, _| h.view.clone());
        let unstaged = view.update(cx, |v, cx| {
            v.set_status(
                &[
                    entry("src/a.txt", Unmodified, Modified),
                    entry("src/b.txt", Unmodified, Modified),
                ],
                cx,
            );
            v.set_tree(true, cx);
            v.unstaged_list.clone()
        });
        let rows = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.unstaged_rows.len());
        assert_eq!(rows(cx), 3, "src/ and its two files");
        cx.update(|window, cx| {
            let focus = unstaged.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            unstaged.update(cx, |l, cx| l.select(0, cx));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(rows(cx), 1, "Enter closes the folder");
        cx.simulate_keystrokes("enter");
        assert_eq!(rows(cx), 3, "and opens it again");
        assert!(take(&host, cx).is_empty(), "Enter never stages");
    }
}
