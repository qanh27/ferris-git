//! Credential prompts from git and ssh, answered by the app.
//!
//! git and ssh run `$GIT_ASKPASS` / `$SSH_ASKPASS` with the prompt as the
//! only argument and read the answer from its stdout. That program is the
//! app binary itself with `FERRIS_ASKPASS=1` set ([`run_client`]): it sends
//! the prompt over a Unix socket to the running app ([`AskpassServer`]) and
//! prints the reply. Exiting non-zero tells git the prompt was cancelled.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;

/// Set to `1` when the app binary is started as the askpass program.
pub const MODE_VAR: &str = "FERRIS_ASKPASS";
const SOCKET_VAR: &str = "FERRIS_ASKPASS_SOCKET";
const TOKEN_VAR: &str = "FERRIS_ASKPASS_TOKEN";

/// What git needs to reach the app: set on [`crate::GitEnv`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Askpass {
    /// The program git and ssh run for a prompt.
    pub program: PathBuf,
    pub socket: PathBuf,
    /// Proves a connection came from a git the app started.
    pub token: String,
}

impl Askpass {
    /// The environment that routes git's and ssh's prompts to the app.
    pub fn vars(&self) -> [(&'static str, &std::ffi::OsStr); 6] {
        [
            ("GIT_ASKPASS", self.program.as_os_str()),
            ("SSH_ASKPASS", self.program.as_os_str()),
            // ssh asks through SSH_ASKPASS even with no display or terminal.
            ("SSH_ASKPASS_REQUIRE", "force".as_ref()),
            (MODE_VAR, "1".as_ref()),
            (SOCKET_VAR, self.socket.as_os_str()),
            (TOKEN_VAR, self.token.as_ref()),
        ]
    }
}

/// What is being asked for, from the prompt's wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    /// "Username for 'https://github.com': "
    Username,
    /// "Password for 'https://user@github.com': "
    Password,
    /// "Enter passphrase for key '/Users/me/.ssh/id_ed25519': "
    Passphrase,
    /// ssh's first-connection question: "Are you sure you want to continue
    /// connecting (yes/no/[fingerprint])?"
    HostKey,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    pub kind: PromptKind,
}

impl Prompt {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let lower = text.to_ascii_lowercase();
        let kind = if lower.starts_with("username for ") {
            PromptKind::Username
        } else if lower.starts_with("password for ") {
            PromptKind::Password
        } else if lower.contains("passphrase") {
            PromptKind::Passphrase
        } else if lower.contains("continue connecting") {
            PromptKind::HostKey
        } else if lower.contains("password") {
            PromptKind::Password
        } else {
            PromptKind::Other
        };
        Self { text, kind }
    }
}

/// Answers a prompt: `Some(reply)`, or `None` to cancel. Called on its own
/// thread per prompt, so it may block until the person answers.
pub type Answer = Arc<dyn Fn(Prompt) -> Option<String> + Send + Sync>;

/// Listens for prompts while it lives; dropping it stops listening and
/// removes the socket.
pub struct AskpassServer {
    config: Askpass,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AskpassServer {
    /// Listen on a socket in a new private folder under `base` (the system
    /// temp folder with `None`). `program` is what git will run.
    pub fn start(program: PathBuf, base: Option<&Path>, answer: Answer) -> std::io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = base.map_or_else(std::env::temp_dir, Path::to_path_buf);
        // Short: socket paths are limited to about 100 bytes.
        let dir = base.join(format!(
            "fa-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        }
        let socket = dir.join("s");
        let listener = UnixListener::bind(&socket)?;
        let token = random_token()?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            let token = token.clone();
            std::thread::Builder::new()
                .name("askpass".into())
                .spawn(move || accept(listener, &token, &stop, answer))?
        };
        Ok(Self {
            config: Askpass {
                program,
                socket,
                token,
            },
            dir,
            stop,
            thread: Some(thread),
        })
    }

    pub fn config(&self) -> &Askpass {
        &self.config
    }
}

impl Drop for AskpassServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees `stop`.
        let _ = UnixStream::connect(&self.config.socket);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn accept(listener: UnixListener, token: &str, stop: &AtomicBool, answer: Answer) {
    for conn in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(mut conn) = conn else { continue };
        let token = token.to_owned();
        let answer = answer.clone();
        // Each prompt waits on a person; others must not queue behind it.
        let _ = std::thread::Builder::new()
            .name("askpass-prompt".into())
            .spawn(move || {
                let reply = read_request(&mut conn)
                    .filter(|(t, _)| *t == token)
                    .and_then(|(_, prompt)| answer(Prompt::new(prompt)));
                let bytes = match reply {
                    Some(r) => format!("ok\n{r}"),
                    None => "cancel".to_owned(),
                };
                let _ = conn.write_all(bytes.as_bytes());
            });
    }
}

/// `token\nprompt…` up to EOF.
fn read_request(conn: &mut UnixStream) -> Option<(String, String)> {
    let mut text = String::new();
    conn.read_to_string(&mut text).ok()?;
    let (token, prompt) = text.split_once('\n')?;
    Some((token.to_owned(), prompt.to_owned()))
}

fn random_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The askpass program: forward `prompt` to the app and print the answer.
/// Returns the exit code: 0 with an answer, 1 when cancelled or the app is
/// unreachable (git then fails with an auth error, never hangs).
pub fn run_client(prompt: &str) -> i32 {
    let (Some(socket), Some(token)) = (std::env::var_os(SOCKET_VAR), std::env::var(TOKEN_VAR).ok())
    else {
        eprintln!("ferris-git askpass: not started by ferris-git");
        return 1;
    };
    match ask(Path::new(&socket), &token, prompt) {
        Ok(Some(reply)) => {
            println!("{reply}");
            0
        }
        Ok(None) => 1,
        Err(err) => {
            eprintln!("ferris-git askpass: {err}");
            1
        }
    }
}

fn ask(socket: &Path, token: &str, prompt: &str) -> std::io::Result<Option<String>> {
    let mut conn = UnixStream::connect(socket)?;
    conn.write_all(format!("{token}\n{prompt}").as_bytes())?;
    conn.shutdown(std::net::Shutdown::Write)?;
    let mut reply = String::new();
    conn.read_to_string(&mut reply)?;
    Ok(reply.strip_prefix("ok\n").map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::{AskpassServer, Prompt, PromptKind, ask};

    #[test]
    fn prompts_are_recognised() {
        use PromptKind::*;
        for (text, kind) in [
            ("Username for 'https://github.com': ", Username),
            ("Password for 'https://me@github.com': ", Password),
            (
                "Enter passphrase for key '/Users/me/.ssh/id_ed25519': ",
                Passphrase,
            ),
            (
                "The authenticity of host 'github.com' can't be established.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ",
                HostKey,
            ),
            ("me@host's password: ", Password),
            ("Something else", Other),
        ] {
            assert_eq!(Prompt::new(text).kind, kind, "{text}");
        }
    }

    #[test]
    fn a_prompt_round_trips_and_a_wrong_token_is_refused() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let server = AskpassServer::start(
            "/bin/false".into(),
            None,
            Arc::new(move |p: Prompt| {
                log.lock().unwrap().push(p.clone());
                (p.kind != PromptKind::Passphrase).then(|| "s3cret".to_owned())
            }),
        )
        .unwrap();
        let cfg = server.config().clone();
        assert_eq!(
            ask(&cfg.socket, &cfg.token, "Password for 'https://x': ").unwrap(),
            Some("s3cret".into())
        );
        assert_eq!(
            ask(&cfg.socket, &cfg.token, "Enter passphrase for key 'k': ").unwrap(),
            None,
            "cancelled"
        );
        assert_eq!(
            ask(&cfg.socket, "wrong", "Password for 'https://x': ").unwrap(),
            None
        );
        assert_eq!(
            seen.lock().unwrap().len(),
            2,
            "the wrong token never reached it"
        );
        let dir = cfg.socket.parent().unwrap().to_owned();
        drop(server);
        assert!(!dir.exists(), "socket folder removed");
    }

    /// Through `GitCommand`: git asks for a username and password, the
    /// askpass program forwards each over the socket, and git gets the
    /// answers. The program here is a shell stand-in for the app binary
    /// that speaks the same protocol (the app's own is tested in the app).
    #[test]
    fn git_prompts_reach_the_server_through_git_command() {
        let dir = std::env::temp_dir().join(format!("ferris-askpass-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("askpass.sh");
        std::fs::write(
            &program,
            "#!/bin/sh\n[ \"$FERRIS_ASKPASS\" = 1 ] || exit 2\nprintf '%s\\n%s' \"$FERRIS_ASKPASS_TOKEN\" \"$1\" \
             | nc -U \"$FERRIS_ASKPASS_SOCKET\" | sed -n '2p'\n",
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let server = AskpassServer::start(
            program,
            None,
            Arc::new(move |p: Prompt| {
                log.lock().unwrap().push(p.kind);
                Some(match p.kind {
                    PromptKind::Username => "me".to_owned(),
                    _ => "t0ken".to_owned(),
                })
            }),
        )
        .unwrap();
        let mut env = crate::GitEnv::detect().unwrap();
        env.askpass = Some(server.config().clone());
        let cli = crate::cli::GitCommand::new(env, &dir);
        let out = cli
            .run_with(
                crate::cli::Request::new(["-c", "credential.helper=", "credential", "fill"])
                    .stdin("protocol=https\nhost=ferris-askpass.invalid\n\n"),
            )
            .unwrap();
        let stdout = out.stdout_str();
        assert!(stdout.contains("username=me\n"), "{stdout}");
        assert!(stdout.contains("password=t0ken\n"), "{stdout}");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![PromptKind::Username, PromptKind::Password]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
