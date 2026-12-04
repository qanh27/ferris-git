//! External diff and merge tools. Each preset is a shell command for git's
//! `difftool.<name>.cmd` / `mergetool.<name>.cmd`, so git fills in `$LOCAL`,
//! `$REMOTE`, `$BASE` and `$MERGED` and cleans up its temporary files after.

use serde::{Deserialize, Serialize};

/// Which diff and merge tool to open.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExternalTool {
    /// Whatever git is configured to use (`diff.tool`, `merge.tool`).
    #[default]
    GitConfig,
    /// Apple's FileMerge, through `opendiff` (Xcode command line tools).
    FileMerge,
    /// Kaleidoscope, through `ksdiff`.
    Kaleidoscope,
    /// Beyond Compare, through `bcomp`.
    BeyondCompare,
    /// Visual Studio Code, through `code`.
    VsCode,
    /// The person's own commands, in git's difftool/mergetool syntax.
    Custom {
        diff: String,
        merge: String,
        /// Whether the merge command's exit code says if the merge worked;
        /// otherwise git asks whether `$MERGED` changed.
        #[serde(default)]
        trust_exit_code: bool,
    },
}

/// A tool command as git takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCommand {
    pub cmd: String,
    /// `mergetool.<name>.trustExitCode`; unused for diffs.
    pub trust_exit_code: bool,
}

impl ExternalTool {
    /// The presets in the order a settings menu lists them (Custom last,
    /// with empty commands).
    pub fn presets() -> [ExternalTool; 6] {
        [
            Self::GitConfig,
            Self::FileMerge,
            Self::Kaleidoscope,
            Self::BeyondCompare,
            Self::VsCode,
            Self::Custom {
                diff: String::new(),
                merge: String::new(),
                trust_exit_code: false,
            },
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::GitConfig => "As configured in git",
            Self::FileMerge => "FileMerge",
            Self::Kaleidoscope => "Kaleidoscope",
            Self::BeyondCompare => "Beyond Compare",
            Self::VsCode => "Visual Studio Code",
            Self::Custom { .. } => "Custom",
        }
    }

    /// The diff command, or `None` to use git's own setting.
    pub fn diff_command(&self) -> Option<ToolCommand> {
        let cmd = match self {
            Self::GitConfig => return None,
            // opendiff returns at once; reading its output waits for FileMerge
            // to close, before git removes the temporary files.
            Self::FileMerge => r#"opendiff "$LOCAL" "$REMOTE" | cat"#,
            Self::Kaleidoscope => {
                r#"ksdiff --partial-changeset --relative-path "$MERGED" -- "$LOCAL" "$REMOTE""#
            }
            Self::BeyondCompare => r#"bcomp "$LOCAL" "$REMOTE""#,
            Self::VsCode => r#"code --wait --diff "$LOCAL" "$REMOTE""#,
            Self::Custom { diff, .. } => diff,
        };
        Some(ToolCommand {
            cmd: cmd.to_owned(),
            trust_exit_code: false,
        })
    }

    /// The merge command, or `None` to use git's own setting.
    pub fn merge_command(&self) -> Option<ToolCommand> {
        let (cmd, trust_exit_code) = match self {
            Self::GitConfig => return None,
            Self::FileMerge => (
                r#"opendiff "$LOCAL" "$REMOTE" -ancestor "$BASE" -merge "$MERGED" | cat"#,
                false,
            ),
            Self::Kaleidoscope => (
                r#"ksdiff --merge --output "$MERGED" --base "$BASE" -- "$LOCAL" --snapshot "$REMOTE" --snapshot"#,
                true,
            ),
            Self::BeyondCompare => (r#"bcomp "$LOCAL" "$REMOTE" "$BASE" "$MERGED""#, true),
            Self::VsCode => (
                r#"code --wait --merge "$REMOTE" "$LOCAL" "$BASE" "$MERGED""#,
                false,
            ),
            Self::Custom {
                merge,
                trust_exit_code,
                ..
            } => (merge.as_str(), *trust_exit_code),
        };
        Some(ToolCommand {
            cmd: cmd.to_owned(),
            trust_exit_code,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_config_leaves_the_choice_to_git() {
        assert_eq!(ExternalTool::GitConfig.diff_command(), None);
        assert_eq!(ExternalTool::GitConfig.merge_command(), None);
    }

    #[test]
    fn settings_store_the_tool_by_name() {
        let json = serde_json::to_string(&ExternalTool::BeyondCompare).unwrap();
        assert_eq!(json, "\"beyond-compare\"");
        let custom = ExternalTool::Custom {
            diff: "d".into(),
            merge: "m".into(),
            trust_exit_code: true,
        };
        let back: ExternalTool =
            serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
        assert_eq!(ExternalTool::presets().len(), 6);
    }
}
