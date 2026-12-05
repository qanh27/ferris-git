//! Hosting accounts: checking a token with the service's API, and keeping
//! it in the Keychain through git's credential helper, filed under the
//! host's HTTPS URL, so git's own pushes and pulls use it too.
//!
//! Requests go through the system's `curl` (it uses the system's trust
//! store and proxies). The token is passed on curl's stdin, never on its
//! command line, where other processes could read it.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use ferris_core::{Account, Hosting};
use ferris_git::GitEnv;
use ferris_git::credential::{Login, erase_login_in, store_login_in, stored_password_in};

/// Where tokens are kept.
const HELPER: &str = "osxkeychain";

/// Why a request failed, as a sentence to show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostingError {
    #[error("{0} refused the token. Check it is right and hasn't expired.")]
    Refused(&'static str),
    #[error("The token can't do this. {0}")]
    Forbidden(String),
    #[error("Couldn't reach {host}: {why}")]
    Unreachable { host: &'static str, why: String },
    #[error("{0} answered in a way ferris-git doesn't understand.")]
    Unexpected(&'static str),
    #[error("Couldn't use the Keychain: {0}")]
    Keychain(String),
    #[error("No token is saved for {0}. Remove the account and add it again.")]
    NoToken(String),
}

pub type Result<T> = std::result::Result<T, HostingError>;

/// curl's config, read from stdin: one `key = "value"` per line.
fn curl_config(url: &str, hosting: Hosting, username: &str, token: &str) -> Result<String> {
    let quote = |v: &str| format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""));
    if [url, username, token]
        .iter()
        .any(|f| f.contains(['\n', '\r', '\0']))
    {
        return Err(HostingError::Refused(hosting.label()));
    }
    let mut lines = vec![
        format!("url = {}", quote(url)),
        format!("header = {}", quote("User-Agent: ferris-git")),
    ];
    match hosting {
        Hosting::GitHub => {
            lines.push(format!(
                "header = {}",
                quote(&format!("Authorization: Bearer {token}"))
            ));
            lines.push(format!(
                "header = {}",
                quote("Accept: application/vnd.github+json")
            ));
        }
        Hosting::Bitbucket => {
            lines.push(format!("user = {}", quote(&format!("{username}:{token}"))))
        }
    }
    Ok(lines.join("\n") + "\n")
}

/// GET `url` with the account's token; the JSON body on a 2xx.
pub fn get_json(
    hosting: Hosting,
    url: &str,
    username: &str,
    token: &str,
) -> Result<serde_json::Value> {
    let config = curl_config(url, hosting, username, token)?;
    let unreachable = |why: String| HostingError::Unreachable {
        host: hosting.label(),
        why,
    };
    let mut child = Command::new("/usr/bin/curl")
        .args([
            "--silent",
            "--show-error",
            "--max-time",
            "30",
            "--config",
            "-",
        ])
        .args(["--write-out", "\n%{http_code}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| unreachable(format!("curl didn't start ({e})")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(config.as_bytes())
            .map_err(|e| unreachable(e.to_string()))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| unreachable(e.to_string()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let why = stderr.trim().trim_start_matches("curl: ").to_owned();
        return Err(unreachable(why));
    }
    read_response(hosting, &String::from_utf8_lossy(&out.stdout))
}

/// curl's output: the body, then the status code on the last line.
fn read_response(hosting: Hosting, text: &str) -> Result<serde_json::Value> {
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", text));
    let code: u16 = code
        .trim()
        .parse()
        .map_err(|_| HostingError::Unexpected(hosting.label()))?;
    let json: Option<serde_json::Value> = serde_json::from_str(body).ok();
    let message = || {
        json.as_ref()
            .and_then(|j| {
                j.get("message")
                    .or_else(|| j.pointer("/error/message"))
                    .and_then(|m| m.as_str())
            })
            .unwrap_or("")
            .to_owned()
    };
    match code {
        200..=299 => json.ok_or(HostingError::Unexpected(hosting.label())),
        401 => Err(HostingError::Refused(hosting.label())),
        403 => Err(HostingError::Forbidden(message())),
        _ => Err(HostingError::Unreachable {
            host: hosting.label(),
            why: format!("it answered {code} {}", message())
                .trim()
                .to_owned(),
        }),
    }
}

/// The account's name as the service knows it, if the token works.
/// Bitbucket needs the username (or email) the token belongs to; GitHub
/// works it out from the token.
pub fn check_token(hosting: Hosting, username: &str, token: &str) -> Result<String> {
    let json = get_json(hosting, &format!("{}/user", hosting.api()), username, token)?;
    let key = match hosting {
        Hosting::GitHub => "login",
        Hosting::Bitbucket => "username",
    };
    json.get(key)
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or(HostingError::Unexpected(hosting.label()))
}

/// Keep a checked token in the Keychain.
pub fn save_token(env: &GitEnv, home: &Path, account: &Account, token: &str) -> Result<()> {
    store_login_in(
        env,
        home,
        HELPER,
        &Login {
            url: account.hosting.git_url().to_owned(),
            username: account.username.clone(),
            password: token.to_owned(),
        },
    )
    .map_err(|e| HostingError::Keychain(e.to_string()))
}

/// The account's token from the Keychain.
pub fn token(env: &GitEnv, home: &Path, account: &Account) -> Result<String> {
    stored_password_in(
        env,
        home,
        HELPER,
        account.hosting.git_url(),
        &account.username,
    )
    .map_err(|e| HostingError::Keychain(e.to_string()))?
    .ok_or_else(|| HostingError::NoToken(account.username.clone()))
}

/// Forget the account's token.
pub fn forget_token(env: &GitEnv, home: &Path, account: &Account) -> Result<()> {
    erase_login_in(
        env,
        home,
        HELPER,
        account.hosting.git_url(),
        &account.username,
    )
    .map_err(|e| HostingError::Keychain(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{HostingError, curl_config, read_response};
    use ferris_core::Hosting;

    #[test]
    fn the_token_goes_in_curls_config_quoted() {
        let c = curl_config(
            "https://api.github.com/user",
            Hosting::GitHub,
            "",
            "gh\"p\\x",
        )
        .unwrap();
        assert!(
            c.contains(r#"header = "Authorization: Bearer gh\"p\\x""#),
            "{c}"
        );
        let b = curl_config(
            "https://api.bitbucket.org/2.0/user",
            Hosting::Bitbucket,
            "ada",
            "t",
        )
        .unwrap();
        assert!(b.contains(r#"user = "ada:t""#), "{b}");
        assert!(!b.contains("Authorization"));
        assert!(curl_config("u", Hosting::GitHub, "", "a\nurl = \"evil\"").is_err());
    }

    #[test]
    fn responses_become_json_or_a_reason() {
        assert_eq!(
            read_response(Hosting::GitHub, "{\"login\":\"ada\"}\n200").unwrap()["login"],
            "ada"
        );
        assert_eq!(
            read_response(Hosting::GitHub, "{\"message\":\"Bad credentials\"}\n401"),
            Err(HostingError::Refused("GitHub"))
        );
        assert_eq!(
            read_response(
                Hosting::Bitbucket,
                "{\"error\":{\"message\":\"Scope missing\"}}\n403"
            ),
            Err(HostingError::Forbidden("Scope missing".into()))
        );
        assert!(matches!(
            read_response(Hosting::GitHub, "<html>\n502"),
            Err(HostingError::Unreachable { .. })
        ));
        assert_eq!(
            read_response(Hosting::GitHub, "garbage"),
            Err(HostingError::Unexpected("GitHub"))
        );
    }
}
