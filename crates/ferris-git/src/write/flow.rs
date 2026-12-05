//! Git-flow with plain git: branch names come from `gitflow.*` config, as
//! the git-flow tool writes it, so repositories set up by either work with
//! both and nothing extra needs installing.

use std::path::PathBuf;

use ferris_core::{FlowConfig, FlowKind, GitError, Result};

use crate::cli::{Request, command_line};
use crate::errors::classify;
use crate::repository::Repository;
use crate::write::op::{GitOp, OpContext, OpOutcome};

/// The commands that finish a flow branch, in order: merge it into
/// production and tag it (releases and hotfixes), merge it into
/// development, then delete it.
pub fn finish_steps(
    kind: FlowKind,
    branch: &str,
    production: &str,
    development: &str,
    tag: Option<&str>,
) -> Vec<Vec<String>> {
    let s = |a: &[&str]| a.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    let mut steps = Vec::new();
    if kind.releases() {
        steps.push(s(&["checkout", production, "--"]));
        steps.push(s(&["merge", "--no-ff", "--no-edit", branch]));
        if let Some(tag) = tag {
            let message = format!("Tag {tag}");
            steps.push(s(&["tag", "-a", "-m", &message, "--", tag]));
        }
    }
    steps.push(s(&["checkout", development, "--"]));
    steps.push(s(&["merge", "--no-ff", "--no-edit", branch]));
    steps.push(s(&["branch", "-d", "--", branch]));
    steps
}

/// The paths in `status --porcelain -z`: `XY path`, where a rename or copy
/// is followed by a field with the old path alone.
fn dirty_paths(status: &str) -> Vec<PathBuf> {
    let mut fields = status.split('\0');
    let mut paths = Vec::new();
    while let Some(entry) = fields.next() {
        let Some(path) = entry.get(3..).filter(|p| !p.is_empty()) else {
            continue;
        };
        if entry.starts_with(['R', 'C']) {
            fields.next();
        }
        paths.push(PathBuf::from(path));
    }
    paths
}

/// How the command log shows several steps.
pub fn steps_line(steps: &[Vec<String>]) -> String {
    steps
        .iter()
        .map(|args| command_line(&args.iter().map(Into::into).collect::<Vec<_>>()))
        .collect::<Vec<_>>()
        .join("; ")
}

impl Repository {
    /// The git-flow set-up; `None` when git-flow isn't set up here.
    pub fn flow_config(&self) -> Result<Option<FlowConfig>> {
        let out = self
            .cli
            .run_with(Request::new(["config", "--get-regexp", "^gitflow\\."]))?;
        // Exit 1: no key matched.
        if out.exit_code == Some(1) {
            return Ok(None);
        }
        if !out.success() {
            return Err(classify(&out));
        }
        Ok(parse_flow_config(&out.stdout_str()))
    }

    /// `GitOp::FlowInit`: record the branch names (keeping any prefixes
    /// already set), make the development branch from production if it is
    /// missing, and check it out.
    pub(crate) fn flow_init(
        &self,
        op: &GitOp,
        production: &str,
        development: &str,
        ctx: &OpContext,
    ) -> Result<OpOutcome> {
        let started = std::time::Instant::now();
        let fail = |stderr: String| GitError::Other {
            command: op.command_line(),
            stderr,
        };
        if production == development {
            return Err(fail(
                "the production and development branches must differ".to_owned(),
            ));
        }
        if !self.branch_exists(production)? {
            return Err(fail(format!("there is no branch named {production}")));
        }
        let defaults = FlowConfig::new(production, development);
        let current = self.flow_config()?;
        let keep = |key: fn(&FlowConfig) -> &String| {
            current
                .as_ref()
                .map_or_else(|| key(&defaults).clone(), |c| key(c).clone())
        };
        let mut steps: Vec<Vec<String>> = vec![
            config_step("branch.master", production),
            config_step("branch.develop", development),
            config_step("prefix.feature", &keep(|c| &c.feature)),
            config_step("prefix.release", &keep(|c| &c.release)),
            config_step("prefix.hotfix", &keep(|c| &c.hotfix)),
            config_step("prefix.versiontag", &keep(|c| &c.version_tag)),
        ];
        if !self.branch_exists(development)? {
            steps.push(vec![
                "branch".into(),
                "--".into(),
                development.into(),
                production.into(),
            ]);
        }
        steps.push(vec!["checkout".into(), development.into(), "--".into()]);
        self.run_steps(op, &steps, ctx, started)
    }

    /// `GitOp::FlowFinish`, refused over uncommitted changes as git-flow
    /// does. A merge conflict stops it with the merge in progress.
    pub(crate) fn flow_finish(
        &self,
        op: &GitOp,
        steps: &[Vec<String>],
        ctx: &OpContext,
    ) -> Result<OpOutcome> {
        let started = std::time::Instant::now();
        let out = self.cli.run_with(
            Request::new(["status", "--porcelain", "-z", "--untracked-files=no"])
                .cancel(&ctx.cancel),
        )?;
        if !out.success() {
            return Err(classify(&out));
        }
        let changed = dirty_paths(&out.stdout_str());
        if !changed.is_empty() {
            return Err(GitError::DirtyWorktree { paths: changed });
        }
        self.run_steps(op, steps, ctx, started)
    }

    fn branch_exists(&self, name: &str) -> Result<bool> {
        let full = format!("refs/heads/{name}");
        let out = self.cli.run_with(Request::new([
            "show-ref",
            "--verify",
            "--quiet",
            full.as_str(),
        ]))?;
        Ok(out.success())
    }

    /// Run each step in turn, stopping at the first that fails. Beyond a
    /// conflict (which the app shows as a merge in progress) the error says
    /// what was done and what is left.
    fn run_steps(
        &self,
        op: &GitOp,
        steps: &[Vec<String>],
        ctx: &OpContext,
        started: std::time::Instant,
    ) -> Result<OpOutcome> {
        let mut stderr = String::new();
        for (i, step) in steps.iter().enumerate() {
            let mut report = |line: &str| {
                if let Some(p) = &ctx.progress {
                    p(line);
                }
            };
            let out = self.cli.run_with(
                Request::new(step.clone())
                    .cancel(&ctx.cancel)
                    .on_stderr_line(&mut report),
            )?;
            stderr.push_str(&out.stderr);
            if !out.success() {
                return Err(match classify(&out) {
                    conflict @ GitError::Conflict { .. } => conflict,
                    err if i == 0 => err,
                    err => GitError::Other {
                        command: op.command_line(),
                        stderr: format!(
                            "{err}\nDone: {}\nNot done: {}",
                            steps_line(&steps[..i]),
                            steps_line(&steps[i..])
                        ),
                    },
                });
            }
        }
        Ok(OpOutcome {
            command_line: op.command_line(),
            stdout: String::new(),
            stderr,
            duration: started.elapsed(),
        })
    }
}

fn config_step(key: &str, value: &str) -> Vec<String> {
    vec![
        "config".into(),
        "--local".into(),
        format!("gitflow.{key}"),
        value.into(),
    ]
}

/// `config --get-regexp` output as a set-up; `None` without both branches.
fn parse_flow_config(text: &str) -> Option<FlowConfig> {
    let mut production = None;
    let mut development = None;
    let mut config = FlowConfig::new("", "");
    for line in text.lines() {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        let value = value.to_owned();
        match key.to_ascii_lowercase().as_str() {
            "gitflow.branch.master" | "gitflow.branch.main" => production = Some(value),
            "gitflow.branch.develop" => development = Some(value),
            "gitflow.prefix.feature" => config.feature = value,
            "gitflow.prefix.release" => config.release = value,
            "gitflow.prefix.hotfix" => config.hotfix = value,
            "gitflow.prefix.versiontag" => config.version_tag = value,
            _ => {}
        }
    }
    config.production = production.filter(|p| !p.is_empty())?;
    config.development = development.filter(|d| !d.is_empty())?;
    Some(config)
}

#[cfg(test)]
mod tests {
    use super::{dirty_paths, finish_steps, parse_flow_config, steps_line};

    #[test]
    fn dirty_paths_skip_a_renames_old_path() {
        // `git mv abü.txt x.txt`, plus an edit: the old path has no XY.
        let status = "R  x.txt\0abü.txt\0 M src/main.rs\0";
        assert_eq!(
            dirty_paths(status),
            [std::path::PathBuf::from("x.txt"), "src/main.rs".into()]
        );
        assert!(dirty_paths("").is_empty());
    }
    use ferris_core::{FlowConfig, FlowKind};

    #[test]
    fn config_reads_as_git_flow_writes_it() {
        let text = "gitflow.branch.master main\ngitflow.branch.develop dev\ngitflow.prefix.feature feat/\ngitflow.prefix.versiontag v\n";
        let c = parse_flow_config(text).unwrap();
        assert_eq!(
            (c.production.as_str(), c.development.as_str()),
            ("main", "dev")
        );
        assert_eq!(c.feature, "feat/");
        assert_eq!(c.release, "release/", "default kept");
        assert_eq!(c.version_tag, "v");
        assert_eq!(parse_flow_config("gitflow.prefix.feature f/\n"), None);
        assert_eq!(c.kind_of("feat/login"), Some((FlowKind::Feature, "login")));
        assert_eq!(c.kind_of("release/1.2"), Some((FlowKind::Release, "1.2")));
        assert_eq!(c.kind_of("main"), None);
        assert_eq!(c.kind_of("feat/"), None);
        assert_eq!(
            FlowConfig::new("main", "develop").base(FlowKind::Hotfix),
            "main"
        );
    }

    /// Without the flags every command carries.
    fn line(steps: &[Vec<String>]) -> String {
        steps_line(steps).replace("git -c color.ui=false -c core.quotePath=false ", "git ")
    }

    #[test]
    fn finishing_merges_where_git_flow_does() {
        let feature = finish_steps(FlowKind::Feature, "feature/a", "main", "develop", None);
        assert_eq!(
            line(&feature),
            "git checkout develop --; git merge --no-ff --no-edit feature/a; git branch -d -- feature/a"
        );
        let release = finish_steps(
            FlowKind::Release,
            "release/1.2",
            "main",
            "develop",
            Some("v1.2"),
        );
        assert_eq!(
            line(&release),
            "git checkout main --; git merge --no-ff --no-edit release/1.2; git tag -a -m 'Tag v1.2' -- v1.2; git checkout develop --; git merge --no-ff --no-edit release/1.2; git branch -d -- release/1.2"
        );
    }
}
