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
    /// The service turned the request down (400 / 422), in its words.
    #[error("{host} turned it down: {why}")]
    Rejected { host: &'static str, why: String },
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
fn curl_config(
    url: &str,
    hosting: Hosting,
    username: &str,
    token: &str,
    body: Option<&serde_json::Value>,
) -> Result<String> {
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
    if let Some(body) = body {
        lines.push("request = \"POST\"".to_owned());
        lines.push(format!(
            "header = {}",
            quote("Content-Type: application/json")
        ));
        // `data-raw`: a body starting with @ is not a file name.
        lines.push(format!("data-raw = {}", quote(&body.to_string())));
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
    request(hosting, url, username, token, None)
}

/// GET `url`, or POST `body` to it, with the account's token.
fn request(
    hosting: Hosting,
    url: &str,
    username: &str,
    token: &str,
    body: Option<&serde_json::Value>,
) -> Result<serde_json::Value> {
    let config = curl_config(url, hosting, username, token, body)?;
    let unreachable = |why: String| HostingError::Unreachable {
        host: hosting.label(),
        why,
    };
    let mut child = Command::new("/usr/bin/curl")
        .args([
            // First, or curl reads ~/.curlrc: `verbose` there would print
            // the token in the error text, `location-trusted` send it on
            // redirects to other hosts.
            "-q",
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
                // GitHub's detail is in errors[0]; its message is generic.
                j.pointer("/errors/0/message")
                    .or_else(|| j.get("message"))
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
        400 | 422 => Err(HostingError::Rejected {
            host: hosting.label(),
            why: message(),
        }),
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

/// Add `public_key` (one `ssh-ed25519 AAAA… comment` line) to the account,
/// named `title`.
pub fn upload_key(account: &Account, token: &str, title: &str, public_key: &str) -> Result<()> {
    let hosting = account.hosting;
    let user = &account.username;
    match hosting {
        Hosting::GitHub => {
            let body = serde_json::json!({ "title": title, "key": public_key });
            let url = format!("{}/user/keys", hosting.api());
            request(hosting, &url, user, token, Some(&body))?;
        }
        Hosting::Bitbucket => {
            let me = get_json(hosting, &format!("{}/user", hosting.api()), user, token)?;
            let uuid = me
                .get("uuid")
                .and_then(|u| u.as_str())
                .ok_or(HostingError::Unexpected(hosting.label()))?;
            // `{…}` braces, percent-encoded for the path.
            let uuid = uuid.replace('{', "%7B").replace('}', "%7D");
            let body = serde_json::json!({ "label": title, "key": public_key });
            let url = format!("{}/users/{uuid}/ssh-keys", hosting.api());
            request(hosting, &url, user, token, Some(&body))?;
        }
    }
    Ok(())
}

/// A repository an account can clone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRepo {
    /// `owner/name`.
    pub name: String,
    pub description: String,
    pub private: bool,
    pub https: String,
    pub ssh: String,
}

/// At most this many pages of 100 are read.
const MAX_PAGES: usize = 10;

/// Every repository the account owns or is a member of, most recently
/// updated first (up to 1000).
pub fn repositories(account: &Account, token: &str) -> Result<Vec<RemoteRepo>> {
    let hosting = account.hosting;
    let mut repos = Vec::new();
    match hosting {
        Hosting::GitHub => {
            for page in 1..=MAX_PAGES {
                let url = format!(
                    "{}/user/repos?per_page=100&sort=updated&page={page}",
                    hosting.api()
                );
                let json = get_json(hosting, &url, &account.username, token)?;
                let got = parse_github(&json).ok_or(HostingError::Unexpected(hosting.label()))?;
                let last = got.len() < 100;
                repos.extend(got);
                if last {
                    break;
                }
            }
        }
        Hosting::Bitbucket => {
            let mut url = Some(format!(
                "{}/repositories?role=member&pagelen=100&sort=-updated_on",
                hosting.api()
            ));
            for _ in 0..MAX_PAGES {
                let Some(next) = url.take() else { break };
                let json = get_json(hosting, &next, &account.username, token)?;
                let (got, more) =
                    parse_bitbucket(&json).ok_or(HostingError::Unexpected(hosting.label()))?;
                repos.extend(got);
                // Only follow pages on the API, so the token goes nowhere else.
                url = more.filter(|u| u.starts_with(&format!("{}/", hosting.api())));
            }
        }
    }
    Ok(repos)
}

fn text(v: &serde_json::Value, key: &str) -> String {
    v.get(key).and_then(|s| s.as_str()).unwrap_or("").to_owned()
}

/// A GitHub repository list as JSON text, read as [`repositories`] does
/// (dev snapshots feed one from a file).
pub fn github_repos_from_json(text: &str) -> Option<Vec<RemoteRepo>> {
    parse_github(&serde_json::from_str(text).ok()?)
}

fn parse_github(json: &serde_json::Value) -> Option<Vec<RemoteRepo>> {
    json.as_array()?
        .iter()
        .map(|r| {
            Some(RemoteRepo {
                name: r.get("full_name")?.as_str()?.to_owned(),
                description: text(r, "description"),
                private: r.get("private").and_then(|p| p.as_bool()).unwrap_or(false),
                https: text(r, "clone_url"),
                ssh: text(r, "ssh_url"),
            })
        })
        .collect()
}

/// A page's repositories and the next page's URL.
fn parse_bitbucket(json: &serde_json::Value) -> Option<(Vec<RemoteRepo>, Option<String>)> {
    let repos = json
        .get("values")?
        .as_array()?
        .iter()
        .map(|r| {
            let clone = |kind: &str| {
                r.pointer("/links/clone")
                    .and_then(|c| c.as_array())
                    .and_then(|c| {
                        c.iter()
                            .find(|l| l.get("name").and_then(|n| n.as_str()) == Some(kind))
                    })
                    .map(|l| text(l, "href"))
                    .unwrap_or_default()
            };
            Some(RemoteRepo {
                name: r.get("full_name")?.as_str()?.to_owned(),
                description: text(r, "description"),
                private: r
                    .get("is_private")
                    .and_then(|p| p.as_bool())
                    .unwrap_or(false),
                // Bitbucket puts the username in the URL; git asks for it
                // anyway, and the Keychain login covers the host.
                https: ferris_git::credential::split_user(&clone("https")).0,
                ssh: clone("ssh"),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let next = json.get("next").and_then(|n| n.as_str()).map(str::to_owned);
    Some((repos, next))
}

#[cfg(test)]
mod tests {
    use super::{
        HostingError, RemoteRepo, curl_config, parse_bitbucket, parse_github, read_response,
    };

    #[test]
    fn repository_lists_are_read_from_both_services() {
        let gh: serde_json::Value = serde_json::from_str(
            r#"[{"full_name":"ada/engine","description":null,"private":true,
                "clone_url":"https://github.com/ada/engine.git","ssh_url":"git@github.com:ada/engine.git"}]"#,
        )
        .unwrap();
        assert_eq!(
            parse_github(&gh).unwrap(),
            [RemoteRepo {
                name: "ada/engine".into(),
                description: String::new(),
                private: true,
                https: "https://github.com/ada/engine.git".into(),
                ssh: "git@github.com:ada/engine.git".into(),
            }]
        );
        let bb: serde_json::Value = serde_json::from_str(
            r#"{"values":[{"full_name":"team/site","description":"Web","is_private":false,
                "links":{"clone":[{"name":"https","href":"https://bo@bitbucket.org/team/site.git"},
                                   {"name":"ssh","href":"git@bitbucket.org:team/site.git"}]}}],
                "next":"https://api.bitbucket.org/2.0/repositories?page=2"}"#,
        )
        .unwrap();
        let (repos, next) = parse_bitbucket(&bb).unwrap();
        assert_eq!(repos[0].https, "https://bitbucket.org/team/site.git");
        assert_eq!(repos[0].ssh, "git@bitbucket.org:team/site.git");
        assert_eq!(repos[0].description, "Web");
        assert_eq!(
            next.as_deref(),
            Some("https://api.bitbucket.org/2.0/repositories?page=2")
        );
        assert!(parse_github(&serde_json::json!({"message": "x"})).is_none());
    }

    use ferris_core::Hosting;

    #[test]
    fn the_token_goes_in_curls_config_quoted() {
        let c = curl_config(
            "https://api.github.com/user",
            Hosting::GitHub,
            "",
            "gh\"p\\x",
            None,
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
            None,
        )
        .unwrap();
        assert!(b.contains(r#"user = "ada:t""#), "{b}");
        assert!(!b.contains("Authorization"));
        assert!(curl_config("u", Hosting::GitHub, "", "a\nurl = \"evil\"", None).is_err());
        assert!(!c.contains("POST"));
        let body = serde_json::json!({"key": "@/etc/passwd \"x\""});
        let p = curl_config("u", Hosting::GitHub, "", "t", Some(&body)).unwrap();
        assert!(p.contains(r#"request = "POST""#), "{p}");
        assert!(
            p.contains(r#"data-raw = "{\"key\":\"@/etc/passwd \\\"x\\\"\"}""#),
            "{p}"
        );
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
        assert_eq!(
            read_response(
                Hosting::GitHub,
                "{\"message\":\"Validation Failed\",\"errors\":[{\"message\":\"key is already in use\"}]}\n422"
            ),
            Err(HostingError::Rejected {
                host: "GitHub",
                why: "key is already in use".into()
            })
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
