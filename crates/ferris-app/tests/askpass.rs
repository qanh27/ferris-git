//! The app binary as git's askpass program, end to end: git prompts, the
//! binary forwards the prompt over the socket, the answer reaches git.
// Helpers outside #[test] fns aren't covered by clippy's allow-unwrap-in-tests.
#![allow(clippy::unwrap_used)]

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use ferris_service::askpass::{AskpassServer, Prompt, PromptKind};

fn credential_fill(vars: &[(&str, &std::ffi::OsStr)]) -> String {
    let mut child = Command::new("git")
        .args(["-c", "credential.helper=", "credential", "fill"])
        .envs(vars.iter().copied())
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"protocol=https\nhost=ferris-askpass.invalid\n\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn git_gets_answers_from_the_app_and_a_cancel_fails_it() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let cancel = Arc::new(Mutex::new(false));
    let refuse = cancel.clone();
    let server = AskpassServer::start(
        env!("CARGO_BIN_EXE_ferris-git").into(),
        None,
        Arc::new(move |p: Prompt| {
            log.lock().unwrap().push(p.text.clone());
            if *refuse.lock().unwrap() {
                return None;
            }
            Some(match p.kind {
                PromptKind::Username => "me".to_owned(),
                _ => "t0ken".to_owned(),
            })
        }),
    )
    .unwrap();
    let vars = server.config().vars();

    let out = credential_fill(&vars);
    assert!(out.contains("username=me\n"), "{out}");
    assert!(out.contains("password=t0ken\n"), "{out}");
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            "Username for 'https://ferris-askpass.invalid': ".to_owned(),
            "Password for 'https://me@ferris-askpass.invalid': ".to_owned(),
        ]
    );

    // Cancelled in the app: git gets no credentials and does not hang.
    *cancel.lock().unwrap() = true;
    let out = credential_fill(&vars);
    assert!(!out.contains("password="), "{out}");
}
