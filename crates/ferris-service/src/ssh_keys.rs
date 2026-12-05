//! SSH keys in `~/.ssh`: list them, generate an ed25519 one, and add one to
//! the agent (and its passphrase to the Keychain).
//!
//! Passphrases never go on a command line, where other processes could
//! read them. `ssh-keygen` and `ssh-add` are made to ask for them through
//! `SSH_ASKPASS` (forced), pointing at a tiny script that prints an
//! environment variable; the script itself holds no secret.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A key pair: the private file and its `.pub` beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshKey {
    pub private: PathBuf,
    pub public: PathBuf,
    /// `ED25519`, `RSA`, …
    pub kind: String,
    /// `SHA256:…`
    pub fingerprint: String,
    pub comment: String,
}

impl SshKey {
    pub fn name(&self) -> String {
        self.private
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SshError {
    #[error("Name the key with letters, digits, dots, dashes or underscores.")]
    BadName,
    #[error("{0} already exists. Choose another name.")]
    Exists(String),
    #[error("That passphrase doesn't open the key.")]
    WrongPassphrase,
    #[error("{tool} failed: {why}")]
    Failed { tool: &'static str, why: String },
}

pub type Result<T> = std::result::Result<T, SshError>;

/// How long one ssh tool may run before it is stopped.
const TOOL_TIMEOUT: Duration = Duration::from_secs(20);

struct Output {
    success: bool,
    stdout: String,
    stderr: String,
}

/// Run `cmd` with no stdin, stopping it after [`TOOL_TIMEOUT`].
fn run(tool: &'static str, mut cmd: Command) -> Result<Output> {
    let failed = |why: String| SshError::Failed { tool, why };
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(format!("it didn't start ({e})")))?;
    let deadline = Instant::now() + TOOL_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed("it took too long and was stopped".into()));
            }
            Err(e) => return Err(failed(e.to_string())),
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut stdout);
    }
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }
    Ok(Output {
        success: status.success(),
        stdout,
        stderr,
    })
}

/// A private folder holding the askpass script; removed when dropped.
struct Askpass {
    dir: PathBuf,
}

impl Askpass {
    fn new() -> Result<Self> {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        let failed = |e: std::io::Error| SshError::Failed {
            tool: "askpass",
            why: e.to_string(),
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("ferris-askpass-{}-{nanos}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(failed)?;
        let script = dir.join("askpass");
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf '%s\\n' \"$FERRIS_KEY_PASSPHRASE\"\n",
        )
        .map_err(failed)?;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .map_err(failed)?;
        Ok(Self { dir })
    }

    /// `program` answering its passphrase prompts with `passphrase`.
    fn command(&self, program: &str, passphrase: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.env("SSH_ASKPASS", self.dir.join("askpass"))
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("DISPLAY", ":0")
            .env("FERRIS_KEY_PASSPHRASE", passphrase);
        cmd
    }
}

impl Drop for Askpass {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `ssh-keygen -l` output: `256 SHA256:abc me@host (ED25519)`.
fn parse_fingerprint(line: &str) -> Option<(String, String, String)> {
    let line = line.trim();
    let (_bits, rest) = line.split_once(' ')?;
    let (fingerprint, rest) = rest.split_once(' ').unwrap_or((rest, ""));
    let open = rest.rfind('(')?;
    let kind = rest[open + 1..].strip_suffix(')')?;
    Some((
        fingerprint.to_owned(),
        rest[..open].trim().to_owned(),
        kind.to_owned(),
    ))
}

/// The key pairs in `dir` (each `.pub` with its private file), by name.
/// A missing folder has none.
pub fn list(dir: &Path) -> Result<Vec<SshKey>> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut keys = Vec::new();
    for entry in entries.flatten() {
        let public = entry.path();
        if public.extension().is_none_or(|e| e != "pub") {
            continue;
        }
        let private = public.with_extension("");
        if !private.is_file() {
            continue;
        }
        let mut cmd = Command::new("ssh-keygen");
        cmd.arg("-l").arg("-f").arg(&public);
        let out = run("ssh-keygen", cmd)?;
        // Not a key ssh-keygen reads: leave it out.
        let Some((fingerprint, comment, kind)) = out
            .success
            .then(|| parse_fingerprint(&out.stdout))
            .flatten()
        else {
            continue;
        };
        keys.push(SshKey {
            private,
            public,
            kind,
            fingerprint,
            comment,
        });
    }
    keys.sort_by_key(|k| k.name());
    Ok(keys)
}

/// Why `name` can't be a key file's name; `None` when it can.
pub fn name_problem(dir: &Path, name: &str) -> Option<SshError> {
    let ok = !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@'));
    if !ok {
        return Some(SshError::BadName);
    }
    [dir.join(name), dir.join(format!("{name}.pub"))]
        .iter()
        .any(|p| p.exists())
        .then(|| SshError::Exists(name.to_owned()))
}

/// Make an ed25519 key `name` in `dir` (created, private to the user, if
/// missing), protected by `passphrase` (empty: none).
pub fn generate(dir: &Path, name: &str, comment: &str, passphrase: &str) -> Result<SshKey> {
    if let Some(problem) = name_problem(dir, name) {
        return Err(problem);
    }
    if !dir.exists() {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)
            .map_err(|e| SshError::Failed {
                tool: "ssh-keygen",
                why: e.to_string(),
            })?;
    }
    let private = dir.join(name);
    let askpass = Askpass::new()?;
    let mut cmd = askpass.command("ssh-keygen", passphrase);
    cmd.args(["-q", "-t", "ed25519", "-C", comment, "-f"])
        .arg(&private);
    let out = run("ssh-keygen", cmd)?;
    if !out.success {
        return Err(SshError::Failed {
            tool: "ssh-keygen",
            why: out.stderr.trim().to_owned(),
        });
    }
    list(dir)?
        .into_iter()
        .find(|k| k.private == private)
        .ok_or_else(|| SshError::Failed {
            tool: "ssh-keygen",
            why: "the new key couldn't be read".into(),
        })
}

/// Load `key` into the agent (at `agent`, or the session's), checking
/// `passphrase` first: `ssh-add` would ask again forever. With `keychain`
/// the passphrase is also saved in the macOS Keychain.
pub fn add_to_agent(
    key: &SshKey,
    passphrase: &str,
    keychain: bool,
    agent: Option<&Path>,
) -> Result<()> {
    let askpass = Askpass::new()?;
    let mut check = askpass.command("ssh-keygen", passphrase);
    check.arg("-y").arg("-f").arg(&key.private);
    if !run("ssh-keygen", check)?.success {
        return Err(SshError::WrongPassphrase);
    }
    let mut add = askpass.command("ssh-add", passphrase);
    if keychain {
        add.arg("--apple-use-keychain");
    }
    add.arg(&key.private);
    if let Some(agent) = agent {
        add.env("SSH_AUTH_SOCK", agent);
    }
    let out = run("ssh-add", add)?;
    if out.success {
        Ok(())
    } else {
        Err(SshError::Failed {
            tool: "ssh-add",
            why: out.stderr.trim().to_owned(),
        })
    }
}

/// The public key's line, to copy or upload.
pub fn public_text(key: &SshKey) -> Result<String> {
    std::fs::read_to_string(&key.public)
        .map(|t| t.trim().to_owned())
        .map_err(|e| SshError::Failed {
            tool: "reading the public key",
            why: e.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::{
        SshError, add_to_agent, generate, list, name_problem, parse_fingerprint, public_text,
    };

    #[test]
    fn fingerprints_are_read() {
        assert_eq!(
            parse_fingerprint("256 SHA256:abc me@host two (ED25519)\n"),
            Some(("SHA256:abc".into(), "me@host two".into(), "ED25519".into()))
        );
        assert_eq!(
            parse_fingerprint("3072 SHA256:x no comment (RSA)").map(|f| f.2),
            Some("RSA".into())
        );
        assert_eq!(parse_fingerprint("garbage"), None);
    }

    #[test]
    fn names_are_checked() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        std::fs::write(dir.path().join("taken.pub"), "").unwrap();
        assert_eq!(name_problem(dir.path(), "id_ed25519"), None);
        assert_eq!(name_problem(dir.path(), "../x"), Some(SshError::BadName));
        assert_eq!(name_problem(dir.path(), ".hidden"), Some(SshError::BadName));
        assert_eq!(name_problem(dir.path(), "a b"), Some(SshError::BadName));
        assert_eq!(
            name_problem(dir.path(), "taken"),
            Some(SshError::Exists("taken".into()))
        );
    }

    /// A private agent for the test, killed when dropped.
    struct Agent(std::process::Child);
    impl Drop for Agent {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn keys_are_generated_listed_and_added_to_an_agent() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        let ssh = dir.path().join("ssh");
        assert!(list(&ssh).unwrap().is_empty(), "no folder yet");
        let pass = "p w\"1 $HOME";
        let key = generate(&ssh, "id_test", "me@laptop", pass).unwrap();
        assert_eq!(
            (key.kind.as_str(), key.comment.as_str()),
            ("ED25519", "me@laptop")
        );
        assert!(key.fingerprint.starts_with("SHA256:"));
        assert!(public_text(&key).unwrap().starts_with("ssh-ed25519 "));
        assert_eq!(list(&ssh).unwrap(), std::slice::from_ref(&key));
        assert_eq!(
            generate(&ssh, "id_test", "", ""),
            Err(SshError::Exists("id_test".into()))
        );
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&key.private)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "private key is private");

        let sock = dir.path().join("agent.sock");
        let _agent = Agent(
            std::process::Command::new("ssh-agent")
                .arg("-D")
                .arg("-a")
                .arg(&sock)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(
            add_to_agent(&key, "wrong", false, Some(&sock)),
            Err(SshError::WrongPassphrase)
        );
        add_to_agent(&key, pass, false, Some(&sock)).unwrap();
        let listed = std::process::Command::new("ssh-add")
            .arg("-l")
            .env("SSH_AUTH_SOCK", &sock)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&listed.stdout).contains(&key.fingerprint));
    }
}
