//! Scan Folder…: find Git repositories under a folder. Only the file
//! system is read (a `.git` file or folder marks a repository); git itself
//! is never run here.

use std::path::{Path, PathBuf};

/// How far below the chosen folder to look.
pub const MAX_DEPTH: usize = 4;
/// At most this many are returned.
pub const MAX_FOUND: usize = 500;

/// Folders that never hold a repository worth listing, and can be huge.
fn skipped(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules" || name == "target"
}

/// Repositories at or under `root`, sorted, up to `MAX_FOUND` (`true` when
/// more were found). A repository's own folders are not searched.
pub fn find_repos(root: &Path) -> (Vec<PathBuf>, bool) {
    let mut found = Vec::new();
    let mut cut = false;
    walk(root, 0, &mut found, &mut cut);
    found.sort();
    (found, cut)
}

fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>, cut: &mut bool) {
    if *cut {
        return;
    }
    if dir.join(".git").exists() {
        if found.len() == MAX_FOUND {
            *cut = true;
        } else {
            found.push(dir.to_path_buf());
        }
        return;
    }
    if depth == MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        // Not followed: a link can loop, or lead far outside the folder.
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !skipped(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    for d in dirs {
        walk(&d, depth + 1, found, cut);
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{MAX_DEPTH, find_repos};

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ferris-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn repo(at: &Path) {
        std::fs::create_dir_all(at.join(".git")).unwrap();
    }

    #[test]
    fn finds_repositories_but_not_inside_them_or_in_skipped_folders() {
        let root = temp();
        repo(&root.join("a"));
        repo(&root.join("a/vendor/inner")); // inside a: not listed
        repo(&root.join("group/b"));
        std::fs::create_dir_all(root.join("wt")).unwrap();
        std::fs::write(root.join("wt/.git"), "gitdir: elsewhere\n").unwrap(); // a worktree
        repo(&root.join("node_modules/c"));
        repo(&root.join(".hidden/d"));
        let mut deep = root.clone();
        for i in 0..=MAX_DEPTH {
            deep.push(format!("l{i}"));
        }
        repo(&deep); // one level too deep
        let (found, cut) = find_repos(&root);
        assert_eq!(
            found,
            [root.join("a"), root.join("group/b"), root.join("wt")]
        );
        assert!(!cut);
        let _ = std::fs::remove_dir_all(&root);
    }
}
