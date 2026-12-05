//! Issue-tracker links: per-repository rules that turn text in commit
//! messages (`PROJ-123`, `#42`) into links.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// One rule: matches of `pattern` link to `url`, where `$0` is the whole
/// match and `$1`… its groups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueLink {
    pub pattern: String,
    pub url: String,
}

/// Every repository's rules, by work tree; a global so each tab reads its own.
#[derive(Default)]
pub struct IssueLinks(pub BTreeMap<PathBuf, Vec<IssueLink>>);

impl gpui_kit::Global for IssueLinks {}

/// Why a rule can't be saved; `None` when it can.
pub fn rule_problem(pattern: &str, url: &str) -> Option<String> {
    if pattern.trim().is_empty() || url.trim().is_empty() {
        return Some("Fill in both the pattern and the link".to_owned());
    }
    if let Err(err) = Regex::new(pattern.trim()) {
        let first = err.to_string();
        let first = first.lines().last().unwrap_or("").trim().to_owned();
        return Some(format!(
            "The pattern isn't a valid regular expression: {first}"
        ));
    }
    let url = url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Some("The link must start with https:// or http://".to_owned());
    }
    None
}

/// The rules compiled, to find links in a message.
#[derive(Default)]
pub struct Linker {
    rules: Vec<(Regex, String)>,
}

impl Linker {
    /// Rules that don't compile (or link anywhere but the web) are skipped.
    pub fn new(rules: &[IssueLink]) -> Self {
        Self {
            rules: rules
                .iter()
                .filter(|r| rule_problem(&r.pattern, &r.url).is_none())
                .filter_map(|r| Some((Regex::new(r.pattern.trim()).ok()?, r.url.trim().to_owned())))
                .collect(),
        }
    }

    /// Each match in `text` with its link, in order, none overlapping (the
    /// earlier match wins; at the same place, the earlier rule).
    pub fn links(&self, text: &str) -> Vec<(Range<usize>, String)> {
        let mut found: Vec<(Range<usize>, String)> = Vec::new();
        for (re, url) in &self.rules {
            for caps in re.captures_iter(text) {
                let Some(whole) = caps.get(0).filter(|m| !m.is_empty()) else {
                    continue;
                };
                found.push((whole.range(), fill(url, &caps)));
            }
        }
        found.sort_by_key(|(r, _)| r.start);
        let mut out: Vec<(Range<usize>, String)> = Vec::new();
        for (range, url) in found {
            if out.last().is_none_or(|(last, _)| range.start >= last.end) {
                out.push((range, url));
            }
        }
        out
    }
}

/// `url` with `$0`…`$9` replaced by the captures, percent-encoded so a
/// message can't change where the link goes beyond its own path segment.
fn fill(url: &str, caps: &regex::Captures<'_>) -> String {
    let mut out = String::new();
    let mut chars = url.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$'
            && let Some(d) = chars.peek().and_then(|d| d.to_digit(10))
        {
            chars.next();
            if let Some(m) = caps.get(d as usize) {
                out.push_str(&encode(m.as_str()));
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{IssueLink, Linker, rule_problem};

    fn rule(pattern: &str, url: &str) -> IssueLink {
        IssueLink {
            pattern: pattern.into(),
            url: url.into(),
        }
    }

    #[test]
    fn matches_become_links() {
        let linker = Linker::new(&[
            rule(r"PROJ-\d+", "https://jira.example.com/browse/$0"),
            rule(r"#(\d+)", "https://github.com/org/repo/issues/$1"),
        ]);
        let text = "Fix PROJ-12 and #7 (see PROJ-3)";
        let links = linker.links(text);
        let shown: Vec<(&str, &str)> = links
            .iter()
            .map(|(r, u)| (&text[r.clone()], u.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("PROJ-12", "https://jira.example.com/browse/PROJ-12"),
                ("#7", "https://github.com/org/repo/issues/7"),
                ("PROJ-3", "https://jira.example.com/browse/PROJ-3"),
            ]
        );
    }

    #[test]
    fn overlaps_keep_the_first_and_captures_are_encoded() {
        let linker = Linker::new(&[
            rule(r"[A-Z]+-\d+", "https://a.example/$0"),
            rule(r"AB-\d", "https://b.example/$0"),
            rule(r"ticket (\S+)", "https://c.example/?q=$1"),
        ]);
        let links = linker.links("AB-12 ticket a/b?x");
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].1, "https://a.example/AB-12");
        assert_eq!(links[1].1, "https://c.example/?q=a%2Fb%3Fx");
    }

    #[test]
    fn bad_rules_are_named_and_skipped() {
        assert!(rule_problem("(", "https://x").is_some());
        assert!(rule_problem("x", "file:///etc").is_some());
        assert!(rule_problem("", "https://x").is_some());
        assert_eq!(rule_problem(r"#\d+", "https://x/$0"), None);
        let skipped = Linker::new(&[rule("(", "https://x"), rule("x", "javascript:1")]);
        assert!(skipped.links("( x").is_empty());
    }
}
