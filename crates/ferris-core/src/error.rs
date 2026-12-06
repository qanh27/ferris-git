use std::path::PathBuf;

/// Every git failure the app distinguishes. Classified in one place
/// (`ferris-git/src/errors.rs`); everything else matches on these variants.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("not a git repository: {0}")]
    NotARepository(PathBuf),
    #[error("path does not exist: {0}")]
    PathNotFound(PathBuf),
    #[error("{0} is a bare repository; open a clone with a working tree instead")]
    BareRepository(PathBuf),
    #[error(
        "git was not found; install it (for example with `xcode-select --install`) and try again"
    )]
    GitNotFound,
    #[error(
        "Git LFS isn't installed; install it (for example with `brew install git-lfs`) and try again"
    )]
    LfsNotInstalled,
    #[error("{what} not found")]
    NotFound { what: String },
    #[error("{}", conflict_message(paths.len()))]
    Conflict { paths: Vec<PathBuf> },
    /// A plain push the remote refused. After amending or rebasing commits
    /// that were already pushed, pulling would bring the old ones back, so
    /// the message names force push too.
    #[error(
        "the remote has commits you don't have yet. Pull first, or force push if you rewrote commits you had pushed"
    )]
    NonFastForward,
    /// A force push refused by `--force-with-lease` / `--force-if-includes`:
    /// the remote has commits the branch doesn't include (pushed since the
    /// last fetch, or fetched but never merged or rebased on), and forcing
    /// would drop them.
    #[error(
        "the remote has commits your branch doesn't include, so the force push was refused. Fetch, look at their commits and pull them in first"
    )]
    LeaseRefused,
    /// A tag push the remote refused: it has a tag of that name on another
    /// commit, and tags aren't moved without force.
    #[error(
        "the remote already has a tag named '{tag}' on another commit. Delete it there first, or use another name"
    )]
    TagOnRemote { tag: String },
    /// Deleting the branch the remote's HEAD points at, which it refuses.
    #[error(
        "'{branch}' is the remote's default branch, so it can't be deleted. Make another branch the default there first"
    )]
    DefaultBranchOnRemote { branch: String },
    /// The message names the host, what went wrong and how to fix it, on
    /// one line (the error banner shows the first line).
    #[error("{}", auth_message(remote, *problem))]
    AuthFailed {
        remote: String,
        problem: AuthProblem,
    },
    /// `git branch -d` refused: the branch has commits no other branch has.
    #[error("the branch '{branch}' is not fully merged; deleting it would lose its commits")]
    NotFullyMerged { branch: String },
    /// A pull that needs a merge or rebase, with neither chosen (or with
    /// fast-forward only).
    #[error("your branch and its upstream have diverged; pull with merge or rebase")]
    Diverged,
    #[error("{what} already exists")]
    AlreadyExists { what: String },
    #[error("local changes would be overwritten")]
    DirtyWorktree { paths: Vec<PathBuf> },
    /// `output` is what the hook printed; it is part of the message so it
    /// reaches the error banner.
    #[error("the {hook} hook stopped it{}", hook_output(output))]
    HookFailed { hook: String, output: String },
    #[error("cancelled")]
    Cancelled,
    #[error("`{command}` failed: {stderr}")]
    Other { command: String, stderr: String },
}

fn hook_output(output: &str) -> String {
    if output.is_empty() {
        String::new()
    } else {
        format!(":\n{output}")
    }
}

/// "conflicts in 1 file", "conflicts in 3 files".
fn conflict_message(files: usize) -> String {
    let s = if files == 1 { "" } else { "s" };
    format!("conflicts in {files} file{s}")
}

pub type Result<T, E = GitError> = std::result::Result<T, E>;

/// Why a remote refused to let us in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthProblem {
    /// HTTPS: the username or password (or token) was refused.
    HttpsRejected,
    /// HTTPS: credentials were needed and git had no way to ask.
    HttpsNoCredentials,
    /// SSH: the server refused every key offered.
    SshKeyRefused,
    /// SSH: the host is not in `known_hosts` yet.
    SshUnknownHost,
}

/// `https://me@github.com/a/b.git/` or `git@github.com` → `github.com`.
fn host_of(remote: &str) -> &str {
    let rest = remote.split_once("://").map_or(remote, |(_, r)| r);
    let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
    let end = rest.find(['/', ':']).unwrap_or(rest.len());
    match &rest[..end] {
        "" => "the remote",
        host => host,
    }
}

fn auth_message(remote: &str, problem: AuthProblem) -> String {
    let host = host_of(remote);
    match problem {
        AuthProblem::HttpsRejected => format!(
            "Sign-in refused by {host}. Most hosts need a personal access token as the \
             password now; if an old password is saved, remove it in Keychain Access and \
             try again."
        ),
        AuthProblem::HttpsNoCredentials => format!(
            "Sign-in needed for {host}, and git had no way to ask. Save your username and \
             token with a credential helper (git config --global credential.helper \
             osxkeychain), then try again."
        ),
        AuthProblem::SshKeyRefused => format!(
            "Your SSH key was refused by {host}. Add it to the agent (ssh-add \
             --apple-use-keychain ~/.ssh/id_ed25519) and check its public key is on your \
             {host} account."
        ),
        AuthProblem::SshUnknownHost => format!(
            "Unknown SSH host {host}. Connect once in Terminal (ssh -T git@{host}) to check \
             and accept its host key, then try again."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{AuthProblem, GitError};

    #[test]
    fn each_auth_failure_names_the_host_the_problem_and_the_fix() {
        for (remote, problem, fix) in [
            (
                "https://me@github.com/a/b.git/",
                AuthProblem::HttpsRejected,
                "access token",
            ),
            (
                "https://gitlab.com",
                AuthProblem::HttpsNoCredentials,
                "credential.helper",
            ),
            ("git@github.com", AuthProblem::SshKeyRefused, "ssh-add"),
            (
                "bitbucket.org",
                AuthProblem::SshUnknownHost,
                "ssh -T git@bitbucket.org",
            ),
        ] {
            let text = GitError::AuthFailed {
                remote: remote.into(),
                problem,
            }
            .to_string();
            let host = if remote.contains("gitlab") {
                "gitlab.com"
            } else if remote.contains("bitbucket") {
                "bitbucket.org"
            } else {
                "github.com"
            };
            assert!(text.contains(host), "{text}");
            assert!(text.contains(fix), "{text}");
            assert_eq!(text.lines().count(), 1, "one line for the banner: {text}");
        }
        let text = GitError::AuthFailed {
            remote: String::new(),
            problem: AuthProblem::SshKeyRefused,
        }
        .to_string();
        assert!(text.contains("refused by the remote."), "{text}");
    }
}
