//! The built-in merge's input: a conflicted file merged again from the
//! index's three stages, with `--diff3` markers the app can split.

use std::path::Path;

use ferris_core::{GitError, MERGE_MARKER_SIZE, Result};

use crate::repository::Repository;

impl Repository {
    /// `path` re-merged from its base, our and their versions, as
    /// `git merge-file -p --diff3` prints it. Refused for binary files and
    /// for conflicts where a side deleted the file (those take a side).
    pub fn conflict_merge(&self, path: &Path) -> Result<String> {
        let fail = |stderr: String| GitError::Other {
            command: format!("git merge-file {}", path.display()),
            stderr,
        };
        let shown = path.to_string_lossy().replace('\\', "/");
        let stage = |n: u8| -> Result<Option<Vec<u8>>> {
            let out = self.cli.run(["show", &format!(":{n}:{shown}")])?;
            Ok(out.success().then_some(out.stdout))
        };
        let base = stage(1)?.unwrap_or_default();
        let (Some(mine), Some(theirs)) = (stage(2)?, stage(3)?) else {
            return Err(fail(
                "one side deleted this file, so there is nothing to merge line by line".into(),
            ));
        };
        if [&base, &mine, &theirs].iter().any(|b| b.contains(&0)) {
            return Err(fail("this file is binary".into()));
        }
        // A folder per call: two loads at once (open one file's merge, then
        // another's) must not read or delete each other's inputs.
        static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = self
            .git_dir()
            .join(format!("ferris-merge-{}-{call}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| fail(format!("couldn't prepare: {e}")))?;
        let files = [("mine", &mine), ("base", &base), ("theirs", &theirs)];
        for (name, bytes) in files {
            std::fs::write(dir.join(name), bytes)
                .map_err(|e| fail(format!("couldn't prepare: {e}")))?;
        }
        let file = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let out = self.cli.run([
            "merge-file".to_owned(),
            "-p".to_owned(),
            "--diff3".to_owned(),
            format!("--marker-size={MERGE_MARKER_SIZE}"),
            "-L".to_owned(),
            "mine".to_owned(),
            "-L".to_owned(),
            "base".to_owned(),
            "-L".to_owned(),
            "theirs".to_owned(),
            file("mine"),
            file("base"),
            file("theirs"),
        ])?;
        let _ = std::fs::remove_dir_all(&dir);
        // The exit code is the number of conflicts (capped at 127); only a
        // negative one, shown as 255, or a signal is an error.
        match out.exit_code {
            Some(code) if (0..=127).contains(&code) => {
                String::from_utf8(out.stdout).map_err(|_| fail("this file isn't UTF-8 text".into()))
            }
            _ => Err(crate::errors::classify(&out)),
        }
    }
}
