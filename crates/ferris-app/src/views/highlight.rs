//! Syntax highlighting for diffs. Whole blobs are highlighted, so syntect's
//! state is right across hunks, and the result is cached by blob id. Spans
//! hold token kinds, not colours, so a cached blob survives a theme switch.

use std::ops::Range;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, OnceLock};

use gpui_kit::Rgba;
use syntect::highlighting::{
    Color, FontStyle, HighlightIterator, HighlightState, Highlighter, ScopeSelectors,
    StyleModifier, Theme as SyntectTheme, ThemeItem, ThemeSettings,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

use crate::theme::Theme;

/// Blobs larger than this are not highlighted.
const MAX_BLOB_BYTES: usize = 4 << 20;
/// A line this long (minified code) means the blob is not highlighted:
/// syntect is slow on such lines and the colours would not help.
const MAX_LINE_BYTES: usize = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Keyword,
    String,
    Number,
    Type,
    Comment,
}

impl Token {
    pub fn color(self, t: &Theme) -> Rgba {
        let s = t.syntax;
        match self {
            Token::Keyword => s.keyword,
            Token::String => s.string,
            Token::Number => s.number,
            Token::Type => s.type_name,
            Token::Comment => s.comment,
        }
    }

    // syntect only carries colours, so each token is a marker colour.
    const ALL: [Token; 5] = [
        Token::Keyword,
        Token::String,
        Token::Number,
        Token::Type,
        Token::Comment,
    ];

    fn marker(self) -> Color {
        Color {
            r: self as u8 + 1,
            g: 0,
            b: 0,
            a: 255,
        }
    }

    fn from_marker(c: Color) -> Option<Token> {
        Token::ALL.get(usize::from(c.r).checked_sub(1)?).copied()
    }

    fn scopes(self) -> &'static str {
        match self {
            Token::Comment => "comment, punctuation.definition.comment",
            Token::String => "string, constant.character",
            Token::Number => "constant.numeric, constant.language",
            Token::Type => {
                "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, \
                 support.type, support.class, entity.other.inherited-class"
            }
            Token::Keyword => "keyword - keyword.operator, storage, variable.language",
        }
    }
}

/// Token spans of one line: byte ranges into the line without its newline.
pub type LineSpans = Vec<(Range<usize>, Token)>;

/// Highlighted lines of one blob, indexed by line number - 1.
pub type BlobSpans = Arc<Vec<LineSpans>>;

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn marker_theme() -> &'static SyntectTheme {
    static THEME: OnceLock<SyntectTheme> = OnceLock::new();
    THEME.get_or_init(|| SyntectTheme {
        settings: ThemeSettings {
            foreground: Some(Color::BLACK),
            ..Default::default()
        },
        scopes: Token::ALL
            .iter()
            .filter_map(|t| {
                Some(ThemeItem {
                    scope: ScopeSelectors::from_str(t.scopes()).ok()?,
                    style: StyleModifier {
                        foreground: Some(t.marker()),
                        background: None,
                        font_style: Some(FontStyle::empty()),
                    },
                })
            })
            .collect(),
        ..Default::default()
    })
}

/// The grammar for a path, or None for plain text (nothing to highlight).
pub fn syntax_for(path: &Path, first_line: &str) -> Option<&'static SyntaxReference> {
    let ss = syntaxes();
    let by_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| ss.find_syntax_by_extension(n));
    let by_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .and_then(|e| ss.find_syntax_by_extension(e));
    by_name
        .or(by_ext)
        .or_else(|| ss.find_syntax_by_first_line(first_line))
        .filter(|s| s.name != "Plain Text")
}

/// The text of each line as the diff shows it: split on `\n`, a trailing `\r`
/// dropped, invalid UTF-8 replaced. Matches `DiffLine::text`.
pub fn lines(blob: &[u8]) -> Vec<String> {
    if blob.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = blob
        .split(|b| *b == b'\n')
        .map(|l| String::from_utf8_lossy(l.strip_suffix(b"\r").unwrap_or(l)).into_owned())
        .collect();
    if blob.ends_with(b"\n") {
        out.pop();
    }
    out
}

/// Highlight a blob's first `upto` lines (the last line its diff shows:
/// syntect's state runs from the top, but nothing after that line is
/// drawn). Slow (about 1 s per 10-20k lines): call it off the UI thread.
/// None if the blob is too big or has minified lines.
pub fn highlight(blob: &[u8], syntax: &SyntaxReference, upto: usize) -> Option<Vec<LineSpans>> {
    if blob.len() > MAX_BLOB_BYTES {
        return None;
    }
    let text = lines(blob);
    if text.iter().any(|l| l.len() > MAX_LINE_BYTES) {
        return None;
    }
    let ss = syntaxes();
    let highlighter = Highlighter::new(marker_theme());
    let mut parse = ParseState::new(syntax);
    let mut state = HighlightState::new(&highlighter, ScopeStack::new());
    let mut out = Vec::with_capacity(text.len().min(upto));
    let mut with_nl = String::new();
    for line in text.iter().take(upto) {
        with_nl.clear();
        with_nl.push_str(line);
        with_nl.push('\n');
        let ops = parse.parse_line(&with_nl, ss).ok()?;
        let mut spans = LineSpans::new();
        let mut at = 0;
        for (style, piece) in HighlightIterator::new(&mut state, &ops, &with_nl, &highlighter) {
            let end = (at + piece.len()).min(line.len());
            if let Some(token) = Token::from_marker(style.foreground)
                && at < end
            {
                // Merge with the previous span of the same token.
                match spans.last_mut() {
                    Some((r, t)) if *t == token && r.end == at => r.end = end,
                    _ => spans.push((at..end, token)),
                }
            }
            at += piece.len();
        }
        out.push(spans);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{Token, highlight, lines, syntax_for};
    use std::path::Path;

    fn tokens(src: &str, path: &str) -> Vec<Vec<(String, Token)>> {
        let syntax = syntax_for(Path::new(path), src.lines().next().unwrap_or("")).unwrap();
        let text = lines(src.as_bytes());
        highlight(src.as_bytes(), syntax, usize::MAX)
            .unwrap()
            .into_iter()
            .zip(&text)
            .map(|(spans, line)| {
                spans
                    .into_iter()
                    .map(|(r, t)| (line[r].to_owned(), t))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn highlighting_stops_at_the_last_line_asked_for() {
        let src = "/* a\nstill comment */\nfn main() {}\nfn other() {}\n";
        let rs = syntax_for(Path::new("a.rs"), "").unwrap();
        let all = highlight(src.as_bytes(), rs, usize::MAX).unwrap();
        let top = highlight(src.as_bytes(), rs, 3).unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(top[..], all[..3], "same spans, state carried from the top");
        assert_eq!(highlight(src.as_bytes(), rs, 99).unwrap().len(), 4);
    }

    #[test]
    fn rust_tokens_and_state_across_lines() {
        let src = "/* a\nstill comment */\nfn main() { let s = \"hi\"; 42 }\n";
        let t = tokens(src, "src/main.rs");
        assert!(t[0].iter().all(|(_, k)| *k == Token::Comment));
        assert!(
            t[1].contains(&("still comment */".to_owned(), Token::Comment)),
            "block comment state carries to the next line: {:?}",
            t[1]
        );
        assert!(
            t[2].contains(&("fn".to_owned(), Token::Keyword)),
            "{:?}",
            t[2]
        );
        assert!(
            t[2].contains(&("let".to_owned(), Token::Keyword)),
            "{:?}",
            t[2]
        );
        assert!(
            t[2].iter()
                .any(|(s, k)| s.contains("hi") && *k == Token::String)
        );
        assert!(
            t[2].contains(&("42".to_owned(), Token::Number)),
            "{:?}",
            t[2]
        );
    }

    #[test]
    fn plain_text_and_minified_files_are_not_highlighted() {
        assert!(syntax_for(Path::new("notes.txt"), "hello").is_none());
        let rs = syntax_for(Path::new("a.rs"), "").unwrap();
        let long = format!("let x = {};\n", "1+".repeat(3_000));
        assert!(highlight(long.as_bytes(), rs, usize::MAX).is_none());
    }

    #[test]
    fn lines_match_diff_text() {
        assert_eq!(lines(b"a\r\nb\n"), vec!["a", "b"]);
        assert_eq!(lines(b"a\nb"), vec!["a", "b"]);
        assert_eq!(lines(b""), Vec::<String>::new());
    }
}
