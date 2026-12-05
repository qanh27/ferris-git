//! The repository's submodules (top level only), from `git submodule status`.

use std::path::PathBuf;

use ferris_core::{Oid, Result, SubmoduleInfo, SubmoduleState};

use crate::repository::Repository;

impl Repository {
    /// Every submodule listed for this work tree. Empty, without running
    /// git, when there is no `.gitmodules`.
    pub fn submodules(&self) -> Result<Vec<SubmoduleInfo>> {
        let Some(workdir) = self.workdir() else {
            return Ok(Vec::new());
        };
        if !workdir.join(".gitmodules").exists() {
            return Ok(Vec::new());
        }
        let out = self.cli.run(["submodule", "status"])?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(parse_line)
            .collect())
    }
}

/// One `submodule status` line: a state character, the commit, the path,
/// then ` (describe)` when the submodule is checked out.
fn parse_line(line: &str) -> Option<SubmoduleInfo> {
    let mut chars = line.chars();
    let state = match chars.next()? {
        ' ' => SubmoduleState::UpToDate,
        '-' => SubmoduleState::NotInitialized,
        '+' => SubmoduleState::Moved,
        'U' => SubmoduleState::Conflicted,
        _ => return None,
    };
    let rest = chars.as_str();
    let (id, rest) = rest.split_once(' ')?;
    let commit = Oid::from_hex(id.as_bytes()).ok()?;
    // The describe part is only there for a checkout, and is the last
    // " (...)" on the line; a path may itself contain one.
    let path = match (state, rest.rfind(" (")) {
        (SubmoduleState::NotInitialized, _) | (_, None) => rest,
        (_, Some(at)) if rest.ends_with(')') => &rest[..at],
        _ => rest,
    };
    Some(SubmoduleInfo {
        path: PathBuf::from(path),
        commit,
        state,
    })
}

#[cfg(test)]
mod tests {
    use ferris_core::SubmoduleState::*;

    use super::parse_line;

    #[test]
    fn status_lines_parse() {
        let id = "a".repeat(40);
        let up = parse_line(&format!(" {id} vendor/lib (heads/main)")).unwrap();
        assert_eq!((up.path.to_str(), up.state), (Some("vendor/lib"), UpToDate));
        let moved = parse_line(&format!("+{id} a (b) c (v1.0-2-gabc)")).unwrap();
        assert_eq!((moved.path.to_str(), moved.state), (Some("a (b) c"), Moved));
        let fresh = parse_line(&format!("-{id} not (here)")).unwrap();
        assert_eq!(
            (fresh.path.to_str(), fresh.state),
            (Some("not (here)"), NotInitialized)
        );
        assert_eq!(parse_line(&format!("U{id} x")).unwrap().state, Conflicted);
        assert!(parse_line("garbage").is_none());
    }
}
