//! The running fetch, pull, push or clone: a bar, what git is doing, and
//! Cancel. The status bar and the clone dialog both show it.

use ferris_core::Progress;
use ferris_service::GitOp;
use gpui_kit::*;

use crate::theme::{Theme, metrics};

/// "Fetching", "Pulling", "Pushing" for a network op.
pub fn verb(op: &GitOp) -> &'static str {
    match op {
        GitOp::Fetch { .. } => "Fetching",
        GitOp::Pull { .. } => "Pulling",
        _ => "Pushing",
    }
}

/// "Fetching… Receiving objects 45%", or "Fetching…" before git reports.
pub fn text(verb: &str, progress: Option<&Progress>) -> String {
    match progress {
        None => format!("{verb}…"),
        Some(p) => match p.fraction() {
            Some(f) => format!(
                "{verb}… {} {}%",
                p.phase.label(),
                (f * 100.0).round() as u32
            ),
            None => format!("{verb}… {}", p.phase.label()),
        },
    }
}

pub fn job_progress(
    t: &Theme,
    verb: &str,
    progress: Option<&Progress>,
    on_cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let fraction = progress.and_then(Progress::fraction).unwrap_or(0.0);
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(px(12.))
        .text_color(t.muted)
        .child(
            div()
                .w(px(120.))
                .h(px(4.))
                .rounded(px(2.))
                .bg(t.rule)
                .child(
                    div()
                        .h_full()
                        .w(px(120. * fraction))
                        .rounded(px(2.))
                        .bg(t.cobalt),
                ),
        )
        .child(text(verb, progress))
        .child(
            div()
                .id("job-cancel")
                .tab_index(0)
                .px(px(4.))
                .rounded(metrics::RADIUS)
                .border_2()
                .border_color(transparent_black())
                .focus_visible(|s| s.border_color(t.cobalt))
                .cursor_pointer()
                .hover(|s| s.text_color(t.text))
                .child("Cancel")
                .on_click(on_cancel),
        )
}

#[cfg(test)]
mod tests {
    use ferris_core::{Phase, Progress};
    use ferris_service::{GitOp, PullMode};

    use super::{text, verb};

    #[test]
    fn says_what_git_is_doing() {
        assert_eq!(text("Fetching", None), "Fetching…");
        let p = Progress {
            phase: Phase::Receiving,
            remote: false,
            done: 45,
            total: Some(100),
            finished: false,
        };
        assert_eq!(
            text("Fetching", Some(&p)),
            "Fetching… Receiving objects 45%"
        );
        let counting = Progress {
            phase: Phase::Enumerating,
            total: None,
            ..p
        };
        assert_eq!(
            text("Pushing", Some(&counting)),
            "Pushing… Enumerating objects"
        );
        assert_eq!(
            verb(&GitOp::Pull {
                mode: PullMode::Merge
            }),
            "Pulling"
        );
        assert_eq!(
            verb(&GitOp::Fetch {
                remote: None,
                prune: false
            }),
            "Fetching"
        );
    }
}
