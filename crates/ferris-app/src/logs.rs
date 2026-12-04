//! The app's log: one file per launch in `<data dir>/logs/`, the last few
//! kept. Every line passes through [`redact`] on its way to disk, so a
//! token in a remote URL never lands in a file.

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Old logs kept besides the current one.
pub const KEEP: usize = 5;
const NAME: &str = "ferris-git";

/// Where logs go: `logs/` next to the app's state (`FERRIS_STATE_DIR`
/// overrides it). Snapshot builds log only with that set.
pub fn dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FERRIS_STATE_DIR") {
        return Some(PathBuf::from(dir).join("logs"));
    }
    if cfg!(feature = "snapshot") {
        return None;
    }
    directories::ProjectDirs::from("", "", "ferris-git").map(|d| d.data_dir().join("logs"))
}

pub fn current(dir: &Path) -> PathBuf {
    dir.join(format!("{NAME}.log"))
}

fn numbered(dir: &Path, n: usize) -> PathBuf {
    dir.join(format!("{NAME}.{n}.log"))
}

/// Start a new log: `ferris-git.log` becomes `.1.log`, `.1` becomes `.2`,
/// and so on; the oldest past `keep` goes.
pub fn rotate(dir: &Path, keep: usize) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let _ = std::fs::remove_file(numbered(dir, keep));
    for n in (1..keep).rev() {
        let from = numbered(dir, n);
        if from.exists() {
            std::fs::rename(&from, numbered(dir, n + 1))?;
        }
    }
    let now = current(dir);
    if now.exists() {
        if keep == 0 {
            std::fs::remove_file(&now)?;
        } else {
            std::fs::rename(&now, numbered(dir, 1))?;
        }
    }
    Ok(())
}

/// Masks the user part of every URL: `https://me:token@host/x` →
/// `https://***@host/x`. Either half can be a token, so both go.
pub fn redact(text: &str) -> Cow<'_, str> {
    if !text.contains("://") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        // The authority runs to the next '/', space, quote or end.
        let end = tail
            .find(|c: char| c == '/' || c.is_whitespace() || matches!(c, '"' | '\'' | '>' | ')'))
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(user_end) => {
                out.push_str("***");
                out.push_str(&authority[user_end..]);
            }
            None => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// A file that redacts what is written to it. The formatter writes each
/// event in one call, so a URL is never split across writes.
struct Redacting(File);

impl Write for Redacting {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        self.0.write_all(redact(&text).as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Log to a new file in [`dir`] (or stderr when there is none). `RUST_LOG`
/// sets the level; the default is info.
pub fn init() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let file = dir().and_then(|dir| {
        rotate(&dir, KEEP).ok()?;
        File::create(current(&dir)).ok()
    });
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    let _ = match file {
        Some(file) => builder
            .with_ansi(false)
            .with_writer(Mutex::new(Redacting(file)))
            .try_init(),
        None => builder.with_writer(io::stderr).try_init(),
    };
}

/// Show the current log in Finder.
pub fn reveal() {
    let Some(dir) = dir() else {
        return;
    };
    let target = current(&dir);
    let target = if target.exists() { target } else { dir };
    if let Err(err) = std::process::Command::new("open")
        .arg("-R")
        .arg(&target)
        .spawn()
    {
        tracing::warn!("could not reveal {}: {err}", target.display());
    }
}

#[cfg(test)]
mod tests {
    use super::{current, numbered, redact, rotate};

    #[test]
    fn urls_lose_their_credentials() {
        for (input, want) in [
            (
                "push to https://me:ghp_s3cret@github.com/a/b.git failed",
                "push to https://***@github.com/a/b.git failed",
            ),
            ("https://ghp_tokenonly@github.com", "https://***@github.com"),
            (
                "'http://u:p@127.0.0.1:8080/r' and ssh://git@host:22/x",
                "'http://***@127.0.0.1:8080/r' and ssh://***@host:22/x",
            ),
            ("https://github.com/a/b.git", "https://github.com/a/b.git"),
            (
                "no urls here, user@example.com",
                "no urls here, user@example.com",
            ),
        ] {
            assert_eq!(redact(input), want, "{input}");
        }
    }

    #[test]
    fn each_launch_starts_a_new_file_and_old_ones_age_out() {
        let dir = std::env::temp_dir().join(format!("ferris-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for launch in 0..4 {
            rotate(&dir, 2).unwrap();
            std::fs::write(current(&dir), format!("launch {launch}")).unwrap();
        }
        let read = |p| std::fs::read_to_string(p).ok();
        assert_eq!(read(current(&dir)).as_deref(), Some("launch 3"));
        assert_eq!(read(numbered(&dir, 1)).as_deref(), Some("launch 2"));
        assert_eq!(read(numbered(&dir, 2)).as_deref(), Some("launch 1"));
        assert_eq!(read(numbered(&dir, 3)), None, "only two kept");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
