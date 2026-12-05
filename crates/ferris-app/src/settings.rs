//! The person's settings, kept in `settings.toml` beside `state.json`. Every
//! change applies at once: views read the `Settings` global and redraw when
//! it changes.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ferris_core::{DiffOptions, ExternalTool};
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};

use crate::external::{Editor, TerminalApp};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeChoice {
    /// Porcelain in light mode, Midnight in dark.
    #[default]
    MatchMacos,
    Midnight,
    Porcelain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeChoice,
    /// Code size in the diff, in px: 12, 13 or 14.
    pub code_size: u8,
    pub diff: DiffSettings,
    /// Minutes between automatic fetches; 0 is off.
    pub fetch_every_minutes: u32,
    pub tools: Tools,
    /// The git to use; `None` finds it on `PATH` and the usual places.
    pub git_path: Option<PathBuf>,
    /// Where the Clone dialog puts new clones; `None` is the home folder.
    pub clone_into: Option<PathBuf>,
    /// The person's own commands, in the commit, file and Repository menus.
    pub custom_actions: Vec<crate::windows::custom_actions::CustomAction>,
    /// Signed-in hosting accounts; their tokens are in the Keychain.
    pub accounts: Vec<ferris_core::Account>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiffSettings {
    pub context_lines: u32,
    pub ignore_whitespace: bool,
    pub highlight_words: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tools {
    pub diff_and_merge: ExternalTool,
    pub terminal: TerminalApp,
    pub editor: Editor,
}

pub const CODE_SIZES: [u8; 3] = [12, 13, 14];
pub const CONTEXT_LINES: [u32; 4] = [1, 3, 5, 10];
pub const FETCH_MINUTES: [u32; 4] = [0, 5, 10, 30];

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            code_size: 12,
            diff: DiffSettings::default(),
            fetch_every_minutes: 10,
            tools: Tools::default(),
            git_path: None,
            clone_into: None,
            custom_actions: Vec::new(),
            accounts: Vec::new(),
        }
    }
}

impl Default for DiffSettings {
    fn default() -> Self {
        Self {
            context_lines: 3,
            ignore_whitespace: false,
            highlight_words: true,
        }
    }
}

impl Settings {
    /// Values a hand-edited file could put out of range, brought back in.
    fn sanitised(mut self) -> Self {
        if !CODE_SIZES.contains(&self.code_size) {
            self.code_size = Self::default().code_size;
        }
        // At least one: a hunk with no context lines is a patch `git apply`
        // refuses, so no line could be staged.
        self.diff.context_lines = self.diff.context_lines.clamp(1, 100);
        self
    }

    pub fn diff_options(&self) -> DiffOptions {
        DiffOptions {
            context: self.diff.context_lines,
            ignore_whitespace: self.diff.ignore_whitespace,
        }
    }

    pub fn fetch_every(&self) -> Option<Duration> {
        (self.fetch_every_minutes > 0)
            .then(|| Duration::from_secs(u64::from(self.fetch_every_minutes) * 60))
    }

    /// Height of a diff row for the code size.
    pub fn diff_row_height(&self) -> f32 {
        f32::from(self.code_size) + 8.
    }

    pub fn clone_base(&self) -> PathBuf {
        self.clone_into.clone().unwrap_or_else(|| {
            std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from)
        })
    }
}

impl Global for Settings {}

/// What went wrong reading or saving `settings.toml`, as a sentence to show
/// in Settings; `None` when nothing did.
#[derive(Debug, Clone, Default)]
pub struct FileProblem(pub Option<String>);

impl Global for FileProblem {}

/// The settings in effect (the defaults until loaded).
pub fn get(cx: &App) -> &Settings {
    static DEFAULT: std::sync::OnceLock<Settings> = std::sync::OnceLock::new();
    cx.try_global::<Settings>()
        .unwrap_or_else(|| DEFAULT.get_or_init(Settings::default))
}

/// `settings.toml` beside the app's state; `None` keeps them in memory only.
pub fn default_path() -> Option<PathBuf> {
    crate::state::default_path().map(|p| p.with_file_name("settings.toml"))
}

/// The file's settings, or the defaults and why the file couldn't be read.
/// Only a missing file is not a problem: one that can't be opened (its
/// permissions, say) is reported, not quietly replaced by the defaults.
pub fn load(path: &Path) -> (Settings, Option<String>) {
    let reason = match std::fs::read_to_string(path) {
        Ok(text) => match toml::from_str::<Settings>(&text) {
            Ok(s) => return (s.sanitised(), None),
            // One bad value (a setting from a newer version, say) makes
            // the whole file unreadable, and the next save rewrites it
            // with defaults: keep a copy of it first.
            Err(err) => match keep_copy(path) {
                Some(copy) => format!(
                    "{} (a copy is kept as {})",
                    err.message(),
                    copy.file_name().map_or_else(
                        || copy.display().to_string(),
                        |n| n.to_string_lossy().into_owned()
                    )
                ),
                None => err.message().to_owned(),
            },
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (Settings::default(), None);
        }
        Err(err) => err.to_string(),
    };
    tracing::warn!("ignoring unreadable {}: {reason}", path.display());
    (Settings::default(), Some(reason))
}

/// Copy an unreadable settings file to `settings.toml.bad-<secs>`.
fn keep_copy(path: &Path) -> Option<PathBuf> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let copy = path.with_extension(format!("toml.bad-{secs}"));
    match std::fs::copy(path, &copy) {
        Ok(_) => Some(copy),
        Err(err) => {
            tracing::warn!("could not keep a copy of {}: {err}", path.display());
            None
        }
    }
}

/// Write via a temporary file and a rename.
pub fn save(path: &Path, settings: &Settings) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = toml::to_string_pretty(settings).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("toml.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Load the settings into the app at start-up.
pub fn init(cx: &mut App) {
    let (settings, problem) = default_path()
        .map(|p| load(&p))
        .unwrap_or_else(|| (Settings::default(), None));
    cx.set_global(settings);
    cx.set_global(FileProblem(problem.map(|reason| {
        format!("settings.toml couldn't be read: {reason}. Changing a setting here rewrites it.")
    })));
}

/// Change the settings: apply now (observers of the global redraw) and save.
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let mut next = get(cx).clone();
    change(&mut next);
    if &next == get(cx) {
        return;
    }
    if let Some(path) = default_path() {
        // A failed save still applies the change, for this session only;
        // say so rather than lose it quietly at the next start.
        let problem = save(&path, &next).err().map(|err| {
            tracing::warn!("could not save {}: {err}", path.display());
            format!(
                "Couldn't save settings.toml: {err}. Changes last until you quit; \
                 check that you can write to {}.",
                path.parent().unwrap_or(&path).display()
            )
        });
        cx.set_global(FileProblem(problem));
    }
    cx.set_global(next);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_file_means_defaults_without_a_problem() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        assert!(load(&dir.path().join("missing.toml")).1.is_none());
        // A path that can't be read as a file: reported, not ignored.
        let (settings, problem) = load(dir.path());
        assert_eq!(settings, Settings::default());
        assert!(problem.is_some());
    }

    #[test]
    fn round_trips_through_the_file() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        let path = dir.path().join("settings.toml");
        let mut s = Settings {
            theme: ThemeChoice::Porcelain,
            code_size: 14,
            fetch_every_minutes: 0,
            git_path: Some("/opt/homebrew/bin/git".into()),
            ..Settings::default()
        };
        s.diff.ignore_whitespace = true;
        s.tools.diff_and_merge = ExternalTool::Custom {
            diff: r#"bcomp "$LOCAL" "$REMOTE""#.into(),
            merge: String::new(),
            trust_exit_code: true,
        };
        s.tools.terminal = TerminalApp::Custom {
            app: "WezTerm".into(),
        };
        save(&path, &s).unwrap();
        assert_eq!(load(&path), (s, None));
        assert!(!path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn missing_keys_take_defaults_and_unknown_ones_are_ignored() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(
            &path,
            "theme = \"midnight\"\nfuture = 1\n[diff]\ncontext_lines = 5\n",
        )
        .unwrap();
        let (s, problem) = load(&path);
        assert_eq!(problem, None);
        assert_eq!(s.theme, ThemeChoice::Midnight);
        assert_eq!(s.diff.context_lines, 5);
        assert!(s.diff.highlight_words, "default kept");
        assert_eq!(s.fetch_every_minutes, 10);
        assert_eq!(
            load(&dir.path().join("none.toml")),
            (Settings::default(), None)
        );
        // No context would make every line-staging patch fail.
        std::fs::write(&path, "[diff]\ncontext_lines = 0\n").unwrap();
        assert_eq!(load(&path).0.diff.context_lines, 1);
    }

    #[test]
    fn a_broken_file_gives_defaults_and_the_reason() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "theme = \"sepia\"\n").unwrap();
        let (s, problem) = load(&path);
        assert_eq!(s, Settings::default());
        let problem = problem.unwrap();
        assert!(
            problem.contains("sepia") && problem.contains("a copy is kept"),
            "{problem}"
        );
        let copies: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("settings.toml.bad-")
            })
            .collect();
        assert_eq!(copies.len(), 1, "kept before a save can overwrite it");
        assert_eq!(
            std::fs::read_to_string(copies[0].path()).unwrap(),
            "theme = \"sepia\"\n"
        );
        std::fs::write(&path, "code_size = 40\n").unwrap();
        assert_eq!(load(&path).0.code_size, 12, "out of range comes back in");
    }

    #[test]
    fn derived_values() {
        let mut s = Settings::default();
        assert_eq!(s.fetch_every(), Some(Duration::from_secs(600)));
        s.fetch_every_minutes = 0;
        assert_eq!(s.fetch_every(), None);
        assert_eq!(s.diff_row_height(), 20.);
        assert_eq!(s.diff_options(), DiffOptions::default());
    }
}
