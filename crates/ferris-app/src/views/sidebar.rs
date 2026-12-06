//! The sidebar's ref sections: BRANCHES (a line legend), REMOTES, TAGS and
//! STASHES. Building the rows is plain data, so it is tested without a window;
//! `RepoView` renders them.

use std::collections::HashSet;

use ferris_core::{Oid, RefInfo, RefKind, StashInfo, SubmoduleInfo, SubmoduleState, WorktreeInfo};

/// What a ref row's swatch looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swatch {
    /// Filled in a line ink (local branch whose tip is in the list).
    Line(usize),
    /// Outlined `rule`: a local branch whose tip is not in the list.
    Missing,
    Remote,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Section(&'static str),
    Folder {
        /// Unique key for collapsing, e.g. "b/feature" or "r/origin".
        key: String,
        name: String,
        depth: usize,
        open: bool,
    },
    Ref {
        /// The leaf name shown (`login` under a `feature` folder).
        name: String,
        /// The ref's short name (`feature/login`, `origin/main`).
        full: String,
        target: Oid,
        depth: usize,
        swatch: Swatch,
        current: bool,
        note: Option<String>,
    },
    Stash {
        index: usize,
        message: String,
    },
    Submodule {
        path: std::path::PathBuf,
        state: SubmoduleState,
    },
    Worktree(WorktreeInfo),
    LfsLock(ferris_core::LfsLock),
}

/// What double-clicking a ref row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Open {
    /// Check out this local branch.
    Checkout(String),
    /// Make a local branch tracking this remote branch, and check it out.
    Track(String),
}

/// `full` is the row's short ref name; `locals` are the local branch names.
/// The remote's local branch is its name without the remote (`origin/a/b`
/// gives `a/b`).
pub fn open_action(
    swatch: Swatch,
    full: &str,
    current: bool,
    locals: &[&str],
    remotes: &[String],
) -> Option<Open> {
    match swatch {
        Swatch::Line(_) | Swatch::Missing if !current => Some(Open::Checkout(full.to_owned())),
        Swatch::Remote => {
            let (_, local) = ferris_core::split_remote_branch(full, remotes)?;
            Some(if locals.contains(&local) {
                Open::Checkout(local.to_owned())
            } else {
                Open::Track(full.to_owned())
            })
        }
        _ => None,
    }
}

/// Input for [`rows`].
pub struct Refs<'a> {
    pub refs: &'a [RefInfo],
    pub stashes: &'a [StashInfo],
    pub submodules: &'a [SubmoduleInfo],
    /// Every work tree; the section shows only with linked ones.
    pub worktrees: &'a [WorktreeInfo],
    /// Files locked on the LFS server.
    pub lfs_locks: &'a [ferris_core::LfsLock],
    /// Short name of the checked-out branch.
    pub head_branch: Option<&'a str>,
    /// Line ink index for a commit in the list, if it is loaded.
    pub ink_of: &'a dyn Fn(&Oid) -> Option<usize>,
    /// Folder keys the user opened or closed, away from how they start
    /// (see [`starts_open`]).
    pub toggled: &'a HashSet<String>,
}

/// "2 ahead, 1 behind", "current" or "merged", in that priority.
fn note(r: &RefInfo, current: bool) -> Option<String> {
    if current {
        return Some("current".into());
    }
    if let Some(u) = &r.upstream {
        let parts: Vec<String> = [(u.ahead, "ahead"), (u.behind, "behind")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, w)| format!("{n} {w}"))
            .collect();
        if !parts.is_empty() {
            return Some(parts.join(", "));
        }
    }
    r.merged.then(|| "merged".into())
}

/// Whether a folder is open before the user toggles it. Branch folders start
/// closed, so a repo with many grouped branches shows a short list; remote
/// folders start open.
fn starts_open(key: &str) -> bool {
    !key.starts_with("b/")
}

/// Open the branch folders holding `branch`, so the current branch is never
/// hidden in a closed folder. Done when the current branch changes, so the
/// user can still close them afterwards.
pub fn open_folders_of(branch: &str, toggled: &mut HashSet<String>) {
    let mut key = String::from("b");
    let mut parts = branch.split('/');
    parts.next_back();
    for folder in parts {
        key.push('/');
        key.push_str(folder);
        if starts_open(&key) {
            toggled.remove(&key);
        } else {
            toggled.insert(key.clone());
        }
    }
}

/// Fold `(name, ref)` pairs into folders by `/` prefix, appending rows.
/// Names arrive sorted, so each folder's members are contiguous.
fn fold<'r>(
    items: &[(&str, &'r RefInfo)],
    key: &str,
    depth: usize,
    toggled: &HashSet<String>,
    leaf: &dyn Fn(&str, &'r RefInfo, usize) -> Row,
    out: &mut Vec<Row>,
) {
    let mut i = 0;
    while i < items.len() {
        let (name, r) = items[i];
        match name.split_once('/') {
            None => {
                out.push(leaf(name, r, depth));
                i += 1;
            }
            Some((folder, _)) => {
                let end = items[i..]
                    .iter()
                    .position(|(n, _)| n.split_once('/').map(|(f, _)| f) != Some(folder))
                    .map_or(items.len(), |p| i + p);
                let child_key = format!("{key}/{folder}");
                let open = starts_open(&child_key) != toggled.contains(&child_key);
                out.push(Row::Folder {
                    key: child_key.clone(),
                    name: folder.to_owned(),
                    depth,
                    open,
                });
                if open {
                    let inner: Vec<(&str, &RefInfo)> = items[i..end]
                        .iter()
                        .map(|(n, r)| (&n[folder.len() + 1..], *r))
                        .collect();
                    fold(&inner, &child_key, depth + 1, toggled, leaf, out);
                }
                i = end;
            }
        }
    }
}

pub fn rows(input: &Refs<'_>) -> Vec<Row> {
    let mut out = vec![Row::Section("BRANCHES")];
    let local: Vec<(&str, &RefInfo)> = input
        .refs
        .iter()
        .filter(|r| r.kind == RefKind::LocalBranch)
        .map(|r| (r.short_name.as_str(), r))
        .collect();
    let leaf_local = |name: &str, r: &RefInfo, depth| {
        let current = input.head_branch == Some(r.short_name.as_str());
        Row::Ref {
            name: name.to_owned(),
            full: r.short_name.clone(),
            target: r.target,
            depth,
            swatch: (input.ink_of)(&r.target).map_or(Swatch::Missing, Swatch::Line),
            current,
            note: note(r, current),
        }
    };
    fold(&local, "b", 0, input.toggled, &leaf_local, &mut out);

    let remotes: Vec<&RefInfo> = input
        .refs
        .iter()
        .filter(|r| matches!(r.kind, RefKind::RemoteBranch { .. }))
        .collect();
    if !remotes.is_empty() {
        out.push(Row::Section("REMOTES"));
        // Every remote branch name is "<remote>/<branch>", so folding the
        // short names gives one folder per remote.
        let items: Vec<(&str, &RefInfo)> = remotes
            .iter()
            .map(|r| (r.short_name.as_str(), *r))
            .collect();
        let leaf = |name: &str, r: &RefInfo, depth| Row::Ref {
            name: name.to_owned(),
            full: r.short_name.clone(),
            target: r.target,
            depth,
            swatch: Swatch::Remote,
            current: false,
            note: None,
        };
        fold(&items, "r", 0, input.toggled, &leaf, &mut out);
    }

    let tags: Vec<&RefInfo> = input
        .refs
        .iter()
        .filter(|r| r.kind == RefKind::Tag)
        .collect();
    if !tags.is_empty() {
        out.push(Row::Section("TAGS"));
        out.extend(tags.iter().map(|r| Row::Ref {
            name: r.short_name.clone(),
            full: r.short_name.clone(),
            target: r.target,
            depth: 0,
            swatch: Swatch::Tag,
            current: false,
            note: None,
        }));
    }

    if !input.stashes.is_empty() {
        out.push(Row::Section("STASHES"));
        out.extend(input.stashes.iter().map(|s| Row::Stash {
            index: s.index,
            message: s.message.clone(),
        }));
    }

    if !input.submodules.is_empty() {
        out.push(Row::Section("SUBMODULES"));
        out.extend(input.submodules.iter().map(|s| Row::Submodule {
            path: s.path.clone(),
            state: s.state,
        }));
    }

    if input.worktrees.len() > 1 {
        out.push(Row::Section("WORKTREES"));
        out.extend(input.worktrees.iter().cloned().map(Row::Worktree));
    }

    if !input.lfs_locks.is_empty() {
        out.push(Row::Section("LFS LOCKS"));
        out.extend(input.lfs_locks.iter().cloned().map(Row::LfsLock));
    }
    out
}

/// A lock row's note: who holds it (the section says it's a lock).
pub fn lock_note(lock: &ferris_core::LfsLock) -> String {
    if lock.owner.is_empty() {
        "unknown owner".to_owned()
    } else {
        lock.owner.clone()
    }
}

/// A work tree row's note: why it can't be removed, or its branch.
pub fn worktree_note(w: &WorktreeInfo) -> String {
    let what = match (&w.branch, w.prunable) {
        (_, true) => "folder missing".to_owned(),
        (Some(b), _) => b.clone(),
        (None, _) => "detached".to_owned(),
    };
    match (w.is_current, w.is_main) {
        (true, _) => format!("{what}, this one"),
        (false, true) => format!("{what}, main"),
        _ => what,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{Refs, Row, open_folders_of, rows};
    use ferris_core::{Oid, RefInfo, RefKind, StashInfo, SubmoduleInfo, SubmoduleState, Upstream};

    fn oid(b: u8) -> Oid {
        Oid::from_hex(format!("{b:02x}").repeat(20).as_bytes()).unwrap()
    }

    fn r(name: &str, kind: RefKind, target: u8) -> RefInfo {
        RefInfo {
            name: name.into(),
            short_name: name.into(),
            kind,
            target: oid(target),
            upstream: None,
            merged: false,
        }
    }

    /// One line per row: indentation, then a compact description.
    fn render(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                Row::Section(s) => s.to_string(),
                Row::Folder {
                    name, depth, open, ..
                } => format!(
                    "{}{} {name}/",
                    "  ".repeat(*depth),
                    if *open { "v" } else { ">" }
                ),
                Row::Ref {
                    name,
                    depth,
                    swatch,
                    note,
                    ..
                } => format!(
                    "{}{name} [{swatch:?}]{}",
                    "  ".repeat(*depth),
                    note.as_ref().map(|n| format!(" ({n})")).unwrap_or_default()
                ),
                Row::Stash { index, message } => format!("stash@{{{index}}} {message}"),
                Row::Submodule { path, state } => format!("{} [{state:?}]", path.display()),
                Row::Worktree(w) => format!("{} ({})", w.path.display(), super::worktree_note(w)),
                Row::LfsLock(l) => format!("{} ({})", l.path.display(), super::lock_note(l)),
            })
            .collect()
    }

    fn refs() -> Vec<RefInfo> {
        let remote = || RefKind::RemoteBranch {
            remote: "origin".into(),
        };
        let mut main = r("main", RefKind::LocalBranch, 1);
        main.upstream = Some(Upstream {
            name: "refs/remotes/origin/main".into(),
            ahead: 2,
            behind: 1,
        });
        let mut done = r("feature/done", RefKind::LocalBranch, 3);
        done.merged = true;
        vec![
            r("dev", RefKind::LocalBranch, 4),
            done,
            r("feature/ui/tabs", RefKind::LocalBranch, 2),
            main,
            r("origin/feature/x", remote(), 5),
            r("origin/main", remote(), 1),
            r("v1.0", RefKind::Tag, 1),
        ]
    }

    /// Timing aid: `cargo test --release -p ferris-app sidebar_rows_timing -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn sidebar_rows_timing() {
        let refs: Vec<RefInfo> = (0..5000)
            .map(|i| {
                r(
                    &format!("origin/team{}/user/feature-{i}", i % 40),
                    RefKind::RemoteBranch {
                        remote: "origin".into(),
                    },
                    (i % 200) as u8,
                )
            })
            .collect();
        let ink = |_: &Oid| Some(1);
        let toggled = HashSet::new();
        let build = || {
            rows(&Refs {
                refs: &refs,
                stashes: &[],
                worktrees: &[],
                lfs_locks: &[],
                submodules: &[],
                head_branch: Some("main"),
                ink_of: &ink,
                toggled: &toggled,
            })
        };
        let t = std::time::Instant::now();
        let a = build();
        let built = t.elapsed();
        let b = build();
        let t = std::time::Instant::now();
        assert!(a == b);
        println!("rows={} build={built:?} compare={:?}", a.len(), t.elapsed());
    }

    #[test]
    fn sections_folders_and_notes() {
        let refs = refs();
        let stashes = [StashInfo {
            index: 0,
            message: "On main: wip".into(),
            target: oid(9),
        }];
        let ink = |id: &Oid| (*id != oid(4)).then_some(1);
        // Branch folders start closed; these two were opened.
        let toggled: HashSet<String> = ["b/feature".to_owned(), "b/feature/ui".to_owned()].into();
        let out = rows(&Refs {
            refs: &refs,
            stashes: &stashes,
            worktrees: &[],
            lfs_locks: &[],
            submodules: &[SubmoduleInfo {
                path: "vendor/lib".into(),
                commit: oid(7),
                state: SubmoduleState::Moved,
            }],
            head_branch: Some("dev"),
            ink_of: &ink,
            toggled: &toggled,
        });
        assert_eq!(
            render(&out),
            [
                "BRANCHES",
                "dev [Missing] (current)",
                "v feature/",
                "  done [Line(1)] (merged)",
                "  v ui/",
                "    tabs [Line(1)]",
                "main [Line(1)] (2 ahead, 1 behind)",
                "REMOTES",
                "v origin/",
                "  v feature/",
                "    x [Remote]",
                "  main [Remote]",
                "TAGS",
                "v1.0 [Tag]",
                "STASHES",
                "stash@{0} On main: wip",
                "SUBMODULES",
                "vendor/lib [Moved]",
            ]
        );
    }

    #[test]
    fn the_current_branchs_folders_are_opened() {
        let mut toggled = HashSet::new();
        open_folders_of("feature/ui/tabs", &mut toggled);
        let mut keys: Vec<_> = toggled.iter().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["b/feature", "b/feature/ui"]);
        // Already open stays open; a branch in no folder opens nothing.
        open_folders_of("feature/done", &mut toggled);
        open_folders_of("main", &mut toggled);
        assert_eq!(toggled.len(), 2);
    }

    #[test]
    fn branch_folders_start_closed_and_empty_sections_hide() {
        let refs = refs();
        let ink = |_: &Oid| Some(0);
        let out = rows(&Refs {
            refs: &refs[..4],
            stashes: &[],
            submodules: &[],
            worktrees: &[],
            lfs_locks: &[],
            head_branch: None,
            ink_of: &ink,
            toggled: &HashSet::new(),
        });
        assert_eq!(
            render(&out),
            [
                "BRANCHES",
                "dev [Line(0)]",
                "> feature/",
                "main [Line(0)] (2 ahead, 1 behind)",
            ]
        );
        assert!(matches!(&out[2], Row::Folder { key, .. } if key == "b/feature"));
    }

    #[test]
    fn locks_show_with_who_holds_them() {
        use ferris_core::LfsLock;
        let lock = |path: &str, owner: &str| LfsLock {
            id: "1".into(),
            path: path.into(),
            owner: owner.into(),
            locked_at: String::new(),
        };
        let ink = |_: &Oid| Some(0);
        let locks = [lock("art/hero.psd", "Ada"), lock("b.bin", "")];
        let shown = render(&rows(&Refs {
            refs: &[],
            stashes: &[],
            submodules: &[],
            worktrees: &[],
            lfs_locks: &locks,
            head_branch: None,
            ink_of: &ink,
            toggled: &HashSet::new(),
        }));
        let from = shown.iter().position(|r| r == "LFS LOCKS").unwrap();
        assert_eq!(
            shown[from..],
            ["LFS LOCKS", "art/hero.psd (Ada)", "b.bin (unknown owner)"]
        );
    }

    #[test]
    fn worktrees_show_only_with_a_linked_one() {
        use ferris_core::WorktreeInfo;
        let tree = |path: &str, branch: Option<&str>, main: bool| WorktreeInfo {
            path: path.into(),
            head: Some(oid(1)),
            branch: branch.map(str::to_owned),
            is_main: main,
            is_current: main,
            locked: false,
            prunable: false,
        };
        let ink = |_: &Oid| Some(0);
        let mut gone = tree("/src/app-old", Some("old"), false);
        gone.prunable = true;
        let trees = [
            tree("/src/app", Some("main"), true),
            tree("/src/app-topic", None, false),
            gone,
        ];
        let with = |worktrees: &[WorktreeInfo]| {
            render(&rows(&Refs {
                refs: &[],
                stashes: &[],
                submodules: &[],
                worktrees,
                lfs_locks: &[],
                head_branch: None,
                ink_of: &ink,
                toggled: &HashSet::new(),
            }))
        };
        assert!(
            !with(&trees[..1]).iter().any(|r| r == "WORKTREES"),
            "only the main one"
        );
        let shown = with(&trees);
        let from = shown.iter().position(|r| r == "WORKTREES").unwrap();
        assert_eq!(
            shown[from..],
            [
                "WORKTREES",
                "/src/app (main, this one)",
                "/src/app-topic (detached)",
                "/src/app-old (folder missing)",
            ]
        );
    }

    #[test]
    fn double_click_checks_out_or_tracks() {
        use super::{Open, Swatch, open_action};
        let locals = ["main", "feature/a"];
        assert_eq!(
            open_action(Swatch::Line(0), "feature/a", false, &locals, &[]),
            Some(Open::Checkout("feature/a".into()))
        );
        assert_eq!(
            open_action(Swatch::Line(0), "main", true, &locals, &[]),
            None,
            "current"
        );
        assert_eq!(
            open_action(Swatch::Remote, "origin/feature/a", false, &locals, &[]),
            Some(Open::Checkout("feature/a".into())),
            "a local branch of that name exists"
        );
        assert_eq!(
            open_action(Swatch::Remote, "origin/feature/b", false, &locals, &[]),
            Some(Open::Track("origin/feature/b".into()))
        );
        assert_eq!(open_action(Swatch::Tag, "v1.0", false, &locals, &[]), None);
    }
}
