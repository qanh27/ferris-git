//! Logins asked for during a network op: which credential helper git uses,
//! and saving a login to the Keychain once the op worked.

use std::path::Path;

use ferris_core::{GitError, Result};

use crate::cli::{GitCommand, Request};
use crate::errors::classify;
use crate::{GitEnv, Repository};

/// A login to save. The password never shows in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct Login {
    /// Without the user part: `https://github.com`.
    pub url: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("url", &self.url)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// The URL quoted in a git prompt: "Password for 'https://me@host': " gives
/// `https://me@host`.
pub fn prompt_url(prompt: &str) -> Option<&str> {
    let start = prompt.find('\'')? + 1;
    let end = prompt.rfind('\'')?;
    (end > start).then(|| &prompt[start..end])
}

/// `https://me@host/x` → (`https://host/x`, `Some("me")`).
pub fn split_user(url: &str) -> (String, Option<String>) {
    let Some((scheme, rest)) = url.split_once("://") else {
        return (url.to_owned(), None);
    };
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    match authority.rsplit_once('@') {
        Some((user, host)) => {
            let path = if path.is_empty() {
                String::new()
            } else {
                format!("/{path}")
            };
            (format!("{scheme}://{host}{path}"), Some(user.to_owned()))
        }
        None => (url.to_owned(), None),
    }
}

impl Repository {
    /// The credential helper git uses here (the last one set; an empty value
    /// clears those before it), or `None`. With `url`, the one set for it
    /// (`credential.<url>.helper`, as `gh auth setup-git` sets) wins.
    pub fn credential_helper(&self, url: Option<&str>) -> Result<Option<String>> {
        helper_with(&self.cli, url)
    }

    /// Save `login` with `helper` only (`osxkeychain` in the app), as git
    /// does after a sign-in that worked.
    pub fn store_login(&self, helper: &str, login: &Login) -> Result<()> {
        store_with(&self.cli, helper, login)
    }
}

/// [`Repository::credential_helper`] outside any repository (run from
/// `dir`), for a clone that has no repository yet.
pub fn helper_in(env: &GitEnv, dir: &Path, url: Option<&str>) -> Result<Option<String>> {
    helper_with(&GitCommand::new(env.clone(), dir), url)
}

/// [`Repository::store_login`] outside any repository (run from `dir`).
pub fn store_login_in(env: &GitEnv, dir: &Path, helper: &str, login: &Login) -> Result<()> {
    store_with(&GitCommand::new(env.clone(), dir), helper, login)
}

/// The password `helper` (`osxkeychain`, or `store --file=…` in tests)
/// holds for `username` at `url` (`https://github.com`); `None` when it has
/// none. The helper is asked directly, so git never prompts.
pub fn stored_password_in(
    env: &GitEnv,
    dir: &Path,
    helper: &str,
    url: &str,
    username: &str,
) -> Result<Option<String>> {
    let (protocol, host) = url.split_once("://").ok_or_else(|| GitError::Other {
        command: "git credential get".to_owned(),
        stderr: format!("{url} isn't a URL"),
    })?;
    if [url, username].iter().any(|f| f.contains(['\n', '\0'])) {
        return Err(GitError::Other {
            command: "git credential get".to_owned(),
            stderr: "a login can't contain a line break".to_owned(),
        });
    }
    let mut words = helper.split_whitespace();
    let name = words.next().unwrap_or("osxkeychain");
    // git runs a helper given as a path or a `!` shell command itself; we
    // ask the helper directly, by name, so git can't prompt: only named
    // helpers (`osxkeychain`, `store`) can be read this way.
    if name.starts_with('!') || Path::new(name).is_absolute() {
        return Err(GitError::Other {
            command: "git credential get".to_owned(),
            stderr: format!(
                "the credential helper '{helper}' can't be read directly; only named helpers can"
            ),
        });
    }
    let mut args = vec![format!("credential-{name}")];
    args.extend(words.map(str::to_owned));
    args.push("get".to_owned());
    let input = format!("protocol={protocol}\nhost={host}\nusername={username}\n\n");
    let out = GitCommand::new(env.clone(), dir).run_with(Request::new(args).stdin(input))?;
    if !out.success() {
        return Err(classify(&out));
    }
    Ok(out
        .stdout_str()
        .lines()
        .find_map(|l| l.strip_prefix("password="))
        .filter(|p| !p.is_empty())
        .map(str::to_owned))
}

/// Forget the login for `username` at `url` in `helper` only.
pub fn erase_login_in(
    env: &GitEnv,
    dir: &Path,
    helper: &str,
    url: &str,
    username: &str,
) -> Result<()> {
    if [url, username].iter().any(|f| f.contains(['\n', '\0'])) {
        return Err(GitError::Other {
            command: "git credential reject".to_owned(),
            stderr: "a login can't contain a line break".to_owned(),
        });
    }
    let only = format!("credential.helper={helper}");
    let out = GitCommand::new(env.clone(), dir).run_with(
        Request::new([
            "-c",
            "credential.helper=",
            "-c",
            only.as_str(),
            "credential",
            "reject",
        ])
        .stdin(format!("url={url}\nusername={username}\n\n")),
    )?;
    if out.success() {
        Ok(())
    } else {
        Err(classify(&out))
    }
}

fn helper_with(cli: &GitCommand, url: Option<&str>) -> Result<Option<String>> {
    let out = match url {
        Some(url) => cli.run(["config", "--get-urlmatch", "credential.helper", url])?,
        None => cli.run(["config", "--get-all", "credential.helper"])?,
    };
    // Exit 1: not set.
    if !out.success() {
        return if out.exit_code == Some(1) {
            Ok(None)
        } else {
            Err(classify(&out))
        };
    }
    let mut helper = None;
    for line in out.stdout_str().lines() {
        let line = line.trim();
        helper = (!line.is_empty()).then(|| line.to_owned());
    }
    Ok(helper)
}

fn store_with(cli: &GitCommand, helper: &str, login: &Login) -> Result<()> {
    for field in [&login.url, &login.username, &login.password] {
        if field.contains(['\n', '\0']) {
            return Err(GitError::Other {
                command: "git credential approve".to_owned(),
                stderr: "a login can't contain a line break".to_owned(),
            });
        }
    }
    let input = format!(
        "url={}\nusername={}\npassword={}\n\n",
        login.url, login.username, login.password
    );
    let only = format!("credential.helper={helper}");
    let out = cli.run_with(
        Request::new([
            "-c",
            "credential.helper=",
            "-c",
            only.as_str(),
            "credential",
            "approve",
        ])
        .stdin(input),
    )?;
    if out.success() {
        Ok(())
    } else {
        Err(classify(&out))
    }
}

#[cfg(test)]
mod tests {
    use super::{Login, prompt_url, split_user};
    use crate::{GitEnv, Repository};

    #[test]
    fn logins_are_stored_read_back_and_erased_in_one_helper() {
        let env = GitEnv::detect().unwrap();
        let dir = ferris_testutil::TempDir::new().unwrap();
        let file = dir.path().join("creds");
        let helper = format!("store --file={}", file.display());
        let url = "https://github.com";
        let got = || super::stored_password_in(&env, dir.path(), &helper, url, "ada").unwrap();
        assert_eq!(got(), None);
        super::store_login_in(
            &env,
            dir.path(),
            &helper,
            &Login {
                url: url.into(),
                username: "ada".into(),
                password: "tok123".into(),
            },
        )
        .unwrap();
        assert_eq!(got().as_deref(), Some("tok123"));
        assert_eq!(
            super::stored_password_in(&env, dir.path(), &helper, url, "bob").unwrap(),
            None,
            "another user"
        );
        super::erase_login_in(&env, dir.path(), &helper, url, "ada").unwrap();
        assert_eq!(got(), None);
    }

    #[test]
    fn reads_prompts() {
        assert_eq!(
            prompt_url("Password for 'https://me@github.com': "),
            Some("https://me@github.com")
        );
        assert_eq!(prompt_url("Enter passphrase: "), None);
        assert_eq!(
            split_user("https://me@github.com"),
            ("https://github.com".into(), Some("me".into()))
        );
        assert_eq!(
            split_user("https://me@host.example/team/repo.git"),
            (
                "https://host.example/team/repo.git".into(),
                Some("me".into())
            )
        );
        assert_eq!(
            split_user("https://github.com"),
            ("https://github.com".into(), None)
        );
        let login = Login {
            url: "https://h".into(),
            username: "me".into(),
            password: "secret".into(),
        };
        assert!(!format!("{login:?}").contains("secret"));
    }

    #[test]
    fn helper_and_store() {
        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        // Whatever the machine sets, a repo-level empty value clears it.
        fx.git(&["config", "credential.helper", ""]);
        assert_eq!(repo.credential_helper(None).unwrap(), None);
        let file = fx.path().with_extension("creds");
        let _ = std::fs::remove_file(&file);
        let helper = format!("store --file={}", file.display());
        fx.git(&["config", "--add", "credential.helper", &helper]);
        assert_eq!(
            repo.credential_helper(None).unwrap().as_deref(),
            Some(helper.as_str())
        );
        // One set for a URL wins for that URL only.
        fx.git(&[
            "config",
            "credential.https://scoped.example.helper",
            "scoped",
        ]);
        let for_url = |url| repo.credential_helper(Some(url)).unwrap();
        assert_eq!(for_url("https://scoped.example").as_deref(), Some("scoped"));
        assert_eq!(
            for_url("https://other.example").as_deref(),
            Some(helper.as_str())
        );
        let login = Login {
            url: "https://host.example".into(),
            username: "me".into(),
            password: "tok en".into(),
        };
        repo.store_login(&helper, &login).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert_eq!(saved.trim(), "https://me:tok%20en@host.example");
        let bad = Login {
            password: "a\nb".into(),
            ..login
        };
        assert!(repo.store_login(&helper, &bad).is_err());
        let _ = std::fs::remove_file(&file);
    }
}
