//! Other apps the person works in: their terminal and their editor. Apps open
//! through `open -a`, which finds them wherever they're installed and needs
//! nothing on `PATH`; a custom editor is a shell command.

use std::ffi::OsString;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// A command to start: program and arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub program: OsString,
    pub args: Vec<OsString>,
}

impl Launch {
    fn open_app(app: &str, path: &Path) -> Self {
        Self {
            program: "open".into(),
            args: vec!["-a".into(), app.into(), path.into()],
        }
    }

    /// Run it to the end, with the reason if it failed. `open -a` returns as
    /// soon as the app has been asked, and fails when the app isn't installed,
    /// so this blocks only briefly (a custom editor command may wait longer):
    /// call it off the UI thread.
    pub fn run(&self) -> Result<(), String> {
        let out = std::process::Command::new(&self.program)
            .args(&self.args)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|err| err.to_string())?;
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(match stderr.lines().find(|l| !l.trim().is_empty()) {
            Some(line) => line.trim().to_string(),
            None => out.status.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalApp {
    /// Apple's Terminal.
    #[default]
    Terminal,
    ITerm,
    Ghostty,
    Warp,
    /// Any other app, by name ("Kitty", "WezTerm").
    Custom {
        app: String,
    },
}

impl TerminalApp {
    pub fn label(&self) -> &str {
        match self {
            Self::Terminal => "Terminal",
            Self::ITerm => "iTerm",
            Self::Ghostty => "Ghostty",
            Self::Warp => "Warp",
            Self::Custom { app } => app,
        }
    }

    /// The banner text when it can't be opened.
    pub fn failure(&self) -> String {
        format!(
            "Couldn't open {}. Install it, or choose another terminal in Settings.",
            self.label()
        )
    }

    /// Open the terminal in `dir`.
    pub fn launch(&self, dir: &Path) -> Launch {
        let app = match self {
            Self::ITerm => "iTerm",
            other => other.label(),
        };
        Launch::open_app(app, dir)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Editor {
    #[default]
    VsCode,
    Cursor,
    Zed,
    SublimeText,
    Xcode,
    /// A shell command; the path is appended as its last argument
    /// (`nvim` in a terminal wrapper, `idea`, `mate -w`).
    Custom {
        command: String,
    },
}

impl Editor {
    pub fn label(&self) -> &str {
        match self {
            Self::VsCode => "Visual Studio Code",
            Self::Cursor => "Cursor",
            Self::Zed => "Zed",
            Self::SublimeText => "Sublime Text",
            Self::Xcode => "Xcode",
            Self::Custom { .. } => "Custom",
        }
    }

    /// The banner text when it can't be opened.
    pub fn failure(&self) -> String {
        match self {
            Self::Custom { .. } => "Your editor command failed. Check it in Settings.".to_string(),
            app => format!(
                "Couldn't open {}. Install it, or choose another editor in Settings.",
                app.label()
            ),
        }
    }

    /// Open `path` (the repository, or a file in it) in the editor.
    pub fn launch(&self, path: &Path) -> Launch {
        match self {
            // An empty command would make the shell run the file itself:
            // open it in the default text editor instead.
            Self::Custom { command } if command.trim().is_empty() => Launch {
                program: "open".into(),
                args: vec!["-t".into(), path.into()],
            },
            // The path goes in as "$1", never into the command text.
            Self::Custom { command } => Launch {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("{command} \"$1\"").into(),
                    "sh".into(),
                    path.into(),
                ],
            },
            app => Launch::open_app(app.label(), path),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(l: &Launch) -> Vec<String> {
        std::iter::once(&l.program)
            .chain(&l.args)
            .map(|s| s.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn terminals_open_in_the_repository() {
        let dir = Path::new("/work/my repo");
        for (t, app) in [
            (TerminalApp::Terminal, "Terminal"),
            (TerminalApp::ITerm, "iTerm"),
            (TerminalApp::Ghostty, "Ghostty"),
            (TerminalApp::Warp, "Warp"),
            (
                TerminalApp::Custom {
                    app: "WezTerm".into(),
                },
                "WezTerm",
            ),
        ] {
            assert_eq!(argv(&t.launch(dir)), ["open", "-a", app, "/work/my repo"]);
        }
    }

    #[test]
    fn editors_open_the_path() {
        let path = Path::new("/work/my repo/src/main.rs");
        for (e, app) in [
            (Editor::VsCode, "Visual Studio Code"),
            (Editor::Cursor, "Cursor"),
            (Editor::Zed, "Zed"),
            (Editor::SublimeText, "Sublime Text"),
            (Editor::Xcode, "Xcode"),
        ] {
            assert_eq!(
                argv(&e.launch(path)),
                ["open", "-a", app, path.to_str().unwrap()]
            );
        }
        let custom = Editor::Custom {
            command: "mate -w".into(),
        };
        assert_eq!(
            argv(&custom.launch(path)),
            [
                "/bin/sh",
                "-c",
                "mate -w \"$1\"",
                "sh",
                path.to_str().unwrap()
            ]
        );
        let empty = Editor::Custom {
            command: "  ".into(),
        };
        assert_eq!(
            argv(&empty.launch(path)),
            ["open", "-t", path.to_str().unwrap()],
            "an empty command must not let the shell run the file"
        );
    }

    #[test]
    fn a_missing_app_is_reported_not_ignored() {
        let missing = TerminalApp::Custom {
            app: "No Such Terminal 7f3a".into(),
        };
        let err = missing.launch(Path::new("/tmp")).run().unwrap_err();
        assert!(!err.is_empty());
        assert_eq!(
            missing.failure(),
            "Couldn't open No Such Terminal 7f3a. Install it, or choose another terminal in Settings."
        );
        assert_eq!(
            Editor::Zed.failure(),
            "Couldn't open Zed. Install it, or choose another editor in Settings."
        );
        let broken = Editor::Custom {
            command: "exit 3;".into(),
        };
        assert!(broken.launch(Path::new("/tmp")).run().is_err());
        assert_eq!(
            broken.failure(),
            "Your editor command failed. Check it in Settings."
        );
        let fine = Editor::Custom {
            command: "true".into(),
        };
        assert_eq!(fine.launch(Path::new("/tmp")).run(), Ok(()));
    }

    #[test]
    fn a_custom_editor_gets_the_path_as_one_argument() {
        // Spaces and quotes in the path stay one argument, never shell text.
        let dir = ferris_testutil::TempDir::new().unwrap();
        let out = dir.path().join("got");
        let command = format!("printf '%s|' >'{}'", out.display());
        let path = Path::new("/tmp/a b/it's \"here\".txt");
        let launch = Editor::Custom { command }.launch(path);
        let status = std::process::Command::new(&launch.program)
            .args(&launch.args)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            std::fs::read_to_string(out).unwrap(),
            "/tmp/a b/it's \"here\".txt|"
        );
    }

    #[test]
    fn choices_are_stored_by_name() {
        assert_eq!(
            serde_json::to_string(&TerminalApp::ITerm).unwrap(),
            "\"i-term\""
        );
        assert_eq!(
            serde_json::to_string(&Editor::SublimeText).unwrap(),
            "\"sublime-text\""
        );
    }
}
