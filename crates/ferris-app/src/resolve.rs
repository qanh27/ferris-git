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
