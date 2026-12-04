//! Text formatting for dates and counts, shared by every view.

/// "just now", "5 min ago", "3 hours ago", "2 days ago", then "4 Dec 2026".
/// The date is in the zone `offset` seconds east of UTC (a commit's own, as
/// in its details), so the two never disagree about the day.
pub fn relative_date(secs: i64, offset: i32, now: i64) -> String {
    let ago = now - secs;
    let unit =
        |n: i64, one: &str, many: &str| format!("{n} {} ago", if n == 1 { one } else { many });
    match ago {
        // Future dates come from skewed clocks; show the date itself.
        a if a < 0 => short_date(secs + i64::from(offset)),
        a if a < 60 => "just now".to_owned(),
        a if a < 3_600 => unit(a / 60, "min", "min"),
        a if a < 86_400 => unit(a / 3_600, "hour", "hours"),
        a if a < 7 * 86_400 => unit(a / 86_400, "day", "days"),
        _ => short_date(secs + i64::from(offset)),
    }
}

/// "4 Dec 2026" (UTC).
pub fn short_date(secs: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    format!("{d} {} {y}", MONTHS[(m - 1) as usize])
}

/// Days since 1970-01-01 to (year, month 1-12, day 1-31), proleptic Gregorian.
/// Howard Hinnant's `civil_from_days`.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// "4 Dec 2026, 09:12" in the signature's own time zone (`offset` seconds east of UTC).
pub fn date_time(secs: i64, offset: i32) -> String {
    let local = secs + i64::from(offset);
    let minutes = local.rem_euclid(86_400) / 60;
    format!(
        "{}, {:02}:{:02}",
        short_date(local),
        minutes / 60,
        minutes % 60
    )
}

/// 20000 as "20,000".
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(short_date(0), "1 Jan 1970");
        assert_eq!(short_date(951_782_400), "29 Feb 2000");
        assert_eq!(short_date(1_796_342_400), "4 Dec 2026");
        assert_eq!(short_date(-86_400), "31 Dec 1969");
        let now = 1_796_342_400;
        assert_eq!(relative_date(now - 5, 0, now), "just now");
        assert_eq!(relative_date(now - 60, 0, now), "1 min ago");
        assert_eq!(relative_date(now - 7_200, 0, now), "2 hours ago");
        assert_eq!(relative_date(now - 86_400, 0, now), "1 day ago");
        assert_eq!(relative_date(now - 8 * 86_400, 0, now), "26 Nov 2026");
        assert_eq!(relative_date(now + 600, 0, now), "4 Dec 2026");
        // 23:10 UTC on 25 Nov is 10:10 on 26 Nov at +11:00, as the details say.
        let late = now - 8 * 86_400 - 50 * 60;
        assert_eq!(relative_date(late, 0, now), "25 Nov 2026");
        assert_eq!(relative_date(late, 11 * 3_600, now), "26 Nov 2026");
        assert_eq!(date_time(late, 11 * 3_600), "26 Nov 2026, 10:10");
        assert_eq!(date_time(now + 9 * 3_600 + 12 * 60, 0), "4 Dec 2026, 09:12");
        assert_eq!(date_time(now + 3_600, -2 * 3_600), "3 Dec 2026, 23:00");
    }
}
