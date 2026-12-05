//! The repository's work trees, from `git worktree list --porcelain`.

use std::path::{Path, PathBuf};

use ferris_core::{Oid, Result, WorktreeInfo};

use crate::repository::Repository;

impl Repository {
    /// Every work tree, the main one first; the one open here is marked.
    pub fn worktrees(&self) -> Result<Vec<WorktreeInfo>> {
        let out = self.cli.run(["worktree", "list", "--porcelain"])?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        let here = self.workdir().map(canonical);
        let mut list = parse(&String::from_utf8_lossy(&out.stdout));
        for w in &mut list {
            w.is_current = here.as_deref() == Some(canonical(&w.path).as_path());
        }
        Ok(list)
    }
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Porcelain output: blocks of `key value` lines, one per work tree,
/// separated by blank lines.
fn parse(text: &str) -> Vec<WorktreeInfo> {
    let mut out = Vec::new();
    for block in text.split("\n\n") {
        let mut w = WorktreeInfo {
            path: PathBuf::new(),
            head: None,
            branch: None,
            is_main: out.is_empty(),
            is_current: false,
            locked: false,
            prunable: false,
        };
        for line in block.lines() {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "worktree" => w.path = PathBuf::from(value),
                "HEAD" => w.head = Oid::from_hex(value.as_bytes()).ok(),
                "branch" => {
                    w.branch = Some(
                        value
                            .strip_prefix("refs/heads/")
                            .unwrap_or(value)
                            .to_owned(),
                    )
                }
                "locked" => w.locked = true,
                "prunable" => w.prunable = true,
                _ => {}
            }
        }
        if !w.path.as_os_str().is_empty() {
            out.push(w);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn porcelain_blocks_become_worktrees() {
        let text = "worktree /r/main\nHEAD 0123456789abcdef0123456789abcdef01234567\nbranch refs/heads/main\n\nworktree /r/feature x\nHEAD 0123456789abcdef0123456789abcdef01234567\ndetached\nlocked moving disks\n\nworktree /gone\nHEAD 0123456789abcdef0123456789abcdef01234567\nbranch refs/heads/old\nprunable gitdir file points to non-existent location\n";
        let w = parse(text);
        assert_eq!(w.len(), 3);
        assert!(w[0].is_main && !w[1].is_main);
        assert_eq!(w[0].branch.as_deref(), Some("main"));
        assert_eq!(w[1].path.to_str(), Some("/r/feature x"));
        assert_eq!(w[1].branch, None);
        assert!(w[1].locked && !w[1].prunable);
        assert!(w[2].prunable);
    }
}
