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
        self.discarded.truncate(MAX_DISCARDED);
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

    /// Point a recent entry somewhere else (after "Locate…").
    pub fn relocate(&mut self, from: &Path, to: &Path) {
        if let Some(p) = self.recents.iter_mut().find(|p| *p == from) {
            *p = to.to_path_buf();
        }
        self.touch_recent(to);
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
/// logged, so the app still starts.
pub fn load(path: &Path) -> AppState {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            tracing::warn!("ignoring unreadable {}: {err}", path.display());
            AppState::default()
        }),
        Err(_) => AppState::default(),
    }
}

/// Write via a temporary file and a rename, so a crash never leaves half a file.
pub fn save(path: &Path, state: &AppState) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(state)?)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::{AppState, MAX_DISCARDED, MAX_MESSAGES, MAX_RECENTS, load, save};
    use ferris_core::{Backup, Oid};
    use std::path::PathBuf;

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
}
