//! Spike C follow-up: where does first-page time go? Walks with each sorting,
//! ids and parents only (no commit decode), and reports first-5k and total.
use std::time::Instant;

use gix::revision::walk::Sorting;

fn main() {
    let path = std::env::args().nth(1).unwrap_or_default();
    let repo = gix::open(&path).unwrap_or_else(|e| panic!("{e}"));
    let mut tips: Vec<gix::ObjectId> = Vec::new();
    let refs = repo.references().unwrap_or_else(|e| panic!("{e}"));
    for mut r in refs.all().unwrap_or_else(|e| panic!("{e}")).flatten() {
        if let Ok(id) = r.peel_to_id()
            && id
                .object()
                .is_ok_and(|o| o.kind == gix::object::Kind::Commit)
        {
            tips.push(id.detach());
        }
    }
    tips.sort();
    tips.dedup();
    for (name, sorting, decode) in [
        ("date_order", Sorting::DateOrder, false),
        (
            "by_commit_time",
            Sorting::ByCommitTime(Default::default()),
            false,
        ),
        (
            "by_commit_time+decode",
            Sorting::ByCommitTime(Default::default()),
            true,
        ),
    ] {
        let start = Instant::now();
        let mut n = 0usize;
        let mut first = 0;
        let walk = repo
            .rev_walk(tips.clone())
            .sorting(sorting)
            .all()
            .unwrap_or_else(|e| panic!("{e}"));
        for info in walk {
            let Ok(info) = info else { continue };
            if decode {
                let c = info.object().unwrap_or_else(|e| panic!("{e}"));
                std::hint::black_box(c.message_raw_sloppy().len());
            }
            n += 1;
            if n == 5000 {
                first = start.elapsed().as_millis();
            }
        }
        println!(
            "{name}: commits={n} first_5000_ms={first} total_ms={}",
            start.elapsed().as_millis()
        );
    }
}
