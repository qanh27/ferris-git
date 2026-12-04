//! Credentials kept out of what is shown or logged.

use std::borrow::Cow;

/// Masks the user part of every URL: `https://me:token@host/x` →
/// `https://***@host/x`. Either half can be a token, so both go.
pub fn redact(text: &str) -> Cow<'_, str> {
    if !text.contains("://") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        // The authority runs to the next '/', space, quote or end.
        let end = tail
            .find(|c: char| c == '/' || c.is_whitespace() || matches!(c, '"' | '\'' | '>' | ')'))
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(user_end) => {
                out.push_str("***");
                out.push_str(&authority[user_end..]);
            }
            None => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn urls_lose_their_credentials() {
        for (input, want) in [
            (
                "push to https://me:ghp_s3cret@github.com/a/b.git failed",
                "push to https://***@github.com/a/b.git failed",
            ),
            ("https://ghp_tokenonly@github.com", "https://***@github.com"),
            (
                "'http://u:p@127.0.0.1:8080/r' and ssh://git@host:22/x",
                "'http://***@127.0.0.1:8080/r' and ssh://***@host:22/x",
            ),
            ("https://github.com/a/b.git", "https://github.com/a/b.git"),
            (
                "no urls here, user@example.com",
                "no urls here, user@example.com",
            ),
        ] {
            assert_eq!(redact(input), want, "{input}");
        }
    }
}
