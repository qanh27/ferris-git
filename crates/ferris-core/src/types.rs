use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::Oid;

/// Seconds since the Unix epoch plus the author's UTC offset in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Time {
    pub seconds: i64,
    pub offset: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Signature {
    pub name: String,
    pub email: String,
    pub time: Time,
}

/// What the history list needs for one row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitSummary {
    pub id: Oid,
    pub parents: SmallVec<[Oid; 2]>,
    pub author: Signature,
    pub committer: Signature,
    /// First line of the message.
    pub summary: String,
}

/// Where a submodule's checkout stands against the commit the repository
/// records for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmoduleState {
    /// Listed in .gitmodules but never cloned here.
    NotInitialized,
    /// Checked out at the recorded commit.
    UpToDate,
    /// Checked out at another commit (moved inside it, or the repository
    /// moved the record and it wasn't updated).
    Moved,
    /// The record itself is in a merge conflict.
    Conflicted,
}

impl SubmoduleState {
    /// The sidebar note; none when up to date.
    pub fn note(self) -> Option<&'static str> {
        match self {
            SubmoduleState::NotInitialized => Some("not initialized"),
            SubmoduleState::UpToDate => None,
            SubmoduleState::Moved => Some("moved"),
            SubmoduleState::Conflicted => Some("conflict"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleInfo {
    /// Relative to the repository's work tree.
    pub path: std::path::PathBuf,
    /// The checked-out commit, or the recorded one when not initialized.
    pub commit: Oid,
    pub state: SubmoduleState,
}

/// A work tree of the repository, from `git worktree list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeInfo {
    pub path: std::path::PathBuf,
    /// `None` for a bare repository's entry.
    pub head: Option<Oid>,
    /// The branch checked out; `None` when detached.
    pub branch: Option<String>,
    /// The first, original work tree: it can't be removed.
    pub is_main: bool,
    /// The one this window has open.
    pub is_current: bool,
    pub locked: bool,
    /// Its folder is gone: `worktree prune` will forget it.
    pub prunable: bool,
}

/// Conflict marker length for the built-in merge: long enough that no real
/// line starts like a marker.
pub const MERGE_MARKER_SIZE: usize = 31;

/// A stretch of a conflicted file, as the built-in merge shows it. Text
/// keeps its line endings. `mine` is git's "ours" (stage 2), `theirs`
/// stage 3; during a rebase the app swaps the labels, not the data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeRegion {
    /// The same on both sides (or merged cleanly).
    Same(String),
    Conflict {
        mine: String,
        base: String,
        theirs: String,
    },
}

/// The identity settings a repository can override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityKey {
    Name,
    Email,
}

impl IdentityKey {
    pub fn config_key(self) -> &'static str {
        match self {
            IdentityKey::Name => "user.name",
            IdentityKey::Email => "user.email",
        }
    }
}

/// What Repository Settings shows: remotes, and who commits here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoSettings {
    /// Name and fetch URL, in config order. URLs are as configured (they
    /// may hold a token): redact before showing.
    pub remotes: Vec<(String, String)>,
    /// Set in this repository's own config.
    pub name: Option<String>,
    pub email: Option<String>,
    /// What applies without them (global or system config).
    pub inherited_name: Option<String>,
    pub inherited_email: Option<String>,
    /// Patterns the top-level .gitattributes sends through LFS.
    pub lfs_patterns: Vec<String>,
}

/// A commit an interactive rebase would replay, with its whole message
/// (to start a reword from).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseCommit {
    pub summary: CommitSummary,
    pub message: String,
}

impl CommitSummary {
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }
}

/// Full detail for the selected commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitDetail {
    pub summary: CommitSummary,
    pub message: String,
    pub changes: Vec<FileChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: PathBuf,
    pub status: ChangeKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed { from: PathBuf },
    Copied { from: PathBuf },
    TypeChanged,
}

/// One commit in a file's history: what it did to the file, and the file's
/// path in it (which changes across renames).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCommit {
    pub summary: CommitSummary,
    pub path: PathBuf,
    pub change: ChangeKind,
}

/// What a history search matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SearchMode {
    /// The commit message contains the text (any case).
    Message,
    /// The author's name or email contains the text (any case).
    Author,
    /// A commit id, or a prefix of one.
    Commit,
    /// The commit changed a path matching the text (`src/`, `*.rs`).
    Path,
    /// The commit added or removed the text in a file (`log -S`).
    Content,
}

/// Who last changed each line of a file (`git blame`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blame {
    /// Each commit once, in the order first seen.
    pub commits: Vec<BlameCommit>,
    pub lines: Vec<BlameLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlameCommit {
    /// All zeros for lines not committed yet.
    pub id: Oid,
    pub author: Signature,
    pub summary: String,
    /// The file's path in this commit.
    pub path: PathBuf,
    /// The commit before this one that had the file, and its path there:
    /// where "blame the previous revision" goes. `None` where the file began.
    pub previous: Option<(Oid, PathBuf)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlameLine {
    /// Index into `Blame::commits`.
    pub commit: usize,
    /// 1-based, in the blamed version.
    pub line: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RefKind {
    LocalBranch,
    RemoteBranch { remote: String },
    Tag,
    Stash,
    Head,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upstream {
    /// Full name, e.g. `refs/remotes/origin/main`.
    pub name: String,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefInfo {
    /// Full name, e.g. `refs/heads/main`.
    pub name: String,
    /// Name to show, e.g. `main`, `origin/main`, `v1.0`.
    pub short_name: String,
    pub kind: RefKind,
    /// Peeled commit id (annotated tags point at their commit).
    pub target: Oid,
    pub upstream: Option<Upstream>,
    /// A local branch, other than the checked-out one, whose tip is reachable
    /// from HEAD (`git branch --merged`).
    #[serde(default)]
    pub merged: bool,
}

/// One stash entry, newest first: `index` 0 is `stash@{0}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StashInfo {
    pub index: usize,
    /// The reflog message, e.g. "On main: WIP on main".
    pub message: String,
    pub target: Oid,
}

/// Where HEAD points.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Head {
    Branch {
        name: String,
        target: Oid,
    },
    /// A branch with no commits yet (fresh repo).
    Unborn {
        name: String,
    },
    Detached {
        target: Oid,
    },
}

/// State of one side (index or worktree) of a status entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileState {
    Unmodified,
    Modified,
    Added,
    Deleted,
    Renamed,
    TypeChanged,
    Untracked,
    Conflicted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusEntry {
    pub path: PathBuf,
    pub index: FileState,
    pub worktree: FileState,
    pub renamed_from: Option<PathBuf>,
    /// How a conflicted file conflicts; `None` for every other file.
    #[serde(default)]
    pub conflict: Option<ConflictKind>,
}

/// What each side did to a conflicted file, as `git status` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictKind {
    BothModified,
    BothAdded,
    BothDeleted,
    AddedByUs,
    AddedByThem,
    DeletedByUs,
    DeletedByThem,
}

impl ConflictKind {
    /// From porcelain's two-letter code (`UU`, `AA`, `DD`, `AU`, `UA`, `DU`, `UD`).
    pub fn from_code(xy: &[u8]) -> Option<ConflictKind> {
        Some(match xy {
            b"UU" => ConflictKind::BothModified,
            b"AA" => ConflictKind::BothAdded,
            b"DD" => ConflictKind::BothDeleted,
            b"AU" => ConflictKind::AddedByUs,
            b"UA" => ConflictKind::AddedByThem,
            b"DU" => ConflictKind::DeletedByUs,
            b"UD" => ConflictKind::DeletedByThem,
            _ => return None,
        })
    }

    /// As `git status` writes it: "both modified", "deleted by them".
    pub fn label(self) -> &'static str {
        match self {
            ConflictKind::BothModified => "both modified",
            ConflictKind::BothAdded => "both added",
            ConflictKind::BothDeleted => "both deleted",
            ConflictKind::AddedByUs => "added by us",
            ConflictKind::AddedByThem => "added by them",
            ConflictKind::DeletedByUs => "deleted by us",
            ConflictKind::DeletedByThem => "deleted by them",
        }
    }
}

/// An in-progress multi-step operation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepoState {
    #[default]
    Clean,
    Merging,
    Rebasing {
        step: u32,
        total: u32,
    },
    CherryPicking,
    Reverting,
    Bisecting,
    ApplyingMailbox,
}

/// A file's content saved to the object database before a discard, so the
/// discard can be undone byte for byte.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backup {
    /// Relative to the working tree.
    pub path: PathBuf,
    /// The saved bytes, as an unreachable blob (kept until `git gc` prunes
    /// unreachable objects, two weeks by default).
    pub blob: Oid,
    pub executable: bool,
    /// Seconds since the Unix epoch.
    pub saved_at: u64,
    /// What was done, as the op describes it ("Discard changes to a.txt").
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(hex: &str) -> Oid {
        Oid::from_hex(hex.as_bytes()).unwrap_or_else(|_| Oid::null(gix_hash::Kind::Sha1))
    }

    fn sig() -> Signature {
        Signature {
            name: "A".into(),
            email: "a@x.invalid".into(),
            time: Time {
                seconds: 1_767_225_600,
                offset: 3600,
            },
        }
    }

    fn round_trip<T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug>(v: &T) {
        let json = serde_json::to_string(v).unwrap_or_default();
        let back: Option<T> = serde_json::from_str(&json).ok();
        assert_eq!(back.as_ref(), Some(v), "round trip failed: {json}");
    }

    #[test]
    fn types_round_trip_through_serde() {
        let a = oid("1111111111111111111111111111111111111111");
        let b = oid("2222222222222222222222222222222222222222");
        let summary = CommitSummary {
            id: a,
            parents: SmallVec::from_slice(&[b]),
            author: sig(),
            committer: sig(),
            summary: "Add askpass helper".into(),
        };
        round_trip(&summary);
        round_trip(&CommitDetail {
            summary: summary.clone(),
            message: "Add askpass helper\n\nBody".into(),
            changes: vec![FileChange {
                path: "a.rs".into(),
                status: ChangeKind::Renamed {
                    from: "b.rs".into(),
                },
            }],
        });
        round_trip(&RefInfo {
            name: "refs/remotes/origin/main".into(),
            short_name: "origin/main".into(),
            kind: RefKind::RemoteBranch {
                remote: "origin".into(),
            },
            target: a,
            upstream: Some(Upstream {
                name: "x".into(),
                ahead: 2,
                behind: 1,
            }),
            merged: false,
        });
        round_trip(&Head::Detached { target: a });
        round_trip(&Head::Unborn {
            name: "main".into(),
        });
        round_trip(&RepoState::Rebasing { step: 2, total: 5 });
        round_trip(&StatusEntry {
            path: "src/new.rs".into(),
            index: FileState::Renamed,
            worktree: FileState::Modified,
            renamed_from: Some("src/old.rs".into()),
            conflict: None,
        });
        round_trip(&Head::Unborn {
            name: "main".into(),
        });
        round_trip(&StatusEntry {
            path: "f".into(),
            index: FileState::Added,
            worktree: FileState::Modified,
            renamed_from: None,
            conflict: Some(ConflictKind::DeletedByUs),
        });
        round_trip(&RepoState::Rebasing { step: 2, total: 5 });
    }

    #[test]
    fn merge_detection() {
        let a = oid("1111111111111111111111111111111111111111");
        let mut s = CommitSummary {
            id: a,
            parents: SmallVec::new(),
            author: sig(),
            committer: sig(),
            summary: String::new(),
        };
        assert!(!s.is_merge());
        s.parents = SmallVec::from_slice(&[a, a]);
        assert!(s.is_merge());
    }
}

/// A stage of a network or checkout job, as git reports it with `--progress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    Enumerating,
    Counting,
    Compressing,
    Receiving,
    Writing,
    Resolving,
    /// Writing the working tree after a clone or checkout.
    Updating,
}

impl Phase {
    /// What the status bar says, for example "Receiving objects".
    pub fn label(self) -> &'static str {
        match self {
            Phase::Enumerating => "Enumerating objects",
            Phase::Counting => "Counting objects",
            Phase::Compressing => "Compressing objects",
            Phase::Receiving => "Receiving objects",
            Phase::Writing => "Writing objects",
            Phase::Resolving => "Resolving deltas",
            Phase::Updating => "Updating files",
        }
    }
}

/// One progress report from git.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    /// Reported by the other side (`remote:` lines).
    pub remote: bool,
    pub done: u64,
    /// `None` when git gives only a count ("Enumerating objects: 810").
    pub total: Option<u64>,
    /// The phase's last report.
    pub finished: bool,
}

impl Progress {
    /// 0.0 to 1.0, when there is a total.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.filter(|t| *t > 0)?;
        Some((self.done as f64 / total as f64).min(1.0) as f32)
    }
}

/// A git-flow branch kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlowKind {
    Feature,
    Release,
    Hotfix,
}

impl FlowKind {
    pub const ALL: [FlowKind; 3] = [FlowKind::Feature, FlowKind::Release, FlowKind::Hotfix];

    pub fn noun(self) -> &'static str {
        match self {
            FlowKind::Feature => "feature",
            FlowKind::Release => "release",
            FlowKind::Hotfix => "hotfix",
        }
    }

    /// Finishing it also merges into the production branch and tags it.
    pub fn releases(self) -> bool {
        self != FlowKind::Feature
    }
}

/// A repository's git-flow set-up, from `gitflow.*` config as the git-flow
/// tool writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowConfig {
    pub production: String,
    pub development: String,
    pub feature: String,
    pub release: String,
    pub hotfix: String,
    /// Put before a release's name to make its tag (often empty or `v`).
    pub version_tag: String,
}

impl FlowConfig {
    /// git-flow's defaults on `production` and `development`.
    pub fn new(production: &str, development: &str) -> Self {
        Self {
            production: production.to_owned(),
            development: development.to_owned(),
            feature: "feature/".to_owned(),
            release: "release/".to_owned(),
            hotfix: "hotfix/".to_owned(),
            version_tag: String::new(),
        }
    }

    pub fn prefix(&self, kind: FlowKind) -> &str {
        match kind {
            FlowKind::Feature => &self.feature,
            FlowKind::Release => &self.release,
            FlowKind::Hotfix => &self.hotfix,
        }
    }

    /// Where a branch of `kind` starts.
    pub fn base(&self, kind: FlowKind) -> &str {
        match kind {
            FlowKind::Hotfix => &self.production,
            FlowKind::Feature | FlowKind::Release => &self.development,
        }
    }

    /// The kind and name of a flow branch, e.g. `feature/login` →
    /// (Feature, `login`).
    pub fn kind_of<'a>(&self, branch: &'a str) -> Option<(FlowKind, &'a str)> {
        FlowKind::ALL.into_iter().find_map(|kind| {
            let prefix = self.prefix(kind);
            branch
                .strip_prefix(prefix)
                .filter(|name| !prefix.is_empty() && !name.is_empty())
                .map(|name| (kind, name))
        })
    }
}

/// A hosting service an account can sign in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Hosting {
    #[serde(rename = "github")]
    GitHub,
    #[serde(rename = "bitbucket")]
    Bitbucket,
}

impl Hosting {
    pub const ALL: [Hosting; 2] = [Hosting::GitHub, Hosting::Bitbucket];

    pub fn label(self) -> &'static str {
        match self {
            Hosting::GitHub => "GitHub",
            Hosting::Bitbucket => "Bitbucket",
        }
    }

    /// Where git sends HTTPS logins, and where a token is filed.
    pub fn git_url(self) -> &'static str {
        match self {
            Hosting::GitHub => "https://github.com",
            Hosting::Bitbucket => "https://bitbucket.org",
        }
    }

    pub fn api(self) -> &'static str {
        match self {
            Hosting::GitHub => "https://api.github.com",
            Hosting::Bitbucket => "https://api.bitbucket.org/2.0",
        }
    }
}

/// A signed-in account; its token is in the Keychain, not here.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Account {
    pub hosting: Hosting,
    pub username: String,
}

/// A file locked on the LFS server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LfsLock {
    pub id: String,
    pub path: std::path::PathBuf,
    pub owner: String,
    /// As the server sent it (RFC 3339).
    pub locked_at: String,
}

/// Split a remote branch's short name (`team/x/feat`) into its remote and
/// branch, by the longest remote it starts with: a remote's name may hold
/// `/` (`team/x`), so the first slash isn't always the split. With no
/// remote matching, the first slash is used.
pub fn split_remote_branch<'a, S: AsRef<str>>(
    name: &'a str,
    remotes: &[S],
) -> Option<(&'a str, &'a str)> {
    remotes
        .iter()
        .map(AsRef::as_ref)
        .filter(|r| {
            name.strip_prefix(*r)
                .and_then(|rest| rest.strip_prefix('/'))
                .is_some_and(|b| !b.is_empty())
        })
        .max_by_key(|r| r.len())
        .map(|r| (&name[..r.len()], &name[r.len() + 1..]))
        .or_else(|| name.split_once('/'))
}

#[cfg(test)]
mod split_remote_tests {
    use super::split_remote_branch;

    #[test]
    fn the_longest_remote_wins() {
        let remotes = ["origin", "team", "team/x"];
        assert_eq!(
            split_remote_branch("team/x/feat", &remotes),
            Some(("team/x", "feat"))
        );
        assert_eq!(
            split_remote_branch("team/y/feat", &remotes),
            Some(("team", "y/feat"))
        );
        assert_eq!(
            split_remote_branch("origin/a/b", &remotes),
            Some(("origin", "a/b"))
        );
        assert_eq!(split_remote_branch("gone/a", &remotes), Some(("gone", "a")));
        assert_eq!(split_remote_branch("plain", &remotes), None);
    }
}
