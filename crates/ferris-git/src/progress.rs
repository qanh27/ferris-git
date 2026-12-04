//! Reading git's `--progress` lines (stderr, split on `\r` and `\n`).
//! Real outputs from clone, fetch and push live in `progress-samples/`.

use ferris_core::{Phase, Progress};

/// The progress in one stderr line, or `None` for any other line.
pub fn parse(line: &str) -> Option<Progress> {
    let (remote, line) = match line.strip_prefix("remote: ") {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let line = line.trim_end();
    let (label, rest) = line.split_once(": ")?;
    let phase = match label {
        "Enumerating objects" => Phase::Enumerating,
        "Counting objects" => Phase::Counting,
        "Compressing objects" => Phase::Compressing,
        "Receiving objects" => Phase::Receiving,
        "Writing objects" => Phase::Writing,
        "Resolving deltas" => Phase::Resolving,
        "Updating files" | "Checking out files" => Phase::Updating,
        _ => return None,
    };
    let rest = rest.trim_start();
    let finished = rest.contains(", done.") || rest.contains(", completed with ");
    let (done, total) = match rest.split_once('(') {
        // "40% (2/5), 1.20 KiB | 1.20 MiB/s"
        Some((_, counts)) => {
            let (counts, _) = counts.split_once(')')?;
            let (done, total) = counts.split_once('/')?;
            (done.parse().ok()?, Some(total.parse().ok()?))
        }
        // "810, done." or "810"
        None => {
            let count = rest.split(|c: char| !c.is_ascii_digit()).next()?;
            (count.parse().ok()?, None)
        }
    };
    Some(Progress {
        phase,
        remote,
        done,
        total,
        finished,
    })
}

#[cfg(test)]
mod tests {
    use ferris_core::{Phase, Progress};

    use super::parse;

    fn parsed(sample: &str) -> Vec<Progress> {
        sample.split(['\r', '\n']).filter_map(parse).collect()
    }

    /// The phases in order of first appearance.
    fn phases(all: &[Progress]) -> Vec<(Phase, bool)> {
        let mut out: Vec<(Phase, bool)> = Vec::new();
        for p in all {
            if !out.contains(&(p.phase, p.remote)) {
                out.push((p.phase, p.remote));
            }
        }
        out
    }

    /// Within a phase, counts never go back and the last report says done.
    fn well_formed(all: &[Progress]) {
        for key in phases(all) {
            let of: Vec<&Progress> = all.iter().filter(|p| (p.phase, p.remote) == key).collect();
            assert!(of.windows(2).all(|w| w[0].done <= w[1].done), "{key:?}");
            let last = of.last().unwrap();
            assert!(last.finished, "{key:?} ends done");
            if let Some(total) = last.total {
                assert_eq!(last.done, total, "{key:?}");
                assert_eq!(last.fraction(), Some(1.0));
            }
        }
    }

    #[test]
    fn clone_output() {
        let all = parsed(include_str!("../progress-samples/clone.txt"));
        use Phase::*;
        assert_eq!(
            phases(&all),
            [
                (Enumerating, true),
                (Counting, true),
                (Compressing, true),
                (Receiving, false),
                (Resolving, false),
            ]
        );
        well_formed(&all);
        assert_eq!(all[0].total, None);
        assert_eq!(all[0].done, 810);
        let received = all.iter().rfind(|p| p.phase == Receiving).unwrap();
        assert_eq!(received.total, Some(810));
    }

    #[test]
    fn push_output() {
        let all = parsed(include_str!("../progress-samples/push.txt"));
        use Phase::*;
        assert_eq!(
            phases(&all),
            [
                (Enumerating, false),
                (Counting, false),
                (Compressing, false),
                (Writing, false),
                (Resolving, true),
            ]
        );
        well_formed(&all);
    }

    #[test]
    fn fetch_output() {
        let all = parsed(include_str!("../progress-samples/fetch.txt"));
        use Phase::*;
        assert_eq!(
            phases(&all),
            [
                (Enumerating, true),
                (Counting, true),
                (Compressing, true),
                (Receiving, false),
                (Resolving, false),
            ]
        );
        well_formed(&all);
    }

    #[test]
    fn other_lines_are_not_progress() {
        for line in [
            "Cloning into 'clone'...",
            "remote: Total 810 (delta 405), reused 0 (delta 0), pack-reused 0 (from 0)",
            "Delta compression using up to 8 threads",
            "   b0fb525..5f71b1b  main -> main",
            "Receiving objects: lots",
            "",
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
        let p = parse("Updating files:  50% (1/2)").unwrap();
        assert_eq!((p.phase, p.done, p.total), (Phase::Updating, 1, Some(2)));
        assert_eq!(p.fraction(), Some(0.5));
    }
}
