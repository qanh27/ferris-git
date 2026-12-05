//! The built-in merge's model: `git merge-file --diff3` output split into
//! regions, and the file built back from a choice per conflict.

use ferris_core::MergeRegion;

pub use ferris_core::MERGE_MARKER_SIZE as MARKER_SIZE;

/// What to keep for one conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Take {
    Mine,
    Theirs,
    /// Mine, then theirs.
    Both,
}

/// Splits `--diff3` output (with `MARKER_SIZE` markers) into regions.
/// `None` if the markers don't nest as git writes them.
pub fn parse_merge(text: &str) -> Option<Vec<MergeRegion>> {
    let open = "<".repeat(MARKER_SIZE);
    let base_mark = "|".repeat(MARKER_SIZE);
    let mid = "=".repeat(MARKER_SIZE);
    let close = ">".repeat(MARKER_SIZE);
    let is = |line: &str, mark: &str| {
        line.strip_prefix(mark)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\n', '\r']))
    };
    #[derive(PartialEq)]
    enum In {
        Same,
        Mine,
        Base,
        Theirs,
    }
    let mut regions = Vec::new();
    let (mut same, mut mine, mut base, mut theirs) =
        (String::new(), String::new(), String::new(), String::new());
    let mut at = In::Same;
    for line in text.split_inclusive('\n') {
        match at {
            In::Same if is(line, &open) => {
                if !same.is_empty() {
                    regions.push(MergeRegion::Same(std::mem::take(&mut same)));
                }
                at = In::Mine;
            }
            In::Same => same.push_str(line),
            In::Mine if is(line, &base_mark) => at = In::Base,
            In::Mine => mine.push_str(line),
            In::Base if is(line, &mid) => at = In::Theirs,
            In::Base => base.push_str(line),
            In::Theirs if is(line, &close) => {
                regions.push(MergeRegion::Conflict {
                    mine: std::mem::take(&mut mine),
                    base: std::mem::take(&mut base),
                    theirs: std::mem::take(&mut theirs),
                });
                at = In::Same;
            }
            In::Theirs => theirs.push_str(line),
        }
    }
    if at != In::Same {
        return None;
    }
    if !same.is_empty() {
        regions.push(MergeRegion::Same(same));
    }
    Some(regions)
}

/// The file with `takes[i]` applied to the i-th conflict. A conflict with
/// no choice yet keeps standard markers, so a half-done result is still
/// what git would write.
pub fn merged_text(regions: &[MergeRegion], takes: &[Option<Take>]) -> String {
    let mut out = String::new();
    let mut ix = 0;
    for region in regions {
        match region {
            MergeRegion::Same(text) => out.push_str(text),
            MergeRegion::Conflict { mine, theirs, .. } => {
                match takes.get(ix).copied().flatten() {
                    Some(Take::Mine) => out.push_str(mine),
                    Some(Take::Theirs) => out.push_str(theirs),
                    Some(Take::Both) => {
                        out.push_str(mine);
                        // Both sides may lack a final newline at the end of file.
                        if !mine.is_empty() && !mine.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push_str(theirs);
                    }
                    None => {
                        out.push_str("<<<<<<< mine\n");
                        out.push_str(mine);
                        out.push_str("=======\n");
                        out.push_str(theirs);
                        out.push_str(">>>>>>> theirs\n");
                    }
                }
                ix += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use ferris_core::MergeRegion::{self, *};

    use super::{MARKER_SIZE, Take, merged_text, parse_merge};

    fn m(c: char) -> String {
        c.to_string().repeat(MARKER_SIZE)
    }

    fn conflicted() -> String {
        format!(
            "a\n{} mine\nm1\nm2\n{} base\nb\n{}\nt\n{} theirs\nz\n",
            m('<'),
            m('|'),
            m('='),
            m('>')
        )
    }

    #[test]
    fn diff3_output_splits_into_regions() {
        assert_eq!(
            parse_merge(&conflicted()).unwrap(),
            [
                Same("a\n".into()),
                Conflict {
                    mine: "m1\nm2\n".into(),
                    base: "b\n".into(),
                    theirs: "t\n".into()
                },
                Same("z\n".into()),
            ]
        );
        // A 7-char marker in the content is just text.
        let text = "<<<<<<< not a marker\n";
        assert_eq!(parse_merge(text).unwrap(), [Same(text.into())]);
        // Cut short: refused.
        assert_eq!(parse_merge(&format!("{} mine\nx\n", m('<'))), None);
    }

    #[test]
    fn choices_build_the_file() {
        let regions: Vec<MergeRegion> = parse_merge(&conflicted()).unwrap();
        assert_eq!(merged_text(&regions, &[Some(Take::Mine)]), "a\nm1\nm2\nz\n");
        assert_eq!(merged_text(&regions, &[Some(Take::Theirs)]), "a\nt\nz\n");
        assert_eq!(
            merged_text(&regions, &[Some(Take::Both)]),
            "a\nm1\nm2\nt\nz\n"
        );
        assert_eq!(
            merged_text(&regions, &[None]),
            "a\n<<<<<<< mine\nm1\nm2\n=======\nt\n>>>>>>> theirs\nz\n"
        );
        let no_newline = [Conflict {
            mine: "m".into(),
            base: String::new(),
            theirs: "t".into(),
        }];
        assert_eq!(merged_text(&no_newline, &[Some(Take::Both)]), "m\nt");
    }
}
