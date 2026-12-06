//! The single classifier from a failed git command to [`GitError`].
//!
//! Matching is on git's English messages: every command runs with `LC_ALL=C`.
//! Real stderr/stdout samples for each case live in `stderr-samples/`.

use std::path::PathBuf;

use ferris_core::{AuthProblem, GitError};

use crate::cli::Output;

/// What went wrong with a command that exited non-zero.
pub fn classify(out: &Output) -> GitError {
    let stderr = out.stderr.as_str();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines = || stderr.lines().chain(stdout.lines());

    if stderr.contains("'lfs' is not a git command") {
        return GitError::LfsNotInstalled;
    }
    if let Some((remote, problem)) = auth_failure(stderr) {
        return GitError::AuthFailed { remote, problem };
    }
    if let Some(hook) = declined_by_hook(stderr) {
        return GitError::HookFailed {
            hook,
            output: remote_output(stderr),
        };
    }
    let rejected = |why: &[&str]| {
        lines().any(|l| l.starts_with(" ! [rejected]") && why.iter().any(|w| l.ends_with(w)))
    };
    if rejected(&["(stale info)", "(remote ref updated since checkout)"]) {
        return GitError::LeaseRefused;
    }
    if let Some(l) =
        lines().find(|l| l.starts_with(" ! [rejected]") && l.ends_with("(already exists)"))
    {
        // ` ! [rejected]        v1 -> v1 (already exists)`
        let tag = l
            .split(" -> ")
            .nth(1)
            .and_then(|r| r.strip_suffix(" (already exists)"))
            .unwrap_or_default();
        return GitError::TagOnRemote {
            tag: tag.to_owned(),
        };
    }
    // ` ! [remote rejected] main (deletion of the current branch prohibited)`
    // from git's receive-pack; GitHub says "(refusing to delete the current
    // branch: refs/heads/main)".
    if let Some(branch) = lines().find_map(|l| {
        let rest = l.strip_prefix(" ! [remote rejected]")?;
        let (branch, why) = rest.trim_start().split_once(" (")?;
        (why.starts_with("deletion of the current branch prohibited")
            || why.starts_with("refusing to delete the current branch"))
        .then_some(branch)
    }) {
        return GitError::DefaultBranchOnRemote {
            branch: branch.to_owned(),
        };
    }
    if rejected(&["(non-fast-forward)", "(fetch first)"]) {
        return GitError::NonFastForward;
    }
    if stderr.lines().any(|l| {
        l == "fatal: Need to specify how to reconcile divergent branches."
            || l == "fatal: Not possible to fast-forward, aborting."
    }) {
        return GitError::Diverged;
    }
    if stderr.contains("would be overwritten by") {
        return GitError::DirtyWorktree {
            paths: indented_paths(stderr, "would be overwritten by"),
        };
    }
    // Every kind of conflict counts, even one whose paths can't be parsed
    // (rename/delete, file/directory): the caller reads status for those.
    let conflict_lines: Vec<&str> = lines().filter(|l| l.starts_with("CONFLICT (")).collect();
    let conflicts: Vec<PathBuf> = conflict_lines
        .iter()
        .filter_map(|l| conflict_path(l))
        .collect();
    if !conflict_lines.is_empty() || stderr.contains("error: could not apply ") {
        return GitError::Conflict { paths: conflicts };
    }
    if let Some(what) = not_found(stderr) {
        return GitError::NotFound { what };
    }
    // Older git capitalises "The branch".
    if let Some(l) = stderr.lines().find(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("error: the branch '") && l.ends_with("' is not fully merged")
            || l.starts_with("error: the branch '") && l.ends_with("' is not fully merged.")
    }) {
        return GitError::NotFullyMerged {
            branch: quoted(l).unwrap_or_default(),
        };
    }
    if let Some(l) = stderr
        .lines()
        .find(|l| l.starts_with("fatal: a branch named '") && l.ends_with("' already exists"))
    {
        return GitError::AlreadyExists {
            what: format!("branch '{}'", quoted(l).unwrap_or_default()),
        };
    }
    if let Some(hook) = local_hook(out, &stdout) {
        return GitError::HookFailed {
            hook: hook.to_owned(),
            output: stderr.trim().to_owned(),
        };
    }
    GitError::Other {
        command: out.command_line.clone(),
        stderr: if stderr.trim().is_empty() {
            stdout.trim().to_owned()
        } else {
            without_progress(stderr)
        },
    }
}

/// `stderr` without git's progress reports ("Receiving objects: 45% …"),
/// which say nothing about what went wrong.
fn without_progress(stderr: &str) -> String {
    let is_progress = |l: &str| crate::progress::parse(l).is_some();
    if !stderr.split(['\n', '\r']).any(is_progress) {
        return stderr.trim().to_owned();
    }
    let kept: Vec<&str> = stderr
        .split(['\n', '\r'])
        .map(str::trim_end)
        .filter(|l| !l.is_empty() && !is_progress(l))
        .collect();
    kept.join("\n")
}

/// The remote (URL or ssh host) that refused us, and why.
fn auth_failure(stderr: &str) -> Option<(String, AuthProblem)> {
    if stderr.lines().any(|l| l == "Host key verification failed.") {
        // No ED25519 host key is known for github.com and you have requested strict checking.
        let host = stderr
            .lines()
            .find_map(|l| l.split_once(" is known for ")?.1.split_once(' '))
            .map(|(host, _)| host.to_owned())
            .unwrap_or_default();
        return Some((host, AuthProblem::SshUnknownHost));
    }
    for line in stderr.lines() {
        // fatal: Authentication failed for 'https://host/repo.git/'
        if line.starts_with("fatal: Authentication failed for ") {
            return Some((quoted(line).unwrap_or_default(), AuthProblem::HttpsRejected));
        }
        // fatal: unable to access 'https://host/repo.git/': The requested
        // URL returned error: 403 (signed in, but this login has no access:
        // a token without the scope, or the wrong saved account).
        if line.starts_with("fatal: unable to access ")
            && line.ends_with("The requested URL returned error: 403")
        {
            return Some((quoted(line).unwrap_or_default(), AuthProblem::HttpsRejected));
        }
        // fatal: could not read Username for 'https://host': terminal prompts disabled
        if line.starts_with("fatal: could not read ") && line.contains(" for '") {
            return Some((
                quoted(line).unwrap_or_default(),
                AuthProblem::HttpsNoCredentials,
            ));
        }
        // git@github.com: Permission denied (publickey).
        if let Some((host, _)) = line.split_once(": Permission denied (") {
            return Some((host.to_owned(), AuthProblem::SshKeyRefused));
        }
    }
    None
}

/// A hook on the remote declined the push: `(pre-receive hook declined)`, or
/// `(hook declined)` from the `update` hook.
fn declined_by_hook(stderr: &str) -> Option<String> {
    stderr.lines().find_map(|l| {
        let reason = l.strip_prefix(" ! [remote rejected]")?;
        let inner = reason.rsplit_once('(')?.1.strip_suffix(')')?;
        if inner == "hook declined" {
            return Some("update".to_owned());
        }
        inner.strip_suffix(" hook declined").map(str::to_owned)
    })
}

/// The path in one of git's `CONFLICT (…)` lines. Content and add/add
/// conflicts end "Merge conflict in <path>"; modify/delete starts with it
/// ("<path> deleted in HEAD and modified in feat. …"). Other kinds name
/// several paths in free text; for those the caller reads status instead
/// of trusting a guess.
fn conflict_path(line: &str) -> Option<PathBuf> {
    let (_, rest) = line.split_once("): ")?;
    if let Some(path) = rest.strip_prefix("Merge conflict in ") {
        return Some(PathBuf::from(path.trim_end()));
    }
    if line.starts_with("CONFLICT (modify/delete): ") {
        return rest
            .split_once(" deleted in ")
            .map(|(path, _)| PathBuf::from(path));
    }
    None
}

/// What the remote printed (`remote: …` lines), without git's own lines.
fn remote_output(stderr: &str) -> String {
    stderr
        .lines()
        .filter_map(|l| l.strip_prefix("remote: "))
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A local hook failed. git adds no message of its own, so this is what is
/// left once git's messages are ruled out.
fn local_hook(out: &Output, stdout: &str) -> Option<&'static str> {
    let git_said_something = out.stderr.lines().any(|l| {
        (l.starts_with("fatal: ") || l.starts_with("error: "))
            && !l.starts_with("error: failed to push")
            // git's own reason, without a prefix.
            || l == "Aborting commit due to empty commit message."
    });
    match out.subcommand.as_str() {
        // Rejected by the remote would have a " ! [" line.
        "push"
            if out.stderr.contains("error: failed to push some refs")
                && !out.stderr.lines().any(|l| l.starts_with(" ! ["))
                && !git_said_something =>
        {
            Some("pre-push")
        }
        "commit"
            if !git_said_something
                && !stdout.contains("nothing to commit")
                && !stdout.contains("nothing added to commit")
                && !stdout.contains("no changes added to commit") =>
        {
            Some("pre-commit or commit-msg")
        }
        _ => None,
    }
}

fn not_found(stderr: &str) -> Option<String> {
    stderr.lines().find_map(|l| {
        // checkout says "error: pathspec", add says "fatal: pathspec".
        if let Some(rest) = l
            .strip_prefix("error: pathspec ")
            .or_else(|| l.strip_prefix("fatal: pathspec "))
        {
            return rest
                .split_once(" did not match")
                .map(|(p, _)| format!("pathspec {p}"));
        }
        if l.starts_with("fatal: ambiguous argument ") && l.contains("unknown revision") {
            return quoted(l).map(|r| format!("revision '{r}'"));
        }
        if let Some(r) = l.strip_prefix("fatal: couldn't find remote ref ") {
            return Some(format!("remote ref '{r}'"));
        }
        // `clone --branch` naming a branch the remote doesn't have.
        if let Some(b) = l
            .strip_prefix("fatal: Remote branch ")
            .and_then(|r| r.strip_suffix(" not found in upstream origin"))
        {
            return Some(format!("branch '{b}' on the remote"));
        }
        // `push --delete` of a branch the remote doesn't have.
        if l.starts_with("error: unable to delete '") && l.ends_with("': remote ref does not exist")
        {
            return quoted(l).map(|b| format!("branch '{b}' on the remote"));
        }
        if l.starts_with("error: branch '") && l.ends_with("' not found") {
            return quoted(l).map(|b| format!("branch '{b}'"));
        }
        if l.starts_with("fatal: '") && l.ends_with("' does not appear to be a git repository") {
            return quoted(l).map(|r| format!("repository '{r}'"));
        }
        if l.starts_with("fatal: repository '") && l.ends_with("' not found") {
            return quoted(l).map(|r| format!("repository '{r}'"));
        }
        None
    })
}

/// The tab-indented paths listed after the line containing `marker`.
fn indented_paths(stderr: &str, marker: &str) -> Vec<PathBuf> {
    stderr
        .lines()
        .skip_while(|l| !l.contains(marker))
        .skip(1)
        .take_while(|l| l.starts_with('\t'))
        .map(|l| PathBuf::from(l.trim()))
        .collect()
}

/// The text between the first pair of single quotes.
fn quoted(line: &str) -> Option<String> {
    let (_, rest) = line.split_once('\'')?;
    let (inner, _) = rest.split_once('\'')?;
    Some(inner.to_owned())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use ferris_core::{AuthProblem, GitError};

    use super::classify;
    use crate::cli::Output;

    macro_rules! sample {
        ($name:literal) => {
            include_str!(concat!("../stderr-samples/", $name, ".txt"))
        };
    }

    fn out(subcommand: &str, stderr: &str, stdout: &str) -> Output {
        Output {
            command_line: format!("git {subcommand}"),
            subcommand: subcommand.to_owned(),
            exit_code: Some(1),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.to_owned(),
            duration: Duration::ZERO,
        }
    }

    fn paths(p: &[&str]) -> Vec<PathBuf> {
        p.iter().map(PathBuf::from).collect()
    }

    /// Captured with git 2.50.1 by running each failure for real.
    #[test]
    fn every_sample_maps_to_its_variant() {
        use GitError::*;
        let mut cases: Vec<(&str, Output, GitError)> = vec![
            (
                // Its only conflict names its paths in free text: still a
                // conflict, and the caller reads status for the paths.
                "rename/delete",
                out("merge", "", sample!("rename_delete_conflict.stdout")),
                Conflict { paths: vec![] },
            ),
            (
                // A path with " in " in it, and a modify/delete conflict.
                "modify/delete",
                out("merge", "", sample!("modify_delete_conflict.stdout")),
                Conflict {
                    paths: paths(&["f.txt", "in it.txt"]),
                },
            ),
            (
                "merge",
                out("merge", "", sample!("merge_conflict.stdout")),
                Conflict {
                    paths: paths(&["f.txt"]),
                },
            ),
            (
                "rebase",
                out(
                    "rebase",
                    sample!("rebase_conflict"),
                    sample!("rebase_conflict.stdout"),
                ),
                Conflict {
                    paths: paths(&["f.txt"]),
                },
            ),
            (
                "cherry-pick",
                out(
                    "cherry-pick",
                    sample!("cherry_pick_conflict"),
                    sample!("cherry_pick_conflict.stdout"),
                ),
                Conflict {
                    paths: paths(&["f.txt"]),
                },
            ),
            (
                "non-ff",
                out("push", sample!("non_fast_forward"), ""),
                NonFastForward,
            ),
            (
                "fetch first",
                out("push", sample!("push_fetch_first"), ""),
                NonFastForward,
            ),
            (
                "https 403",
                out(
                    "push",
                    "remote: Permission to o/r.git denied to someone.\nfatal: unable to access 'https://github.com/o/r.git/': The requested URL returned error: 403\n",
                    "",
                ),
                AuthFailed {
                    remote: "https://github.com/o/r.git/".into(),
                    problem: AuthProblem::HttpsRejected,
                },
            ),
            (
                "https bad password",
                out("ls-remote", sample!("auth_https_bad_password"), ""),
                AuthFailed {
                    remote: "https://github.com/ferris-git-samples/does-not-exist.git/".into(),
                    problem: AuthProblem::HttpsRejected,
                },
            ),
            (
                "https prompt disabled",
                out("ls-remote", sample!("auth_https_prompt_disabled"), ""),
                AuthFailed {
                    remote: "https://gitlab.com".into(),
                    problem: AuthProblem::HttpsNoCredentials,
                },
            ),
            (
                "ssh publickey",
                out("ls-remote", sample!("auth_ssh_publickey"), ""),
                AuthFailed {
                    remote: "git@github.com".into(),
                    problem: AuthProblem::SshKeyRefused,
                },
            ),
            (
                "ssh unknown host",
                out("ls-remote", sample!("auth_ssh_host_key"), ""),
                AuthFailed {
                    remote: "github.com".into(),
                    problem: AuthProblem::SshUnknownHost,
                },
            ),
            (
                "checkout dirty",
                out("checkout", sample!("checkout_dirty"), ""),
                DirtyWorktree {
                    paths: paths(&["f.txt"]),
                },
            ),
            (
                "checkout untracked",
                out("checkout", sample!("checkout_untracked"), ""),
                DirtyWorktree {
                    paths: paths(&["newfile.txt"]),
                },
            ),
            (
                "merge dirty",
                out("merge", sample!("merge_dirty"), ""),
                DirtyWorktree {
                    paths: paths(&["f.txt"]),
                },
            ),
            (
                "pathspec",
                out("checkout", sample!("pathspec_not_found"), ""),
                NotFound {
                    what: "pathspec 'nope'".into(),
                },
            ),
            (
                "revision",
                out("log", sample!("ambiguous_revision"), ""),
                NotFound {
                    what: "revision 'nope'".into(),
                },
            ),
            (
                "remote ref",
                out("fetch", sample!("remote_ref_not_found"), ""),
                NotFound {
                    what: "remote ref 'nope'".into(),
                },
            ),
            (
                "branch",
                out("branch", sample!("branch_not_found"), ""),
                NotFound {
                    what: "branch 'nope'".into(),
                },
            ),
            (
                "no such remote",
                out("fetch", sample!("no_such_remote"), ""),
                NotFound {
                    what: "repository 'nowhere'".into(),
                },
            ),
            (
                "repo not found",
                out("ls-remote", sample!("repository_not_found"), ""),
                NotFound {
                    what: "repository 'https://github.com/ferris-git-samples/does-not-exist.git/'"
                        .into(),
                },
            ),
            (
                "pre-commit",
                out("commit", sample!("pre_commit_hook"), ""),
                HookFailed {
                    hook: "pre-commit or commit-msg".into(),
                    output: "lint: 2 problems".into(),
                },
            ),
            (
                "commit-msg",
                out("commit", sample!("commit_msg_hook"), ""),
                HookFailed {
                    hook: "pre-commit or commit-msg".into(),
                    output: "message must reference an issue".into(),
                },
            ),
            (
                "pre-push",
                out("push", sample!("pre_push_hook"), ""),
                HookFailed {
                    hook: "pre-push".into(),
                    output: sample!("pre_push_hook").trim().into(),
                },
            ),
            (
                "pre-receive",
                out("push", sample!("pre_receive_hook"), ""),
                HookFailed {
                    hook: "pre-receive".into(),
                    output: "refusing: protected branch".into(),
                },
            ),
            (
                "nothing to commit",
                out("commit", "", sample!("nothing_to_commit.stdout")),
                Other {
                    command: "git commit".into(),
                    stderr: sample!("nothing_to_commit.stdout").trim().into(),
                },
            ),
            (
                // Only untracked files: git says so on stdout, not a hook.
                "nothing added",
                out(
                    "commit",
                    "",
                    "On branch main\nUntracked files:\n\tnew.txt\n\nnothing added to commit but untracked files present (use \"git add\" to track)\n",
                ),
                Other {
                    command: "git commit".into(),
                    stderr: "On branch main\nUntracked files:\n\tnew.txt\n\nnothing added to commit but untracked files present (use \"git add\" to track)".into(),
                },
            ),
            (
                // No "fatal:", but git's own reason: not a hook.
                "empty message",
                out("commit", sample!("empty_commit_message"), ""),
                Other {
                    command: "git commit".into(),
                    stderr: sample!("empty_commit_message").trim().into(),
                },
            ),
            (
                "index lock",
                out("add", sample!("index_lock"), ""),
                Other {
                    command: "git add".into(),
                    stderr: sample!("index_lock").trim().into(),
                },
            ),
        ];
        cases.push((
            "force-with-lease, stale",
            out("push", sample!("push_stale_lease"), ""),
            LeaseRefused,
        ));
        cases.push((
            "force-if-includes",
            out("push", sample!("push_if_includes"), ""),
            LeaseRefused,
        ));
        cases.push((
            "clone of a missing branch",
            out("clone", sample!("clone_branch_not_found"), ""),
            NotFound {
                what: "branch 'no-such-branch' on the remote".into(),
            },
        ));
        cases.push((
            "deleting the remote's default branch",
            out("push", sample!("push_delete_default_branch"), ""),
            DefaultBranchOnRemote {
                branch: "main".into(),
            },
        ));
        cases.push((
            "deleting the remote's default branch, as GitHub says it",
            out(
                "push",
                "To https://github.com/o/r.git\n ! [remote rejected] main (refusing to delete the current branch: refs/heads/main)\nerror: failed to push some refs to 'https://github.com/o/r.git'\n",
                "",
            ),
            DefaultBranchOnRemote {
                branch: "main".into(),
            },
        ));
        cases.push((
            "deleting a branch the remote doesn't have",
            out(
                "push",
                "error: unable to delete 'gone': remote ref does not exist\nerror: failed to push some refs to 'https://github.com/o/r.git'\n",
                "",
            ),
            NotFound {
                what: "branch 'gone' on the remote".into(),
            },
        ));
        cases.push((
            "tag already on the remote",
            out("push", sample!("push_tag_exists"), ""),
            TagOnRemote { tag: "v1".into() },
        ));
        cases.push((
            "pull, divergent",
            out("pull", sample!("pull_divergent"), ""),
            Diverged,
        ));
        cases.push((
            "pull --ff-only, divergent",
            out("pull", sample!("pull_ff_only"), ""),
            Diverged,
        ));
        cases.push((
            "not fully merged",
            out("branch", sample!("branch_not_fully_merged"), ""),
            NotFullyMerged {
                branch: "feat".into(),
            },
        ));
        cases.push((
            "not fully merged, older git",
            out(
                "branch",
                "error: The branch 'feat' is not fully merged.\n",
                "",
            ),
            NotFullyMerged {
                branch: "feat".into(),
            },
        ));
        cases.push((
            "branch exists",
            out("branch", sample!("branch_exists"), ""),
            AlreadyExists {
                what: "branch 'feat'".into(),
            },
        ));
        // The `update` hook's rejection has no hook name (git's own wording).
        cases.push((
            "update hook",
            out("push", "To /tmp/sample/origin.git\n ! [remote rejected] main -> main (hook declined)\nerror: failed to push some refs to '/tmp/sample/origin.git'\n", ""),
            HookFailed { hook: "update".into(), output: String::new() },
        ));
        for (name, output, want) in cases {
            let got = classify(&output);
            assert_eq!(format!("{got:?}"), format!("{want:?}"), "{name}");
        }
    }

    #[test]
    fn progress_is_left_out_of_other_errors() {
        let err = classify(&out(
            "clone",
            "Cloning into 'big'...\nremote: Enumerating objects: 4002, done.\nremote: Compressing objects:  26% (1041/4002)\rremote: Compressing objects:  27% (1081/4002)\nfatal: the remote end hung up unexpectedly\n",
            "",
        ));
        let GitError::Other { stderr, .. } = err else {
            panic!("{err:?}")
        };
        assert_eq!(
            stderr,
            "Cloning into 'big'...\nfatal: the remote end hung up unexpectedly"
        );
    }
}
