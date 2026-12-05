//! Cloning: the one write that runs before there is a repository.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ferris_core::{GitError, Result};

use crate::GitEnv;
use crate::cli::{GitCommand, Request};
use crate::errors::classify;
use crate::write::op::{OpContext, OpOutcome};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneOptions {
    pub url: String,
    /// The new working tree. It must not exist yet, or be empty.
    pub into: PathBuf,
    /// Check out this branch instead of the remote's default.
    pub branch: Option<String>,
    /// Only this many commits of history.
    pub depth: Option<u32>,
}

impl CloneOptions {
    pub fn description(&self) -> String {
        let mut text = format!("Clone {} into {}", self.url, self.into.display());
        if let Some(b) = &self.branch {
            text.push_str(&format!(", branch {b}"));
        }
        if let Some(d) = self.depth {
            text.push_str(&format!(", last {d} commits"));
        }
        text
    }

    fn args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["clone".into(), "--progress".into()];
        if let Some(b) = &self.branch {
            args.push("--branch".into());
            args.push(b.into());
        }
        if let Some(d) = self.depth {
            args.push(format!("--depth={d}").into());
        }
        args.push("--".into());
        args.push(self.url.clone().into());
        args.push(self.into.clone().into());
        args
    }
}

/// Clone, reporting progress to `ctx`. On failure or cancel, the folder is
/// left as it was found: removed if the clone made it, emptied if it was an
/// empty folder already.
pub fn clone_repo(env: &GitEnv, opts: &CloneOptions, ctx: &OpContext) -> Result<OpOutcome> {
    // git runs in the folder's parent, so a relative path would be taken
    // from there (`a/b` would clone into `a/a/b`): make it whole first.
    let whole = std::path::absolute(&opts.into).map_err(|e| GitError::Other {
        command: "git clone".to_owned(),
        stderr: format!("{}: {e}", opts.into.display()),
    })?;
    if whole != opts.into {
        return clone_repo(
            env,
            &CloneOptions {
                into: whole,
                ..opts.clone()
            },
            ctx,
        );
    }
    if opts.branch.as_deref().is_some_and(|b| b.starts_with('-')) {
        return Err(GitError::Other {
            command: "git clone".to_owned(),
            stderr: "not a valid branch name".to_owned(),
        });
    }
    let existed = match std::fs::read_dir(&opts.into) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return Err(GitError::AlreadyExists {
                    what: format!("a non-empty folder at {}", opts.into.display()),
                });
            }
            true
        }
        Err(_) => false,
    };
    let parent = opts
        .into
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| GitError::Other {
        command: "git clone".to_owned(),
        stderr: format!("could not make {}: {e}", parent.display()),
    })?;
    let cli = GitCommand::new(env.clone(), parent);
    let mut report = |line: &str| {
        if let Some(p) = &ctx.progress {
            p(line);
        }
    };
    let req = Request::new(opts.args())
        .cancel(&ctx.cancel)
        .on_stderr_line(&mut report);
    let result = cli.run_with(req).and_then(|out| {
        if out.success() {
            Ok(OpOutcome {
                stdout: out.stdout_str(),
                command_line: out.command_line,
                stderr: out.stderr,
                duration: out.duration,
            })
        } else {
            Err(classify(&out))
        }
    });
    if result.is_err() {
        clean_up(&opts.into, existed);
    }
    result
}

fn clean_up(into: &Path, existed: bool) {
    if !existed {
        let _ = std::fs::remove_dir_all(into);
        return;
    }
    if let Ok(entries) = std::fs::read_dir(into) {
        for entry in entries.flatten() {
            let path = entry.path();
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use ferris_core::{GitError, Phase};

    use super::{CloneOptions, clone_repo};
    use crate::GitEnv;
    use crate::write::op::{OpContext, progress_sink};

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// A bare remote with three commits on `main` and a `side` branch, big
    /// enough that cloning takes a moment.
    fn remote(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("ferris-clone-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        let mut seed: u64 = 3;
        for c in 0..3 {
            for i in 0..300 {
                let text: String = (0..3000)
                    .map(|_| {
                        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                        char::from(b'a' + (seed >> 59) as u8)
                    })
                    .collect();
                std::fs::write(src.join(format!("f{i}.txt")), text).unwrap();
            }
            git(&src, &["add", "."]);
            git(
                &src,
                &[
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@e",
                    "commit",
                    "-q",
                    "-m",
                    &format!("c{c}"),
                ],
            );
        }
        git(&src, &["branch", "side", "HEAD~1"]);
        let bare = root.join("remote.git");
        git(&root, &["clone", "-q", "--bare", "src", "remote.git"]);
        (root, bare)
    }

    fn env() -> GitEnv {
        GitEnv::detect().unwrap()
    }

    #[test]
    fn clones_a_branch_at_a_depth() {
        let (root, bare) = remote("depth");
        let into = root.join("nested").join("copy");
        let opts = CloneOptions {
            // file:// so --depth is honoured (a plain path is a local clone).
            url: format!("file://{}", bare.display()),
            into: into.clone(),
            branch: Some("side".into()),
            depth: Some(1),
        };
        let seen = Arc::new(AtomicBool::new(false));
        let flag = seen.clone();
        let ctx = OpContext {
            progress: Some(progress_sink(move |p| {
                if p.phase == Phase::Receiving {
                    flag.store(true, Ordering::SeqCst);
                }
            })),
            ..Default::default()
        };
        clone_repo(&env(), &opts, &ctx).unwrap();
        assert!(seen.load(Ordering::SeqCst), "progress reported");
        assert_eq!(git(&into, &["branch", "--show-current"]), "side");
        assert_eq!(git(&into, &["rev-list", "--count", "HEAD"]), "1");
        assert_eq!(
            git(&into, &["rev-parse", "HEAD"]),
            git(&bare, &["rev-parse", "side"])
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_cancelled_clone_leaves_no_folder_behind() {
        let (root, bare) = remote("cancel");
        for existed in [false, true] {
            let into = root.join(format!("copy-{existed}"));
            if existed {
                std::fs::create_dir_all(&into).unwrap();
            }
            let ctx = OpContext::default();
            let cancel = ctx.cancel.clone();
            let ctx = OpContext {
                progress: Some(progress_sink(move |p| {
                    if p.phase == Phase::Receiving {
                        cancel.cancel();
                    }
                })),
                ..ctx
            };
            let opts = CloneOptions {
                url: format!("file://{}", bare.display()),
                into: into.clone(),
                branch: None,
                depth: None,
            };
            let err = clone_repo(&env(), &opts, &ctx).unwrap_err();
            assert!(matches!(err, GitError::Cancelled), "{err:?}");
            if existed {
                assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0, "emptied");
            } else {
                assert!(!into.exists(), "removed");
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_with_files_is_refused() {
        let (root, bare) = remote("busy");
        let into = root.join("busy");
        std::fs::create_dir_all(&into).unwrap();
        std::fs::write(into.join("keep.txt"), "mine").unwrap();
        let opts = CloneOptions {
            url: bare.display().to_string(),
            into: into.clone(),
            branch: None,
            depth: None,
        };
        let err = clone_repo(&env(), &opts, &OpContext::default()).unwrap_err();
        assert!(matches!(err, GitError::AlreadyExists { .. }), "{err:?}");
        assert_eq!(
            std::fs::read_to_string(into.join("keep.txt")).unwrap(),
            "mine"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
