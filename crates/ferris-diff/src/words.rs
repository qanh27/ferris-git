//! Changed words between a deleted line and the added line paired with it,
//! for highlighting what changed inside a line.

use std::ops::Range;

/// Longest line (in bytes, either side) worth comparing word by word.
pub const MAX_LINE: usize = 1_000;

/// Words are runs of letters, digits and `_`; every other character is a
/// word of its own. Byte ranges into `s`.
fn words(s: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut chars = s.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let mut end = start + c.len_utf8();
        if c.is_alphanumeric() || c == '_' {
            while let Some(&(i, d)) = chars.peek() {
                if !(d.is_alphanumeric() || d == '_') {
                    break;
                }
                end = i + d.len_utf8();
                chars.next();
            }
        }
        out.push(start..end);
    }
    out
}

/// The byte ranges of `old` and of `new` that differ, word by word, with
/// neighbouring changed words joined. `None` when the lines have no word in
/// common (a rewrite: highlighting every word says nothing) or either is
/// longer than [`MAX_LINE`].
/// Byte ranges of the words that changed in one line.
pub type WordRanges = Vec<Range<usize>>;

pub fn changed_words(old: &str, new: &str) -> Option<(WordRanges, WordRanges)> {
    if old.len() > MAX_LINE || new.len() > MAX_LINE {
        return None;
    }
    let (a, b) = (words(old), words(new));
    let (wa, wb) = (
        a.iter().map(|r| &old[r.clone()]).collect::<Vec<_>>(),
        b.iter().map(|r| &new[r.clone()]).collect::<Vec<_>>(),
    );
    // Longest common subsequence of words; `lcs[i][j]` covers a[i..], b[j..].
    let (n, m) = (wa.len(), wb.len());
    let mut lcs = vec![0u16; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[at(i, j)] = if wa[i] == wb[j] {
                lcs[at(i + 1, j + 1)] + 1
            } else {
                lcs[at(i + 1, j)].max(lcs[at(i, j + 1)])
            };
        }
    }
    if lcs[at(0, 0)] == 0 && n > 0 && m > 0 {
        return None;
    }
    let (mut ka, mut kb) = (vec![false; n], vec![false; m]);
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if wa[i] == wb[j] {
            (ka[i], kb[j]) = (true, true);
            i += 1;
            j += 1;
        } else if lcs[at(i + 1, j)] >= lcs[at(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
    Some((spans(&a, &ka), spans(&b, &kb)))
}

/// Ranges of the words not kept, adjacent ones joined.
fn spans(words: &[Range<usize>], kept: &[bool]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (w, &k) in words.iter().zip(kept) {
        if k {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.end == w.start => last.end = w.end,
            _ => out.push(w.clone()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(s: &str, ranges: &[Range<usize>]) -> Vec<String> {
        ranges.iter().map(|r| s[r.clone()].to_owned()).collect()
    }

    #[test]
    fn marks_the_words_that_changed() {
        let (old, new) = ("let x = compute(a, b);", "let y = compute(a, c, d);");
        let (o, n) = changed_words(old, new).unwrap();
        assert_eq!(show(old, &o), ["x", "b"]);
        assert_eq!(show(new, &n), ["y", "c, d"]);
    }

    #[test]
    fn identifiers_are_whole_words() {
        let (old, new) = ("user_name = 1", "user_names = 1");
        let (o, n) = changed_words(old, new).unwrap();
        assert_eq!(show(old, &o), ["user_name"]);
        assert_eq!(show(new, &n), ["user_names"]);
    }

    #[test]
    fn additions_only_mark_the_new_side() {
        let (o, n) = changed_words("fn f()", "pub fn f()").unwrap();
        assert!(o.is_empty());
        assert_eq!(show("pub fn f()", &n), ["pub "]);
        assert_eq!(changed_words("same", "same"), Some((vec![], vec![])));
    }

    #[test]
    fn rewrites_and_long_lines_get_no_word_marks() {
        assert_eq!(changed_words("alpha", "beta"), None);
        let long = "x ".repeat(MAX_LINE);
        assert_eq!(changed_words(&long, "x"), None);
        // One side empty: every word is new, nothing to compare.
        let all: super::WordRanges = std::iter::once(0..3).collect();
        assert_eq!(changed_words("", "abc"), Some((vec![], all)));
    }

    #[test]
    fn ranges_fall_on_character_boundaries() {
        let (old, new) = ("naïve café", "naïve cafés ☕");
        let (o, n) = changed_words(old, new).unwrap();
        assert_eq!(show(old, &o), ["café"]);
        assert_eq!(show(new, &n), ["cafés ☕"]);
    }
}
