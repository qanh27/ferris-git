//! The toolbar's action dialogs: Pull, Push, New branch, Stash. Each turns
//! its fields and options into one `GitOp`; what they do is in `build`.

use ferris_core::{FlowConfig, FlowKind};
use ferris_service::{GitOp, MergeMode, PatchDestination, PullMode};
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{CONFIRM_CONTEXT, Cancel, Confirm};
use crate::fonts;
use crate::theme::{self, metrics};
use crate::views::commit_form::CommitForm;
use crate::widgets::controls::{check_mark, option_row, radio_mark};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogKind {
    Pull {
        branch: String,
        upstream: String,
        behind: u32,
        /// Whether `pull.rebase` / `pull.ff` say how to pull. When not,
        /// "As set for this repository" fails on diverged branches, so the
        /// dialog starts on Merge.
        configured: bool,
    },
    Push {
        branch: String,
        remote: String,
        /// `origin/main`, when the branch has one.
        upstream: Option<String>,
        ahead: u32,
        /// Commits on the upstream the branch lacks: a plain push is refused.
        behind: u32,
    },
    Branch {
        from: String,
        at: String,
        existing: Vec<String>,
        /// Where the branch starts; `None` for HEAD.
        start: Option<String>,
    },
    Stash {
        changes: usize,
    },
    Merge {
        /// The current branch.
        into: String,
        /// Branches that can be merged in (local and remote, not `into`).
        branches: Vec<String>,
        /// Filled in when opened from a branch's menu.
        preset: Option<String>,
    },
    Tag {
        /// "From 3f2a1c9 Fix the parser".
        context: String,
        /// The commit, as a full id.
        target: String,
        existing: Vec<String>,
    },
    Ignore {
        /// The file, relative to the repository, with `/` separators.
        path: String,
        /// In the index: ignoring it also stops tracking it.
        tracked: bool,
    },
    /// Apply a patch file; `mail` when it came from format-patch (so `git
    /// am` can make commits of it).
    ApplyPatch {
        file: std::path::PathBuf,
        mail: bool,
    },
    /// Send a file, or every file like it, through LFS.
    LfsTrack {
        /// The file, relative to the repository, with `/` separators.
        path: String,
    },
    /// Add a submodule: a URL, and a path that defaults to the URL's name.
    Submodule {
        workdir: std::path::PathBuf,
    },
    /// Add a worktree: a branch (existing, or a new one from HEAD) and a
    /// folder, by default next to this repository.
    Worktree {
        workdir: std::path::PathBuf,
        /// Local branches.
        branches: Vec<String>,
        /// Branches some worktree has checked out: git refuses a second.
        checked_out: Vec<String>,
    },
    /// Set up git-flow: which branch holds releases, which development.
    FlowInit {
        /// Local branches.
        branches: Vec<String>,
        /// The production branch to suggest (`main` or `master`).
        production: String,
    },
    /// The next git-flow step: start a branch, or finish the current one.
    Flow {
        config: FlowConfig,
        /// The branch checked out.
        current: Option<String>,
        /// Local branches, so a new one can't clash.
        existing: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpDialogEvent {
    Run(GitOp),
    /// A force push: ask once more before running it.
    ConfirmForce(GitOp),
    Cancelled,
}

impl EventEmitter<OpDialogEvent> for OpDialog {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opt {
    Track,
    Tags,
    Force,
    Checkout,
    Untracked,
    KeepIndex,
}

const PULL_MODES: [(PullMode, &str); 4] = [
    (PullMode::Configured, "As set for this repository"),
    (PullMode::Merge, "Merge"),
    (PullMode::Rebase, "Rebase my commits on top"),
    (PullMode::FastForwardOnly, "Fast-forward only"),
];

const MERGE_MODES: [(MergeMode, &str); 4] = [
    (
        MergeMode::Default,
        "Fast-forward when possible, else a merge commit",
    ),
    (MergeMode::NoFastForward, "Always make a merge commit"),
    (
        MergeMode::Squash,
        "Squash into staged changes, to commit yourself",
    ),
    (MergeMode::FastForwardOnly, "Fast-forward only"),
];

/// The radio choices a dialog offers, with their heading.
fn choices(kind: &DialogKind) -> Option<(&'static str, Vec<String>)> {
    let labels = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect();
    match kind {
        DialogKind::Pull { .. } => Some((
            "How to bring in their commits",
            labels(&PULL_MODES.map(|m| m.1)),
        )),
        DialogKind::Merge { .. } => Some(("How to merge", labels(&MERGE_MODES.map(|m| m.1)))),
        DialogKind::Ignore { path, .. } => Some((
            "What to ignore",
            ignore_choices(path).into_iter().map(|c| c.0).collect(),
        )),
        DialogKind::ApplyPatch { .. } => {
            Some(("How to apply it", labels(&PATCH_DESTINATIONS.map(|d| d.1))))
        }
        DialogKind::LfsTrack { path } => Some((
            "What to track",
            lfs_choices(path).into_iter().map(|c| c.0).collect(),
        )),
        DialogKind::Flow {
            config, current, ..
        } => Some((
            "What to do",
            flow_choices(config, current.as_deref())
                .into_iter()
                .map(|c| c.0)
                .collect(),
        )),
        _ => None,
    }
}

/// A git-flow dialog's choice: start a branch of a kind, or finish one.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FlowStep {
    Start(FlowKind),
    Finish {
        kind: FlowKind,
        branch: String,
        name: String,
    },
}

/// Start each kind, then finish the current branch when it is a flow one.
fn flow_choices(config: &FlowConfig, current: Option<&str>) -> Vec<(String, FlowStep)> {
    let mut out: Vec<(String, FlowStep)> = FlowKind::ALL
        .into_iter()
        .map(|kind| {
            (
                format!("Start a new {} from {}", kind.noun(), config.base(kind)),
                FlowStep::Start(kind),
            )
        })
        .collect();
    if let Some(branch) = current
        && let Some((kind, name)) = config.kind_of(branch)
    {
        out.push((
            format!("Finish {branch}"),
            FlowStep::Finish {
                kind,
                branch: branch.to_owned(),
                name: name.to_owned(),
            },
        ));
    }
    out
}

fn flow_step(kind: &DialogKind, choice: usize) -> Option<FlowStep> {
    match kind {
        DialogKind::Flow {
            config, current, ..
        } => flow_choices(config, current.as_deref())
            .into_iter()
            .nth(choice)
            .map(|c| c.1),
        _ => None,
    }
}

/// Where a worktree for `branch` goes by default: beside the repository,
/// named `<repo>-<branch>` (slashes become dashes).
fn worktree_default(workdir: &std::path::Path, branch: &str) -> std::path::PathBuf {
    let repo = workdir
        .file_name()
        .map_or_else(|| "repo".to_owned(), |n| n.to_string_lossy().into_owned());
    let name = format!("{repo}-{}", branch.replace('/', "-"));
    workdir.parent().unwrap_or(workdir).join(name)
}

/// Add Worktree's op from its two fields. A folder that isn't absolute is
/// beside the repository.
fn worktree_op(
    workdir: &std::path::Path,
    branches: &[String],
    checked_out: &[String],
    branch: &str,
    folder: &str,
) -> Result<GitOp, Option<String>> {
    let branch = branch.trim();
    if branch.is_empty() {
        return Err(None);
    }
    let exists = branches.iter().any(|b| b == branch);
    if exists && checked_out.iter().any(|b| b == branch) {
        return Err(Some(format!(
            "{branch} is checked out in a worktree already"
        )));
    }
    if !exists && let Some(why) = name_problem(branch, branches, "branch") {
        return Err(Some(why));
    }
    let path = match folder.trim() {
        "" => worktree_default(workdir, branch),
        f => workdir.parent().unwrap_or(workdir).join(f),
    };
    let occupied = path.is_file()
        || std::fs::read_dir(&path).is_ok_and(|mut entries| entries.next().is_some());
    if occupied {
        return Err(Some(format!("{} already exists", path.display())));
    }
    Ok(GitOp::WorktreeAdd {
        path,
        branch: branch.to_owned(),
        new_branch: !exists,
    })
}

/// Set Up Git Flow's op from its two fields.
fn flow_init_op(
    branches: &[String],
    production: &str,
    development: &str,
) -> Result<GitOp, Option<String>> {
    let (production, development) = (production.trim(), development.trim());
    if production.is_empty() || development.is_empty() {
        return Err(None);
    }
    if !branches.iter().any(|b| b == production) {
        return Err(Some(format!("No branch named {production}")));
    }
    if production == development {
        return Err(Some(
            "Releases and development need different branches".to_owned(),
        ));
    }
    if !branches.iter().any(|b| b == development)
        && let Some(why) = name_problem(development, &[], "branch")
    {
        return Err(Some(why));
    }
    Ok(GitOp::FlowInit {
        production: production.to_owned(),
        development: development.to_owned(),
    })
}

const PATCH_DESTINATIONS: [(PatchDestination, &str); 3] = [
    (PatchDestination::WorkingCopy, "To the working copy"),
    (
        PatchDestination::Staged,
        "To the working copy, and stage it",
    ),
    (PatchDestination::Commits, "As commits (git am)"),
];

/// Track with LFS's choices for `path`: every file with its extension
/// (what people usually want), then the file alone.
fn lfs_choices(path: &str) -> Vec<(String, String)> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut out = Vec::new();
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
    {
        out.push((format!("All .{ext} files"), format!("*.{ext}")));
    }
    out.push(("This file only".to_owned(), path.to_owned()));
    out
}

/// The pattern a dialog's radio choice puts in its field.
fn choice_pattern(kind: &DialogKind, i: usize) -> Option<String> {
    let choices = match kind {
        DialogKind::Ignore { path, .. } => ignore_choices(path),
        DialogKind::LfsTrack { path } => lfs_choices(path),
        _ => return None,
    };
    choices.into_iter().nth(i).map(|c| c.1)
}

/// The Ignore dialog's choices for `path`: a label and the pattern it puts
/// in the field. Patterns are anchored to the top of the repository, where
/// the line is written.
fn ignore_choices(path: &str) -> Vec<(String, String)> {
    let mut out = vec![("This file only".to_owned(), format!("/{}", escape(path)))];
    let name = path.rsplit('/').next().unwrap_or(path);
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
    {
        out.push((format!("Every .{ext} file"), format!("*.{}", escape(ext))));
    }
    if let Some((dir, _)) = path.rsplit_once('/') {
        out.push((
            format!("Everything in {dir}/"),
            format!("/{}/", escape(dir)),
        ));
    }
    out
}

/// A name as a .gitignore pattern that matches only itself.
fn escape(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for (i, c) in name.chars().enumerate() {
        if matches!(c, '\\' | '*' | '?' | '[') || (i == 0 && matches!(c, '#' | '!')) {
            out.push('\\');
        }
        out.push(c);
    }
    // Trailing spaces are dropped unless escaped.
    if out.ends_with(' ') {
        out.pop();
        out.push_str("\\ ");
    }
    out
}

/// The radio picked when the dialog opens.
fn initial_choice(kind: &DialogKind) -> usize {
    match kind {
        DialogKind::Pull {
            configured: false, ..
        } => PULL_MODES
            .iter()
            .position(|m| m.0 == PullMode::Merge)
            .unwrap_or(0),
        DialogKind::ApplyPatch { mail: true, .. } => PATCH_DESTINATIONS
            .iter()
            .position(|d| d.0 == PatchDestination::Commits)
            .unwrap_or(0),
        // On a flow branch, finishing it is the likely next step.
        DialogKind::Flow {
            config, current, ..
        } => {
            let choices = flow_choices(config, current.as_deref());
            choices
                .iter()
                .position(|c| matches!(c.1, FlowStep::Finish { .. }))
                .unwrap_or(0)
        }
        _ => 0,
    }
}

/// Why a branch (or tag: `noun`) name can't be used, or `None` when it can.
/// Up to five branches for the Merge field: the first ones when it is
/// empty, else names starting with the text, then names containing it
/// (case-insensitive). None once it holds a branch's exact name.
#[cfg(test)]
fn branch_suggestions(branches: &[String], text: &str) -> Vec<String> {
    let lowered: Vec<String> = branches.iter().map(|b| b.to_lowercase()).collect();
    suggest(branches, &lowered, text)
}

/// `branch_suggestions` with the names already lowercased (once per dialog,
/// not per keystroke: a repo can have thousands of remote branches).
fn suggest(branches: &[String], lowered: &[String], text: &str) -> Vec<String> {
    let text = text.trim();
    if branches.iter().any(|b| b == text) {
        return Vec::new();
    }
    let needle = text.to_lowercase();
    let (starts, contains): (Vec<usize>, Vec<usize>) = (0..branches.len())
        .filter(|&i| lowered[i].contains(&needle))
        .partition(|&i| lowered[i].starts_with(&needle));
    starts
        .into_iter()
        .chain(contains)
        .take(5)
        .map(|i| branches[i].clone())
        .collect()
}

fn name_problem(name: &str, existing: &[String], noun: &str) -> Option<String> {
    if name.starts_with('-') || name.chars().any(char::is_whitespace) {
        return Some("Names can't start with '-' or contain spaces".to_owned());
    }
    // As `git check-ref-format`: each /-separated part too.
    let bad = name.contains("..")
        || name.contains("@{")
        || name.ends_with('.')
        || name
            .split('/')
            .any(|part| part.is_empty() || part.starts_with('.') || part.ends_with(".lock"))
        || name
            .chars()
            .any(|c| c.is_control() || "~^:?*[\\".contains(c));
    if bad || name == "@" || name == "HEAD" {
        return Some("That name isn't allowed in Git".to_owned());
    }
    // The same name in other letters' case is the same file on macOS's
    // disk; `a` and `a/b` can't both exist (one would be a folder).
    let lower = name.to_lowercase();
    let folder_of = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.starts_with('/'));
    existing.iter().find_map(|b| {
        let other = b.to_lowercase();
        if other == lower {
            Some(format!("A {noun} named {b} already exists"))
        } else if folder_of(&lower, &other) || folder_of(&other, &lower) {
            Some(format!(
                "A {noun} named {b} is in the way: Git can't have both"
            ))
        } else {
            None
        }
    })
}

/// What the dialog would run: `Ok(op)`, or `Err(message)` when the action
/// button is disabled (`None`: nothing to say, e.g. an empty name).
fn build(
    kind: &DialogKind,
    text: &str,
    opts: &[(Opt, String, bool)],
    choice: usize,
) -> Result<GitOp, Option<String>> {
    let on = |o: Opt| opts.iter().any(|(k, _, v)| *k == o && *v);
    Ok(match kind {
        DialogKind::Pull { .. } => GitOp::Pull {
            mode: PULL_MODES.get(choice).map_or(PullMode::Configured, |m| m.0),
        },
        DialogKind::Push {
            branch,
            remote,
            upstream,
            ..
        } => GitOp::Push {
            remote: remote.clone(),
            branch: branch.clone(),
            set_upstream: on(Opt::Track),
            tags: on(Opt::Tags),
            force: on(Opt::Force),
            remote_branch: crate::views::toolbar::upstream_branch(remote, upstream.as_deref()),
        },
        DialogKind::Branch {
            existing, start, ..
        } => {
            let name = text.trim();
            if name.is_empty() {
                return Err(None);
            }
            if let Some(why) = name_problem(name, existing, "branch") {
                return Err(Some(why));
            }
            GitOp::CreateBranch {
                name: name.to_owned(),
                start: start.clone(),
                checkout: on(Opt::Checkout),
            }
        }
        DialogKind::Merge { into, branches, .. } => {
            let name = text.trim();
            if name.is_empty() {
                return Err(None);
            }
            if name == into {
                return Err(Some(format!("{name} is the branch you're on")));
            }
            if !branches.iter().any(|b| b == name) {
                return Err(Some(format!("No branch named {name}")));
            }
            GitOp::Merge {
                branch: name.to_owned(),
                mode: MERGE_MODES.get(choice).map_or(MergeMode::Default, |m| m.0),
            }
        }
        DialogKind::Tag {
            target, existing, ..
        } => {
            let name = text.trim();
            if name.is_empty() {
                return Err(None);
            }
            if let Some(why) = name_problem(name, existing, "tag") {
                return Err(Some(why));
            }
            GitOp::CreateTag {
                name: name.to_owned(),
                target: Some(target.clone()),
                message: None,
            }
        }
        DialogKind::Stash { .. } => GitOp::StashPush {
            message: text.trim().to_owned(),
            include_untracked: on(Opt::Untracked),
            keep_index: on(Opt::KeepIndex),
        },
        DialogKind::ApplyPatch { file, mail } => {
            let to = PATCH_DESTINATIONS
                .get(choice)
                .map_or(PatchDestination::WorkingCopy, |d| d.0);
            if to == PatchDestination::Commits && !mail {
                return Err(Some(
                    "This patch has no commit messages; git am needs one made by Create Patch on a commit"
                        .to_owned(),
                ));
            }
            GitOp::ApplyPatchFile {
                file: file.clone(),
                to,
            }
        }
        DialogKind::LfsTrack { .. } => {
            let pattern = text.trim();
            if pattern.is_empty() {
                return Err(None);
            }
            GitOp::LfsTrack {
                pattern: pattern.to_owned(),
            }
        }
        // Two fields: built by `submodule_op` and `flow_init_op`.
        DialogKind::Submodule { .. }
        | DialogKind::FlowInit { .. }
        | DialogKind::Worktree { .. } => return Err(None),
        DialogKind::Flow {
            config, existing, ..
        } => match flow_step(kind, choice) {
            Some(FlowStep::Start(flow)) => {
                let name = text.trim();
                if name.is_empty() {
                    return Err(None);
                }
                let branch = format!("{}{name}", config.prefix(flow));
                if let Some(why) = name_problem(&branch, existing, "branch") {
                    return Err(Some(why));
                }
                GitOp::FlowStart {
                    kind: flow,
                    branch,
                    base: config.base(flow).to_owned(),
                }
            }
            Some(FlowStep::Finish {
                kind: flow,
                branch,
                name,
            }) => GitOp::FlowFinish {
                kind: flow,
                branch,
                production: config.production.clone(),
                development: config.development.clone(),
                tag: flow
                    .releases()
                    .then(|| format!("{}{name}", config.version_tag)),
            },
            None => return Err(None),
        },
        DialogKind::Ignore { path, tracked } => {
            let pattern = text.trim();
            if pattern.is_empty() {
                return Err(None);
            }
            if pattern.starts_with('#') {
                return Err(Some("A line starting with # is a comment".to_owned()));
            }
            GitOp::Ignore {
                pattern: pattern.to_owned(),
                untrack: if *tracked { vec![path.into()] } else { vec![] },
            }
        }
    })
}

/// The folder git would clone `url` into: its last part without `.git`.
fn default_path(url: &str) -> String {
    let last = url
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\', ':'])
        .next()
        .unwrap_or("");
    last.strip_suffix(".git").unwrap_or(last).to_owned()
}

/// Add Submodule's op from its two fields; `Err(None)` while the URL is
/// empty.
fn submodule_op(workdir: &std::path::Path, url: &str, path: &str) -> Result<GitOp, Option<String>> {
    let url = url.trim();
    if url.is_empty() {
        return Err(None);
    }
    let path = match path.trim() {
        "" => default_path(url),
        p => p.trim_end_matches('/').to_owned(),
    };
    let rel = std::path::Path::new(&path);
    let outside = rel.is_absolute()
        || rel
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)));
    if path.is_empty() || outside {
        return Err(Some("Choose a folder inside this repository".to_owned()));
    }
    if path == ".git" || path.starts_with(".git/") {
        return Err(Some("Choose a folder outside .git".to_owned()));
    }
    // An empty folder is fine: git clones into it.
    let full = workdir.join(rel);
    let occupied = full.is_file()
        || std::fs::read_dir(&full).is_ok_and(|mut entries| entries.next().is_some());
    if occupied {
        return Err(Some(format!("{path} already exists")));
    }
    Ok(GitOp::SubmoduleAdd {
        url: url.to_owned(),
        path: path.into(),
    })
}

fn options(kind: &DialogKind) -> Vec<(Opt, String, bool)> {
    match kind {
        DialogKind::Pull { .. } => vec![],
        DialogKind::Push {
            branch,
            remote,
            upstream,
            ..
        } => {
            let target = upstream
                .clone()
                .unwrap_or_else(|| format!("{remote}/{branch}"));
            let mut v = Vec::new();
            if upstream.is_none() {
                v.push((Opt::Track, format!("Track {target}"), true));
            }
            v.push((Opt::Tags, "Push all tags".to_owned(), false));
            v.push((
                Opt::Force,
                format!("Force push (only if {target} is still where I last fetched it)"),
                false,
            ));
            v
        }
        DialogKind::Branch { .. } => vec![(Opt::Checkout, "Check it out".to_owned(), true)],
        DialogKind::Tag { .. }
        | DialogKind::Merge { .. }
        | DialogKind::Ignore { .. }
        | DialogKind::LfsTrack { .. }
        | DialogKind::ApplyPatch { .. }
        | DialogKind::Submodule { .. }
        | DialogKind::FlowInit { .. }
        | DialogKind::Worktree { .. }
        | DialogKind::Flow { .. } => vec![],
        DialogKind::Stash { .. } => vec![
            (Opt::Untracked, "Include untracked files".to_owned(), true),
            (
                Opt::KeepIndex,
                "Keep staged changes staged".to_owned(),
                false,
            ),
        ],
    }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

impl DialogKind {
    fn title(&self) -> String {
        match self {
            DialogKind::Pull { .. } => "Pull".to_owned(),
            DialogKind::Push { branch, .. } => format!("Push {branch}"),
            DialogKind::Branch { .. } => "New branch".to_owned(),
            DialogKind::Stash { .. } => "Stash changes".to_owned(),
            DialogKind::Tag { .. } => "New tag".to_owned(),
            DialogKind::Merge { .. } => "Merge".to_owned(),
            DialogKind::Ignore { .. } => "Ignore".to_owned(),
            DialogKind::Submodule { .. } => "Add submodule".to_owned(),
            DialogKind::LfsTrack { .. } => "Track with LFS".to_owned(),
            DialogKind::ApplyPatch { .. } => "Apply patch".to_owned(),
            DialogKind::FlowInit { .. } => "Set up git-flow".to_owned(),
            DialogKind::Worktree { .. } => "Add worktree".to_owned(),
            DialogKind::Flow { .. } => "Git flow".to_owned(),
        }
    }

    fn context(&self) -> String {
        match self {
            DialogKind::Pull {
                branch,
                upstream,
                behind,
                ..
            } => {
                let mut s = format!("Into {branch} from {upstream}");
                if *behind > 0 {
                    s.push_str(&format!(", {behind} behind"));
                }
                s
            }
            DialogKind::Push {
                remote,
                upstream,
                ahead,
                behind,
                ..
            } => {
                let mut s = format!("To {remote}");
                if upstream.is_some() && *ahead > 0 {
                    s.push_str(&format!(", {ahead} ahead"));
                }
                if upstream.is_some() && *behind > 0 {
                    s.push_str(&format!(", {behind} behind"));
                }
                s
            }
            // A commit names itself in `from`, with no `at`.
            DialogKind::Branch { from, at, .. } if at.is_empty() => format!("From {from}"),
            DialogKind::Branch { from, at, .. } => format!("From {from} at {at}"),
            DialogKind::Tag { context, .. } => context.clone(),
            DialogKind::Merge { into, .. } => format!("Into {into}"),
            DialogKind::Stash { changes } => plural(*changes, "changed file"),
            DialogKind::Ignore {
                path,
                tracked: false,
            } => {
                format!(
                    "Adds a line to the .gitignore at the top of the repository, so git stops listing {path}."
                )
            }
            DialogKind::Ignore {
                path,
                tracked: true,
            } => format!(
                "Adds a line to the .gitignore at the top of the repository. {path} is tracked, so it also stops being tracked: it stays on disk, and the next commit records it as deleted."
            ),
            DialogKind::ApplyPatch { file, .. } => file
                .file_name()
                .map_or_else(|| file.display().to_string(), |n| n.to_string_lossy().into_owned()),
            DialogKind::LfsTrack { .. } => {
                "Adds a line to the .gitattributes at the top of the repository. Matching files are stored with LFS from their next commit; commit .gitattributes with them."
                    .to_owned()
            }
            DialogKind::Submodule { .. } => {
                "Clones a repository into a folder of this one, and stages it with its .gitmodules entry."
                    .to_owned()
            }
            DialogKind::Worktree { .. } => {
                "Checks a branch out in another folder, so you can work on two at once. A name that isn't a branch yet makes one from HEAD."
                    .to_owned()
            }
            DialogKind::FlowInit { .. } => {
                "Features start from the development branch. Releases and hotfixes are merged into both branches and tagged on the release branch. The development branch is made if it doesn't exist."
                    .to_owned()
            }
            DialogKind::Flow { config, .. } => format!(
                "Releases go to {}, development happens on {}.",
                config.production, config.development
            ),
        }
    }

    fn field(&self) -> Option<&'static str> {
        match self {
            DialogKind::Branch { .. } | DialogKind::Tag { .. } => Some("Name"),
            DialogKind::Merge { .. } => Some("Branch"),
            DialogKind::Stash { .. } => Some("Message (optional)"),
            DialogKind::Ignore { .. } | DialogKind::LfsTrack { .. } => Some("Pattern"),
            DialogKind::Submodule { .. } => Some("Repository URL"),
            DialogKind::FlowInit { .. } => Some("Release branch"),
            DialogKind::Worktree { .. } => Some("Branch"),
            DialogKind::Flow { .. } => Some("Name"),
            _ => None,
        }
    }

    /// The second field's label; only Add Submodule has one.
    fn second_field(&self) -> Option<&'static str> {
        match self {
            DialogKind::Submodule { .. } => Some("Folder (optional)"),
            DialogKind::FlowInit { .. } => Some("Development branch"),
            DialogKind::Worktree { .. } => Some("Folder (optional)"),
            _ => None,
        }
    }

    /// The second field's placeholder and starting text.
    fn second_start(&self) -> (&'static str, Option<String>) {
        match self {
            DialogKind::FlowInit { .. } => ("develop", Some("develop".to_owned())),
            DialogKind::Worktree { .. } => ("Beside this repository, named after the branch", None),
            _ => ("The repository's name", None),
        }
    }

    fn action(&self) -> &'static str {
        match self {
            DialogKind::Pull { .. } => "Pull",
            DialogKind::Push { .. } => "Push",
            DialogKind::Branch { .. } => "Create branch",
            DialogKind::Stash { .. } => "Stash",
            DialogKind::Tag { .. } => "Create tag",
            DialogKind::Merge { .. } => "Merge",
            DialogKind::Ignore { .. } => "Ignore",
            DialogKind::Submodule { .. } => "Add submodule",
            DialogKind::LfsTrack { .. } => "Track",
            DialogKind::ApplyPatch { .. } => "Apply",
            DialogKind::FlowInit { .. } => "Set up",
            DialogKind::Worktree { .. } => "Add worktree",
            DialogKind::Flow { .. } => "Continue",
        }
    }

    /// The button's label for the picked choice.
    fn action_for(&self, choice: usize) -> &'static str {
        match flow_step(self, choice) {
            Some(FlowStep::Start(FlowKind::Feature)) => "Start feature",
            Some(FlowStep::Start(FlowKind::Release)) => "Start release",
            Some(FlowStep::Start(FlowKind::Hotfix)) => "Start hotfix",
            Some(FlowStep::Finish { .. }) => "Finish",
            None => self.action(),
        }
    }
}

pub struct OpDialog {
    kind: DialogKind,
    input: Option<Entity<InputState>>,
    /// The second field, when the kind has one.
    second: Option<Entity<InputState>>,
    opts: Vec<(Opt, String, bool)>,
    choice: usize,
    /// Merge only: the branch names lowercased, and the suggestions for the
    /// field's current text (redone as it changes, not on every frame).
    lowered: Vec<String>,
    suggestions: Vec<String>,
    cancel: FocusHandle,
    ok: FocusHandle,
    /// Tracked on the dialog, to keep Tab inside it.
    root: FocusHandle,
    _sub: Option<Subscription>,
    _second_sub: Option<Subscription>,
}

impl OpDialog {
    pub fn new(kind: DialogKind, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let preset = match &kind {
            DialogKind::Merge { preset, .. } => preset.clone(),
            DialogKind::FlowInit { production, .. } => Some(production.clone()),
            // The first choice's pattern; picking another replaces it.
            DialogKind::Ignore { .. } | DialogKind::LfsTrack { .. } => choice_pattern(&kind, 0),
            _ => None,
        };
        let input = kind.field().map(|_| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                if let Some(value) = preset {
                    state.set_value(value, window, cx);
                }
                state
            })
        });
        let (placeholder, second_value) = kind.second_start();
        let second = kind.second_field().map(|_| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder);
                if let Some(value) = second_value {
                    state.set_value(value, window, cx);
                }
                state
            })
        });
        let second_sub = second.as_ref().map(|input| {
            cx.subscribe(input, |this: &mut Self, _, e: &InputEvent, cx| match e {
                InputEvent::PressEnter { .. } => this.submit(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            })
        });
        let sub = input.as_ref().map(|input| {
            cx.subscribe(input, |this: &mut Self, _, e: &InputEvent, cx| match e {
                InputEvent::PressEnter { .. } => this.submit(cx),
                InputEvent::Change => {
                    this.suggestions = this.suggest(cx);
                    cx.notify()
                }
                _ => {}
            })
        });
        let lowered = match &kind {
            DialogKind::Merge { branches, .. } => {
                branches.iter().map(|b| b.to_lowercase()).collect()
            }
            _ => Vec::new(),
        };
        let mut this = Self {
            lowered,
            suggestions: Vec::new(),
            opts: options(&kind),
            choice: initial_choice(&kind),
            kind,
            input,
            second,
            cancel: cx.focus_handle().tab_index(0).tab_stop(true),
            ok: cx.focus_handle().tab_index(0).tab_stop(true),
            root: cx.focus_handle(),
            _sub: sub,
            _second_sub: second_sub,
        };
        this.suggestions = this.suggest(cx);
        this
    }

    fn suggest(&self, cx: &App) -> Vec<String> {
        match &self.kind {
            DialogKind::Merge { branches, .. } => suggest(branches, &self.lowered, &self.text(cx)),
            _ => Vec::new(),
        }
    }

    /// The field, or the action button when there is none.
    pub fn initial_focus(&self, cx: &App) -> FocusHandle {
        match &self.input {
            Some(input) => input.read(cx).focus_handle(cx),
            None => self.ok.clone(),
        }
    }

    fn text(&self, cx: &App) -> String {
        self.input
            .as_ref()
            .map(|i| i.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn current(&self, cx: &App) -> Result<GitOp, Option<String>> {
        if let DialogKind::Submodule { workdir } = &self.kind {
            let path = self
                .second
                .as_ref()
                .map(|i| i.read(cx).value().to_string())
                .unwrap_or_default();
            return submodule_op(workdir, &self.text(cx), &path);
        }
        if let DialogKind::Worktree {
            workdir,
            branches,
            checked_out,
        } = &self.kind
        {
            let folder = self
                .second
                .as_ref()
                .map(|i| i.read(cx).value().to_string())
                .unwrap_or_default();
            return worktree_op(workdir, branches, checked_out, &self.text(cx), &folder);
        }
        if let DialogKind::FlowInit { branches, .. } = &self.kind {
            let development = self
                .second
                .as_ref()
                .map(|i| i.read(cx).value().to_string())
                .unwrap_or_default();
            return flow_init_op(branches, &self.text(cx), &development);
        }
        build(&self.kind, &self.text(cx), &self.opts, self.choice)
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if let Ok(op) = self.current(cx) {
            cx.emit(match &op {
                GitOp::Push { force: true, .. } => OpDialogEvent::ConfirmForce(op),
                _ => OpDialogEvent::Run(op),
            });
        }
    }

    /// A suggestion was pressed: put it in the field.
    fn fill(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.input {
            input.update(cx, |i, cx| i.set_value(name.to_owned(), window, cx));
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    fn forcing(&self) -> bool {
        self.opts.iter().any(|(k, _, v)| *k == Opt::Force && *v)
    }
}

impl Render for OpDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let field_focused = self.input.as_ref().is_some_and(|i| {
            let style = CommitForm::style(&t);
            i.update(cx, |s, _| s.set_editor_style(style));
            i.read(cx).focus_handle(cx).is_focused(window)
        });
        let second_focused = self.second.as_ref().is_some_and(|i| {
            let style = CommitForm::style(&t);
            i.update(cx, |s, _| s.set_editor_style(style));
            i.read(cx).focus_handle(cx).is_focused(window)
        });
        let two_fields = self.second.is_some();
        // Dev aid (snapshot builds): FERRIS_SNAPSHOT_CONFIRM=yes presses the
        // action button, so a scripted run can push or pull.
        if cfg!(feature = "snapshot")
            && std::env::var("FERRIS_SNAPSHOT_CONFIRM").as_deref() == Ok("yes")
        {
            self.submit(cx);
        }
        let current = self.current(cx);
        let enabled = current.is_ok();
        // A disabled OK is skipped by Tab.
        let _ = self.ok.clone().tab_stop(enabled);
        let problem = current.err().flatten();
        let suggestions = self.suggestions.clone();
        let force = self.forcing();
        let action = if force {
            "Force push…"
        } else {
            self.kind.action_for(self.choice)
        };
        // Finishing needs no name.
        let hide_field = matches!(
            flow_step(&self.kind, self.choice),
            Some(FlowStep::Finish { .. })
        );
        let label = |s: &'static str| div().text_size(px(12.)).text_color(t.muted).child(s);
        div()
            .id("op-scrim")
            .map(|d| crate::widgets::controls::trap_tab(d, &self.root))
            .role(Role::Dialog)
            .aria_label(self.kind.title())
            .key_context(CONFIRM_CONTEXT)
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(t.bg.opacity(0.6))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(OpDialogEvent::Cancelled)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                let fields: Vec<_> = this
                    .input
                    .iter()
                    .chain(this.second.iter())
                    .map(|i| i.read(cx).focus_handle(cx))
                    .collect();
                match crate::widgets::controls::enter(
                    window,
                    &fields,
                    &this.root,
                    &this.ok,
                    &this.cancel,
                ) {
                    crate::widgets::controls::Enter::Run => this.submit(cx),
                    crate::widgets::controls::Enter::Cancel => cx.emit(OpDialogEvent::Cancelled),
                    crate::widgets::controls::Enter::Pass => cx.propagate(),
                }
            }))
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(OpDialogEvent::Cancelled)))
            .child(
                div()
                    .id("op-card")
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
                                    .child(self.kind.title()),
                            )
                            .child(div().text_color(t.muted).child(self.kind.context())),
                    )
                    .when_some(
                        self.kind
                            .field()
                            .zip(self.input.clone())
                            .filter(|_| !hide_field),
                        |d, (name, input)| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(label(name))
                                    .child(
                                        CommitForm::field(&t, field_focused)
                                            .h(px(32.))
                                            .flex()
                                            .items_center()
                                            .child(
                                                div().flex_1().min_w_0().child(Input::new(&input)),
                                            ),
                                    )
                                    .when_some(problem.clone().filter(|_| !two_fields), |d, p| {
                                        d.child(
                                            div().text_size(px(12.)).text_color(t.del_fg).child(p),
                                        )
                                    })
                                    .children(suggestions.iter().enumerate().map(|(i, name)| {
                                        let fill = name.clone();
                                        crate::widgets::controls::focus_ring(
                                            div().id(("merge-suggestion", i)),
                                            &t,
                                        )
                                        .role(Role::Button)
                                        .aria_label(format!("Merge {name}"))
                                        .h(px(26.))
                                        .px(px(8.))
                                        .flex()
                                        .items_center()
                                        .rounded(metrics::RADIUS)
                                        .font(fonts::mono())
                                        .text_size(px(12.))
                                        .text_color(t.text)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.raised))
                                        .child(name.clone())
                                        .on_click(
                                            cx.listener(move |this, _: &ClickEvent, window, cx| {
                                                this.fill(&fill, window, cx)
                                            }),
                                        )
                                    })),
                            )
                        },
                    )
                    .when_some(
                        self.kind.second_field().zip(self.second.clone()),
                        |d, (name, input)| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(label(name))
                                    .child(
                                        CommitForm::field(&t, second_focused)
                                            .h(px(32.))
                                            .flex()
                                            .items_center()
                                            .child(
                                                div().flex_1().min_w_0().child(Input::new(&input)),
                                            ),
                                    )
                                    .when_some(problem.clone(), |d, p| {
                                        d.child(
                                            div().text_size(px(12.)).text_color(t.del_fg).child(p),
                                        )
                                    }),
                            )
                        },
                    )
                    .when_some(choices(&self.kind), |d, (heading, modes)| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .child(label(heading))
                                .children(modes.into_iter().enumerate().map(|(i, l)| {
                                    option_row(
                                        &t,
                                        ("dialog-mode", i),
                                        (Role::RadioButton, self.choice == i),
                                        radio_mark(&t, self.choice == i),
                                        l,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.choice = i;
                                            // Pattern choices fill the field.
                                            if let Some(pattern) = choice_pattern(&this.kind, i) {
                                                this.fill(&pattern, window, cx);
                                            }
                                            cx.notify();
                                        },
                                    ))
                                })),
                        )
                    })
                    .when(!self.opts.is_empty(), |d| {
                        d.child(div().flex().flex_col().gap(px(8.)).children(
                            self.opts.iter().enumerate().map(|(i, (_, l, on))| {
                                option_row(
                                    &t,
                                    ("op-opt", i),
                                    (Role::CheckBox, *on),
                                    check_mark(&t, *on),
                                    l.clone(),
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        if let Some(o) = this.opts.get_mut(i) {
                                            o.2 = !o.2;
                                        }
                                        cx.notify();
                                    },
                                ))
                            }),
                        ))
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                crate::widgets::controls::button(
                                    &t,
                                    "op-cancel",
                                    "Cancel",
                                    Some(&self.cancel),
                                )
                                .bg(t.raised)
                                .border_color(t.rule)
                                .text_color(t.text)
                                .on_click(cx.listener(
                                    |_, _: &ClickEvent, _, cx| cx.emit(OpDialogEvent::Cancelled),
                                )),
                            )
                            .child(
                                crate::widgets::controls::button(
                                    &t,
                                    "op-ok",
                                    action,
                                    Some(&self.ok),
                                )
                                .font_weight(FontWeight::SEMIBOLD)
                                .map(|b| match (enabled, force) {
                                    // As the commit form's disabled Commit.
                                    (false, _) => b
                                        .bg(transparent_black())
                                        .border_color(t.rule)
                                        .text_color(t.faint)
                                        .cursor_default(),
                                    (true, true) => b.bg(t.danger).text_color(t.on_cobalt),
                                    (true, false) => b.bg(t.primary_bg).text_color(t.primary_fg),
                                })
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx)),
                                ),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use ferris_service::{GitOp, MergeMode, PatchDestination, PullMode};

    use super::{
        DialogKind, Opt, build, choices, ignore_choices, initial_choice, name_problem, options,
    };

    /// Enter presses what has focus: in the field it runs the op, on Cancel
    /// it cancels (it used to run the op from anywhere).
    #[gpui_kit::test]
    fn enter_presses_the_focused_button(cx: &mut gpui_kit::TestAppContext) {
        use super::{OpDialog, OpDialogEvent};
        use std::cell::RefCell;
        use std::rc::Rc;
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::actions::bind_keys(cx);
        });
        let (d, cx) = cx.add_window_view(|window, cx| {
            OpDialog::new(DialogKind::Stash { changes: 2 }, window, cx)
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&d, move |_, e: &OpDialogEvent, _| {
                sink.borrow_mut().push(e.clone())
            })
            .detach();
        });
        let focus = |cx: &mut gpui_kit::VisualTestContext, cancel: bool| {
            cx.update(|window, cx| {
                let h = if cancel {
                    d.read(cx).cancel.clone()
                } else {
                    d.read(cx).initial_focus(cx)
                };
                window.focus(&h, cx);
            });
            cx.run_until_parked();
        };
        focus(cx, true);
        cx.simulate_keystrokes("enter");
        assert_eq!(*events.borrow(), [OpDialogEvent::Cancelled]);
        // On the action button, Enter presses it.
        cx.update(|window, cx| {
            let ok = d.read(cx).ok.clone();
            window.focus(&ok, cx);
        });
        cx.simulate_keystrokes("enter");
        assert!(matches!(
            events.borrow().last(),
            Some(OpDialogEvent::Run(_))
        ));
        focus(cx, false);
        cx.simulate_keystrokes("enter");
        assert!(
            matches!(events.borrow().last(), Some(OpDialogEvent::Run(_))),
            "{:?}",
            events.borrow()
        );
    }

    fn set(opts: &mut [(Opt, String, bool)], o: Opt, v: bool) {
        for x in opts.iter_mut().filter(|x| x.0 == o) {
            x.2 = v;
        }
    }

    #[test]
    fn merge_suggests_branches_as_you_type() {
        let b: Vec<String> = [
            "main",
            "feature/login",
            "fix-logo",
            "origin/feature/login",
            "origin/main",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            super::branch_suggestions(&b, ""),
            [
                "main",
                "feature/login",
                "fix-logo",
                "origin/feature/login",
                "origin/main"
            ]
        );
        // Starting with the text first, then containing it; any case.
        assert_eq!(
            super::branch_suggestions(&b, "F"),
            ["feature/login", "fix-logo", "origin/feature/login"]
        );
        assert_eq!(
            super::branch_suggestions(&b, "log"),
            ["feature/login", "fix-logo", "origin/feature/login"]
        );
        assert!(
            super::branch_suggestions(&b, "main").is_empty(),
            "exact name"
        );
        assert!(super::branch_suggestions(&b, "zzz").is_empty());
    }

    #[test]
    fn pull_uses_the_chosen_mode() {
        let kind = DialogKind::Pull {
            branch: "main".into(),
            upstream: "origin/main".into(),
            behind: 3,
            configured: true,
        };
        assert_eq!(kind.context(), "Into main from origin/main, 3 behind");
        for (i, mode) in [
            PullMode::Configured,
            PullMode::Merge,
            PullMode::Rebase,
            PullMode::FastForwardOnly,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(build(&kind, "", &[], i), Ok(GitOp::Pull { mode }));
        }
    }

    #[test]
    fn pull_starts_on_merge_when_nothing_is_configured() {
        let pull = |configured| DialogKind::Pull {
            branch: "main".into(),
            upstream: "origin/main".into(),
            behind: 1,
            configured,
        };
        assert_eq!(initial_choice(&pull(true)), 0, "as set");
        assert_eq!(
            build(&pull(false), "", &[], initial_choice(&pull(false))),
            Ok(GitOp::Pull {
                mode: PullMode::Merge
            }),
            "git refuses a diverged pull with nothing set"
        );
    }

    #[test]
    fn push_tracks_a_new_branch_and_force_is_opt_in() {
        let new = DialogKind::Push {
            branch: "topic".into(),
            remote: "origin".into(),
            upstream: None,
            ahead: 0,
            behind: 0,
        };
        let mut opts = options(&new);
        assert_eq!(opts[0].1, "Track origin/topic");
        assert_eq!(
            build(&new, "", &opts, 0),
            Ok(GitOp::Push {
                remote: "origin".into(),
                branch: "topic".into(),
                set_upstream: true,
                tags: false,
                force: false,
                remote_branch: None,
            })
        );
        set(&mut opts, Opt::Force, true);
        set(&mut opts, Opt::Tags, true);
        assert!(matches!(
            build(&new, "", &opts, 0),
            Ok(GitOp::Push {
                force: true,
                tags: true,
                ..
            })
        ));
        let tracked = DialogKind::Push {
            branch: "main".into(),
            remote: "origin".into(),
            upstream: Some("origin/main".into()),
            ahead: 2,
            behind: 0,
        };
        assert_eq!(tracked.context(), "To origin, 2 ahead");
        let diverged = DialogKind::Push {
            branch: "main".into(),
            remote: "origin".into(),
            upstream: Some("origin/main".into()),
            ahead: 2,
            behind: 1,
        };
        assert_eq!(
            diverged.context(),
            "To origin, 2 ahead, 1 behind",
            "a plain push will be refused, so say why up front"
        );
        assert!(options(&tracked).iter().all(|o| o.0 != Opt::Track));
    }

    #[test]
    fn branch_names_are_checked_as_you_type() {
        let kind = DialogKind::Branch {
            from: "main".into(),
            at: "a1b2c3d".into(),
            existing: vec!["main".into(), "topic".into()],
            start: None,
        };
        let opts = options(&kind);
        assert_eq!(build(&kind, "  ", &opts, 0), Err(None));
        assert_eq!(
            build(&kind, "topic", &opts, 0),
            Err(Some("A branch named topic already exists".into()))
        );
        assert_eq!(
            build(&kind, "-x", &opts, 0),
            Err(Some("Names can't start with '-' or contain spaces".into()))
        );
        // Agree with git itself on the edge cases.
        for name in [
            "a..b",
            "a~1",
            "x.lock",
            "a:b",
            "end/",
            "feature/.wip",
            ".hidden",
            "foo.lock/bar",
            "a//b",
            "/a",
            "a.",
            "feature/login",
            "v1.2",
            "a@b",
            "fix/a.b",
            "x/y.lock2",
            "é/ü",
            "a/b/c",
        ] {
            let ok = std::process::Command::new("git")
                .args(["check-ref-format", &format!("refs/heads/{name}")])
                .status()
                .unwrap()
                .success();
            assert_eq!(name_problem(name, &[], "branch").is_none(), ok, "{name}");
        }
        // Valid ref names `git branch` still refuses.
        for name in ["HEAD", "@"] {
            assert!(name_problem(name, &[], "branch").is_some(), "{name}");
        }
        let existing = ["main".to_owned(), "feature".to_owned(), "fix/a".to_owned()];
        for clash in ["Main", "feature/x", "fix", "FIX"] {
            assert!(
                name_problem(clash, &existing, "branch").is_some(),
                "{clash}"
            );
        }
        for fine in ["mainline", "features", "fix-a", "fix/b"] {
            assert_eq!(name_problem(fine, &existing, "branch"), None, "{fine}");
        }
        assert_eq!(
            build(&kind, " feature/login ", &opts, 0),
            Ok(GitOp::CreateBranch {
                name: "feature/login".into(),
                start: None,
                checkout: true,
            })
        );
    }

    #[test]
    fn merge_picks_a_branch_and_a_mode() {
        let kind = DialogKind::Merge {
            into: "main".into(),
            branches: vec!["main".into(), "side".into(), "origin/dev".into()],
            preset: Some("side".into()),
        };
        assert_eq!(kind.title(), "Merge");
        assert_eq!(kind.context(), "Into main");
        assert_eq!(kind.field(), Some("Branch"));
        let opts = options(&kind);
        assert_eq!(build(&kind, "", &opts, 0), Err(None));
        assert_eq!(
            build(&kind, "main", &opts, 0),
            Err(Some("main is the branch you're on".into()))
        );
        assert_eq!(
            build(&kind, "nope", &opts, 0),
            Err(Some("No branch named nope".into()))
        );
        assert_eq!(
            build(&kind, " origin/dev ", &opts, 2),
            Ok(GitOp::Merge {
                branch: "origin/dev".into(),
                mode: MergeMode::Squash,
            })
        );
        assert_eq!(choices(&kind).unwrap().1.len(), 4);
    }

    #[test]
    fn a_tag_at_a_commit() {
        let kind = DialogKind::Tag {
            context: "From 3f2a1c9 Fix the parser".into(),
            target: "3f2a1c9aaaa".into(),
            existing: vec!["v1".into()],
        };
        assert_eq!(kind.title(), "New tag");
        assert_eq!(kind.context(), "From 3f2a1c9 Fix the parser");
        assert_eq!(kind.action(), "Create tag");
        let opts = options(&kind);
        assert!(opts.is_empty());
        assert_eq!(
            build(&kind, "v1", &opts, 0),
            Err(Some("A tag named v1 already exists".into()))
        );
        assert_eq!(
            build(&kind, " v2 ", &opts, 0),
            Ok(GitOp::CreateTag {
                name: "v2".into(),
                target: Some("3f2a1c9aaaa".into()),
                message: None,
            })
        );
        let from_commit = DialogKind::Branch {
            from: "3f2a1c9 Fix the parser".into(),
            at: String::new(),
            existing: vec![],
            start: Some("3f2a1c9aaaa".into()),
        };
        assert_eq!(from_commit.context(), "From 3f2a1c9 Fix the parser");
    }

    #[test]
    fn ignore_offers_the_file_its_extension_and_its_folder() {
        let patterns =
            |p: &str| -> Vec<String> { ignore_choices(p).into_iter().map(|c| c.1).collect() };
        assert_eq!(
            patterns("src/logs/debug.log"),
            ["/src/logs/debug.log", "*.log", "/src/logs/"]
        );
        assert_eq!(patterns("Makefile"), ["/Makefile"]);
        assert_eq!(patterns(".env"), ["/.env"], "a dotfile has no extension");
        // Glob characters and a leading # match only this file.
        assert_eq!(patterns("#a[1]*.txt")[0], "/\\#a\\[1]\\*.txt");
        let labels: Vec<String> = ignore_choices("src/a.log")
            .into_iter()
            .map(|c| c.0)
            .collect();
        assert_eq!(
            labels,
            ["This file only", "Every .log file", "Everything in src/"]
        );
    }

    #[test]
    fn ignoring_a_tracked_file_also_untracks_it() {
        let kind = |tracked| DialogKind::Ignore {
            path: "build/out.o".into(),
            tracked,
        };
        assert_eq!(
            build(&kind(true), " *.o ", &[], 1),
            Ok(GitOp::Ignore {
                pattern: "*.o".into(),
                untrack: vec!["build/out.o".into()],
            })
        );
        assert_eq!(
            build(&kind(false), "*.o", &[], 0),
            Ok(GitOp::Ignore {
                pattern: "*.o".into(),
                untrack: vec![],
            })
        );
        assert_eq!(build(&kind(false), "  ", &[], 0), Err(None));
        assert!(build(&kind(false), "# note", &[], 0).is_err());
    }

    #[test]
    fn stash_takes_message_and_options() {
        let kind = DialogKind::Stash { changes: 1 };
        assert_eq!(kind.context(), "1 changed file");
        let mut opts = options(&kind);
        set(&mut opts, Opt::KeepIndex, true);
        assert_eq!(
            build(&kind, " wip ", &opts, 0),
            Ok(GitOp::StashPush {
                message: "wip".into(),
                include_untracked: true,
                keep_index: true,
            })
        );
    }

    #[test]
    fn add_submodule_needs_a_url_and_a_free_folder_inside() {
        use super::{default_path, submodule_op};
        assert_eq!(default_path("https://github.com/org/lib.git"), "lib");
        assert_eq!(default_path("git@github.com:org/lib.git/"), "lib");
        assert_eq!(default_path("../shared"), "shared");

        let dir = ferris_testutil::TempDir::new().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("taken")).unwrap();
        std::fs::write(root.join("taken/a"), "x").unwrap();
        std::fs::create_dir_all(root.join("empty")).unwrap();
        assert_eq!(submodule_op(root, " ", ""), Err(None));
        assert_eq!(
            submodule_op(root, "https://h/org/lib.git", ""),
            Ok(GitOp::SubmoduleAdd {
                url: "https://h/org/lib.git".into(),
                path: "lib".into()
            })
        );
        assert_eq!(
            submodule_op(root, "u/x.git", "vendor/x/"),
            Ok(GitOp::SubmoduleAdd {
                url: "u/x.git".into(),
                path: "vendor/x".into()
            })
        );
        assert!(submodule_op(root, "u/x.git", "empty").is_ok());
        for bad in ["taken", "../out", "/abs", ".git/x", "a/../b"] {
            assert!(submodule_op(root, "u/x.git", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn track_with_lfs_offers_the_extension_then_the_file() {
        use super::lfs_choices;
        assert_eq!(
            lfs_choices("art/hero.psd"),
            [
                ("All .psd files".to_owned(), "*.psd".to_owned()),
                ("This file only".to_owned(), "art/hero.psd".to_owned())
            ]
        );
        assert_eq!(lfs_choices(".env").len(), 1, "no extension");
        let kind = DialogKind::LfsTrack {
            path: "art/hero.psd".into(),
        };
        assert_eq!(
            build(&kind, " *.psd ", &[], 0),
            Ok(GitOp::LfsTrack {
                pattern: "*.psd".into()
            })
        );
        assert_eq!(build(&kind, " ", &[], 0), Err(None));
    }

    #[test]
    fn apply_patch_offers_am_only_for_mail() {
        let kind = |mail| DialogKind::ApplyPatch {
            file: "/p/fix.patch".into(),
            mail,
        };
        assert_eq!(initial_choice(&kind(true)), 2, "mail starts on As commits");
        assert_eq!(initial_choice(&kind(false)), 0);
        assert_eq!(
            build(&kind(false), "", &[], 1),
            Ok(GitOp::ApplyPatchFile {
                file: "/p/fix.patch".into(),
                to: PatchDestination::Staged
            })
        );
        assert!(matches!(build(&kind(false), "", &[], 2), Err(Some(_))));
        assert!(build(&kind(true), "", &[], 2).is_ok());
    }

    #[test]
    fn git_flow_starts_and_finishes_with_the_configured_names() {
        use ferris_core::{FlowConfig, FlowKind};
        use ferris_service::GitOp;

        let mut config = FlowConfig::new("main", "develop");
        config.version_tag = "v".into();
        let existing = vec![
            "main".to_owned(),
            "develop".to_owned(),
            "feature/a".to_owned(),
        ];
        let kind = |current: &str| DialogKind::Flow {
            config: config.clone(),
            current: Some(current.to_owned()),
            existing: existing.clone(),
        };
        // On develop: three ways to start, none to finish.
        let on_develop = kind("develop");
        assert_eq!(choices(&on_develop).unwrap().1.len(), 3);
        assert_eq!(initial_choice(&on_develop), 0);
        assert_eq!(
            build(&on_develop, "login", &[], 0),
            Ok(GitOp::FlowStart {
                kind: FlowKind::Feature,
                branch: "feature/login".into(),
                base: "develop".into(),
            })
        );
        assert_eq!(
            build(&on_develop, "1.0.1", &[], 2),
            Ok(GitOp::FlowStart {
                kind: FlowKind::Hotfix,
                branch: "hotfix/1.0.1".into(),
                base: "main".into(),
            })
        );
        assert_eq!(build(&on_develop, " ", &[], 0), Err(None));
        assert!(build(&on_develop, "a", &[], 0).is_err(), "feature/a exists");
        // On a release branch, Finish is offered and picked; it tags.
        let on_release = kind("release/2.0");
        assert_eq!(choices(&on_release).unwrap().1[3], "Finish release/2.0");
        assert_eq!(initial_choice(&on_release), 3);
        assert_eq!(on_release.action_for(3), "Finish");
        assert_eq!(
            build(&on_release, "", &[], 3),
            Ok(GitOp::FlowFinish {
                kind: FlowKind::Release,
                branch: "release/2.0".into(),
                production: "main".into(),
                development: "develop".into(),
                tag: Some("v2.0".into()),
            })
        );
    }

    #[test]
    fn git_flow_set_up_needs_two_different_branches() {
        use super::flow_init_op;
        let branches = vec!["main".to_owned()];
        assert_eq!(flow_init_op(&branches, "main", ""), Err(None));
        assert!(
            flow_init_op(&branches, "trunk", "develop").is_err(),
            "no trunk"
        );
        assert!(flow_init_op(&branches, "main", "main").is_err());
        assert!(flow_init_op(&branches, "main", "dev elop").is_err());
        assert!(
            flow_init_op(&branches, "main", "develop").is_ok(),
            "made if missing"
        );
    }

    #[test]
    fn worktrees_take_a_branch_and_default_beside_the_repo() {
        use super::worktree_op;
        use ferris_service::GitOp;
        let dir = ferris_testutil::TempDir::new().unwrap();
        let repo = dir.path().join("app");
        std::fs::create_dir_all(dir.path().join("taken/x")).unwrap();
        let branches = vec!["main".to_owned(), "topic".to_owned()];
        let out = vec!["main".to_owned()];
        assert_eq!(worktree_op(&repo, &branches, &out, " ", ""), Err(None));
        assert!(
            worktree_op(&repo, &branches, &out, "main", "").is_err(),
            "checked out"
        );
        assert_eq!(
            worktree_op(&repo, &branches, &out, "topic", ""),
            Ok(GitOp::WorktreeAdd {
                path: dir.path().join("app-topic"),
                branch: "topic".into(),
                new_branch: false,
            })
        );
        assert_eq!(
            worktree_op(&repo, &branches, &out, "feature/x", "elsewhere"),
            Ok(GitOp::WorktreeAdd {
                path: dir.path().join("elsewhere"),
                branch: "feature/x".into(),
                new_branch: true,
            })
        );
        assert!(worktree_op(&repo, &branches, &out, "topic", "taken").is_err());
        assert!(worktree_op(&repo, &branches, &out, "bad name", "").is_err());
    }
}
