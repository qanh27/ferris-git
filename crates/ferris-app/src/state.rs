//! What survives a restart: open tabs, the active tab, recent repositories and
//! recently discarded files, kept in `state.json` under the app's Application
//! Support folder.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use ferris_core::Backup;
use serde::{Deserialize, Serialize};

/// Most recent repositories remembered.
pub const MAX_RECENTS: usize = 15;
/// Most recent discard backups remembered, across repositories.
pub const MAX_DISCARDED: usize = 50;
/// Most recent commit messages remembered, across repositories.
pub const MAX_MESSAGES: usize = 20;

/// A backup, and the repository it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discarded {
    pub repo: PathBuf,
    pub backup: Backup,
}

/// A named group of bookmarked repositories, on the start page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookmarkGroup {
    pub name: String,
    pub repos: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    /// Open repository tabs, in tab order.
    pub tabs: Vec<PathBuf>,
    /// Index into `tabs`.
    pub active: usize,
    /// Most recent first.
    pub recents: Vec<PathBuf>,
    /// "Recently discarded": newest first, so a discard can be undone.
    pub discarded: Vec<Discarded>,
    /// Commit messages, newest first, for the commit form's Recent list.
    pub messages: Vec<String>,
    /// Bookmarked repositories, in groups, in the order shown.
    pub groups: Vec<BookmarkGroup>,
    /// Issue-tracker link rules, by repository work tree. Kept here, not in
    /// the repository's config, so setting them never writes to it.
    pub issue_links: std::collections::BTreeMap<PathBuf, Vec<crate::issue_links::IssueLink>>,
}

/// `path`'s name or full path contains `query`, ignoring case. An empty
/// query matches everything.
pub fn matches(path: &Path, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty() || path.to_string_lossy().to_lowercase().contains(&query)
}

impl AppState {
    /// Move `path` to the front of the recents.
    pub fn touch_recent(&mut self, path: &Path) {
        self.recents.retain(|p| p != path);
        self.recents.insert(0, path.to_path_buf());
        self.recents.truncate(MAX_RECENTS);
    }

    /// Remember a commit message, newest first, once each.
    pub fn record_message(&mut self, message: &str) {
        let message = message.trim();
        if message.is_empty() {
            return;
        }
        self.messages.retain(|m| m != message);
        self.messages.insert(0, message.to_owned());
        self.messages.truncate(MAX_MESSAGES);
    }

    /// Remember backups made in `repo`, newest first, dropping the oldest.
    pub fn record_discarded(&mut self, repo: &Path, backups: &[Backup]) {
        let new = backups.iter().map(|b| Discarded {
            repo: repo.to_path_buf(),
            backup: b.clone(),
        });
        self.discarded.splice(0..0, new);
        // Never drop part of the discard just made: it is the one most
        // likely to be wanted back.
        self.discarded.truncate(MAX_DISCARDED.max(backups.len()));
    }

    /// Drop a backup that was put back.
    pub fn forget_discarded(&mut self, repo: &Path, backup: &Backup) {
        if let Some(ix) = self
            .discarded
            .iter()
            .position(|d| d.repo == repo && d.backup == *backup)
        {
            self.discarded.remove(ix);
        }
    }

    pub fn is_bookmarked(&self, path: &Path) -> bool {
        self.groups
            .iter()
            .any(|g| g.repos.iter().any(|p| p == path))
    }

    /// Bookmark `path` in the first group, made as "Bookmarks" if there is none.
    pub fn bookmark(&mut self, path: &Path) {
        if self.is_bookmarked(path) {
            return;
        }
        if self.groups.is_empty() {
            self.groups.push(BookmarkGroup {
                name: "Bookmarks".to_owned(),
                repos: Vec::new(),
            });
        }
        self.groups[0].repos.push(path.to_path_buf());
    }

    pub fn unbookmark(&mut self, path: &Path) {
        for g in &mut self.groups {
            g.repos.retain(|p| p != path);
        }
    }

    /// `base`, or `base 2`, `base 3`… whichever no group has.
    fn free_name(&self, base: &str) -> String {
        let taken = |n: &str| self.groups.iter().any(|g| g.name == n);
        if !taken(base) {
            return base.to_owned();
        }
        (2..)
            .map(|i| format!("{base} {i}"))
            .find(|n| !taken(n))
            .unwrap_or_else(|| base.to_owned())
    }

    /// Add an empty group named `base` (or a free variant); its index.
    pub fn add_group(&mut self, base: &str) -> usize {
        let name = self.free_name(base);
        self.groups.push(BookmarkGroup {
            name,
            repos: Vec::new(),
        });
        self.groups.len() - 1
    }

    /// Rename group `ix`. Refused (false) when empty or another group's name.
    pub fn rename_group(&mut self, ix: usize, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty()
            || self
                .groups
                .iter()
                .enumerate()
                .any(|(i, g)| i != ix && g.name == name)
        {
            return false;
        }
        match self.groups.get_mut(ix) {
            Some(g) => {
                g.name = name.to_owned();
                true
            }
            None => false,
        }
    }

    pub fn remove_group(&mut self, ix: usize) {
        if ix < self.groups.len() {
            self.groups.remove(ix);
        }
    }

    /// Move a bookmark to the end of group `to`.
    pub fn move_bookmark(&mut self, path: &Path, to: usize) {
        if to >= self.groups.len() || !self.is_bookmarked(path) {
            return;
        }
        self.unbookmark(path);
        self.groups[to].repos.push(path.to_path_buf());
    }

    /// A new group named after `folder` holding `found`, less any already
    /// bookmarked. The number added.
    pub fn add_scanned(&mut self, folder: &str, found: &[PathBuf]) -> usize {
        let new: Vec<PathBuf> = found
            .iter()
            .filter(|p| !self.is_bookmarked(p))
            .cloned()
            .collect();
        if new.is_empty() {
            return 0;
        }
        let ix = self.add_group(folder);
        let n = new.len();
        self.groups[ix].repos = new;
        n
    }

    /// Point a recent entry and any bookmark somewhere else (after
    /// "Locate…").
    pub fn relocate(&mut self, from: &Path, to: &Path) {
        if let Some(p) = self.recents.iter_mut().find(|p| *p == from) {
            *p = to.to_path_buf();
        }
        for group in &mut self.groups {
            for p in group.repos.iter_mut().filter(|p| *p == from) {
                *p = to.to_path_buf();
            }
            // Already bookmarked there too: once is enough.
            let mut seen = std::collections::HashSet::new();
            group.repos.retain(|p| seen.insert(p.clone()));
        }
        self.touch_recent(to);
    }

    /// Keep `path` among the recents without moving it to the front: a
    /// tab that didn't reopen (a drive not mounted yet) stays findable.
    pub fn keep_recent(&mut self, path: &Path) {
        if !self.recents.iter().any(|p| p == path) {
            self.recents.push(path.to_path_buf());
            if self.recents.len() > MAX_RECENTS {
                // Make room by dropping the oldest other entry.
                self.recents.remove(MAX_RECENTS - 1);
            }
        }
    }
}

/// Where the state lives. `FERRIS_STATE_DIR` overrides it. Snapshot builds
/// keep state in memory unless that is set, so checks never touch the real file.
pub fn default_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FERRIS_STATE_DIR") {
        return Some(PathBuf::from(dir).join("state.json"));
    }
    if cfg!(feature = "snapshot") {
        return None;
    }
    directories::ProjectDirs::from("", "", "ferris-git").map(|d| d.data_dir().join("state.json"))
}

/// A missing or unreadable file gives the default state; a broken one is
/// moved aside (`state.json.bad-<secs>`) and logged, so the app still starts.
pub fn load(path: &Path) -> AppState {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            set_aside(path, &err.to_string());
            AppState::default()
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => AppState::default(),
        // There but unreadable (permissions, a disk error): set aside too,
        // or the next save would replace it.
        Err(err) => {
            set_aside(path, &err.to_string());
            AppState::default()
        }
    }
}

/// Keep a state file that couldn't be read for recovery: the next save
/// would overwrite it with defaults, losing bookmarks and the
/// discarded-files index.
fn set_aside(path: &Path, why: &str) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let aside = path.with_extension(format!("json.bad-{secs}"));
    match std::fs::rename(path, &aside) {
        Ok(()) => tracing::warn!(
            "{} couldn't be read ({why}); kept it as {}",
            path.display(),
            aside.display()
        ),
        Err(e) => tracing::warn!("{} couldn't be read ({why}) or moved ({e})", path.display()),
    }
}

/// Write via a temporary file and a rename, so a crash never leaves half a file.
pub fn save(path: &Path, state: &AppState) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Per process: two copies of the app saving at once would otherwise
    // write one temporary file, and the rename could land half of it.
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(state)?)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::{AppState, MAX_DISCARDED, MAX_MESSAGES, MAX_RECENTS, load, matches, save};
    use ferris_core::{Backup, Oid};
    use std::path::PathBuf;

    /// A read that fails for another reason than a missing file (here a
    /// folder in its place; permissions or a disk error alike) sets it aside
    /// too, so the next save can't replace it.
    #[test]
    fn a_state_file_that_cant_be_read_is_kept_aside() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        let path = dir.path().join("state.json");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("inside"), "kept").unwrap();
        assert_eq!(load(&path), AppState::default());
        assert!(!path.exists(), "moved aside");
        save(&path, &AppState::default()).unwrap();
        let aside: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("state.json.bad-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert!(aside[0].path().join("inside").exists());
        // A missing file is simply a first run.
        assert_eq!(load(&dir.path().join("none.json")), AppState::default());
    }

    #[test]
    fn an_unreadable_file_is_kept_aside_not_overwritten() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(load(&path), AppState::default());
        assert!(!path.exists(), "moved aside");
        let kept: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].starts_with("state.json.bad-"), "{kept:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join(&kept[0])).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn bookmarks_live_in_groups_once_each() {
        let mut s = AppState::default();
        let (a, b) = (PathBuf::from("/code/a"), PathBuf::from("/code/b"));
        s.bookmark(&a);
        s.bookmark(&a);
        assert_eq!(s.groups.len(), 1);
        assert_eq!(s.groups[0].name, "Bookmarks");
        assert_eq!(s.groups[0].repos, std::slice::from_ref(&a), "once");
        let work = s.add_group("New group");
        assert_eq!(s.add_group("New group"), 2);
        assert_eq!(s.groups[2].name, "New group 2");
        assert!(s.rename_group(work, " Work "));
        assert_eq!(s.groups[work].name, "Work");
        assert!(!s.rename_group(work, "Bookmarks"), "taken");
        assert!(!s.rename_group(work, "  "), "empty");
        s.move_bookmark(&a, work);
        assert!(s.groups[0].repos.is_empty());
        assert_eq!(s.groups[work].repos, std::slice::from_ref(&a));
        s.move_bookmark(&b, work);
        assert!(!s.is_bookmarked(&b), "only bookmarks move");
        assert_eq!(s.add_scanned("code", &[a.clone(), b.clone()]), 1);
        assert_eq!(s.groups.last().unwrap().name, "code");
        assert_eq!(s.groups.last().unwrap().repos, std::slice::from_ref(&b));
        assert_eq!(
            s.add_scanned("code", &[a.clone(), b.clone()]),
            0,
            "all known"
        );
        s.remove_group(work);
        assert!(!s.is_bookmarked(&a));
        s.unbookmark(&b);
        assert!(!s.is_bookmarked(&b));
    }

    #[test]
    fn the_filter_matches_name_or_path() {
        let p = PathBuf::from("/Users/me/Code/Ferris-Git");
        assert!(matches(&p, ""));
        assert!(matches(&p, "ferris"));
        assert!(matches(&p, "code/fer"));
        assert!(!matches(&p, "zed"));
    }

    #[test]
    fn old_state_files_load_without_groups() {
        let s: AppState = serde_json::from_str(r#"{"recents":["/a"]}"#).unwrap();
        assert!(s.groups.is_empty());
        assert_eq!(s.recents, [PathBuf::from("/a")]);
    }

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ferris-state-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("nested").join("state.json")
    }

    #[test]
    fn saves_and_loads_round_trip() {
        let path = temp();
        assert_eq!(load(&path), AppState::default(), "missing file");
        let state = AppState {
            tabs: vec!["/a".into(), "/b".into()],
            active: 1,
            recents: vec!["/b".into(), "/a".into()],
            discarded: Vec::new(),
            messages: vec!["Fix it".into()],
            groups: vec![super::BookmarkGroup {
                name: "Work".into(),
                repos: vec!["/a".into()],
            }],
            issue_links: [(
                "/a".into(),
                vec![crate::issue_links::IssueLink {
                    pattern: r"#(\d+)".into(),
                    url: "https://example.com/issues/$1".into(),
                }],
            )]
            .into(),
        };
        save(&path, &state).unwrap();
        assert_eq!(load(&path), state);
        assert!(!path.with_extension("json.tmp").exists());
        std::fs::write(&path, b"{ not json").unwrap();
        assert_eq!(load(&path), AppState::default(), "broken file");
        std::fs::write(&path, br#"{"tabs":["/x"]}"#).unwrap();
        assert_eq!(
            load(&path).tabs,
            vec![PathBuf::from("/x")],
            "missing fields default"
        );
    }

    #[test]
    fn recents_are_most_recent_first_deduped_and_capped() {
        let mut s = AppState::default();
        for i in 0..20 {
            s.touch_recent(&PathBuf::from(format!("/r{i}")));
        }
        assert_eq!(s.recents.len(), MAX_RECENTS);
        assert_eq!(s.recents[0], PathBuf::from("/r19"));
        s.touch_recent(&PathBuf::from("/r10"));
        assert_eq!(s.recents[0], PathBuf::from("/r10"));
        assert_eq!(
            s.recents
                .iter()
                .filter(|p| p.as_path() == std::path::Path::new("/r10"))
                .count(),
            1
        );
        s.relocate(&PathBuf::from("/r12"), &PathBuf::from("/moved"));
        assert_eq!(s.recents[0], PathBuf::from("/moved"));
        assert!(!s.recents.contains(&PathBuf::from("/r12")));
    }

    fn backup(n: u8) -> Backup {
        Backup {
            path: format!("f{n}.txt").into(),
            blob: Oid::from_bytes_or_panic(&[n; 20]),
            executable: false,
            saved_at: u64::from(n),
            reason: "Discard changes".into(),
        }
    }

    #[test]
    fn messages_are_newest_first_once_each_and_capped() {
        let mut s = AppState::default();
        s.record_message("Fix it\n");
        s.record_message("  ");
        s.record_message("Add it");
        s.record_message("Fix it");
        assert_eq!(s.messages, ["Fix it", "Add it"]);
        for i in 0..30 {
            s.record_message(&format!("m{i}"));
        }
        assert_eq!(s.messages.len(), MAX_MESSAGES);
        assert_eq!(s.messages[0], "m29");
    }

    #[test]
    fn discarded_files_are_newest_first_capped_and_saved() {
        let mut s = AppState::default();
        s.record_discarded(&PathBuf::from("/repo"), &[backup(1), backup(2)]);
        s.record_discarded(&PathBuf::from("/other"), &[backup(3)]);
        let order: Vec<_> = s.discarded.iter().map(|d| d.backup.saved_at).collect();
        assert_eq!(order, [3, 1, 2], "newest call first, in its own order");
        assert_eq!(s.discarded[0].repo, PathBuf::from("/other"));
        for i in 0..60 {
            s.record_discarded(&PathBuf::from("/repo"), &[backup(i)]);
        }
        assert_eq!(s.discarded.len(), MAX_DISCARDED);
        assert_eq!(s.discarded[0].backup.saved_at, 59);
        let big: Vec<_> = (100..100 + MAX_DISCARDED as u8 + 10).map(backup).collect();
        let mut b = s.clone();
        b.record_discarded(&PathBuf::from("/repo"), &big);
        assert_eq!(
            b.discarded.len(),
            big.len(),
            "a large discard keeps all of itself"
        );

        let path = temp();
        save(&path, &s).unwrap();
        assert_eq!(load(&path), s, "kept in state.json");

        let restored = s.discarded[1].backup.clone();
        s.forget_discarded(&PathBuf::from("/elsewhere"), &restored);
        assert_eq!(s.discarded.len(), MAX_DISCARDED, "other repos' only");
        s.forget_discarded(&PathBuf::from("/repo"), &restored);
        assert_eq!(s.discarded.len(), MAX_DISCARDED - 1);
        assert!(!s.discarded.iter().any(|d| d.backup == restored));
    }

    /// Locate… fixes a missing bookmark too, not just the recent entry.
    #[test]
    fn relocating_moves_bookmarks_and_recents() {
        let mut s = AppState::default();
        let (old, new) = (PathBuf::from("/gone/r"), PathBuf::from("/here/r"));
        s.touch_recent(&old);
        s.bookmark(&old);
        s.relocate(&old, &new);
        assert_eq!(s.recents, std::slice::from_ref(&new));
        assert!(s.is_bookmarked(&new) && !s.is_bookmarked(&old));
    }

    /// A tab that didn't reopen is kept in a full recents list.
    #[test]
    fn a_tab_that_failed_to_reopen_stays_in_recents() {
        let mut s = AppState::default();
        for i in 0..MAX_RECENTS {
            s.touch_recent(&PathBuf::from(format!("/r{i}")));
        }
        let failed = PathBuf::from("/volume/r");
        s.keep_recent(&failed);
        assert_eq!(s.recents.len(), MAX_RECENTS);
        assert_eq!(s.recents.last(), Some(&failed));
        assert_eq!(
            s.recents[0],
            PathBuf::from(format!("/r{}", MAX_RECENTS - 1))
        );
    }
}
