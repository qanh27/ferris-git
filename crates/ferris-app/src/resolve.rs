//! The resolve panel's choices for a conflicted file: which of git's sides
//! "mine" and "theirs" mean, and when taking one deletes the file.

use ferris_core::ConflictKind;
use ferris_service::ConflictSide;

/// What the person picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Mine,
    Theirs,
}

/// Git's side for a choice. In a rebase HEAD is the branch being rebased
/// onto, so the person's own commit is git's "theirs".
pub fn git_side(choice: Choice, rebasing: bool) -> ConflictSide {
    match (choice, rebasing) {
        (Choice::Mine, false) | (Choice::Theirs, true) => ConflictSide::Ours,
        (Choice::Theirs, false) | (Choice::Mine, true) => ConflictSide::Theirs,
    }
}

/// Whether git's `side` has a version of a file that conflicts as `kind`.
pub fn side_has_file(kind: ConflictKind, side: ConflictSide) -> bool {
    use ConflictKind::*;
    match side {
        ConflictSide::Ours => !matches!(kind, DeletedByUs | AddedByThem | BothDeleted),
        ConflictSide::Theirs => !matches!(kind, DeletedByThem | AddedByUs | BothDeleted),
    }
}

/// "Use Mine", or "Use Mine (Delete)" when that side has no file.
pub fn button_label(choice: Choice, kind: Option<ConflictKind>, rebasing: bool) -> String {
    let name = match choice {
        Choice::Mine => "Use Mine",
        Choice::Theirs => "Use Theirs",
    };
    match kind {
        Some(kind) if !side_has_file(kind, git_side(choice, rebasing)) => {
            format!("{name} (Delete)")
        }
        _ => name.to_owned(),
    }
}

pub fn help_line(rebasing: bool) -> &'static str {
    if rebasing {
        "Mine is your commit being replayed; theirs is the branch you're rebasing onto."
    } else {
        "Mine is the version on your branch; theirs is the one coming in."
    }
}

#[cfg(test)]
mod tests {
    use ferris_core::ConflictKind;
    use ferris_service::ConflictSide;

    use super::{Choice, button_label, git_side, help_line};

    /// The markers git itself writes, in both conflict styles.
    #[test]
    fn clashes_come_from_gits_markers() {
        let fx = ferris_testutil::fixture("conflict");
        let read = || std::fs::read_to_string(fx.path().join("both_modified.txt")).unwrap();
        let want = vec![super::Clash {
            line: 1,
            ours: vec!["main".to_owned()],
            theirs: vec!["side".to_owned()],
        }];
        assert_eq!(super::clashes(&read()), want, "merge style");
        fx.git(&["checkout", "--conflict=diff3", "both_modified.txt"]);
        assert!(read().contains("|||||||"), "diff3 markers written");
        assert_eq!(super::clashes(&read()), want, "diff3: the base is left out");
    }

    #[test]
    fn clashes_skip_text_outside_and_unfinished_regions() {
        let text = "a\n<<<<<<< HEAD\nx\ny\n=======\n>>>>>>> side\nb\n<<<<<<<< not a marker\n=======\n<<<<<<< HEAD\nleft open\n";
        assert_eq!(
            super::clashes(text),
            [super::Clash {
                line: 2,
                ours: vec!["x".to_owned(), "y".to_owned()],
                theirs: vec![],
            }]
        );
    }

    #[test]
    fn mine_is_ours_except_in_a_rebase() {
        assert_eq!(git_side(Choice::Mine, false), ConflictSide::Ours);
        assert_eq!(git_side(Choice::Theirs, false), ConflictSide::Theirs);
        assert_eq!(git_side(Choice::Mine, true), ConflictSide::Theirs);
        assert_eq!(git_side(Choice::Theirs, true), ConflictSide::Ours);
        assert!(help_line(true).contains("rebasing onto"));
    }

    #[test]
    fn a_side_without_the_file_says_it_deletes() {
        use ConflictKind::*;
        let label = |c, k, r| button_label(c, Some(k), r);
        assert_eq!(label(Choice::Mine, BothModified, false), "Use Mine");
        assert_eq!(
            label(Choice::Theirs, DeletedByThem, false),
            "Use Theirs (Delete)"
        );
        assert_eq!(label(Choice::Mine, DeletedByThem, false), "Use Mine");
        assert_eq!(label(Choice::Mine, DeletedByUs, false), "Use Mine (Delete)");
        assert_eq!(label(Choice::Mine, AddedByThem, false), "Use Mine (Delete)");
        assert_eq!(
            label(Choice::Theirs, AddedByUs, false),
            "Use Theirs (Delete)"
        );
        // In a rebase the sides swap.
        assert_eq!(
            label(Choice::Mine, DeletedByThem, true),
            "Use Mine (Delete)"
        );
        assert_eq!(
            label(Choice::Theirs, BothDeleted, true),
            "Use Theirs (Delete)"
        );
        assert_eq!(button_label(Choice::Theirs, None, false), "Use Theirs");
    }
}

/// One conflicted region of a file, as git wrote it with markers. `ours`
/// is the section after `<<<<<<<` (HEAD's), `theirs` the one after
/// `=======`; a diff3 base section is left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clash {
    /// The 1-based line of the `<<<<<<<` marker.
    pub line: usize,
    pub ours: Vec<String>,
    pub theirs: Vec<String>,
}

/// The clashes in a file's text. An unfinished region at the end is
/// dropped.
pub fn clashes(text: &str) -> Vec<Clash> {
    enum In {
        Outside,
        Ours,
        Base,
        Theirs,
    }
    // Git's markers are 7 characters, then a space and a label, or nothing.
    let marker = |line: &str, c: char| {
        line.strip_prefix(&c.to_string().repeat(7))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    };
    let mut out = Vec::new();
    let mut state = In::Outside;
    let mut current = Clash {
        line: 0,
        ours: Vec::new(),
        theirs: Vec::new(),
    };
    for (i, line) in text.lines().enumerate() {
        state = match state {
            In::Outside if marker(line, '<') => {
                current = Clash {
                    line: i + 1,
                    ours: Vec::new(),
                    theirs: Vec::new(),
                };
                In::Ours
            }
            In::Outside => In::Outside,
            In::Ours | In::Base if line.trim_end() == "=======" => In::Theirs,
            In::Ours if marker(line, '|') => In::Base,
            In::Ours => {
                current.ours.push(line.to_owned());
                In::Ours
            }
            In::Base => In::Base,
            In::Theirs if marker(line, '>') => {
                out.push(std::mem::replace(
                    &mut current,
                    Clash {
                        line: 0,
                        ours: Vec::new(),
                        theirs: Vec::new(),
                    },
                ));
                In::Outside
            }
            In::Theirs => {
                current.theirs.push(line.to_owned());
                In::Theirs
            }
        };
    }
    out
}
